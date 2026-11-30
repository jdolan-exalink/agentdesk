//! Asistente de instalación clásico de Windows (Bienvenida → Opciones → Instalando →
//! Finalizar). Se abre al ejecutar el exe con "setup"/"instal" en el nombre
//! (`AgentDesk-Setup.exe`) o con `--setup-wizard`. Pide permiso de administrador al abrirse.

use super::install::{self, PROGRESS};
use crate::theme::{Palette, LIGHT};
use crate::{action_button, subtle_button};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::borrow::Cow;
use std::time::Duration;

/// ¿Este proceso tiene que abrir el asistente? (antes del mutex de instancia única)
pub fn wanted() -> bool {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--setup-wizard") {
        return true;
    }
    if args.len() > 1 || super::running_installed() {
        return false;
    }
    let name = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()))
        .unwrap_or_default();
    name.contains("setup") || name.contains("instal")
}

/// Sin permisos: relanzarse con "Ejecutar como administrador" (aparece el UAC) y salir.
pub fn run() {
    // AGENTDESK_SETUP_PREVIEW=1: ver el asistente sin elevar ni instalar nada.
    let preview = std::env::var("AGENTDESK_SETUP_PREVIEW").is_ok_and(|v| v == "1");
    if !preview && !install::is_elevated() {
        if let Err(e) = install::relaunch_elevated_detached(&["--setup-wizard".to_string()]) {
            install::message_box_pub(&format!("Para instalar AgentDesk hace falta permiso de administrador.\n\n{e}"), true);
        }
        return;
    }
    application().with_assets(crate::os_icons::AppAssets).run(|cx| {
        gpui_kit::init(cx);
        let _ = cx.text_system().add_fonts(vec![Cow::Borrowed(
            include_bytes!("../../../desktop/assets/fonts/Inter.ttf").as_slice(),
        ), std::borrow::Cow::Borrowed(crate::ui::MONO_FONT_BYTES)]);
        crate::apply_theme(cx, gpui_kit::component::ThemeMode::Light);
        let size = size(px(620.), px(450.));
        let bounds = Bounds::centered(None, size, cx);
        let _ = open_window(
            WindowOptions {
                icon: crate::ui::window_icon(),
                app_id: crate::ui::window_app_id(),
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions { title: Some("Instalar AgentDesk".into()), ..Default::default() }),
                is_resizable: false,
                is_minimizable: true,
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|_| Wizard::new()),
        );
    });
}

#[derive(Clone, PartialEq)]
enum Page {
    Welcome,
    Options,
    Installing,
    Done(Result<String, String>),
}

struct Wizard {
    page: Page,
    service: bool,
    desktop: bool,
    autostart: bool,
    open_after: bool,
    upgrade: bool,
    logo: std::sync::Arc<RenderImage>,
}

impl Wizard {
    fn new() -> Self {
        Self {
            page: Page::Welcome,
            service: true,
            desktop: true,
            autostart: true,
            open_after: true,
            upgrade: super::service_installed() || super::installed_exe().exists(),
            logo: crate::load_brand_logo_image(include_bytes!("../../../../logos/agentdesk-icono.png")),
        }
    }

    fn start_install(&mut self, cx: &mut Context<Self>) {
        self.page = Page::Installing;
        PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let mut args = vec!["AgentDesk.exe".to_string(), "--install".into(), "--close-clients".into()];
        if !self.service {
            args.push("--no-service".into());
        }
        if !self.desktop {
            args.push("--no-desktop-shortcut".into());
        }
        if !self.autostart {
            args.push("--no-autostart".into());
        }
        cx.notify();
        // Refrescar la lista de pasos mientras instala.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(250)).await;
            let go_on = this
                .update(cx, |this, cx| {
                    cx.notify();
                    this.page == Page::Installing
                })
                .unwrap_or(false);
            if !go_on {
                break;
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let preview = std::env::var("AGENTDESK_SETUP_PREVIEW").is_ok_and(|v| v == "1");
            let res = cx
                .background_executor()
                .spawn(async move {
                    if preview {
                        for s in ["Copiando archivos (vista previa)", "Instalando el servicio (vista previa)"] {
                            PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).push(s.into());
                            std::thread::sleep(Duration::from_millis(900));
                        }
                        return Ok(String::new());
                    }
                    install::do_install(&args)
                })
                .await;
            this.update(cx, |this, cx| {
                this.page = Page::Done(res);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let preview = std::env::var("AGENTDESK_SETUP_PREVIEW").is_ok_and(|v| v == "1");
        if !preview && self.open_after && matches!(self.page, Page::Done(Ok(_))) {
            // Abrir sin elevar: a través del explorador, como el usuario de la sesión.
            let _ = std::process::Command::new("explorer.exe").arg(super::installed_exe()).spawn();
        }
        cx.quit();
    }
}

fn check_row(id: &'static str, on: bool, title: &'static str, desc: &'static str, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_start()
        .gap_3()
        .py_2()
        .cursor_pointer()
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(20.))
                .mt(px(1.))
                .rounded(px(5.))
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.line2 }))
                .bg(rgb(if on { p.accent } else { p.canvas }))
                .text_color(rgb(0xFFFFFF))
                .when(on, |d| d.child(Icon::new(IconName::Check).size(px(14.)))),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .child(div().text_sm().font_semibold().child(title))
                .child(div().text_xs().text_color(rgb(p.muted)).child(desc)),
        )
}

impl Render for Wizard {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = LIGHT;
        let version = env!("CARGO_PKG_VERSION");
        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .px_6()
            .py_4()
            .bg(rgb(p.raised))
            .border_b_1()
            .border_color(rgb(p.border))
            .child(img(self.logo.clone()).size(px(40.)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().text_lg().font_semibold().child(match &self.page {
                        Page::Welcome => format!("Bienvenido al instalador de AgentDesk {version}"),
                        Page::Options => "Opciones de instalación".to_string(),
                        Page::Installing => "Instalando AgentDesk…".to_string(),
                        Page::Done(Ok(_)) => "AgentDesk quedó instalado".to_string(),
                        Page::Done(Err(_)) => "No se pudo instalar".to_string(),
                    }))
                    .child(div().text_xs().text_color(rgb(p.muted)).child(match &self.page {
                        Page::Welcome => "Soporte y acceso remoto",
                        Page::Options => "Elegí qué querés instalar",
                        Page::Installing => "Esperá unos segundos",
                        Page::Done(_) => "",
                    })),
            );

        let body: AnyElement = match &self.page {
            Page::Welcome => div()
                .flex()
                .flex_col()
                .gap_3()
                .text_sm()
                .child(if self.upgrade {
                    "AgentDesk ya está instalado en este equipo. Este asistente lo actualiza a esta versión sin cambiar el ID ni la contraseña fija."
                } else {
                    "Este asistente instala AgentDesk en este equipo."
                })
                .child("Queda en Program Files, con acceso directo en el menú Inicio y la entrada en Aplicaciones instaladas para desinstalarlo cuando quieras.")
                .child("Con el acceso desatendido, el técnico puede ver y aceptar el UAC, la pantalla de bloqueo y las ventanas de administrador.")
                .child(div().text_xs().text_color(rgb(p.muted)).child(format!("Carpeta: {}", super::install_dir().display())))
                .into_any_element(),
            Page::Options => div()
                .flex()
                .flex_col()
                .child(
                    check_row("opt-svc", self.service, "Acceso desatendido (recomendado)", "Servicio de Windows: conexiones sin nadie frente al equipo, UAC y pantalla de bloqueo.", p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.service = !this.service;
                            cx.notify();
                        })),
                )
                .child(
                    check_row("opt-desk", self.desktop, "Acceso directo en el escritorio", "Para todos los usuarios del equipo.", p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.desktop = !this.desktop;
                            cx.notify();
                        })),
                )
                .child(
                    check_row("opt-auto", self.autostart, "Iniciar AgentDesk con Windows", "Arranca minimizado en la bandeja.", p)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.autostart = !this.autostart;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            Page::Installing => {
                let steps = PROGRESS.lock().unwrap_or_else(|e| e.into_inner()).clone();
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_sm()
                    .children(steps.into_iter().map(|s| {
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Check).size(px(14.)).text_color(rgb(p.accent)))
                            .child(s)
                    }))
                    .into_any_element()
            }
            Page::Done(Ok(note)) => div()
                .flex()
                .flex_col()
                .gap_3()
                .text_sm()
                .child("Listo. AgentDesk está instalado y el acceso desatendido quedó activo.")
                .when(!note.is_empty(), |d| d.child(div().text_xs().text_color(rgb(p.muted)).child(note.clone())))
                .child(
                    check_row("opt-open", self.open_after, "Abrir AgentDesk ahora", "", p).on_click(cx.listener(|this, _, _, cx| {
                        this.open_after = !this.open_after;
                        cx.notify();
                    })),
                )
                .into_any_element(),
            Page::Done(Err(e)) => div()
                .flex()
                .flex_col()
                .gap_3()
                .text_sm()
                .child(div().text_color(rgb(0xC0392B)).child(e.clone()))
                .child(
                    div()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(format!("Detalle: {}", super::data_dir().join("logs").join("service.log").display())),
                )
                .into_any_element(),
        };

        let mut buttons = div().flex().items_center().justify_end().gap_2();
        match &self.page {
            Page::Welcome => {
                buttons = buttons
                    .child(subtle_button("Cancelar", "w-cancel", p).id("w-cancel").on_click(cx.listener(|_, _, _, cx| cx.quit())))
                    .child(action_button("Siguiente", "w-next", p).id("w-next").on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Options;
                        cx.notify();
                    })));
            }
            Page::Options => {
                buttons = buttons
                    .child(subtle_button("Atrás", "w-back", p).id("w-back").on_click(cx.listener(|this, _, _, cx| {
                        this.page = Page::Welcome;
                        cx.notify();
                    })))
                    .child(subtle_button("Cancelar", "w-cancel2", p).id("w-cancel2").on_click(cx.listener(|_, _, _, cx| cx.quit())))
                    .child(
                        action_button(if self.upgrade { "Actualizar" } else { "Instalar" }, "w-install", p)
                            .id("w-install")
                            .on_click(cx.listener(|this, _, _, cx| this.start_install(cx))),
                    );
            }
            Page::Installing => {}
            Page::Done(_) => {
                buttons = buttons.child(
                    action_button("Finalizar", "w-finish", p)
                        .id("w-finish")
                        .on_click(cx.listener(|this, _, _, cx| this.finish(cx))),
                );
            }
        }

        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(p.canvas))
            .text_color(rgb(p.text))
            .font_family("Inter")
            .child(header)
            .child(div().flex_1().px_6().py_5().child(body))
            .child(div().px_6().py_4().border_t_1().border_color(rgb(p.border)).child(buttons))
    }
}
