//! macOS: guía de permisos (Grabación de pantalla y Accesibilidad). Se abre sola al iniciar
//! si falta alguno y cuando entra una sesión sin ellos; vuelve a comprobar cada segundo y se
//! cierra cuando los dos están concedidos.

use crate::theme::Palette;
use crate::{action_button, subtle_button, Client};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::{Duration, Instant};

#[derive(Default)]
pub struct MacPermsState {
    pub open: bool,
    pub perms: Option<agentdesk_capture::PlatformPermissions>,
    pub checked: Option<Instant>,
    /// La persona ya tocó "Activar" en Grabación de pantalla: si sigue pendiente, hay que
    /// reabrir la app (macOS solo aplica ese permiso a un proceso nuevo).
    pub screen_asked: bool,
    pub ax_asked: bool,
    pub note: String,
}

impl MacPermsState {
    pub fn initial() -> Self {
        let mut st = Self::default();
        if cfg!(target_os = "macos") {
            let perms = agentdesk_capture::check_platform_permissions();
            st.open = !perms.all_granted();
            st.perms = Some(perms);
            st.checked = Some(Instant::now());
        }
        st
    }

    fn refresh(&mut self) -> bool {
        let perms = agentdesk_capture::check_platform_permissions();
        self.checked = Some(Instant::now());
        let changed = self.perms != Some(perms);
        self.perms = Some(perms);
        changed
    }
}

impl Client {
    /// Llamado desde `poll_background`: re-chequea cada segundo con la guía abierta y cada 5 s
    /// mientras falte algo (para el aviso de Inicio).
    pub fn tick_mac_perms(&mut self) -> bool {
        if !cfg!(target_os = "macos") {
            return false;
        }
        let missing = self.mac_perms.perms.is_some_and(|p| !p.all_granted());
        if !self.mac_perms.open && !missing {
            return false;
        }
        let every = Duration::from_secs(if self.mac_perms.open { 1 } else { 5 });
        if self.mac_perms.checked.is_some_and(|t| t.elapsed() < every) {
            return false;
        }
        let changed = self.mac_perms.refresh();
        if self.mac_perms.perms.is_some_and(|p| p.all_granted()) {
            let was_open = self.mac_perms.open;
            self.mac_perms.open = false;
            if !was_open {
                return changed;
            }
            self.local_access_status = "Permisos de macOS listos: ya podés recibir soporte remoto".into();
            return true;
        }
        changed
    }

    /// Una sesión entró sin permisos: abrir la guía y traer la ventana al frente.
    pub fn show_mac_perms(&mut self) {
        if !cfg!(target_os = "macos") {
            return;
        }
        self.mac_perms.refresh();
        if self.mac_perms.perms.is_some_and(|p| p.all_granted()) {
            return;
        }
        self.mac_perms.open = true;
        #[cfg(unix)]
        crate::unix_instance::FOCUS_REQUESTED.store(true, std::sync::atomic::Ordering::Release);
    }

    pub fn mac_perms_missing(&self) -> bool {
        cfg!(target_os = "macos") && self.mac_perms.perms.is_some_and(|p| !p.all_granted())
    }

    pub fn render_mac_perms_modal(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if !cfg!(target_os = "macos") || !self.mac_perms.open {
            return None;
        }
        let perms = self.mac_perms.perms?;
        let screen_ok = perms.screen_recording;
        let ax_ok = perms.accessibility;
        // También con Accesibilidad: si el interruptor quedó de una versión con otra firma,
        // figura encendido pero macOS no lo reconoce hasta Restablecer.
        let show_restart = (!screen_ok && (self.mac_perms.screen_asked || ax_ok))
            || (!ax_ok && self.mac_perms.ax_asked);

        let step = |n: &'static str,
                    title: &'static str,
                    desc: &'static str,
                    ok: bool,
                    btn_id: &'static str,
                    cx: &mut Context<Self>,
                    on_click: fn(&mut Client)| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .p_3()
                .rounded_lg()
                .border_1()
                .border_color(rgb(if ok { p.success } else { p.border }))
                .bg(rgb(p.canvas))
                .child(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .size(px(28.))
                        .rounded_full()
                        .bg(rgb(if ok { p.success } else { p.raised }))
                        .text_color(rgb(if ok { 0xFFFFFF } else { p.text }))
                        .text_sm()
                        .font_semibold()
                        .when(ok, |d| d.child(Icon::new(IconName::Check).size(px(16.))))
                        .when(!ok, |d| d.child(n)),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().text_sm().font_semibold().child(title))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(desc)),
                )
                .child(if ok {
                    div()
                        .flex_none()
                        .text_xs()
                        .font_medium()
                        .text_color(rgb(p.success))
                        .child("Activado")
                        .into_any_element()
                } else {
                    action_button("Activar", btn_id, p)
                        .id(btn_id)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            on_click(this);
                            cx.notify();
                        }))
                        .into_any_element()
                })
        };

        let screen_step = step(
            "1",
            "Grabación de pantalla",
            "Para que el técnico vea esta pantalla.",
            screen_ok,
            "macp-screen",
            cx,
            |this| {
                this.mac_perms.screen_asked = true;
                agentdesk_capture::request_screen_recording_permission();
                agentdesk_capture::open_privacy_settings("screen");
                this.mac_perms.note = "Activá AgentDesk en la lista de Grabación de pantalla.".into();
            },
        );
        let ax_step = step(
            "2",
            "Accesibilidad",
            "Para que el técnico use el mouse y el teclado.",
            ax_ok,
            "macp-ax",
            cx,
            |this| {
                this.mac_perms.ax_asked = true;
                agentdesk_capture::request_accessibility_permission();
                agentdesk_capture::open_privacy_settings("accessibility");
                this.mac_perms.note = "Activá AgentDesk en la lista de Accesibilidad.".into();
            },
        );

        let note = self.mac_perms.note.clone();
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000088))
                .child(
                    div()
                        .id("macp-card")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w(px(500.))
                        .max_w_full()
                        .p_5()
                        .rounded_lg()
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.panel))
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Icon::new(IconName::ShieldCheck).size(px(20.)).text_color(rgb(p.accent)))
                                .child(div().text_base().font_semibold().child("Permisos de macOS para recibir soporte")),
                        )
                        .child(
                            div().text_xs().text_color(rgb(p.muted)).child(
                                "macOS pide dos permisos para que un técnico pueda ver esta pantalla y usar el \
                                 mouse y el teclado. Se hace una sola vez: tocá Activar y encendé AgentDesk en \
                                 Ajustes del Sistema › Privacidad y seguridad. Si no figura en la lista, tocá + \
                                 y elegí AgentDesk en Aplicaciones.",
                            ),
                        )
                        .child(screen_step)
                        .child(ax_step)
                        .when(!note.is_empty(), |d| {
                            d.child(div().text_xs().text_color(rgb(p.accent)).child(note))
                        })
                        .when(show_restart, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .p_3()
                                    .rounded_lg()
                                    .border_1()
                                    .border_color(rgb(p.warning))
                                    .child(div().text_xs().text_color(rgb(p.text)).child(
                                        "¿Ya lo activaste y sigue pendiente? Si AgentDesk ya figuraba encendido \
                                         (pasa después de actualizar desde una versión vieja), tocá Restablecer y \
                                         volvé a activarlo. Grabación de pantalla además se aplica recién al \
                                         reabrir AgentDesk.",
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(
                                                action_button("Reabrir AgentDesk", "macp-relaunch", p)
                                                    .id("macp-relaunch")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        if agentdesk_capture::relaunch_current_app() {
                                                            cx.quit();
                                                        } else {
                                                            this.mac_perms.note =
                                                                "No se pudo reabrir: cerrá AgentDesk desde la barra de menú y abrilo de nuevo.".into();
                                                            cx.notify();
                                                        }
                                                    })),
                                            )
                                            .child(
                                                subtle_button("Restablecer", "macp-reset", p)
                                                    .id("macp-reset")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        agentdesk_capture::reset_platform_permissions();
                                                        agentdesk_capture::request_screen_recording_permission();
                                                        agentdesk_capture::open_privacy_settings("screen");
                                                        this.mac_perms.screen_asked = true;
                                                        this.mac_perms.refresh();
                                                        this.mac_perms.note =
                                                            "Listo: activá AgentDesk otra vez en Grabación de pantalla y en Accesibilidad, y después tocá Reabrir.".into();
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    subtle_button("Más tarde", "macp-later", p)
                                        .id("macp-later")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.mac_perms.open = false;
                                            cx.notify();
                                        })),
                                ),
                        ),
                ),
        )
    }
}
