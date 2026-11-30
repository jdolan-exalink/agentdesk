#![cfg_attr(windows, windows_subsystem = "windows")]

mod host;
mod support_link;
#[path = "../../desktop-gpui/src/session_panel.rs"]
mod session_panel;

use agentdesk_protocol::{CreateSupportRequest, CreateSupportResponse};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::{Icon, Theme, ThemeMode};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use host::{start_embedded_host, HostEvent};
use rand::Rng;

#[cfg(windows)]
const MONO: &str = "Consolas";
#[cfg(not(windows))]
const MONO: &str = "IBM Plex Mono";
use serde::{Deserialize, Serialize};
use session_panel::{FloatingPanelLaunch, FloatingSessionPanel, PanelEvent};
use std::borrow::Cow;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;
use uuid::Uuid;

#[derive(Clone, Copy)]
struct Palette {
    canvas: u32,
    panel: u32,
    raised: u32,
    border: u32,
    text: u32,
    muted: u32,
    accent: u32,
    success: u32,
    danger: u32,
    /// Fondo de la ventana (riel), como en el cliente.
    win: u32,
    /// Fondo del botón activo del riel.
    active: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QsTab {
    Help,
    Call,
}

// Tokens de la maqueta del cliente (docs/ui-mockup/agentdesk-maqueta.html).
const LIGHT: Palette = Palette {
    canvas: 0xFFFFFF,
    panel: 0xFFFFFF,
    raised: 0xF1F3F7,
    border: 0xE5E8EE,
    text: 0x0E1117,
    muted: 0x667085,
    accent: 0x2563EB,
    success: 0x16A34A,
    danger: 0xDC2626,
    win: 0xF6F7FA,
    active: 0xE8EFFE,
};

const DARK: Palette = Palette {
    canvas: 0x13161D,
    panel: 0x13161D,
    raised: 0x1A1E27,
    border: 0x222733,
    text: 0xE9ECF2,
    muted: 0x8C95A8,
    accent: 0x3B7BFF,
    success: 0x2BC46A,
    danger: 0xF05252,
    win: 0x0D0F14,
    active: 0x16233F,
};

pub(crate) fn app_data_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("AgentDesk")
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("Library")
            .join("Application Support")
            .join("AgentDesk")
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
                    .join(".config")
            })
            .join("agentdesk")
    }
}

fn load_default_server_and_theme() -> (String, bool) {
    let p = app_data_dir().join("desktop_config.json");
    if let Ok(raw) = std::fs::read_to_string(p) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}')) {
            let url = v
                .get("server_url")
                .and_then(|x| x.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("https://agentdesk.dolan.com.ar")
                .to_string();
            return (url, false);
        }
    }
    ("https://agentdesk.dolan.com.ar".into(), false)
}

fn generate_password() -> String {
    const CHARSET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";
    let mut rng = rand::thread_rng();
    (0..8)
        .map(|_| CHARSET[rng.gen_range(0..CHARSET.len())] as char)
        .collect()
}

fn apply_theme(cx: &mut App, mode: ThemeMode) {
    Theme::change(mode, None, cx);
    Theme::update(cx, |theme| {
        theme.font_family = "Inter".into();
        theme.font_size = px(14.);
    });
}

fn load_brand_logo_image(png_bytes: &[u8]) -> Arc<RenderImage> {
    let mut img_buf = image::load_from_memory(png_bytes)
        .expect("logo AgentDesk válido")
        .resize_exact(64, 64, image::imageops::FilterType::Lanczos3)
        .to_rgba8();
    for px in img_buf.pixels_mut() {
        px.0.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(img_buf)]))
}

#[cfg(windows)]
fn apply_win32_window_branding(window: &mut Window, title: &str) -> Option<isize> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SendMessageW, SetClassLongPtrW, SetWindowTextW, GCLP_HICON, GCLP_HICONSM, ICON_BIG, ICON_SMALL,
        IMAGE_ICON, LR_DEFAULTCOLOR, WM_SETICON,
    };
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::Win32(h) = handle.as_raw() else {
        return None;
    };
    let hwnd_val = h.hwnd.get() as isize;
    let hwnd = HWND(hwnd_val as *mut _);
    let title_wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(title_wide.as_ptr()));
        if let Ok(hmod) = GetModuleHandleW(None) {
            if let Ok(hbig) = LoadImageW(hmod, PCWSTR(1 as *const u16), IMAGE_ICON, 32, 32, LR_DEFAULTCOLOR) {
                let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(hbig.0 as isize));
                let _ = SetClassLongPtrW(hwnd, GCLP_HICON, hbig.0 as isize);
            }
            if let Ok(hsmall) = LoadImageW(hmod, PCWSTR(1 as *const u16), IMAGE_ICON, 16, 16, LR_DEFAULTCOLOR) {
                let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(hsmall.0 as isize));
                let _ = SetClassLongPtrW(hwnd, GCLP_HICONSM, hsmall.0 as isize);
            }
        }
    }
    Some(hwnd_val)
}

#[cfg(windows)]
fn spawn_quicksupport_tray(window_handle: isize) {
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, PostMessageW, SetForegroundWindow, ShowWindow, TranslateMessage, MSG,
        SW_RESTORE, WM_CLOSE,
    };
    let rgba = image::load_from_memory(include_bytes!("../../../logos/agentdesk-icono.png"))
        .expect("logo AgentDesk válido")
        .resize_exact(32, 32, image::imageops::FilterType::Lanczos3)
        .to_rgba8()
        .into_raw();

    std::thread::spawn(move || {
        let menu = Menu::new();
        let item_open = MenuItem::new("Abrir AgentDesk QuickSupport", true, None);
        let item_quit = MenuItem::new("Salir", true, None);
        let _ = menu.append(&item_open);
        let _ = menu.append(&PredefinedMenuItem::separator());
        let _ = menu.append(&item_quit);
        let id_open = item_open.id().clone();
        let id_quit = item_quit.id().clone();

        let Ok(icon) = tray_icon::Icon::from_rgba(rgba, 32, 32) else {
            return;
        };
        let Ok(_tray) = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("AgentDesk QuickSupport (azul)")
            .with_icon(icon)
            .build()
        else {
            return;
        };

        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let hwnd = HWND(window_handle as *mut _);
            if event.id == id_quit {
                unsafe {
                    let _ = PostMessageW(hwnd, WM_CLOSE, WPARAM(0), LPARAM(0));
                }
            } else if event.id == id_open {
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }));

        TrayIconEvent::set_event_handler(Some(move |event: TrayIconEvent| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } | TrayIconEvent::DoubleClick {
                    button: MouseButton::Left,
                    ..
                }
            ) {
                let hwnd = HWND(window_handle as *mut _);
                unsafe {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(hwnd);
                }
            }
        }));

        unsafe {
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    });
}

#[cfg(windows)]
fn focus_existing_window(title: &str) {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, SetForegroundWindow, ShowWindow, SW_RESTORE};
    let wide: Vec<u16> = title.encode_utf16().chain(std::iter::once(0)).collect();
    if let Ok(hwnd) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(wide.as_ptr())) } {
        unsafe {
            let _ = ShowWindow(hwnd, SW_RESTORE);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

#[cfg(windows)]
fn acquire_single_instance() -> Result<Option<windows::Win32::Foundation::HANDLE>, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;

    let name: Vec<u16> = "Local\\AgentDesk.QuickSupport.Instance"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle =
        unsafe { CreateMutexW(None, true, PCWSTR(name.as_ptr())) }.map_err(|e| format!("CreateMutexW error: {e}"))?;
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        unsafe {
            let _ = CloseHandle(handle);
        }
        focus_existing_window("AgentDesk QuickSupport");
        return Ok(None);
    }
    Ok(Some(handle))
}

#[derive(Clone)]
struct IncomingSession {
    caller: String,
    allow_control: bool,
    stop_tx: watch::Sender<bool>,
}

/// A technician asked to connect and is waiting for the local user's answer.
struct PendingRequest {
    caller: String,
    allow_control: bool,
    allow_clipboard: bool,
    recording: bool,
    reply: Option<tokio::sync::oneshot::Sender<bool>>,
}

struct QuickSupportApp {
    dark: bool,
    brand_logo: Arc<RenderImage>,
    main_hwnd: Option<isize>,
    incoming_panel_tx: Option<Sender<PanelEvent>>,
    show_server_bar: bool,
    tab: QsTab,
    server_url_in: Entity<InputState>,
    req_name_in: Entity<InputState>,
    req_contact_in: Entity<InputState>,
    req_desc_in: Entity<InputState>,

    host_stop: Option<watch::Sender<bool>>,
    host_rx: Receiver<HostEvent>,
    host_tx: Sender<HostEvent>,
    device_id: Option<Uuid>,
    device_token: Option<String>,
    connection_id: String,
    password: String,
    show_password: bool,
    status_text: String,
    feedback_text: String,
    incoming: Option<IncomingSession>,
    pending_request: Option<PendingRequest>,

    ticket_code: Option<String>,
    ticket_status: String,
    sending_ticket: bool,
    /// Asistencia desde la web: enlace/código por usar, ticket unido y estado.
    link_code_in: Entity<InputState>,
    pending_join: Option<support_link::JoinSecret>,
    joining: bool,
    join_status: String,
    joined_ticket: Option<support_link::TicketInfo>,
    ticket_polled: std::time::Instant,
    /// macOS: permisos de Grabación de pantalla y Accesibilidad (se re-chequean cada segundo
    /// mientras falte alguno).
    mac_perms: agentdesk_capture::PlatformPermissions,
    mac_perms_checked: std::time::Instant,
    mac_screen_asked: bool,
}

impl QuickSupportApp {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (srv, dark) = load_default_server_and_theme();
        apply_theme(cx, if dark { ThemeMode::Dark } else { ThemeMode::Light });

        let server_url_in = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("https://agentdesk.dolan.com.ar")
                .default_value(srv)
        });
        let req_name_in = cx.new(|cx| InputState::new(window, cx).placeholder("Tu nombre"));
        let req_contact_in = cx.new(|cx| InputState::new(window, cx).placeholder("Email o teléfono de contacto"));
        let req_desc_in = cx.new(|cx| InputState::new(window, cx).placeholder("¿En qué podemos ayudarte hoy?"));
        let link_code_in = cx.new(|cx| InputState::new(window, cx).placeholder("Código de 8 dígitos"));

        let (host_tx, host_rx) = mpsc::channel();
        let mut app = Self {
            dark,
            brand_logo: load_brand_logo_image(include_bytes!("../../../logos/agentdesk-icono.png")),
            main_hwnd: None,
            incoming_panel_tx: None,
            show_server_bar: false,
            tab: QsTab::Help,
            server_url_in,
            req_name_in,
            req_contact_in,
            req_desc_in,
            host_stop: None,
            host_rx,
            host_tx,
            device_id: None,
            device_token: None,
            connection_id: "Asignando…".into(),
            password: generate_password(),
            show_password: true,
            status_text: "Conectando con AgentDesk Server…".into(),
            feedback_text: String::new(),
            incoming: None,
            pending_request: None,
            ticket_code: None,
            ticket_status: String::new(),
            sending_ticket: false,
            link_code_in,
            pending_join: support_link::take_pending(),
            joining: false,
            join_status: String::new(),
            joined_ticket: None,
            ticket_polled: std::time::Instant::now() - Duration::from_secs(60),
            mac_perms: agentdesk_capture::check_platform_permissions(),
            mac_perms_checked: std::time::Instant::now(),
            mac_screen_asked: false,
        };
        app.restart_host(cx);

        cx.subscribe(&app.req_desc_in, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) && !this.sending_ticket {
                this.submit_support_ticket(cx);
            }
        })
        .detach();
        cx.subscribe(&app.link_code_in, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.join_with_code(cx);
            }
        })
        .detach();
        cx.subscribe(&app.server_url_in, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.restart_host(cx);
                cx.notify();
            }
        })
        .detach();

        let weak = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| loop {
                cx.background_executor().timer(Duration::from_millis(250)).await;
                let keep = cx
                    .update(|_, cx| {
                        let Some(ent) = weak.upgrade() else {
                            return false;
                        };
                        ent.update(cx, |this, cx| this.poll_host(cx));
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            })
            .detach();

        app
    }

    fn palette(&self) -> Palette {
        if self.dark {
            DARK
        } else {
            LIGHT
        }
    }

    fn base_url(&self, cx: &App) -> String {
        let raw = self
            .server_url_in
            .read(cx)
            .value()
            .trim()
            .trim_end_matches('/')
            .to_string();
        if raw.is_empty() {
            "https://agentdesk.dolan.com.ar".into()
        } else if raw.starts_with("http://") || raw.starts_with("https://") {
            raw
        } else {
            format!("http://{raw}")
        }
    }

    fn restart_host(&mut self, cx: &mut Context<Self>) {
        if let Some(stop) = self.host_stop.take() {
            let _ = stop.send(true);
        }
        let srv = self.base_url(cx);
        if self.password.is_empty() {
            self.password = generate_password();
        }
        let pw = self.password.clone();
        self.host_stop = Some(start_embedded_host(srv, pw, None, self.host_tx.clone()));
    }

    fn poll_host(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        if cfg!(target_os = "macos")
            && !self.mac_perms.all_granted()
            && self.mac_perms_checked.elapsed() >= Duration::from_secs(1)
        {
            self.mac_perms_checked = std::time::Instant::now();
            let now = agentdesk_capture::check_platform_permissions();
            if now != self.mac_perms {
                self.mac_perms = now;
                dirty = true;
            }
        }
        if let Some(secret) = support_link::take_pending() {
            self.pending_join = Some(secret);
            self.tab = QsTab::Help;
            dirty = true;
        }
        if self.pending_join.is_some() && !self.joining && self.device_id.is_some() {
            self.start_join(cx);
            dirty = true;
        }
        if self.joined_ticket.is_some() && self.ticket_polled.elapsed() >= Duration::from_secs(8) {
            self.refresh_ticket(cx);
        }
        while let Ok(ev) = self.host_rx.try_recv() {
            dirty = true;
            match ev {
                HostEvent::Status(s) => {
                    // The host gave up waiting (60 s) or the request was answered elsewhere.
                    if self
                        .pending_request
                        .as_ref()
                        .is_some_and(|r| r.reply.as_ref().is_none_or(|t| t.is_closed()))
                    {
                        self.pending_request = None;
                    }
                    self.status_text = s
                }
                HostEvent::Registered {
                    device_id,
                    connection_id,
                    device_token,
                    password,
                } => {
                    self.device_id = Some(device_id);
                    self.device_token = Some(device_token);
                    self.connection_id = connection_id;
                    self.password = password;
                    self.status_text = "Listo para recibir soporte (conexión segura)".into();
                }
                HostEvent::PasswordRotated(npw) => {
                    self.password = npw;
                    self.feedback_text = "Contraseña temporal rotada".into();
                }
                HostEvent::IncomingRequest {
                    caller_name,
                    allow_control,
                    allow_clipboard,
                    recording,
                    reply,
                } => {
                    self.pending_request = Some(PendingRequest {
                        caller: caller_name,
                        allow_control,
                        allow_clipboard,
                        recording,
                        reply: Some(reply),
                    });
                    #[cfg(windows)]
                    if let Some(hwnd) = self.main_hwnd {
                        use windows::Win32::Foundation::HWND;
                        use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_RESTORE};
                        unsafe {
                            let _ = ShowWindow(HWND(hwnd as *mut _), SW_RESTORE);
                            let _ = SetForegroundWindow(HWND(hwnd as *mut _));
                        }
                    }
                }
                HostEvent::IncomingStarted {
                    caller_name,
                    allow_control,
                    stop_tx,
                    chat_tx,
                } => {
                    self.password.clear();
                    self.incoming = Some(IncomingSession {
                        caller: caller_name.clone(),
                        allow_control,
                        stop_tx: stop_tx.clone(),
                    });
                    self.status_text = format!("Técnico conectado: {caller_name}");
                    let (ptx, prx) = mpsc::channel();
                    self.incoming_panel_tx = Some(ptx);
                    FloatingSessionPanel::open(
                        FloatingPanelLaunch {
                            caller_name,
                            allow_control,
                            connection_id: self.connection_id.clone(),
                            dark: self.dark,
                            logo: self.brand_logo.clone(),
                            stop_tx: stop_tx.clone(),
                            stop_rx: stop_tx.subscribe(),
                            chat_tx,
                            incoming_rx: prx,
                        },
                        cx,
                    );
                    #[cfg(windows)]
                    if let Some(hwnd) = self.main_hwnd {
                        use windows::Win32::Foundation::HWND;
                        use windows::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
                        unsafe {
                            let _ = ShowWindow(HWND(hwnd as *mut _), SW_HIDE);
                        }
                    }
                }
                HostEvent::IncomingChat { sender, text } => {
                    if let Some(ptx) = &self.incoming_panel_tx {
                        let _ = ptx.send(PanelEvent::Chat { sender, text });
                    }
                }
                HostEvent::RemoteVoice(on) => {
                    if let Some(ptx) = &self.incoming_panel_tx {
                        let _ = ptx.send(PanelEvent::RemoteVoice(on));
                    }
                }
                HostEvent::Recording(on) => {
                    if let Some(ptx) = &self.incoming_panel_tx {
                        let _ = ptx.send(PanelEvent::Recording(on));
                    }
                }
                HostEvent::IncomingToast(msg) => {
                    if let Some(ptx) = &self.incoming_panel_tx {
                        let _ = ptx.send(PanelEvent::Toast(msg));
                    }
                }
                HostEvent::IncomingEnded => {
                    self.incoming = None;
                    if let Some(ptx) = self.incoming_panel_tx.take() {
                        let _ = ptx.send(PanelEvent::Close);
                    }
                    self.status_text = "Sesión finalizada — listo para soporte".into();
                    #[cfg(windows)]
                    if let Some(hwnd) = self.main_hwnd {
                        use windows::Win32::Foundation::HWND;
                        use windows::Win32::UI::WindowsAndMessaging::{SetForegroundWindow, ShowWindow, SW_RESTORE};
                        unsafe {
                            let _ = ShowWindow(HWND(hwnd as *mut _), SW_RESTORE);
                            let _ = SetForegroundWindow(HWND(hwnd as *mut _));
                        }
                    }
                }
            }
        }
        if dirty {
            cx.notify();
        }
    }

    fn answer_request(&mut self, accept: bool, cx: &mut Context<Self>) {
        if let Some(mut req) = self.pending_request.take() {
            if let Some(reply) = req.reply.take() {
                let _ = reply.send(accept);
            }
        }
        cx.notify();
    }

    /// Une este equipo al ticket con el enlace o código pendiente.
    fn start_join(&mut self, cx: &mut Context<Self>) {
        let (Some(secret), Some(did), Some(tok)) = (self.pending_join.take(), self.device_id, self.device_token.clone())
        else {
            return;
        };
        let base = self.base_url(cx);
        self.joining = true;
        self.join_status = match &secret {
            support_link::JoinSecret::Token { ticket, .. } => format!("Uniéndote a la solicitud {ticket}…"),
            support_link::JoinSecret::Code(_) => "Buscando tu solicitud…".into(),
        };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { support_link::join(&base, did, &tok, &secret) })
                .await;
            this.update(cx, |this, cx| {
                this.joining = false;
                match res {
                    Ok(t) => {
                        this.join_status = String::new();
                        this.ticket_code = Some(t.public_code.clone());
                        this.joined_ticket = Some(t);
                        this.ticket_polled = std::time::Instant::now();
                    }
                    Err(e) => this.join_status = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn join_with_code(&mut self, cx: &mut Context<Self>) {
        let raw = self.link_code_in.read(cx).value().to_string();
        match support_link::parse_code(&raw) {
            Some(secret) => {
                self.pending_join = Some(secret);
                if self.device_id.is_some() {
                    self.start_join(cx);
                } else {
                    self.join_status = "Esperando la conexión con el servidor…".into();
                }
            }
            None => self.join_status = "El código tiene 8 dígitos.".into(),
        }
        cx.notify();
    }

    /// Refresca el ticket unido (para ver cuándo lo toma un técnico o se cierra).
    fn refresh_ticket(&mut self, cx: &mut Context<Self>) {
        let (Some(did), Some(tok)) = (self.device_id, self.device_token.clone()) else { return };
        self.ticket_polled = std::time::Instant::now();
        let base = self.base_url(cx);
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move { support_link::current_ticket(&base, did, &tok) })
                .await;
            if let Ok(t) = res {
                this.update(cx, |this, cx| {
                    if this.joined_ticket != t {
                        this.joined_ticket = t;
                        cx.notify();
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn render_consent(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let req = self.pending_request.as_ref()?;
        let p = self.palette();
        let (caller_name, caller_ticket) = support_link::split_caller(&req.caller);
        let perm = |icon: IconName, label: &'static str, on: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(10.))
                .py(px(5.))
                .rounded(px(8.))
                .bg(rgb(p.raised))
                .text_xs()
                .text_color(rgb(if on { p.text } else { p.muted }))
                .child(Icon::new(icon).size(px(14.)).text_color(rgb(if on { p.accent } else { p.muted })))
                .child(div().flex_1().child(label))
                .child(if on { "Sí" } else { "No" })
        };
        let round_btn = |id: &'static str, icon: IconName, bg: u32| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .size(px(56.))
                .rounded_full()
                .cursor_pointer()
                .bg(rgb(bg))
                .text_color(rgb(0xFFFFFF))
                .hover(|s| s.opacity(0.85))
                .child(Icon::new(icon).size(px(26.)))
        };
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000099))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap_3()
                        .p_5()
                        .w(px(300.))
                        .rounded_xl()
                        .bg(rgb(p.panel))
                        .border_1()
                        .border_color(rgb(p.border))
                        .child(Icon::new(IconName::ShieldCheck).size(px(34.)).text_color(rgb(p.accent)))
                        .child(div().text_base().font_bold().child(caller_name))
                        .when_some(caller_ticket, |d, code| {
                            d.child(
                                div()
                                    .px(px(10.))
                                    .py(px(3.))
                                    .rounded_full()
                                    .bg(rgb(p.raised))
                                    .text_xs()
                                    .font_family(MONO)
                                    .text_color(rgb(p.success))
                                    .child(format!("Solicitud {code}")),
                            )
                        })
                        .child(div().text_xs().text_color(rgb(p.muted)).child("quiere conectarse a este equipo y pide:"))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .w_full()
                                .child(perm(IconName::Eye, "Ver tu pantalla", true))
                                .child(perm(IconName::MousePointer, "Usar el mouse y el teclado", req.allow_control))
                                .child(perm(IconName::Copy, "Copiar y pegar entre los equipos", req.allow_clipboard))
                                .when(req.recording, |d| {
                                    d.child(perm(IconName::Video, "Grabar la sesión (video de tu pantalla)", true))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_6()
                                .pt_2()
                                .child(
                                    round_btn("qs-consent-no", IconName::X, p.danger)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_request(false, cx))),
                                )
                                .child(
                                    round_btn("qs-consent-yes", IconName::Check, p.success)
                                        .on_click(cx.listener(|this, _, _, cx| this.answer_request(true, cx))),
                                ),
                        ),
                )
                .into_any_element(),
        )
    }

    fn rotate_password(&mut self, cx: &mut Context<Self>) {
        let (Some(did), Some(tok)) = (self.device_id, self.device_token.clone()) else {
            self.feedback_text = "Esperando registro del servidor…".into();
            cx.notify();
            return;
        };
        host::rotate_password_async(self.base_url(cx), did, tok, generate_password(), self.host_tx.clone());
    }

    fn submit_support_ticket(&mut self, cx: &mut Context<Self>) {
        let name = self.req_name_in.read(cx).value().trim().to_string();
        let contact = self.req_contact_in.read(cx).value().trim().to_string();
        let raw_desc = self.req_desc_in.read(cx).value().trim().to_string();
        if name.is_empty() || contact.is_empty() || raw_desc.is_empty() {
            self.ticket_status = "Completá tu nombre, contacto y descripción.".into();
            cx.notify();
            return;
        }
        // La contraseña nunca va en el ticket: QuickSupport se une a la solicitud y el
        // técnico entra desde ahí (con Aceptar). El ID queda para referencia.
        let desc = format!("{raw_desc}\n[QuickSupport ID: {}]", self.connection_id);
        let base = self.base_url(cx);
        let base2 = base.clone();
        self.sending_ticket = true;
        self.ticket_status = "Enviando solicitud a la cola…".into();
        cx.notify();

        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(10))
                        .build()
                        .map_err(|e| e.to_string())?
                        .post(format!("{base}/api/v1/support/requests"))
                        .json(&CreateSupportRequest {
                            requester_name: name,
                            requester_contact: contact,
                            company_name: None,
                            category: Some("QuickSupport".into()),
                            description: desc,
                            consent_accepted: true,
                        })
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(format!("HTTP {}", r.status()));
                    }
                    let sr = r.json::<CreateSupportResponse>().map_err(|e| e.to_string())?;
                    // Servidores viejos no tienen enlaces: la solicitud queda igual.
                    let join = support_link::request_join_token(&base2, &sr.public_code, &sr.tracking_token).ok();
                    Ok((sr, join))
                })
                .await;
            this.update(cx, |this, cx| {
                this.sending_ticket = false;
                match res {
                    Ok((sr, join)) => {
                        this.ticket_code = Some(sr.public_code.clone());
                        this.ticket_status = format!("Solicitud {} en cola — aguardando técnico", sr.public_code);
                        if join.is_some() {
                            this.pending_join = join;
                            this.start_join(cx);
                        }
                    }
                    Err(e) => {
                        this.ticket_status = format!("Error enviando solicitud: {e}");
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Render for QuickSupportApp {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let consent = self.render_consent(cx);
        // Botón de icono de la estética del cliente (34 px, tooltip con el nombre).
        let ibtn = |id: &'static str, icon: IconName, label: &'static str| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(32.))
                .rounded(px(8.))
                .cursor_pointer()
                .text_color(rgb(p.muted))
                .hover(|s| s.bg(rgb(p.raised)).text_color(rgb(p.text)))
                .child(Icon::new(icon).size(px(17.)))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx))
        };
        let card = || {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .p(px(16.))
                .rounded(px(12.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.panel))
        };
        let primary = |id: &'static str, icon: IconName, label: &'static str| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .gap(px(7.))
                .h(px(36.))
                .px(px(14.))
                .rounded(px(9.))
                .cursor_pointer()
                .bg(rgb(p.accent))
                .text_color(rgb(0xFFFFFF))
                .text_sm()
                .font_semibold()
                .hover(|s| s.opacity(0.92))
                .child(Icon::new(icon).size(px(16.)))
                .child(label)
        };
        let online = self.device_id.is_some();
        let pw_text = if self.show_password {
            self.password.clone()
        } else {
            "••••••••".into()
        };

        let tab = self.tab;
        let perms = self.mac_perms;
        let mac_card = (cfg!(target_os = "macos") && !perms.all_granted()).then(|| {
            let row = |id: &'static str, title: &'static str, ok: bool, screen: bool, cx: &mut Context<Self>| {
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgb(if ok { p.success } else { p.text }))
                            .child(if ok { format!("\u{2713} {title}") } else { title.to_string() }),
                    )
                    .when(!ok, |d| {
                        d.child(
                            div()
                                .id(id)
                                .px(px(12.))
                                .py(px(6.))
                                .rounded(px(8.))
                                .cursor_pointer()
                                .bg(rgb(p.accent))
                                .text_color(rgb(0xFFFFFF))
                                .text_xs()
                                .font_semibold()
                                .child("Activar")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if screen {
                                        this.mac_screen_asked = true;
                                        agentdesk_capture::request_screen_recording_permission();
                                        agentdesk_capture::open_privacy_settings("screen");
                                    } else {
                                        agentdesk_capture::request_accessibility_permission();
                                        agentdesk_capture::open_privacy_settings("accessibility");
                                    }
                                    cx.notify();
                                })),
                        )
                    })
            };
            card()
                .border_color(rgb(0xF59E0B))
                .child(div().text_sm().font_semibold().text_color(rgb(0xF59E0B)).child("Permisos de macOS"))
                .child(div().text_xs().text_color(rgb(p.muted)).child(
                    "Para que tu técnico vea la pantalla y use el mouse, activá AgentDesk QuickSupport en \
                     Ajustes del Sistema › Privacidad y seguridad.",
                ))
                .child(row("qs-tcc-screen", "Grabación de pantalla", perms.screen_recording, true, cx))
                .child(row("qs-tcc-ax", "Accesibilidad", perms.accessibility, false, cx))
                .when(!perms.screen_recording && (self.mac_screen_asked || perms.accessibility), |d| {
                    d.child(
                        div()
                            .id("qs-tcc-relaunch")
                            .text_xs()
                            .text_color(rgb(p.accent))
                            .cursor_pointer()
                            .child("¿Ya la activaste y sigue pendiente? Tocá acá para reabrir QuickSupport.")
                            .on_click(cx.listener(|_, _, _, cx| {
                                if agentdesk_capture::relaunch_current_app() {
                                    cx.quit();
                                }
                            })),
                    )
                })
        });
        let help_card = card()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child("Pasale este ID y la contraseña a tu técnico."),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_xs().text_color(rgb(p.muted)).child("ID"))
                            .child(
                                div()
                                    .text_size(px(28.))
                                    .font_family(MONO)
                                    .font_semibold()
                                    .child(self.connection_id.clone()),
                            ),
                    )
                    .child(
                        ibtn("qs-copy-id", IconName::Copy, "Copiar ID").on_click(cx.listener(|this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(this.connection_id.clone()));
                            this.feedback_text = "ID copiado".into();
                            cx.notify();
                        })),
                    ),
            )
            .child(div().h(px(1.)).bg(rgb(p.border)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_xs().text_color(rgb(p.muted)).child("Contraseña"))
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_family(MONO)
                                    .font_semibold()
                                    .child(pw_text),
                            ),
                    )
                    .child(
                        ibtn(
                            "qs-eye",
                            if self.show_password {
                                IconName::EyeOff
                            } else {
                                IconName::Eye
                            },
                            if self.show_password { "Ocultar" } else { "Mostrar" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.show_password = !this.show_password;
                            cx.notify();
                        })),
                    )
                    .child(
                        ibtn("qs-rot", IconName::RefreshCw, "Nueva contraseña")
                            .on_click(cx.listener(|this, _, _, cx| this.rotate_password(cx))),
                    )
                    .child(
                        ibtn("qs-copy-pw", IconName::Copy, "Copiar contraseña").on_click(cx.listener(
                            |this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(this.password.clone()));
                                this.feedback_text = "Contraseña copiada".into();
                                cx.notify();
                            },
                        )),
                    ),
            )
            .when(!self.feedback_text.is_empty(), |this| {
                this.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_xs()
                        .text_color(rgb(p.success))
                        .child(Icon::new(IconName::Check).size(px(14.)))
                        .child(self.feedback_text.clone()),
                )
            })
            .child(div().h(px(1.)).bg(rgb(p.border)))
            .child(match self.joined_ticket.clone() {
                // Unido a una solicitud web: quién la tiene y que va a tener que aceptar.
                Some(t) => div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(Icon::new(IconName::Ticket).size(px(18.)).text_color(rgb(p.success)))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().font_semibold().child(format!("Solicitud {}", t.public_code)))
                            .child(div().text_xs().text_color(rgb(p.muted)).child(match &t.technician_name {
                                Some(n) => format!("Técnico: {n}. Cuando se conecte vas a tener que tocar Aceptar."),
                                None => "Esperando que un técnico tome tu solicitud.".to_string(),
                            })),
                    )
                    .into_any_element(),
                None => div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_xs().text_color(rgb(p.muted)).child("¿Pediste ayuda en la web? Tipeá el código que te mostró."))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(div().flex_1().child(Input::new(&self.link_code_in)))
                            .child(
                                primary("qs-join-code", IconName::ArrowRight, if self.joining { "…" } else { "Unirme" })
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if !this.joining {
                                            this.join_with_code(cx);
                                        }
                                    })),
                            ),
                    )
                    .into_any_element(),
            })
            .when(!self.join_status.is_empty(), |this| {
                this.child(div().text_xs().text_color(rgb(p.muted)).child(self.join_status.clone()))
            });
        let call_card = card()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::MessageSquare)
                            .size(px(16.))
                            .text_color(rgb(p.accent)),
                    )
                    .child(div().text_xs().text_color(rgb(p.muted)).child("Dejanos tus datos y un técnico te contacta.")),
            )
            .child(Input::new(&self.req_name_in))
            .child(Input::new(&self.req_contact_in))
            .child(Input::new(&self.req_desc_in))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        primary(
                            "qs-send-ticket",
                            IconName::Send,
                            if self.sending_ticket { "Enviando…" } else { "Enviar" },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            if !this.sending_ticket {
                                this.submit_support_ticket(cx);
                            }
                        })),
                    )
                    .when_some(self.ticket_code.clone(), |this, code| {
                        this.child(
                            div()
                                .px(px(10.))
                                .py(px(4.))
                                .rounded(px(999.))
                                .bg(rgb(p.raised))
                                .text_xs()
                                .font_family(MONO)
                                .font_semibold()
                                .text_color(rgb(p.success))
                                .child(code),
                        )
                    }),
            )
            .when(!self.ticket_status.is_empty(), |this| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(self.ticket_status.clone()),
                )
            });
        let rail_btn = |id: &'static str, icon: IconName, label: &'static str, on: bool| {
            div()
                .id(id)
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(38.))
                .rounded(px(10.))
                .cursor_pointer()
                .text_color(rgb(if on { p.accent } else { p.muted }))
                .when(on, |d| d.bg(rgb(p.active)))
                .hover(move |s| {
                    if on {
                        s
                    } else {
                        s.bg(rgb(p.raised)).text_color(rgb(p.text))
                    }
                })
                .child(Icon::new(icon).size(px(18.)))
                .tooltip(move |window, cx| gpui_kit::component::tooltip::Tooltip::new(label).build(window, cx))
        };
        // Riel izquierdo como en el cliente: logo, secciones y, abajo, servidor y tema.
        let rail = div()
            .flex()
            .flex_col()
            .flex_none()
            .items_center()
            .gap_1()
            .w(px(54.))
            .h_full()
            .pt(px(10.))
            .pb(px(10.))
            .child(img(self.brand_logo.clone()).size(px(28.)).rounded(px(8.)).mb(px(12.)))
            .child(
                rail_btn("qs-tab-help", IconName::LifeBuoy, "Recibir ayuda", tab == QsTab::Help).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.tab = QsTab::Help;
                        cx.notify();
                    },
                )),
            )
            .child(
                rail_btn(
                    "qs-tab-call",
                    IconName::MessageSquare,
                    "Pedir que te llamen",
                    tab == QsTab::Call,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.tab = QsTab::Call;
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(
                rail_btn("qs-srv-toggle", IconName::Server, "Servidor", self.show_server_bar).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.show_server_bar = !this.show_server_bar;
                        cx.notify();
                    },
                )),
            )
            .child(
                rail_btn("qs-theme-toggle", IconName::SunMoon, "Tema claro / oscuro", false).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.dark = !this.dark;
                        apply_theme(cx, if this.dark { ThemeMode::Dark } else { ThemeMode::Light });
                        cx.notify();
                    },
                )),
            );
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .h(px(48.))
            .px(px(16.))
            .child(div().text_base().font_semibold().child(match tab {
                QsTab::Help => "Recibir ayuda",
                QsTab::Call => "Pedir que te llamen",
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(9.))
                    .py(px(3.))
                    .rounded_full()
                    .bg(rgb(p.raised))
                    .text_xs()
                    .text_color(rgb(if online { p.success } else { p.muted }))
                    .child(
                        div()
                            .size(px(7.))
                            .rounded_full()
                            .bg(rgb(if online { p.success } else { p.muted })),
                    )
                    .child(if online { "En línea" } else { "Conectando" }),
            );

        div()
            .relative()
            .flex()
            .size_full()
            .bg(rgb(p.win))
            .text_color(rgb(p.text))
            .child(rail)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .mt(px(6.))
                    .rounded_tl(px(14.))
                    .border_t_1()
                    .border_l_1()
                    .border_color(rgb(p.border))
                    .bg(rgb(p.canvas))
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .id("qs-scroll-body")
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scrollbar()
                            .px(px(14.))
                            .pb(px(14.))
                            .gap(px(12.))
                            .when(self.show_server_bar, |this| {
                                this.child(
                                    card()
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(7.))
                                                .text_xs()
                                                .font_semibold()
                                                .text_color(rgb(p.muted))
                                                .child(Icon::new(IconName::Server).size(px(14.)))
                                                .child("Servidor"),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(Input::new(&self.server_url_in).flex_1())
                                                .child(
                                                    primary("qs-srv-apply", IconName::RefreshCw, "Conectar").on_click(
                                                        cx.listener(|this, _, _, cx| {
                                                            this.restart_host(cx);
                                                            cx.notify();
                                                        }),
                                                    ),
                                                ),
                                        ),
                                )
                            })
                            .when_some(self.incoming.clone(), |this, inc| {
                                this.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .p(px(12.))
                                        .rounded(px(12.))
                                        .border_1()
                                        .border_color(rgb(p.danger))
                                        .bg(rgb(p.panel))
                                        .child(Icon::new(IconName::Eye).size(px(18.)).text_color(rgb(p.danger)))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .flex_1()
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_semibold()
                                                        .truncate()
                                                        .child(inc.caller.clone()),
                                                )
                                                .child(div().text_xs().text_color(rgb(p.muted)).child(
                                                    if inc.allow_control {
                                                        "Está viendo y controlando este equipo"
                                                    } else {
                                                        "Está viendo este equipo"
                                                    },
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id("qs-cut-inc")
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .size(px(36.))
                                                .rounded(px(9.))
                                                .cursor_pointer()
                                                .bg(rgb(p.danger))
                                                .text_color(rgb(0xFFFFFF))
                                                .hover(|s| s.opacity(0.9))
                                                .child(Icon::new(IconName::PhoneOff).size(px(17.)))
                                                .tooltip(|window, cx| {
                                                    gpui_kit::component::tooltip::Tooltip::new("Cortar la sesión")
                                                        .build(window, cx)
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let _ = inc.stop_tx.send(true);
                                                    this.incoming = None;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                            })
                            .children(mac_card)
                            .when(tab == QsTab::Help, |this| this.child(help_card))
                            .when(tab == QsTab::Call, |this| this.child(call_card)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .h(px(30.))
                            .px(px(14.))
                            .border_t_1()
                            .border_color(rgb(p.border))
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .child(
                                div()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(rgb(if online { p.success } else { p.muted })),
                            )
                            .child(div().flex_1().truncate().child(self.status_text.clone())),
                    ),
            )
            .children(consent)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
struct SavedWindowBounds {
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    #[serde(default)]
    maximized: bool,
}

fn qs_bounds_path() -> PathBuf {
    app_data_dir().join("quicksupport_window.json")
}

fn restore_qs_window_bounds() -> WindowBounds {
    if let Ok(raw) = std::fs::read_to_string(qs_bounds_path()) {
        if let Ok(sb) = serde_json::from_str::<SavedWindowBounds>(raw.trim_start_matches('\u{feff}')) {
            if sb.width >= 340.0
                && sb.height >= 420.0
                && sb.x > -3000.0
                && sb.y > -3000.0
                && sb.x < 8000.0
                && sb.y < 5000.0
            {
                let b = Bounds {
                    origin: point(px(sb.x), px(sb.y)),
                    size: size(px(sb.width), px(sb.height)),
                };
                return if sb.maximized {
                    WindowBounds::Maximized(b)
                } else {
                    WindowBounds::Windowed(b)
                };
            }
        }
    }
    WindowBounds::Windowed(Bounds {
        origin: point(px(180.), px(90.)),
        size: size(px(420.), px(520.)),
    })
}

fn save_qs_window_bounds(window: &Window) {
    let (bounds, maximized) = match window.window_bounds() {
        WindowBounds::Windowed(b) => (b, false),
        WindowBounds::Maximized(b) | WindowBounds::Fullscreen(b) => (b, true),
    };
    let x: f32 = bounds.origin.x.into();
    let y: f32 = bounds.origin.y.into();
    let width: f32 = bounds.size.width.into();
    let height: f32 = bounds.size.height.into();
    if width < 220.0 || height < 220.0 || x <= -10000.0 || y <= -10000.0 {
        return;
    }
    let path = qs_bounds_path();
    if let Some(p) = path.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let sb = SavedWindowBounds {
        x,
        y,
        width,
        height,
        maximized,
    };
    if let Ok(json) = serde_json::to_string_pretty(&sb) {
        let _ = std::fs::write(path, json);
    }
}

fn main() {
    // agentdesk://support/… : si ya hay un QuickSupport abierto, lo levanta él (buzón).
    support_link::deliver_from_args();
    #[cfg(windows)]
    let _guard = match acquire_single_instance() {
        Ok(Some(h)) => h,
        _ => return,
    };

    let init_bounds = restore_qs_window_bounds();

    support_link::register_url_scheme();
    let app = application().with_assets(gpui_kit::assets::AllAssets);
    // macOS entrega los enlaces como evento, no por argumentos.
    app.on_open_urls(|urls| {
        for u in urls {
            support_link::deliver(&u);
        }
    });
    app.run(move |cx| {
        gpui_kit::init(cx);
        cx.text_system()
            .add_fonts(vec![Cow::Borrowed(
                include_bytes!("../../desktop/assets/fonts/Inter.ttf").as_slice(),
            ), Cow::Borrowed(include_bytes!("../../desktop/assets/fonts/IBMPlexMono-Regular.ttf").as_slice())])
            .expect("no se pudo cargar la fuente Inter");
        let (_, dark) = load_default_server_and_theme();
        apply_theme(cx, if dark { ThemeMode::Dark } else { ThemeMode::Light });

        open_window(
            WindowOptions {
                icon: qs_window_icon(),
                app_id: cfg!(target_os = "linux").then(|| "agentdesk-quicksupport".to_string()),
                window_bounds: Some(init_bounds),
                titlebar: Some(TitlebarOptions {
                    title: Some("AgentDesk QuickSupport".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            cx,
            |window, cx| {
                let app = cx.new(|cx| QuickSupportApp::new(window, cx));
                #[cfg(windows)]
                if let Some(hwnd) = apply_win32_window_branding(window, "AgentDesk QuickSupport") {
                    let _ = app.update(cx, |this, _| {
                        this.main_hwnd = Some(hwnd);
                    });
                    spawn_quicksupport_tray(hwnd);
                }
                window.on_window_should_close(cx, |window, _| {
                    save_qs_window_bounds(window);
                    true
                });
                app
            },
        )
        .expect("no se pudo abrir AgentDesk QuickSupport");
    });
}

/// Linux: icono de la ventana (si no, el gestor muestra el icono genérico de X).
fn qs_window_icon() -> Option<Arc<image::RgbaImage>> {
    #[cfg(target_os = "linux")]
    {
        image::load_from_memory(include_bytes!("../../../logos/agentdesk-icono.png"))
            .ok()
            .map(|img| Arc::new(img.resize(128, 128, image::imageops::FilterType::Lanczos3).to_rgba8()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}
