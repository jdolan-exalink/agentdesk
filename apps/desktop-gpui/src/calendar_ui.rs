//! Calendario de técnicos (0.3.0, CAL-01/CAL-02): vistas día/semana/mes por técnico,
//! citas, turnos y ausencias, aviso de choques de horario, recordatorios (llegan por SSE)
//! y conexión con Google Calendar, Microsoft 365 y CalDAV.

use crate::ai_config::{drop_btn, drop_item, drop_list};
use crate::theme::Palette;
use crate::ui::*;
use crate::Client;
use chrono::{DateTime, Datelike, Duration as CDuration, Local, NaiveDate, NaiveTime, TimeZone, Timelike, Utc, Weekday};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;
use uuid::Uuid;

const HOUR_H: f32 = 44.;
const KINDS: [(&str, &str); 5] = [
    ("visit", "Visita"),
    ("remote", "Remota"),
    ("maintenance", "Mantenimiento"),
    ("shift", "Turno"),
    ("absence", "Ausencia"),
];
const REMINDERS: [(i32, &str); 5] = [(0, "Sin aviso"), (10, "10 min"), (15, "15 min"), (30, "30 min"), (60, "1 h")];
const STATUSES: [(&str, &str); 4] = [
    ("scheduled", "Agendada"),
    ("in_progress", "En curso"),
    ("done", "Hecha"),
    ("cancelled", "Cancelada"),
];

#[derive(Clone, Debug, Deserialize)]
pub struct CalEvent {
    pub id: Uuid,
    pub technician_id: Uuid,
    #[serde(default)]
    pub technician_name: String,
    #[serde(default)]
    pub device_id: Option<Uuid>,
    pub title: String,
    #[serde(default)]
    pub client_name: String,
    pub starts_at: DateTime<Utc>,
    pub ends_at: DateTime<Utc>,
    #[serde(default)]
    pub notes: String,
    #[serde(default = "visit")]
    pub kind: String,
    #[serde(default = "scheduled")]
    pub status: String,
    #[serde(default)]
    pub location: String,
    #[serde(default)]
    pub all_day: bool,
    #[serde(default)]
    pub reminder_minutes: i32,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub read_only: bool,
}

fn visit() -> String {
    "visit".into()
}
fn scheduled() -> String {
    "scheduled".into()
}

#[derive(Clone, Debug, Deserialize)]
pub struct CalTech {
    pub id: Uuid,
    pub display_name: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct CalConn {
    pub id: Uuid,
    pub provider: String,
    #[serde(default)]
    pub account: String,
    #[serde(default)]
    pub push_enabled: bool,
    #[serde(default)]
    pub pull_enabled: bool,
    #[serde(default)]
    pub last_sync_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub last_error: String,
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum CalView {
    Day,
    #[default]
    Week,
    Month,
}

pub struct CalEditor {
    pub id: Option<Uuid>,
    pub title: Entity<InputState>,
    pub client: Entity<InputState>,
    pub location: Entity<InputState>,
    pub notes: Entity<InputState>,
    pub date: Entity<InputState>,
    pub start: Entity<InputState>,
    pub end: Entity<InputState>,
    pub kind: &'static str,
    pub status: &'static str,
    pub technician_id: Uuid,
    pub reminder: i32,
    pub all_day: bool,
    pub device_id: Option<Uuid>,
    pub error: String,
    /// El servidor avisó de un choque: el botón pasa a "Guardar igual".
    pub conflict: bool,
    pub busy: bool,
    pub tech_open: bool,
}

pub struct CaldavForm {
    pub url: Entity<InputState>,
    pub user: Entity<InputState>,
    pub pass: Entity<InputState>,
    pub error: String,
    pub busy: bool,
}

pub struct CalState {
    pub view: CalView,
    pub anchor: NaiveDate,
    /// Técnico a mostrar; None = todos los que veo.
    pub tech: Option<Uuid>,
    pub tech_open: bool,
    pub events: Vec<CalEvent>,
    pub techs: Vec<CalTech>,
    pub conns: Vec<CalConn>,
    pub conns_open: bool,
    pub editor: Option<CalEditor>,
    pub caldav: Option<CaldavForm>,
    pub msg: String,
    pub feed_url: String,
    pub loading: bool,
    /// Recordatorios recibidos por SSE (cita, texto).
    pub reminders: Vec<(Uuid, String)>,
    initialized: bool,
}

impl Default for CalState {
    fn default() -> Self {
        Self {
            view: CalView::Week,
            anchor: Local::now().date_naive(),
            tech: None,
            tech_open: false,
            events: Vec::new(),
            techs: Vec::new(),
            conns: Vec::new(),
            conns_open: false,
            editor: None,
            caldav: None,
            msg: String::new(),
            feed_url: String::new(),
            loading: false,
            reminders: Vec::new(),
            initialized: false,
        }
    }
}

fn http(secs: u64) -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder().timeout(Duration::from_secs(secs)).build().map_err(|e| e.to_string())
}

fn err_text(r: reqwest::blocking::Response) -> String {
    let body = r.text().unwrap_or_default();
    serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|v| v.get("error")?.as_str().map(str::to_owned))
        .unwrap_or(body)
}

fn week_start(d: NaiveDate) -> NaiveDate {
    d - CDuration::days(d.weekday().num_days_from_monday() as i64)
}

/// Días visibles de la vista actual.
fn visible_days(view: CalView, anchor: NaiveDate) -> Vec<NaiveDate> {
    match view {
        CalView::Day => vec![anchor],
        CalView::Week => (0..7).map(|i| week_start(anchor) + CDuration::days(i)).collect(),
        CalView::Month => {
            let first = anchor.with_day(1).unwrap_or(anchor);
            let start = week_start(first);
            (0..42).map(|i| start + CDuration::days(i)).collect()
        }
    }
}

fn local_midnight(d: NaiveDate) -> DateTime<Utc> {
    Local
        .from_local_datetime(&d.and_time(NaiveTime::MIN))
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&d.and_time(NaiveTime::MIN)))
}

const MONTHS: [&str; 12] = [
    "enero", "febrero", "marzo", "abril", "mayo", "junio", "julio", "agosto", "septiembre", "octubre", "noviembre", "diciembre",
];

fn weekday_short(w: Weekday) -> &'static str {
    match w {
        Weekday::Mon => "lun",
        Weekday::Tue => "mar",
        Weekday::Wed => "mié",
        Weekday::Thu => "jue",
        Weekday::Fri => "vie",
        Weekday::Sat => "sáb",
        Weekday::Sun => "dom",
    }
}

fn range_title(view: CalView, anchor: NaiveDate) -> String {
    match view {
        CalView::Day => format!("{} {} de {} {}", weekday_short(anchor.weekday()), anchor.day(), MONTHS[anchor.month0() as usize], anchor.year()),
        CalView::Week => {
            let s = week_start(anchor);
            let e = s + CDuration::days(6);
            if s.month() == e.month() {
                format!("{} – {} de {} {}", s.day(), e.day(), MONTHS[s.month0() as usize], s.year())
            } else {
                format!("{} {} – {} {} {}", s.day(), &MONTHS[s.month0() as usize][..3], e.day(), &MONTHS[e.month0() as usize][..3], e.year())
            }
        }
        CalView::Month => format!("{} {}", MONTHS[anchor.month0() as usize], anchor.year()),
    }
}

/// "dd/mm/aaaa" + "HH:MM" en hora local → UTC.
fn parse_local(date: &str, time: &str) -> Option<DateTime<Utc>> {
    let d = NaiveDate::parse_from_str(date.trim(), "%d/%m/%Y").ok()?;
    let t = NaiveTime::parse_from_str(time.trim(), "%H:%M").ok()?;
    Local.from_local_datetime(&d.and_time(t)).earliest().map(|x| x.with_timezone(&Utc))
}

fn kind_color(kind: &str, source: &str, p: Palette) -> u32 {
    if source != "local" && !source.is_empty() {
        return p.muted;
    }
    match kind {
        "remote" => p.success,
        "maintenance" => p.warning,
        "shift" => p.faint,
        "absence" => p.danger,
        _ => p.accent,
    }
}

fn provider_label(p: &str) -> &'static str {
    match p {
        "google" => "Google Calendar",
        "microsoft" => "Microsoft 365",
        _ => "CalDAV",
    }
}

impl Client {
    fn my_user_id(&self) -> Option<Uuid> {
        self.auth.as_ref().map(|a| a.user.id)
    }

    /// Al entrar a la página: técnicos, conexiones y citas del rango visible.
    pub fn open_calendar(&mut self, cx: &mut Context<Self>) {
        if !self.cal.initialized {
            self.cal.initialized = true;
            // Por defecto, mi propio calendario.
            self.cal.tech = self.my_user_id();
        }
        self.load_calendar_meta(cx);
        self.load_calendar(cx);
    }

    pub fn load_calendar(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        if auth.token == "demo" {
            return;
        }
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let days = visible_days(self.cal.view, self.cal.anchor);
        let from = local_midnight(days[0]);
        let to = local_midnight(*days.last().unwrap_or(&days[0]) + CDuration::days(1));
        let tech = self.cal.tech.map(|t| format!("&technician_id={t}")).unwrap_or_default();
        let url = format!(
            "{base}/api/v1/calendar?from={}&to={}{tech}",
            urlencode(&from.to_rfc3339()),
            urlencode(&to.to_rfc3339())
        );
        self.cal.loading = true;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = http(20)?.get(url).bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(err_text(r));
                    }
                    r.json::<Vec<CalEvent>>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                this.cal.loading = false;
                match res {
                    Ok(ev) => {
                        this.cal.events = ev;
                        if this.cal.msg.starts_with("No se pudo cargar") {
                            this.cal.msg.clear();
                        }
                    }
                    Err(e) => this.cal.msg = format!("No se pudo cargar el calendario: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn load_calendar_meta(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        if auth.token == "demo" {
            return;
        }
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = http(15).ok()?;
                    let techs = c
                        .get(format!("{base}/api/v1/calendar/technicians"))
                        .bearer_auth(&tok)
                        .send()
                        .ok()
                        .and_then(|r| r.json::<Vec<CalTech>>().ok())
                        .unwrap_or_default();
                    let conns = c
                        .get(format!("{base}/api/v1/calendar/connections"))
                        .bearer_auth(&tok)
                        .send()
                        .ok()
                        .and_then(|r| r.json::<Vec<CalConn>>().ok())
                        .unwrap_or_default();
                    Some((techs, conns))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some((t, c)) = res {
                    this.cal.techs = t;
                    this.cal.conns = c;
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn cal_shift(&mut self, dir: i64, cx: &mut Context<Self>) {
        let a = self.cal.anchor;
        self.cal.anchor = match self.cal.view {
            CalView::Day => a + CDuration::days(dir),
            CalView::Week => a + CDuration::days(7 * dir),
            CalView::Month => {
                let m = a.with_day(1).unwrap_or(a);
                if dir > 0 {
                    m.checked_add_months(chrono::Months::new(1)).unwrap_or(m)
                } else {
                    m.checked_sub_months(chrono::Months::new(1)).unwrap_or(m)
                }
            }
        };
        self.load_calendar(cx);
        cx.notify();
    }

    // ------------------------------------------------------------------
    // Editor de citas
    // ------------------------------------------------------------------

    pub fn open_cal_editor(&mut self, ev: Option<CalEvent>, at: Option<(NaiveDate, u32)>, window: &mut Window, cx: &mut Context<Self>) {
        let mk = |window: &mut Window, cx: &mut Context<Self>, ph: &'static str, v: String| {
            cx.new(|cx| {
                let st = InputState::new(window, cx).placeholder(ph);
                if v.is_empty() {
                    st
                } else {
                    st.default_value(v)
                }
            })
        };
        let me = self.my_user_id().unwrap_or_default();
        let (start, end) = match &ev {
            Some(e) => (e.starts_at.with_timezone(&Local), e.ends_at.with_timezone(&Local)),
            None => {
                let (d, h) = at.unwrap_or_else(|| {
                    let now = Local::now();
                    (now.date_naive(), (now.hour() + 1).min(22))
                });
                let s = Local
                    .from_local_datetime(&d.and_hms_opt(h, 0, 0).unwrap_or_default())
                    .earliest()
                    .unwrap_or_else(Local::now);
                (s, s + CDuration::hours(1))
            }
        };
        let kind = ev
            .as_ref()
            .and_then(|e| KINDS.iter().find(|(k, _)| *k == e.kind).map(|(k, _)| *k))
            .unwrap_or("visit");
        let status = ev
            .as_ref()
            .and_then(|e| STATUSES.iter().find(|(k, _)| *k == e.status).map(|(k, _)| *k))
            .unwrap_or("scheduled");
        let technician_id = ev.as_ref().map(|e| e.technician_id).or(self.cal.tech).unwrap_or(me);
        self.cal.editor = Some(CalEditor {
            id: ev.as_ref().map(|e| e.id),
            title: mk(window, cx, "Título (ej: Revisar servidor)", ev.as_ref().map(|e| e.title.clone()).unwrap_or_default()),
            client: mk(window, cx, "Cliente", ev.as_ref().map(|e| e.client_name.clone()).unwrap_or_default()),
            location: mk(window, cx, "Lugar o dirección", ev.as_ref().map(|e| e.location.clone()).unwrap_or_default()),
            notes: mk(window, cx, "Notas", ev.as_ref().map(|e| e.notes.clone()).unwrap_or_default()),
            date: mk(window, cx, "dd/mm/aaaa", start.format("%d/%m/%Y").to_string()),
            start: mk(window, cx, "HH:MM", start.format("%H:%M").to_string()),
            end: mk(window, cx, "HH:MM", end.format("%H:%M").to_string()),
            kind,
            status,
            technician_id,
            reminder: ev.as_ref().map(|e| e.reminder_minutes).unwrap_or(15),
            all_day: ev.as_ref().is_some_and(|e| e.all_day),
            device_id: ev.as_ref().and_then(|e| e.device_id),
            error: String::new(),
            conflict: false,
            busy: false,
            tech_open: false,
        });
        cx.notify();
    }

    fn save_cal_event(&mut self, allow_conflict: bool, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let Some(ed) = self.cal.editor.as_mut() else { return };
        let title = ed.title.read(cx).value().trim().to_string();
        let date = ed.date.read(cx).value().to_string();
        let (st, en) = if ed.all_day {
            ("00:00".to_string(), "23:59".to_string())
        } else {
            (ed.start.read(cx).value().to_string(), ed.end.read(cx).value().to_string())
        };
        if title.is_empty() {
            ed.error = "Poné un título.".into();
            cx.notify();
            return;
        }
        let (Some(starts), Some(mut ends)) = (parse_local(&date, &st), parse_local(&date, &en)) else {
            ed.error = "Revisá la fecha (dd/mm/aaaa) y las horas (HH:MM).".into();
            cx.notify();
            return;
        };
        // Un turno nocturno (22:00 a 06:00) termina al día siguiente.
        if ends <= starts {
            ends += CDuration::days(1);
        }
        let body = json!({
            "title": title,
            "client_name": ed.client.read(cx).value().trim(),
            "location": ed.location.read(cx).value().trim(),
            "notes": ed.notes.read(cx).value().trim(),
            "starts_at": starts,
            "ends_at": ends,
            "kind": ed.kind,
            "status": ed.status,
            "technician_id": ed.technician_id,
            "reminder_minutes": ed.reminder,
            "all_day": ed.all_day,
            "device_id": ed.device_id,
            "allow_conflict": allow_conflict,
        });
        let id = ed.id;
        ed.busy = true;
        ed.error.clear();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = http(20).map_err(|e| (false, e))?;
                    let req = match id {
                        Some(id) => c.patch(format!("{base}/api/v1/calendar/{id}")),
                        None => c.post(format!("{base}/api/v1/calendar")),
                    };
                    let r = req.bearer_auth(tok).json(&body).send().map_err(|e| (false, e.to_string()))?;
                    if r.status().is_success() {
                        return Ok(());
                    }
                    let conflict = r.status().as_u16() == 409;
                    Err((conflict, err_text(r)))
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.cal.editor = None;
                        this.load_calendar(cx);
                    }
                    Err((conflict, e)) => {
                        if let Some(ed) = this.cal.editor.as_mut() {
                            ed.busy = false;
                            ed.conflict = conflict;
                            ed.error = if conflict { format!("Ojo: {e}.") } else { e };
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete_cal_event(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = http(15)?.delete(format!("{base}/api/v1/calendar/{id}")).bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if r.status().is_success() {
                        Ok(())
                    } else {
                        Err(err_text(r))
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.cal.editor = None;
                        this.load_calendar(cx);
                    }
                    Err(e) => {
                        if let Some(ed) = this.cal.editor.as_mut() {
                            ed.error = e;
                        }
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // ------------------------------------------------------------------
    // Calendarios conectados
    // ------------------------------------------------------------------

    /// Petición simple a la API del calendario; al terminar recarga conexiones y citas.
    fn cal_api(&mut self, method: &'static str, path: String, body: Value, cx: &mut Context<Self>, done: impl FnOnce(&mut Self, Result<Value, String>, &mut Context<Self>) + 'static) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = http(60)?;
                    let url = format!("{base}{path}");
                    let req = match method {
                        "POST" => c.post(url).json(&body),
                        "PATCH" => c.patch(url).json(&body),
                        "DELETE" => c.delete(url),
                        _ => c.get(url),
                    };
                    let r = req.bearer_auth(tok).send().map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(err_text(r));
                    }
                    Ok(r.json::<Value>().unwrap_or(Value::Null))
                })
                .await;
            this.update(cx, |this, cx| {
                done(this, res, cx);
                this.load_calendar_meta(cx);
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn connect_oauth_calendar(&mut self, provider: &'static str, cx: &mut Context<Self>) {
        self.cal.msg = format!("Abriendo {} en el navegador…", provider_label(provider));
        cx.notify();
        self.cal_api("POST", format!("/api/v1/calendar/connections/oauth/{provider}"), Value::Null, cx, move |this, r, cx| match r {
            Ok(v) => {
                if let Some(u) = v.get("auth_url").and_then(|u| u.as_str()) {
                    cx.open_url(u);
                    this.cal.msg = "Autorizá el acceso en el navegador y después tocá Actualizar.".into();
                }
            }
            Err(e) => this.cal.msg = e,
        });
    }

    fn submit_caldav(&mut self, cx: &mut Context<Self>) {
        let Some(f) = self.cal.caldav.as_mut() else { return };
        let body = json!({
            "url": f.url.read(cx).value().trim(),
            "username": f.user.read(cx).value().trim(),
            "password": f.pass.read(cx).value().to_string(),
        });
        f.busy = true;
        f.error.clear();
        cx.notify();
        self.cal_api("POST", "/api/v1/calendar/connections/caldav".into(), body, cx, |this, r, cx| match r {
            Ok(_) => {
                this.cal.caldav = None;
                this.cal.msg = "Calendario CalDAV conectado. Se sincroniza cada 10 minutos.".into();
                this.load_calendar(cx);
            }
            Err(e) => {
                if let Some(f) = this.cal.caldav.as_mut() {
                    f.busy = false;
                    f.error = e;
                }
            }
        });
    }

    fn copy_feed_link(&mut self, cx: &mut Context<Self>) {
        self.cal_api("POST", "/api/v1/calendar/feed".into(), Value::Null, cx, |this, r, cx| match r {
            Ok(v) => {
                if let Some(u) = v.get("url").and_then(|u| u.as_str()) {
                    this.cal.feed_url = u.to_string();
                    cx.write_to_clipboard(ClipboardItem::new_string(u.to_string()));
                    this.cal.msg = "Enlace copiado. Pegalo en Outlook, Google o el celular como \"calendario por URL\". El enlace anterior deja de funcionar.".into();
                }
            }
            Err(e) => this.cal.msg = e,
        });
    }

    // ------------------------------------------------------------------
    // Recordatorios (SSE)
    // ------------------------------------------------------------------

    /// Llamado con cada `calendar.reminder` / `calendar.changed` que llega por SSE.
    pub fn on_calendar_event(&mut self, kind: &str, resource_id: &str, summary: &str, cx: &mut Context<Self>) {
        match kind {
            "calendar.reminder" => {
                let Some((tech, ev)) = resource_id.split_once(':') else { return };
                let mine = self.my_user_id().map(|u| u.to_string()).as_deref() == Some(tech);
                if !mine {
                    return;
                }
                let Ok(ev) = ev.parse::<Uuid>() else { return };
                if !self.cal.reminders.iter().any(|(id, _)| *id == ev) {
                    self.cal.reminders.push((ev, summary.to_string()));
                    // Que no se acumulen sin fin si nadie mira la pantalla.
                    if self.cal.reminders.len() > 4 {
                        self.cal.reminders.remove(0);
                    }
                }
                cx.notify();
            }
            "calendar.changed" if self.page == crate::Page::Calendar => self.load_calendar(cx),
            _ => {}
        }
    }

    pub fn render_cal_reminders(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if self.cal.reminders.is_empty() {
            return None;
        }
        Some(
            div()
                .absolute()
                .bottom(px(20.))
                .right(px(20.))
                .w(px(340.))
                .flex()
                .flex_col()
                .gap_2()
                .children(self.cal.reminders.clone().into_iter().map(|(id, text)| {
                    floating(p)
                        .flex()
                        .items_center()
                        .gap_3()
                        .p(px(12.))
                        .child(Icon::new(IconName::BellRing).size(px(18.)).text_color(rgb(p.accent)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_xs().text_color(rgb(p.muted)).child("Próxima cita"))
                                .child(div().text_sm().font_medium().child(text)),
                        )
                        .child(icon_btn_sm(SharedString::from(format!("rem-go-{id}")), IconName::CalendarDays, "Ver en el calendario", false, p).on_click(
                            cx.listener(move |this, _, _, cx| {
                                this.cal.reminders.retain(|(x, _)| *x != id);
                                this.cal.anchor = Local::now().date_naive();
                                this.go(crate::Page::Calendar, cx);
                            }),
                        ))
                        .child(icon_btn_sm(SharedString::from(format!("rem-x-{id}")), IconName::X, "Cerrar aviso", false, p).on_click(cx.listener(
                            move |this, _, _, cx| {
                                this.cal.reminders.retain(|(x, _)| *x != id);
                                cx.notify();
                            },
                        )))
                })),
        )
    }

    // ------------------------------------------------------------------
    // Página
    // ------------------------------------------------------------------

    pub fn render_calendar_page(&mut self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        if self.auth.is_none() {
            return div().px(px(28.)).child(self.auth_required_panel("Calendario", p, cx));
        }
        let view = self.cal.view;
        let anchor = self.cal.anchor;
        let tech_name = match self.cal.tech {
            None => "Todos los técnicos".to_string(),
            Some(t) if Some(t) == self.my_user_id() => "Mi calendario".to_string(),
            Some(t) => self.cal.techs.iter().find(|x| x.id == t).map(|x| x.display_name.clone()).unwrap_or_else(|| "Técnico".into()),
        };

        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(icon_btn("cal-prev", IconName::ChevronLeft, "Anterior", false, p).on_click(cx.listener(|this, _, _, cx| this.cal_shift(-1, cx))))
            .child(ghost_btn("cal-today", None, "Hoy", p).on_click(cx.listener(|this, _, _, cx| {
                this.cal.anchor = Local::now().date_naive();
                this.load_calendar(cx);
            })))
            .child(icon_btn("cal-next", IconName::ChevronRight, "Siguiente", false, p).on_click(cx.listener(|this, _, _, cx| this.cal_shift(1, cx))))
            .child(div().text_size(px(16.)).font_semibold().px_2().child(range_title(view, anchor)))
            .child(div().flex_1())
            .child(
                seg(p).children(
                    [(CalView::Day, IconName::Calendar1, "Día"), (CalView::Week, IconName::CalendarRange, "Semana"), (CalView::Month, IconName::CalendarDays, "Mes")]
                        .into_iter()
                        .enumerate()
                        .map(|(i, (v, icon, label))| {
                            seg_btn(SharedString::from(format!("cal-view-{i}")), icon, label, v == view, p).on_click(cx.listener(move |this, _, _, cx| {
                                this.cal.view = v;
                                this.load_calendar(cx);
                            }))
                        }),
                ),
            )
            .child(
                div()
                    .relative()
                    .child(drop_btn("cal-tech", IconName::Users, tech_name, self.cal.tech_open, p).on_click(cx.listener(|this, _, _, cx| {
                        this.cal.tech_open = !this.cal.tech_open;
                        cx.notify();
                    })))
                    .when(self.cal.tech_open, |d| d.child(self.render_tech_menu(p, cx))),
            )
            .child(icon_btn("cal-new", IconName::CalendarPlus, "Nueva cita", false, p).on_click(cx.listener(|this, _, window, cx| {
                this.open_cal_editor(None, None, window, cx)
            })))
            .child(
                icon_btn("cal-conns", IconName::CalendarSync, "Calendarios conectados (Google, Microsoft, CalDAV)", self.cal.conns_open, p).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.cal.conns_open = !this.cal.conns_open;
                        if this.cal.conns_open {
                            this.load_calendar_meta(cx);
                        }
                        cx.notify();
                    }),
                ),
            )
            .child(icon_btn("cal-refresh", IconName::RefreshCw, "Actualizar", self.cal.loading, p).on_click(cx.listener(|this, _, _, cx| {
                this.load_calendar_meta(cx);
                this.load_calendar(cx);
            })));

        let grid = match view {
            CalView::Month => self.render_month(p, cx),
            _ => self.render_time_grid(p, cx),
        };
        let mut body = div().flex().gap_4().flex_1().min_h_0().child(div().flex_1().min_w_0().flex().flex_col().child(grid));
        if self.cal.conns_open {
            body = body.child(self.render_cal_connections(p, cx));
        }
        div()
            .flex()
            .flex_col()
            .gap_3()
            .size_full()
            .pt_1()
            .px(px(28.))
            .pb(px(20.))
            .child(toolbar)
            .when(!self.cal.msg.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_xs()
                        .text_color(rgb(p.muted))
                        .child(Icon::new(IconName::Info).size(px(14.)))
                        .child(div().flex_1().child(self.cal.msg.clone()))
                        .child(icon_btn_sm("cal-msg-x", IconName::X, "Cerrar", false, p).on_click(cx.listener(|this, _, _, cx| {
                            this.cal.msg.clear();
                            cx.notify();
                        }))),
                )
            })
            .child(body)
    }

    fn render_tech_menu(&mut self, p: Palette, cx: &mut Context<Self>) -> impl IntoElement {
        let cur = self.cal.tech;
        let me = self.my_user_id();
        let mut items: Vec<(Option<Uuid>, String)> = vec![(me, "Mi calendario".into()), (None, "Todos los técnicos".into())];
        items.extend(self.cal.techs.iter().filter(|t| Some(t.id) != me).map(|t| (Some(t.id), t.display_name.clone())));
        div().absolute().top(px(38.)).right_0().w(px(240.)).child(drop_list("cal-tech-list", 320., p).children(items.into_iter().enumerate().map(
            |(i, (id, name))| {
                drop_item(SharedString::from(format!("cal-tech-{i}")), name, cur == id, p).on_click(cx.listener(move |this, _, _, cx| {
                    this.cal.tech = id;
                    this.cal.tech_open = false;
                    this.load_calendar(cx);
                    cx.notify();
                }))
            },
        )))
    }

    fn event_chip(&self, ev: &CalEvent, p: Palette, show_tech: bool) -> Div {
        let color = kind_color(&ev.kind, &ev.source, p);
        let cancelled = ev.status == "cancelled";
        let start = ev.starts_at.with_timezone(&Local);
        let label = if ev.all_day { ev.title.clone() } else { format!("{} {}", start.format("%H:%M"), ev.title) };
        div()
            .flex()
            .items_center()
            .gap_1()
            .px(px(6.))
            .py(px(2.))
            .rounded(px(6.))
            .text_xs()
            .overflow_hidden()
            .bg(rgba((color << 8) | 0x26))
            .text_color(rgb(p.text))
            .border_l_2()
            .border_color(rgb(color))
            .when(cancelled, |d| d.line_through().opacity(0.6))
            .when(ev.read_only, |d| d.child(Icon::new(IconName::Link).size(px(10.)).text_color(rgb(p.muted))))
            .child(div().truncate().child(label))
            .when(show_tech && !ev.technician_name.is_empty(), |d| {
                d.child(div().text_color(rgb(p.muted)).truncate().child(format!("· {}", ev.technician_name)))
            })
    }

    fn render_month(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        let days = visible_days(CalView::Month, self.cal.anchor);
        let month = self.cal.anchor.month();
        let today = Local::now().date_naive();
        let show_tech = self.cal.tech.is_none();
        let head = div().flex().children([Weekday::Mon, Weekday::Tue, Weekday::Wed, Weekday::Thu, Weekday::Fri, Weekday::Sat, Weekday::Sun].map(|w| {
            div().flex_1().px_2().py_1().text_xs().text_color(rgb(p.muted)).child(weekday_short(w))
        }));
        let mut grid = div().flex().flex_col().flex_1().border_1().border_color(rgb(p.border)).rounded(px(12.)).overflow_hidden().child(head);
        for week in days.chunks(7) {
            let mut row = div().flex().flex_1().min_h(px(96.)).border_t_1().border_color(rgb(p.border));
            for &d in week {
                let mut evs: Vec<CalEvent> = self
                    .cal
                    .events
                    .iter()
                    .filter(|e| {
                        let s = e.starts_at.with_timezone(&Local).date_naive();
                        let en = (e.ends_at - CDuration::seconds(1)).with_timezone(&Local).date_naive();
                        s <= d && d <= en
                    })
                    .cloned()
                    .collect();
                evs.sort_by_key(|e| e.starts_at);
                let more = evs.len().saturating_sub(3);
                let cell = div()
                    .id(SharedString::from(format!("cal-m-{d}")))
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .p(px(4.))
                    .border_l_1()
                    .border_color(rgb(p.border))
                    .cursor_pointer()
                    .hover(|s| s.bg(rgb(p.raised)))
                    .when(d.month() != month, |c| c.opacity(0.45))
                    .child(
                        div()
                            .flex()
                            .child(
                                div()
                                    .px(px(6.))
                                    .rounded(px(10.))
                                    .text_xs()
                                    .font_medium()
                                    .when(d == today, |x| x.bg(rgb(p.accent)).text_color(rgb(0xFFFFFF)))
                                    .child(d.day().to_string()),
                            ),
                    )
                    .children(evs.iter().take(3).map(|e| self.event_chip(e, p, show_tech)))
                    .when(more > 0, |c| c.child(div().text_xs().text_color(rgb(p.muted)).child(format!("+{more} más"))))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.cal.anchor = d;
                        this.cal.view = CalView::Day;
                        this.load_calendar(cx);
                    }));
                row = row.child(cell);
            }
            grid = grid.child(row);
        }
        grid
    }

    fn render_time_grid(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        let days = visible_days(self.cal.view, self.cal.anchor);
        let today = Local::now().date_naive();
        let show_tech = self.cal.tech.is_none();
        // Rango horario: 7 a 21 h, ampliado si hay citas fuera.
        let (mut h0, mut h1) = (7u32, 21u32);
        for e in &self.cal.events {
            if e.all_day {
                continue;
            }
            let s = e.starts_at.with_timezone(&Local);
            let en = e.ends_at.with_timezone(&Local);
            if days.contains(&s.date_naive()) {
                h0 = h0.min(s.hour());
            }
            if days.contains(&en.date_naive()) {
                h1 = h1.max((en.hour() + u32::from(en.minute() > 0)).min(24));
            }
        }
        let hours = h1.saturating_sub(h0).max(1);
        let total_h = hours as f32 * HOUR_H;

        let head = div().flex().pl(px(52.)).children(days.iter().map(|&d| {
            let all_day: Vec<CalEvent> = self
                .cal
                .events
                .iter()
                .filter(|e| e.all_day && e.starts_at.with_timezone(&Local).date_naive() <= d && d <= (e.ends_at - CDuration::seconds(1)).with_timezone(&Local).date_naive())
                .cloned()
                .collect();
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .px_1()
                .pb_1()
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .gap_1()
                        .text_xs()
                        .text_color(rgb(if d == today { p.accent } else { p.muted }))
                        .child(weekday_short(d.weekday()))
                        .child(div().text_size(px(16.)).font_semibold().child(d.day().to_string())),
                )
                .children(all_day.iter().map(|e| self.event_chip(e, p, show_tech)))
        }));

        let gutter = div().w(px(52.)).flex_none().relative().h(px(total_h)).children((0..hours).map(|i| {
            div()
                .absolute()
                .top(px(i as f32 * HOUR_H - 7.))
                .right(px(8.))
                .text_xs()
                .text_color(rgb(p.faint))
                .child(format!("{:02}:00", h0 + i))
        }));

        let mut cols = div().flex().flex_1().min_w_0().child(gutter);
        for &d in &days {
            let day_start = Local.from_local_datetime(&d.and_hms_opt(h0, 0, 0).unwrap_or_default()).earliest();
            let mut evs: Vec<CalEvent> = self
                .cal
                .events
                .iter()
                .filter(|e| !e.all_day)
                .filter(|e| {
                    let s = e.starts_at.with_timezone(&Local).date_naive();
                    let en = (e.ends_at - CDuration::seconds(1)).with_timezone(&Local).date_naive();
                    s <= d && d <= en
                })
                .cloned()
                .collect();
            evs.sort_by_key(|e| e.starts_at);
            // Carriles para citas superpuestas.
            let mut lanes: Vec<DateTime<Utc>> = Vec::new();
            let mut placed: Vec<(CalEvent, usize)> = Vec::new();
            for e in evs {
                let lane = lanes.iter().position(|end| *end <= e.starts_at).unwrap_or_else(|| {
                    lanes.push(e.starts_at);
                    lanes.len() - 1
                });
                lanes[lane] = e.ends_at;
                placed.push((e, lane));
            }
            let nlanes = lanes.len().max(1) as f32;
            let mut col = div()
                .flex_1()
                .min_w_0()
                .relative()
                .h(px(total_h))
                .border_l_1()
                .border_color(rgb(p.border))
                .when(d == today, |c| c.bg(rgb(p.raised)));
            for i in 0..hours {
                let hour = h0 + i;
                col = col.child(
                    div()
                        .id(SharedString::from(format!("cal-slot-{d}-{hour}")))
                        .absolute()
                        .top(px(i as f32 * HOUR_H))
                        .left_0()
                        .right_0()
                        .h(px(HOUR_H))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(p.active)))
                        .on_click(cx.listener(move |this, _, window, cx| this.open_cal_editor(None, Some((d, hour)), window, cx))),
                );
            }
            if let Some(ds) = day_start {
                let ds = ds.with_timezone(&Utc);
                let de = ds + CDuration::hours(hours as i64);
                for (e, lane) in placed {
                    let s = e.starts_at.max(ds);
                    let en = e.ends_at.min(de);
                    if en <= s {
                        continue;
                    }
                    let top = (s - ds).num_minutes() as f32 / 60. * HOUR_H;
                    let height = ((en - s).num_minutes() as f32 / 60. * HOUR_H).max(20.);
                    let color = kind_color(&e.kind, &e.source, p);
                    let local_s = e.starts_at.with_timezone(&Local);
                    let local_e = e.ends_at.with_timezone(&Local);
                    let sub = [e.client_name.clone(), if show_tech { e.technician_name.clone() } else { String::new() }]
                        .into_iter()
                        .filter(|x| !x.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    let read_only = e.read_only;
                    let ev = e.clone();
                    col = col.child(
                        div()
                            .id(SharedString::from(format!("cal-ev-{}-{d}", e.id)))
                            .absolute()
                            .top(px(top + 1.))
                            .h(px(height - 2.))
                            .left(relative(lane as f32 / nlanes))
                            .w(relative(1. / nlanes))
                            .px(px(2.))
                            .child(
                                div()
                                    .size_full()
                                    .flex()
                                    .flex_col()
                                    .px(px(6.))
                                    .py(px(3.))
                                    .rounded(px(7.))
                                    .overflow_hidden()
                                    .bg(rgba((color << 8) | if e.kind == "shift" { 0x18 } else { 0x2E }))
                                    .border_l_2()
                                    .border_color(rgb(color))
                                    .text_xs()
                                    .when(e.status == "cancelled", |x| x.line_through().opacity(0.55))
                                    .when(e.status == "done", |x| x.opacity(0.7))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .font_medium()
                                            .text_color(rgb(p.text))
                                            .when(read_only, |x| x.child(Icon::new(IconName::Link).size(px(10.)).text_color(rgb(p.muted))))
                                            .child(div().truncate().child(e.title.clone())),
                                    )
                                    .child(
                                        div()
                                            .text_color(rgb(p.muted))
                                            .truncate()
                                            .child(format!("{}–{}", local_s.format("%H:%M"), local_e.format("%H:%M"))),
                                    )
                                    .when(!sub.is_empty() && height > 50., |x| x.child(div().text_color(rgb(p.muted)).truncate().child(sub))),
                            )
                            .when(!read_only, |x| {
                                x.cursor_pointer().on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_cal_editor(Some(ev.clone()), None, window, cx)
                                }))
                            })
                            .when(read_only, |x| x.tooltip(tip("Viene de un calendario conectado (solo lectura)"))),
                    );
                }
            }
            cols = cols.child(col);
        }

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .child(head)
            .child(
                div()
                    .id("cal-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scrollbar()
                    .border_1()
                    .border_color(rgb(p.border))
                    .rounded(px(12.))
                    .pt(px(8.))
                    .child(cols),
            )
    }

    fn render_cal_connections(&mut self, p: Palette, cx: &mut Context<Self>) -> Div {
        let mut panel = card(p)
            .w(px(320.))
            .flex_none()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(section_head(IconName::CalendarSync, "Calendarios conectados", p))
            .child(
                div()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("Tus citas se copian a tu calendario y lo que ya tenés ocupado ahí se muestra acá como \"Ocupado\"."),
            );
        for c in self.cal.conns.clone() {
            let id = c.id;
            let (push, pull) = (c.push_enabled, c.pull_enabled);
            let when = c
                .last_sync_at
                .map(|t| format!("Sincronizado {}", t.with_timezone(&Local).format("%d/%m %H:%M")))
                .unwrap_or_else(|| "Todavía sin sincronizar".into());
            panel = panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(10.))
                    .rounded(px(10.))
                    .bg(rgb(p.raised))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(IconName::Calendar).size(px(16.)).text_color(rgb(p.accent)))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(div().text_sm().font_medium().child(provider_label(&c.provider)))
                                    .child(div().text_xs().text_color(rgb(p.muted)).truncate().child(c.account.clone())),
                            )
                            .child(icon_btn_sm(SharedString::from(format!("conn-sync-{id}")), IconName::RefreshCw, "Sincronizar ahora", false, p).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.cal.msg = "Sincronizando…".into();
                                    this.cal_api("POST", format!("/api/v1/calendar/connections/{id}/sync"), Value::Null, cx, |this, r, cx| {
                                        this.cal.msg = match r {
                                            Ok(v) => format!(
                                                "Listo: {} enviadas, {} traídas.",
                                                v.get("pushed").and_then(|x| x.as_u64()).unwrap_or(0),
                                                v.get("pulled").and_then(|x| x.as_u64()).unwrap_or(0)
                                            ),
                                            Err(e) => e,
                                        };
                                        this.load_calendar(cx);
                                    });
                                }),
                            ))
                            .child(icon_btn_sm(SharedString::from(format!("conn-del-{id}")), IconName::Trash, "Desconectar", false, p).on_click(
                                cx.listener(move |this, _, _, cx| {
                                    this.cal_api("DELETE", format!("/api/v1/calendar/connections/{id}"), Value::Null, cx, |this, r, cx| {
                                        if let Err(e) = r {
                                            this.cal.msg = e;
                                        }
                                        this.load_calendar(cx);
                                    });
                                }),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .child(check_row(SharedString::from(format!("conn-push-{id}")), "Enviar mis citas", push, p).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.cal_api("PATCH", format!("/api/v1/calendar/connections/{id}"), json!({ "push_enabled": !push }), cx, |_, _, _| {});
                                },
                            )))
                            .child(check_row(SharedString::from(format!("conn-pull-{id}")), "Traer ocupado", pull, p).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.cal_api("PATCH", format!("/api/v1/calendar/connections/{id}"), json!({ "pull_enabled": !pull }), cx, |this, _, cx| {
                                        this.load_calendar(cx)
                                    });
                                },
                            ))),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(rgb(if c.last_error.is_empty() { p.faint } else { p.warning }))
                            .child(if c.last_error.is_empty() { when } else { c.last_error.clone() }),
                    ),
            );
        }
        panel = panel
            .child(
                ghost_btn("conn-google", Some(IconName::Plus), "Conectar Google Calendar", p)
                    .on_click(cx.listener(|this, _, _, cx| this.connect_oauth_calendar("google", cx))),
            )
            .child(
                ghost_btn("conn-ms", Some(IconName::Plus), "Conectar Microsoft 365", p)
                    .on_click(cx.listener(|this, _, _, cx| this.connect_oauth_calendar("microsoft", cx))),
            );
        panel = match self.cal.caldav.as_ref() {
            None => panel.child(ghost_btn("conn-caldav", Some(IconName::Plus), "Conectar CalDAV (Nextcloud, iCloud…)", p).on_click(cx.listener(
                |this, _, window, cx| {
                    let mk = |window: &mut Window, cx: &mut Context<Self>, ph: &'static str, mask: bool| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(ph).masked(mask))
                    };
                    this.cal.caldav = Some(CaldavForm {
                        url: mk(window, cx, "https://nube.empresa.com/remote.php/dav/calendars/usuario/personal/", false),
                        user: mk(window, cx, "Usuario", false),
                        pass: mk(window, cx, "Contraseña de aplicación", true),
                        error: String::new(),
                        busy: false,
                    });
                    cx.notify();
                },
            ))),
            Some(f) => panel.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(p.border))
                    .child(div().text_sm().font_medium().child("CalDAV"))
                    .child(Input::new(&f.url))
                    .child(Input::new(&f.user))
                    .child(Input::new(&f.pass).mask_toggle())
                    .when(!f.error.is_empty(), |d| d.child(div().text_xs().text_color(rgb(p.warning)).child(f.error.clone())))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_2()
                            .child(ghost_btn("caldav-cancel", None, "Cancelar", p).on_click(cx.listener(|this, _, _, cx| {
                                this.cal.caldav = None;
                                cx.notify();
                            })))
                            .child(
                                primary_btn("caldav-ok", Some(IconName::Link), if f.busy { "Probando…" } else { "Conectar" }, p)
                                    .on_click(cx.listener(|this, _, _, cx| this.submit_caldav(cx))),
                            ),
                    ),
            ),
        };
        panel.child(div().h(px(1.)).bg(rgb(p.border))).child(
            ghost_btn("cal-feed", Some(IconName::Copy), "Copiar enlace .ics (solo lectura)", p)
                .tooltip(tip("Para suscribirse desde cualquier calendario. Genera un enlace nuevo cada vez."))
                .on_click(cx.listener(|this, _, _, cx| this.copy_feed_link(cx))),
        )
    }

    pub fn render_cal_editor(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let ed = self.cal.editor.as_ref()?;
        let editing = ed.id;
        let kind = ed.kind;
        let status = ed.status;
        let reminder = ed.reminder;
        let all_day = ed.all_day;
        let conflict = ed.conflict;
        let busy = ed.busy;
        let tech_id = ed.technician_id;
        let tech_open = ed.tech_open;
        let me = self.my_user_id();
        let tech_label = if Some(tech_id) == me {
            "Yo".to_string()
        } else {
            self.cal.techs.iter().find(|t| t.id == tech_id).map(|t| t.display_name.clone()).unwrap_or_else(|| "Técnico".into())
        };
        let chip = |id: String, label: &'static str, on: bool| {
            div()
                .id(SharedString::from(id))
                .px(px(10.))
                .h(px(28.))
                .flex()
                .items_center()
                .rounded(px(8.))
                .cursor_pointer()
                .text_xs()
                .font_medium()
                .border_1()
                .border_color(rgb(if on { p.accent } else { p.border }))
                .bg(rgb(if on { p.active } else { p.canvas }))
                .text_color(rgb(if on { p.accent } else { p.muted }))
                .child(label)
        };
        let field = |label: &'static str, el: AnyElement| {
            div().flex().flex_col().gap_1().child(div().text_xs().text_color(rgb(p.muted)).child(label)).child(el)
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x00000088))
                .child(
                    floating(p)
                        .id("cal-editor")
                        .w(px(520.))
                        .max_h(px(680.))
                        .overflow_y_scrollbar()
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(section_head(
                            if editing.is_some() { IconName::CalendarCog } else { IconName::CalendarPlus },
                            if editing.is_some() { "Editar cita" } else { "Nueva cita" },
                            p,
                        ))
                        .child(div().flex().flex_wrap().gap_1().children(KINDS.iter().map(|&(k, l)| {
                            chip(format!("ed-kind-{k}"), l, kind == k).on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(ed) = this.cal.editor.as_mut() {
                                    ed.kind = k;
                                    ed.conflict = false;
                                }
                                cx.notify();
                            }))
                        })))
                        .child(Input::new(&ed.title))
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(div().flex_1().child(field("Fecha", Input::new(&ed.date).into_any_element())))
                                .when(!all_day, |d| {
                                    d.child(div().w(px(90.)).child(field("Desde", Input::new(&ed.start).into_any_element())))
                                        .child(div().w(px(90.)).child(field("Hasta", Input::new(&ed.end).into_any_element())))
                                }),
                        )
                        .child(check_row("ed-allday", "Todo el día", all_day, p).on_click(cx.listener(|this, _, _, cx| {
                            if let Some(ed) = this.cal.editor.as_mut() {
                                ed.all_day = !ed.all_day;
                            }
                            cx.notify();
                        })))
                        .child(div().flex().gap_2().child(div().flex_1().child(Input::new(&ed.client))).child(div().flex_1().child(Input::new(&ed.location))))
                        .child(Input::new(&ed.notes))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_xs().text_color(rgb(p.muted)).w(px(70.)).child("Técnico"))
                                .child(
                                    div()
                                        .relative()
                                        .child(drop_btn("ed-tech", IconName::User, tech_label, tech_open, p).on_click(cx.listener(|this, _, _, cx| {
                                            if let Some(ed) = this.cal.editor.as_mut() {
                                                ed.tech_open = !ed.tech_open;
                                            }
                                            cx.notify();
                                        })))
                                        .when(tech_open, |d| {
                                            d.child(div().absolute().top(px(38.)).left_0().w(px(240.)).child(drop_list("ed-tech-list", 220., p).children(
                                                self.cal.techs.clone().into_iter().map(|t| {
                                                    let tid = t.id;
                                                    drop_item(SharedString::from(format!("ed-tech-{tid}")), t.display_name.clone(), tid == tech_id, p).on_click(
                                                        cx.listener(move |this, _, _, cx| {
                                                            if let Some(ed) = this.cal.editor.as_mut() {
                                                                ed.technician_id = tid;
                                                                ed.tech_open = false;
                                                                ed.conflict = false;
                                                            }
                                                            cx.notify();
                                                        }),
                                                    )
                                                }),
                                            )))
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_xs().text_color(rgb(p.muted)).w(px(70.)).child("Aviso"))
                                .child(div().flex().flex_wrap().gap_1().children(REMINDERS.iter().map(|&(m, l)| {
                                    chip(format!("ed-rem-{m}"), l, reminder == m).on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(ed) = this.cal.editor.as_mut() {
                                            ed.reminder = m;
                                        }
                                        cx.notify();
                                    }))
                                }))),
                        )
                        .when(editing.is_some(), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().text_xs().text_color(rgb(p.muted)).w(px(70.)).child("Estado"))
                                    .child(div().flex().flex_wrap().gap_1().children(STATUSES.iter().map(|&(s, l)| {
                                        chip(format!("ed-st-{s}"), l, status == s).on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(ed) = this.cal.editor.as_mut() {
                                                ed.status = s;
                                            }
                                            cx.notify();
                                        }))
                                    }))),
                            )
                        })
                        .when(!ed.error.is_empty(), |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .p_2()
                                    .rounded(px(8.))
                                    .bg(rgb(p.warn_soft))
                                    .text_xs()
                                    .text_color(rgb(p.warning))
                                    .child(Icon::new(IconName::TriangleAlert).size(px(14.)))
                                    .child(div().flex_1().child(ed.error.clone())),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .when_some(editing, |d, id| {
                                    d.child(icon_btn("ed-del", IconName::Trash, "Borrar cita", false, p).on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_cal_event(id, cx)
                                    })))
                                })
                                .child(div().flex_1())
                                .child(ghost_btn("ed-cancel", None, "Cancelar", p).on_click(cx.listener(|this, _, _, cx| {
                                    this.cal.editor = None;
                                    cx.notify();
                                })))
                                .child(
                                    primary_btn(
                                        "ed-save",
                                        Some(IconName::Check),
                                        if busy {
                                            "Guardando…"
                                        } else if conflict {
                                            "Guardar igual"
                                        } else {
                                            "Guardar"
                                        },
                                        p,
                                    )
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if !busy {
                                            this.save_cal_event(conflict, cx)
                                        }
                                    })),
                                ),
                        ),
                ),
        )
    }
}

impl Client {
    /// Datos de ejemplo para capturas sin servidor (AGENTDESK_TREE_DEMO=1 +
    /// AGENTDESK_DEMO_PAGE=cal|cal-month|cal-edit|cal-conflict|notes|csvimport|sso).
    pub fn demo_calendar(&mut self, pg: &str, window: &mut Window, cx: &mut Context<Self>) {
        let me = self.my_user_id().unwrap_or_default();
        let ana = Uuid::from_u128(77);
        self.cal.initialized = true;
        self.cal.techs = vec![CalTech { id: me, display_name: "Juan".into() }, CalTech { id: ana, display_name: "Ana Pérez".into() }];
        let base = week_start(Local::now().date_naive());
        let at = |day: i64, h: u32, m: u32| {
            Local
                .from_local_datetime(&(base + CDuration::days(day)).and_hms_opt(h, m, 0).unwrap_or_default())
                .earliest()
                .map(|t| t.with_timezone(&Utc))
                .unwrap_or_else(Utc::now)
        };
        let ev = |id: u128, tech: Uuid, name: &str, title: &str, client: &str, kind: &str, s: DateTime<Utc>, e: DateTime<Utc>, source: &str| CalEvent {
            id: Uuid::from_u128(1000 + id),
            technician_id: tech,
            technician_name: name.into(),
            device_id: None,
            title: title.into(),
            client_name: client.into(),
            starts_at: s,
            ends_at: e,
            notes: String::new(),
            kind: kind.into(),
            status: "scheduled".into(),
            location: String::new(),
            all_day: false,
            reminder_minutes: 15,
            source: source.into(),
            read_only: source != "local",
        };
        self.cal.events = vec![
            ev(1, me, "Juan", "Turno mañana", "", "shift", at(0, 8, 0), at(0, 13, 0), "local"),
            ev(2, me, "Juan", "Revisar servidor de correo", "SODECAR", "remote", at(0, 9, 30), at(0, 10, 30), "local"),
            ev(3, ana, "Ana Pérez", "Instalar impresora", "ALBA", "visit", at(0, 10, 0), at(0, 11, 30), "local"),
            ev(4, me, "Juan", "Ocupado", "", "busy", at(1, 12, 0), at(1, 13, 0), "google"),
            ev(5, me, "Juan", "Mantenimiento mensual", "AXION", "maintenance", at(2, 15, 0), at(2, 17, 0), "local"),
            ev(6, ana, "Ana Pérez", "Visita a sucursal", "SHOP", "visit", at(3, 9, 0), at(3, 12, 0), "local"),
            ev(7, me, "Juan", "Backup del NAS", "Milagros Oficina", "remote", at(3, 18, 0), at(3, 19, 0), "local"),
            ev(8, ana, "Ana Pérez", "Vacaciones", "", "absence", at(4, 8, 0), at(4, 18, 0), "local"),
        ];
        self.cal.conns = serde_json::from_value(json!([
            {"id": Uuid::from_u128(5), "provider": "google", "account": "juan@empresa.com", "push_enabled": true, "pull_enabled": true, "last_sync_at": Utc::now(), "last_error": ""},
            {"id": Uuid::from_u128(6), "provider": "caldav", "account": "juan", "push_enabled": true, "pull_enabled": false, "last_sync_at": null, "last_error": "no se pudo leer el calendario: 401"}
        ]))
        .unwrap_or_default();
        self.page = crate::Page::Calendar;
        match pg {
            "cal-month" => {
                self.cal.view = CalView::Month;
                self.cal.tech = None;
            }
            "cal-all" => self.cal.tech = None,
            "cal-edit" | "cal-conflict" => {
                self.cal.tech = Some(me);
                self.open_cal_editor(None, Some((base, 10)), window, cx);
                if pg == "cal-conflict" {
                    if let Some(ed) = self.cal.editor.as_mut() {
                        ed.title.update(cx, |st, cx| st.set_value("Cambiar disco", window, cx));
                        ed.conflict = true;
                        ed.error = "Ojo: conflicto de horario con «Revisar servidor de correo» (09:30 – 10:30).".into();
                    }
                }
            }
            "cal-conns" => {
                self.cal.tech = Some(me);
                self.cal.conns_open = true;
            }
            "cal-reminder" => {
                self.cal.tech = Some(me);
                self.cal.reminders.push((Uuid::from_u128(1002), "Revisar servidor de correo · SODECAR en 15 min".into()));
            }
            "notes" => {
                self.page = crate::Page::Devices;
                self.cfg.devices_tree = false;
                self.selected_device_id = self.devices.get(1).map(|d| d.id);
                self.drawer_tab = "notes";
                let did = self.selected_device_id.unwrap_or_default();
                self.agenda_x.notes_for = Some(did);
                self.agenda_x.notes = serde_json::from_value(json!([
                    {"id": Uuid::from_u128(31), "author_name": "Ana Pérez", "body": "Router en el armario del fondo. Usuario admin, la clave está en el sobre.", "pinned": true, "created_at": Utc::now() - CDuration::days(12), "can_edit": false},
                    {"id": Uuid::from_u128(32), "author_name": "Juan", "body": "Si no imprime, reiniciar el servicio de cola de impresión.", "pinned": false, "created_at": Utc::now() - CDuration::hours(3), "can_edit": true}
                ]))
                .unwrap_or_default();
                self.agenda_x.note_in = Some(cx.new(|cx| InputState::new(window, cx).placeholder("Escribí una nota (contraseña del router, a quién llamar, etc.)")));
            }
            "csvimport" => {
                self.page = crate::Page::Devices;
                self.agenda_x.import = Some(crate::agenda_ui::ImportPreview {
                    path: "libreta-clientes.csv".into(),
                    bytes: Vec::new(),
                    report: json!({"dry_run": true, "created": 14, "updated": 3, "moved": 2, "groups_created": ["SODECAR", "Sucursal Norte"], "skipped": 1,
                        "warnings": [{"line": 9, "message": "falta el ID o la dirección del equipo"}], "unknown_columns": ["Teléfono"]}),
                    busy: false,
                    create_groups: true,
                });
            }
            "sso" => {
                self.auth = None;
                self.login_open = true;
                self.sso.providers = vec![crate::sso_ui::SsoProvider {
                    id: "x".into(),
                    label: "Entrar con Microsoft (Entra ID)".into(),
                    start_url: String::new(),
                }];
                self.sso.ldap = true;
                self.sso.mark_loaded(&self.base_url(cx));
            }
            _ => self.cal.tech = Some(me),
        }
        cx.notify();
    }
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    // Sin `use super::*`: el glob de gpui_kit trae su propio `#[test]`.
    use super::{parse_local, range_title, urlencode, visible_days, week_start, CalView};
    use chrono::{Datelike, Duration as CDuration, NaiveDate, Weekday};

    #[test]
    fn month_grid_starts_on_monday_and_covers_month() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 15).unwrap();
        let days = visible_days(CalView::Month, d);
        assert_eq!(days.len(), 42);
        assert_eq!(days[0].weekday(), Weekday::Mon);
        assert!(days.contains(&NaiveDate::from_ymd_opt(2026, 12, 1).unwrap()));
        assert!(days.contains(&NaiveDate::from_ymd_opt(2026, 12, 31).unwrap()));
    }

    #[test]
    fn week_starts_monday() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap(); // lunes
        assert_eq!(week_start(d), d);
        assert_eq!(week_start(d + CDuration::days(6)), d);
    }

    #[test]
    fn parses_local_times() {
        assert!(parse_local("01/12/2026", "09:30").is_some());
        assert!(parse_local("2026-12-01", "09:30").is_none());
        assert!(parse_local("01/12/2026", "9h").is_none());
    }

    #[test]
    fn titles_in_spanish() {
        let d = NaiveDate::from_ymd_opt(2026, 11, 30).unwrap();
        assert_eq!(range_title(CalView::Month, d), "noviembre 2026");
        assert_eq!(range_title(CalView::Week, d), "30 nov – 6 dic 2026");
    }

    #[test]
    fn urlencode_keeps_rfc3339_safe() {
        assert_eq!(urlencode("2026-12-01T03:00:00+00:00"), "2026-12-01T03%3A00%3A00%2B00%3A00");
    }
}
