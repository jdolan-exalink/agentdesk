//! Inicio de sesión con la cuenta de la empresa (0.3.0): botones OIDC (Entra ID, Google
//! Workspace, Keycloak…) en el diálogo de login. LDAP/AD no necesita nada acá: se entra
//! con usuario y contraseña de la empresa en el mismo formulario.
//!
//! Flujo OIDC: la app genera un secreto de un solo uso, abre el navegador en
//! `start_url?poll=<secreto>`, y consulta `POST /api/v1/auth/oidc/poll` hasta que el
//! servidor tenga la sesión (o pasen 5 minutos).

use crate::theme::Palette;
use crate::ui::*;
use crate::{AuthResponse, Client};
use gpui_kit::assets::IconName;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use rand::Rng;
use serde::Deserialize;
use std::time::Duration;

#[derive(Clone, Debug, Deserialize)]
pub struct SsoProvider {
    pub id: String,
    pub label: String,
    pub start_url: String,
}

#[derive(Default)]
pub struct SsoState {
    pub providers: Vec<SsoProvider>,
    /// Hay un directorio LDAP/AD activo: el campo acepta "usuario de la empresa".
    pub ldap: bool,
    /// Proveedor que se está esperando en el navegador.
    pub waiting: Option<String>,
    loaded_for: String,
}

#[derive(Deserialize)]
struct ProvidersResp {
    #[serde(default)]
    ldap: bool,
    #[serde(default)]
    oidc: Vec<SsoProvider>,
}

fn poll_secret() -> String {
    const CS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz23456789";
    let mut rng = rand::thread_rng();
    (0..48).map(|_| CS[rng.gen_range(0..CS.len())] as char).collect()
}

impl SsoState {
    /// Para las capturas de ejemplo: no volver a pedir los proveedores.
    pub fn mark_loaded(&mut self, base: &str) {
        self.loaded_for = base.to_string();
    }
}

impl Client {
    /// Trae los botones de inicio de sesión del servidor (una vez por servidor).
    pub fn load_sso_providers(&mut self, cx: &mut Context<Self>) {
        let base = self.base_url(cx);
        if self.sso.loaded_for == base {
            return;
        }
        self.sso.loaded_for = base.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(8))
                        .build()
                        .ok()?
                        .get(format!("{base}/api/v1/auth/providers"))
                        .send()
                        .ok()
                        .filter(|r| r.status().is_success())?
                        .json::<ProvidersResp>()
                        .ok()
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Some(r) => {
                        this.sso.providers = r.oidc;
                        this.sso.ldap = r.ldap;
                    }
                    None => {
                        // Servidor viejo o sin conexión: reintentar la próxima vez.
                        this.sso.providers.clear();
                        this.sso.ldap = false;
                        this.sso.loaded_for.clear();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn start_sso_login(&mut self, prov: SsoProvider, cx: &mut Context<Self>) {
        if self.sso.waiting.is_some() {
            return;
        }
        let base = self.base_url(cx);
        let poll = poll_secret();
        cx.open_url(&format!("{base}{}?poll={poll}", prov.start_url));
        self.sso.waiting = Some(prov.label.clone());
        self.login_error = "Terminá de iniciar sesión en el navegador…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let started = std::time::Instant::now();
            let outcome: Result<(AuthResponse, bool), String> = loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                // La persona cerró el diálogo o eligió otra cosa.
                let still = this.update(cx, |this, _| this.login_open && this.sso.waiting.is_some()).unwrap_or(false);
                if !still {
                    return;
                }
                if started.elapsed() > Duration::from_secs(300) {
                    break Err("Se venció el tiempo para iniciar sesión. Probá de nuevo.".into());
                }
                let (b, p) = (base.clone(), poll.clone());
                let r = cx
                    .background_executor()
                    .spawn(async move {
                        let r = reqwest::blocking::Client::builder()
                            .timeout(Duration::from_secs(10))
                            .build()
                            .map_err(|e| e.to_string())?
                            .post(format!("{b}/api/v1/auth/oidc/poll"))
                            .json(&serde_json::json!({ "poll": p }))
                            .send()
                            .map_err(|e| e.to_string())?;
                        if r.status().as_u16() == 202 {
                            return Ok(None);
                        }
                        let ok = r.status().is_success();
                        let v = r.json::<serde_json::Value>().map_err(|e| e.to_string())?;
                        if !ok {
                            return Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("no se pudo iniciar sesión").to_string());
                        }
                        let enroll = v.get("mfa_enrollment_required").and_then(|b| b.as_bool()).unwrap_or(false);
                        serde_json::from_value::<AuthResponse>(v).map(|a| Some((a, enroll))).map_err(|e| e.to_string())
                    })
                    .await;
                match r {
                    Ok(None) => continue,
                    // Un corte de red no cancela: se vuelve a preguntar.
                    Err(e) if e.contains("error sending request") => continue,
                    Ok(Some(done)) => break Ok(done),
                    Err(e) => break Err(e),
                }
            };
            this.update(cx, |this, cx| {
                this.sso.waiting = None;
                match outcome {
                    Ok((auth, enroll)) => this.finish_login(auth, enroll, cx),
                    Err(e) => this.login_error = e,
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Botones "Entrar con …" debajo del formulario (vacío si el servidor no tiene SSO).
    pub fn render_sso_buttons(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if self.sso.providers.is_empty() {
            return None;
        }
        let waiting = self.sso.waiting.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(rgb(p.faint))
                        .child(div().flex_1().h(px(1.)).bg(rgb(p.border)))
                        .child("o")
                        .child(div().flex_1().h(px(1.)).bg(rgb(p.border))),
                )
                .children(self.sso.providers.clone().into_iter().map(|prov| {
                    let busy = waiting.as_deref() == Some(prov.label.as_str());
                    let label = if busy { "Esperando al navegador…".to_string() } else { prov.label.clone() };
                    ghost_btn(SharedString::from(format!("sso-{}", prov.id)), Some(IconName::LogIn), label, p)
                        .w_full()
                        .justify_center()
                        .on_click(cx.listener(move |this, _, _, cx| this.start_sso_login(prov.clone(), cx)))
                }))
                .when(waiting.is_some(), |d| {
                    d.child(
                        div()
                            .id("sso-cancel")
                            .text_xs()
                            .text_color(rgb(p.muted))
                            .cursor_pointer()
                            .child("Cancelar y volver al formulario")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.sso.waiting = None;
                                this.login_error.clear();
                                cx.notify();
                            })),
                    )
                }),
        )
    }
}
