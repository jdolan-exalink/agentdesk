//! Ventana "¿Aceptás la conexión?" que ve la persona frente al equipo cuando el técnico
//! pidió confirmación. Es una ventana propia, siempre arriba y al centro, para que aparezca
//! aunque la ventana principal esté oculta en la bandeja. Contesta con
//! [`crate::winsvc::answer_consent`] (host de este proceso o servicio instalado).

use crate::host::{ConsentRequest, CONSENT_TIMEOUT};
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const WIN_W: f32 = 380.;
const WIN_H: f32 = 250.;

pub struct ConsentWindow {
    req: ConsentRequest,
    dark: bool,
    opened: Instant,
    /// Lo pone la UI principal cuando el pedido se contestó o venció en el host.
    closed: Arc<AtomicBool>,
    answered: bool,
}

impl ConsentWindow {
    /// Abre la ventana; cerrarla desde afuera = `closed.store(true)`.
    pub fn open(req: ConsentRequest, dark: bool, closed: Arc<AtomicBool>, cx: &mut App) {
        let bounds = Bounds::centered(None, size(px(WIN_W), px(WIN_H)), cx);
        let _ = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                kind: WindowKind::PopUp,
                titlebar: None,
                is_resizable: false,
                is_minimizable: false,
                focus: true,
                show: true,
                ..Default::default()
            },
            |window, cx| {
                bring_to_front(window);
                window.activate_window();
                cx.new(|cx| {
                    let weak = cx.entity().downgrade();
                    window
                        .spawn(cx, async move |cx| loop {
                            cx.background_executor().timer(Duration::from_millis(250)).await;
                            let keep = cx
                                .update(|window, cx| {
                                    let Some(ent) = weak.upgrade() else { return false };
                                    let done = ent.update(cx, |this: &mut ConsentWindow, cx: &mut Context<ConsentWindow>| {
                                        cx.notify();
                                        this.answered
                                            || this.closed.load(Ordering::Acquire)
                                            || this.opened.elapsed() >= CONSENT_TIMEOUT
                                    });
                                    if done {
                                        window.remove_window();
                                    }
                                    !done
                                })
                                .unwrap_or(false);
                            if !keep {
                                break;
                            }
                        })
                        .detach();
                    Self { req, dark, opened: Instant::now(), closed, answered: false }
                })
            },
        );
    }

    fn answer(&mut self, accept: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.answered {
            return;
        }
        self.answered = true;
        crate::winsvc::answer_consent(self.req.session_id, accept);
        window.remove_window();
        cx.notify();
    }
}

#[cfg(windows)]
fn bring_to_front(window: &mut Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetForegroundWindow, SetWindowPos, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    };
    let Ok(handle) = HasWindowHandle::window_handle(window) else { return };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return };
    let hwnd = HWND(h.hwnd.get() as *mut _);
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(not(windows))]
fn bring_to_front(_window: &mut Window) {
    #[cfg(unix)]
    crate::unix_instance::FOCUS_REQUESTED.store(true, Ordering::Release);
}

impl Render for ConsentWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (bg, fg, muted, border) = if self.dark {
            (0x1B1F27, 0xF1F3F7, 0x9AA3B2, 0x2F3542)
        } else {
            (0xFFFFFF, 0x161A22, 0x5E6676, 0xD9DEE7)
        };
        let (accent, danger, success) = (0x2F80ED, 0xE5484D, 0x2DA44E);
        let left = CONSENT_TIMEOUT.saturating_sub(self.opened.elapsed()).as_secs();
        let what = if self.req.recording {
            "quiere grabar esta sesión (video de tu pantalla)"
        } else if self.req.allow_control {
            "quiere ver y controlar este equipo"
        } else {
            "quiere ver este equipo"
        };
        let btn = |id: &'static str, label: &'static str, icon: IconName, color: u32| {
            div()
                .id(id)
                .flex()
                .items_center()
                .justify_center()
                .gap_2()
                .h(px(40.))
                .w(px(150.))
                .rounded(px(8.))
                .cursor_pointer()
                .bg(rgb(color))
                .text_color(rgb(0xFFFFFF))
                .font_weight(FontWeight::SEMIBOLD)
                .hover(|s| s.opacity(0.88))
                .child(Icon::new(icon).size(px(18.)))
                .child(label)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap_2()
            .p_5()
            .bg(rgb(bg))
            .border_1()
            .border_color(rgb(border))
            .text_color(rgb(fg))
            .child(
                Icon::new(if self.req.recording { IconName::Video } else { IconName::ShieldCheck })
                    .size(px(34.))
                    .text_color(rgb(if self.req.recording { danger } else { accent })),
            )
            .child(div().text_lg().font_weight(FontWeight::BOLD).child(self.req.caller_name.clone()))
            .child(div().text_sm().text_color(rgb(muted)).child(what))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(muted))
                    .child(format!("Si no contestás, se rechaza en {left} s")),
            )
            .child(
                div()
                    .flex()
                    .gap_4()
                    .pt_3()
                    .child(
                        btn("consent-no", "Rechazar", IconName::X, danger)
                            .on_click(cx.listener(|this, _, window, cx| this.answer(false, window, cx))),
                    )
                    .child(
                        btn("consent-yes", "Aceptar", IconName::Check, success)
                            .on_click(cx.listener(|this, _, window, cx| this.answer(true, window, cx))),
                    ),
            )
    }
}
