//! Tickets 0.3.0 en el cliente: SLA y prioridad en la cola, ficha con
//! conversación (pública o interna), tiempo trabajado, sesiones y artículos
//! sugeridos de la base de conocimiento, e informe de soporte en PDF.
//!
//! Con servidores viejos (sin estos campos) la cola se ve como antes.

use crate::theme::Palette;
use crate::ui::*;
use crate::{action_button, subtle_button, Client};
use chrono::{DateTime, Local, NaiveDate, Utc};
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::Input;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use uuid::Uuid;

/// Lo que la 0.3.0 agrega a cada ticket de la cola.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct TicketMeta {
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub sla_state: Option<String>,
    #[serde(default)]
    pub sla_minutes_left: Option<i64>,
    #[serde(default)]
    pub escalation_level: i32,
    #[serde(default)]
    pub assigned_name: Option<String>,
    #[serde(default)]
    pub billable_minutes: i64,
    #[serde(default)]
    pub total_minutes: i64,
    #[serde(default)]
    pub first_response_due_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub resolve_due_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CommentView {
    pub author_name: String,
    pub is_internal: bool,
    pub body: String,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TimeView {
    pub user_name: String,
    pub minutes: i32,
    pub billable: bool,
    #[serde(default)]
    pub note: String,
    pub work_date: NaiveDate,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionView {
    pub hostname: String,
    #[serde(default)]
    pub duration_seconds: Option<i64>,
    #[serde(default)]
    pub logged: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KbView {
    pub title: String,
    #[serde(default)]
    pub excerpt: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct TicketDetailView {
    #[serde(default)]
    pub comments: Vec<CommentView>,
    #[serde(default)]
    pub time_entries: Vec<TimeView>,
    #[serde(default)]
    pub sessions: Vec<SessionView>,
    #[serde(default)]
    pub kb_suggestions: Vec<KbView>,
}

#[derive(Default)]
struct TicketUi {
    meta: HashMap<Uuid, TicketMeta>,
    detail: Option<(Uuid, TicketDetailView)>,
    loading: Option<Uuid>,
    /// El servidor no tiene la ficha nueva (anterior a 0.3.0).
    unsupported: bool,
    status: String,
}

thread_local! {
    static UI: RefCell<TicketUi> = RefCell::new(TicketUi::default());
}

pub fn store_meta(values: &[Value]) {
    UI.with(|ui| {
        let mut ui = ui.borrow_mut();
        ui.meta.clear();
        for v in values {
            if let (Some(id), Ok(m)) = (
                v.get("id").and_then(|i| i.as_str()).and_then(|s| Uuid::parse_str(s).ok()),
                serde_json::from_value::<TicketMeta>(v.clone()),
            ) {
                ui.meta.insert(id, m);
            }
        }
    });
}

pub fn meta(id: Uuid) -> Option<TicketMeta> {
    UI.with(|ui| ui.borrow().meta.get(&id).cloned())
}

pub fn priority_label(p: &str) -> &'static str {
    match p {
        "urgent" => "Urgente",
        "high" => "Alta",
        "low" => "Baja",
        _ => "Normal",
    }
}

fn left_label(m: i64) -> String {
    let a = m.abs();
    let t = if a >= 1440 {
        format!("{} d", (a + 720) / 1440)
    } else if a >= 60 {
        format!("{} h", (a + 30) / 60)
    } else {
        format!("{a} min")
    };
    if m < 0 {
        format!("hace {t}")
    } else {
        format!("en {t}")
    }
}

pub fn hours(m: i64) -> String {
    format!("{}:{:02} h", m / 60, m % 60)
}

/// Pastilla del SLA (vacía si el servidor no lo informa).
pub fn sla_pill(m: &TicketMeta, p: Palette) -> Option<Div> {
    let state = m.sla_state.as_deref()?;
    let (label, fg, bg) = match state {
        "ok" => ("En plazo", p.success, p.badge_ok_bg),
        "warning" => ("Por vencer", p.warning, p.warn_soft),
        "breached" => ("Vencido", p.danger, p.bad_soft),
        "met" => ("Cumplido", p.success, p.badge_ok_bg),
        "missed" => ("Fuera de plazo", p.danger, p.bad_soft),
        _ => return None,
    };
    let text = match (state, m.sla_minutes_left) {
        ("ok" | "warning" | "breached", Some(l)) => format!("{label} · {}", left_label(l)),
        _ => label.to_string(),
    };
    Some(status_pill(text, fg, bg))
}

pub fn priority_pill(m: &TicketMeta, p: Palette) -> Option<Div> {
    let pr = m.priority.as_deref()?;
    let (fg, bg) = match pr {
        "urgent" => (p.danger, p.bad_soft),
        "high" => (p.warning, p.warn_soft),
        _ => (p.muted, p.badge_off_bg),
    };
    Some(status_pill(priority_label(pr), fg, bg))
}

fn downloads_dir() -> std::path::PathBuf {
    std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir())
        .join("Downloads")
        .join("AgentDesk")
}

impl Client {
    pub fn load_ticket_detail(&mut self, tid: Uuid, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        if UI.with(|ui| ui.borrow().loading == Some(tid)) {
            return;
        }
        UI.with(|ui| ui.borrow_mut().loading = Some(tid));
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::new()
                        .get(format!("{base}/api/v1/tickets/{tid}/detail"))
                        .bearer_auth(tok)
                        .send()
                        .map_err(|e| e.to_string())?;
                    if r.status() == reqwest::StatusCode::NOT_FOUND || r.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
                        return Ok(None);
                    }
                    r.json::<TicketDetailView>().map(Some).map_err(|e| e.to_string())
                })
                .await;
            UI.with(|ui| {
                let mut ui = ui.borrow_mut();
                ui.loading = None;
                match res {
                    Ok(Some(d)) => {
                        ui.unsupported = false;
                        ui.detail = Some((tid, d));
                    }
                    Ok(None) => ui.unsupported = true,
                    Err(e) => ui.status = format!("No se pudo cargar la ficha: {e}"),
                }
            });
            this.update(cx, |_, cx| cx.notify()).ok();
        })
        .detach();
    }

    /// Llamada a la API de tickets; al terminar recarga la cola y la ficha.
    pub fn ticket_call(&mut self, tid: Uuid, method: &'static str, path: String, body: Value, ok_msg: &'static str, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        UI.with(|ui| ui.borrow_mut().status = "Guardando…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = reqwest::blocking::Client::new();
                    let url = format!("{base}{path}");
                    let req = match method {
                        "PATCH" => c.patch(url),
                        "DELETE" => c.delete(url),
                        _ => c.post(url),
                    };
                    let r = req.bearer_auth(tok).json(&body).send().map_err(|e| e.to_string())?;
                    if r.status().is_success() {
                        Ok(())
                    } else {
                        let v: Value = r.json().unwrap_or_default();
                        Err(v.get("error").and_then(|e| e.as_str()).unwrap_or("error del servidor").to_string())
                    }
                })
                .await;
            UI.with(|ui| {
                ui.borrow_mut().status = match &res {
                    Ok(()) => ok_msg.to_string(),
                    Err(e) => format!("Error: {e}"),
                }
            });
            this.update(cx, |this, cx| {
                this.load_tickets(cx);
                this.load_ticket_detail(tid, cx);
            })
            .ok();
        })
        .detach();
    }

    fn post_ticket_comment(&mut self, tid: Uuid, internal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let body = self.ticket_comment_in.read(cx).value().trim().to_string();
        if body.is_empty() {
            return;
        }
        self.ticket_comment_in.update(cx, |s, cx| s.set_value("", window, cx));
        self.ticket_call(
            tid,
            "POST",
            format!("/api/v1/tickets/{tid}/comments"),
            json!({ "body": body, "is_internal": internal }),
            if internal { "Nota interna guardada." } else { "Respuesta enviada." },
            cx,
        );
    }

    /// Baja el informe de soporte de los últimos 30 días y lo abre.
    pub fn download_support_pdf(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        self.report_status = "Generando informe de soporte…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::new()
                        .get(format!("{base}/api/v1/reports/tickets.pdf"))
                        .bearer_auth(tok)
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(if r.status() == reqwest::StatusCode::NOT_FOUND {
                            "el servidor todavía no tiene informes PDF (necesita 0.3.0)".to_string()
                        } else {
                            format!("HTTP {}", r.status())
                        });
                    }
                    let bytes = r.bytes().map_err(|e| e.to_string())?;
                    let dir = downloads_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("agentdesk-soporte-{}.pdf", Local::now().format("%Y-%m-%d")));
                    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
                    Ok::<_, String>(path.display().to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(p) => {
                        this.report_status = format!("Informe guardado en {p}");
                        cx.open_url(&p);
                    }
                    Err(e) => this.report_status = format!("Error del informe: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Bloque de la ficha: SLA, prioridad, escalar, conversación, tiempo,
    /// sesiones y artículos sugeridos.
    pub fn render_ticket_extras(&mut self, tid: Uuid, open: bool, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let m = meta(tid);
        let (detail, loading, unsupported, status) = UI.with(|ui| {
            let ui = ui.borrow();
            (
                ui.detail.as_ref().filter(|(id, _)| *id == tid).map(|(_, d)| d.clone()),
                ui.loading == Some(tid),
                ui.unsupported,
                ui.status.clone(),
            )
        });
        if detail.is_none() && !loading && !unsupported {
            self.load_ticket_detail(tid, cx);
        }
        let mut out = div().flex().flex_col().gap_3();
        let Some(m) = m.filter(|m| m.sla_state.is_some()) else {
            return out;
        };

        // SLA y prioridad.
        let fmt = |t: Option<DateTime<Utc>>| t.map(|t| t.with_timezone(&Local).format("%d/%m %H:%M").to_string()).unwrap_or_else(|| "—".into());
        let mut head = div().flex().flex_wrap().items_center().gap_2();
        if let Some(s) = sla_pill(&m, p) {
            head = head.child(s);
        }
        if m.escalation_level > 0 {
            head = head.child(status_pill(format!("Escalado nivel {}", m.escalation_level), p.warning, p.warn_soft));
        }
        head = head.child(
            div()
                .text_xs()
                .text_color(rgb(p.muted))
                .child(format!(
                    "{}Primera respuesta vence {} · resolución vence {} · {} facturable",
                    m.assigned_name.as_deref().map(|n| format!("Asignado a {n} · ")).unwrap_or_default(),
                    fmt(m.first_response_due_at),
                    fmt(m.resolve_due_at),
                    hours(m.billable_minutes)
                )),
        );
        out = out.child(head);

        if open {
            let cur = m.priority.clone().unwrap_or_else(|| "normal".into());
            let mut prio = div().flex().flex_wrap().items_center().gap_2().child(div().text_xs().text_color(rgb(p.muted)).child("Prioridad"));
            for pr in ["low", "normal", "high", "urgent"] {
                let selected = cur == pr;
                prio = prio.child(
                    subtle_button(priority_label(pr), format!("tk-pr-{pr}"), p)
                        .id(SharedString::from(format!("tk-pr-{pr}-{tid}")))
                        .when(selected, |b| b.bg(rgb(p.active)))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if !selected {
                                this.ticket_call(tid, "PATCH", format!("/api/v1/tickets/{tid}"), json!({ "priority": pr }), "Prioridad cambiada.", cx);
                            }
                        })),
                );
            }
            prio = prio.child(div().flex_1()).child(
                subtle_button("Escalar", "tk-esc", p)
                    .id(SharedString::from(format!("tk-esc-{tid}")))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.ticket_call(
                            tid,
                            "POST",
                            format!("/api/v1/tickets/{tid}/escalate"),
                            json!({ "reason": "Escalado desde el cliente de escritorio" }),
                            "Ticket escalado.",
                            cx,
                        );
                    })),
            );
            out = out.child(prio);
        }
        if !status.is_empty() {
            out = out.child(div().text_xs().text_color(rgb(p.accent)).child(status));
        }

        let Some(d) = detail else {
            return out.child(div().text_xs().text_color(rgb(p.muted)).child(if loading { "Cargando ficha…" } else { "" }));
        };

        if !d.kb_suggestions.is_empty() {
            let mut kb = div().flex().flex_col().gap_1().child(div().text_xs().font_semibold().text_color(rgb(p.muted)).child("ARTÍCULOS QUE PUEDEN SERVIR"));
            for a in d.kb_suggestions.iter().take(3) {
                kb = kb.child(
                    div()
                        .flex()
                        .flex_col()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(p.border))
                        .child(div().text_sm().font_semibold().child(a.title.clone()))
                        .child(div().text_xs().text_color(rgb(p.muted)).child(a.excerpt.clone())),
                );
            }
            out = out.child(kb);
        }

        // Conversación.
        let mut conv = div().flex().flex_col().gap_2().child(div().text_xs().font_semibold().text_color(rgb(p.muted)).child("CONVERSACIÓN E HISTORIAL"));
        if d.comments.is_empty() {
            conv = conv.child(div().text_xs().text_color(rgb(p.muted)).child("Sin comentarios todavía."));
        }
        for c in &d.comments {
            conv = conv.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(if c.is_internal { p.warning } else { p.border }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_xs().font_semibold().child(c.author_name.clone()))
                            .child(if c.is_internal {
                                status_pill("Interna", p.warning, p.warn_soft)
                            } else {
                                status_pill("Pública", p.success, p.badge_ok_bg)
                            })
                            .child(div().text_xs().text_color(rgb(p.faint)).child(c.created_at.with_timezone(&Local).format("%d/%m %H:%M").to_string())),
                    )
                    .child(div().text_sm().child(c.body.clone())),
            );
        }
        conv = conv.child(Input::new(&self.ticket_comment_in)).child(
            div()
                .flex()
                .justify_end()
                .gap_2()
                .child(
                    subtle_button("Nota interna", "tk-note", p)
                        .id(SharedString::from(format!("tk-note-{tid}")))
                        .on_click(cx.listener(move |this, _, window, cx| this.post_ticket_comment(tid, true, window, cx))),
                )
                .child(
                    action_button("Responder al cliente", "tk-reply", p)
                        .id(SharedString::from(format!("tk-reply-{tid}")))
                        .on_click(cx.listener(move |this, _, window, cx| this.post_ticket_comment(tid, false, window, cx))),
                ),
        );
        out = out.child(conv);

        // Tiempo y sesiones.
        let mut time = div().flex().flex_col().gap_1().child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().text_xs().font_semibold().text_color(rgb(p.muted)).child(format!(
                    "TIEMPO TRABAJADO · {} facturable de {}",
                    hours(m.billable_minutes),
                    hours(m.total_minutes)
                )))
                .when(d.sessions.iter().any(|s| !s.logged && s.duration_seconds.is_some()), |row| {
                    row.child(
                        subtle_button("Cargar sesiones como tiempo", "tk-fromsess", p)
                            .id(SharedString::from(format!("tk-fromsess-{tid}")))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.ticket_call(
                                    tid,
                                    "POST",
                                    format!("/api/v1/tickets/{tid}/time/from-sessions"),
                                    json!({ "billable": true }),
                                    "Sesiones cargadas como tiempo.",
                                    cx,
                                );
                            })),
                    )
                }),
        );
        if d.time_entries.is_empty() {
            time = time.child(div().text_xs().text_color(rgb(p.muted)).child("Sin tiempo cargado. Al resolver, las sesiones remotas se cargan solas."));
        }
        for e in &d.time_entries {
            time = time.child(
                div()
                    .flex()
                    .gap_2()
                    .text_xs()
                    .child(div().w(px(70.)).text_color(rgb(p.faint)).child(e.work_date.format("%d/%m").to_string()))
                    .child(div().w(px(120.)).child(e.user_name.clone()))
                    .child(div().flex_1().min_w_0().text_color(rgb(p.muted)).child(e.note.clone()))
                    .child(div().w(px(60.)).child(hours(e.minutes as i64)))
                    .child(div().w(px(70.)).text_color(rgb(if e.billable { p.success } else { p.muted })).child(if e.billable { "facturable" } else { "no fact." })),
            );
        }
        for s in d.sessions.iter().filter(|s| !s.logged) {
            if let Some(secs) = s.duration_seconds {
                time = time.child(div().text_xs().text_color(rgb(p.muted)).child(format!("Sesión con {} · {} min sin cargar", s.hostname, (secs + 59) / 60)));
            }
        }
        out.child(time)
    }
}

#[cfg(test)]
mod tests {
    use super::{hours, left_label, meta, store_meta};
    use serde_json::json;
    use uuid::Uuid;

    #[test]
    fn meta_from_new_and_old_servers() {
        let id = Uuid::new_v4();
        let old = Uuid::new_v4();
        store_meta(&[
            json!({ "id": id, "priority": "urgent", "sla_state": "breached", "sla_minutes_left": -90, "escalation_level": 1, "billable_minutes": 26 }),
            json!({ "id": old, "public_code": "SUP-1" }),
        ]);
        let m = meta(id).unwrap();
        assert_eq!(m.priority.as_deref(), Some("urgent"));
        assert_eq!(m.escalation_level, 1);
        // Un servidor viejo no manda SLA: la ficha se ve como antes.
        assert!(meta(old).unwrap().sla_state.is_none());
        assert_eq!(left_label(-90), "hace 2 h");
        assert_eq!(left_label(14), "en 14 min");
        assert_eq!(hours(26), "0:26 h");
    }
}
