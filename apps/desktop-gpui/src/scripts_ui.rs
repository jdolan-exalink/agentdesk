//! Scripts y automatizaciones (página Automatización): biblioteca de scripts,
//! generación con IA, ejecución en un equipo o un grupo y programaciones.

use crate::ai_config::{drop_btn, drop_item, drop_list, field_label};
use crate::ui::*;
use crate::Client;
use agentdesk_protocol::{
    GenerateScriptRequest, RunScriptRequest, ScriptDto, ScriptRunDto, ScriptScheduleDto, UpsertScriptRequest,
};
use chrono::{Local, TimeZone};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Duration;
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScriptTarget {
    None,
    Device(Uuid),
    Group(Uuid),
}

pub const SHELLS: [(&str, &str); 3] = [("powershell", "PowerShell"), ("cmd", "cmd"), ("bash", "bash (Linux)")];
const WHEN: [(&str, &str); 4] = [("now", "Ahora"), ("once", "Una vez"), ("daily", "Todos los días"), ("weekly", "Cada semana")];

fn when_label(w: &str) -> &'static str {
    WHEN.iter().find(|(k, _)| *k == w).map(|(_, l)| *l).unwrap_or("Ahora")
}

/// Próxima hora local "HH:MM" (hoy si todavía no pasó; si no, mañana) en UTC.
pub fn next_local_time(hhmm: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    let (h, m) = hhmm.trim().split_once(':')?;
    let (h, m): (u32, u32) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    if h > 23 || m > 59 {
        return None;
    }
    let now = Local::now();
    let today = now.date_naive().and_hms_opt(h, m, 0)?;
    let mut at = Local.from_local_datetime(&today).single()?;
    if at <= now {
        at += chrono::Duration::days(1);
    }
    Some(at.with_timezone(&chrono::Utc))
}

fn every_label(m: i32) -> String {
    match m {
        0 => "una vez".into(),
        1440 => "todos los días".into(),
        10080 => "cada semana".into(),
        m if m % 60 == 0 => format!("cada {} h", m / 60),
        m => format!("cada {m} min"),
    }
}

impl Client {
    pub fn load_scripts(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = reqwest::blocking::Client::builder().timeout(Duration::from_secs(20)).build().ok()?;
                    let get = |path: &str| c.get(format!("{base}{path}")).bearer_auth(&tok).send().ok();
                    let scripts = get("/api/v1/scripts")?.json::<Vec<ScriptDto>>().ok()?;
                    let runs = get("/api/v1/script-runs").and_then(|r| r.json::<Vec<ScriptRunDto>>().ok()).unwrap_or_default();
                    let sch = get("/api/v1/script-schedules")
                        .and_then(|r| r.json::<Vec<ScriptScheduleDto>>().ok())
                        .unwrap_or_default();
                    Some((scripts, runs, sch))
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some((s, r, sch)) = res {
                    let pending = r.iter().any(|x| x.pending > 0);
                    this.scripts = s;
                    this.script_runs = r;
                    this.script_schedules = sch;
                    if let Some(open) = this.script_run_open.as_ref().map(|r| r.id) {
                        this.open_script_run(open, cx);
                    }
                    // Mientras haya equipos ejecutando, refrescar cada 3 s.
                    if pending && this.page == crate::Page::Automation {
                        cx.spawn(async move |this, cx| {
                            cx.background_executor().timer(Duration::from_secs(3)).await;
                            this.update(cx, |this, cx| this.load_scripts(cx)).ok();
                        })
                        .detach();
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn open_script_run(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    reqwest::blocking::Client::new()
                        .get(format!("{base}/api/v1/script-runs/{id}"))
                        .bearer_auth(tok)
                        .send()
                        .ok()?
                        .json::<ScriptRunDto>()
                        .ok()
                })
                .await;
            this.update(cx, |this, cx| {
                if let Some(r) = res {
                    this.script_run_open = Some(r);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn select_script(&mut self, s: Option<ScriptDto>, window: &mut Window, cx: &mut Context<Self>) {
        let (name, body, shell, id) = match &s {
            Some(s) => (s.name.clone(), s.body.clone(), s.shell.clone(), Some(s.id)),
            None => (String::new(), String::new(), "powershell".into(), None),
        };
        self.script_sel = id;
        self.script_shell = SHELLS.iter().find(|(k, _)| *k == shell).map(|(k, _)| *k).unwrap_or("powershell");
        self.script_name_in.update(cx, |st, cx| st.set_value(name, window, cx));
        self.script_body_in.update(cx, |st, cx| st.set_value(body, window, cx));
        self.script_status.clear();
        cx.notify();
    }

    /// Abre Automatización con un equipo ya elegido como destino.
    pub fn open_scripts_for_device(&mut self, device_id: Uuid, cx: &mut Context<Self>) {
        self.script_target = ScriptTarget::Device(device_id);
        if let Some(d) = self.devices.iter().find(|d| d.id == device_id) {
            if crate::os_icons::os_family(&d.os_name) != crate::os_icons::OsFamily::Windows && self.script_sel.is_none() {
                self.script_shell = "bash";
            }
        }
        self.go(crate::Page::Automation, cx);
        self.load_scripts(cx);
    }

    fn save_script(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let req = UpsertScriptRequest {
            name: self.script_name_in.read(cx).value().trim().to_string(),
            description: String::new(),
            shell: self.script_shell.to_string(),
            body: self.script_body_in.read(cx).value().to_string(),
            timeout_secs: Some(900),
            ..Default::default()
        };
        if req.name.is_empty() || req.body.trim().is_empty() {
            self.script_status = "Poné un nombre y el contenido del script.".into();
            cx.notify();
            return;
        }
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let sel = self.script_sel;
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let c = reqwest::blocking::Client::new();
                    let rb = match sel {
                        Some(id) => c.put(format!("{base}/api/v1/scripts/{id}")),
                        None => c.post(format!("{base}/api/v1/scripts")),
                    };
                    let r = rb.bearer_auth(tok).json(&req).send().map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(r.text().unwrap_or_default());
                    }
                    r.json::<ScriptDto>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(s) => {
                        this.script_sel = Some(s.id);
                        this.script_status = format!("Guardado: {}", s.name);
                        this.load_scripts(cx);
                    }
                    Err(e) => this.script_status = format!("No se pudo guardar: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete_script(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(auth), Some(id)) = (&self.auth, self.script_sel) else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        self.select_script(None, window, cx);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    let _ = reqwest::blocking::Client::new()
                        .delete(format!("{base}/api/v1/scripts/{id}"))
                        .bearer_auth(tok)
                        .send();
                })
                .await;
            this.update(cx, |this, cx| {
                this.script_status = "Script borrado".into();
                this.load_scripts(cx);
            })
            .ok();
        })
        .detach();
    }

    fn generate_script_with_ai(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let goal = self.script_goal_in.read(cx).value().trim().to_string();
        if goal.len() < 4 {
            self.script_status = "Escribí qué querés que haga el script (ej. \"actualizar Chrome\").".into();
            cx.notify();
            return;
        }
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let shell = self.script_shell.to_string();
        self.script_busy = true;
        self.script_status = "La IA está escribiendo el script…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(120))
                        .build()
                        .map_err(|e| e.to_string())?
                        .post(format!("{base}/api/v1/scripts/generate"))
                        .bearer_auth(tok)
                        .json(&GenerateScriptRequest { goal, shell })
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(r.text().unwrap_or_default());
                    }
                    r.json::<UpsertScriptRequest>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                this.script_busy = false;
                match res {
                    Ok(g) => {
                        this.script_generated = Some(g);
                        this.script_status = "Listo: revisalo antes de guardarlo o ejecutarlo.".into();
                    }
                    Err(e) => this.script_status = format!("La IA no pudo generarlo: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn run_selected_script(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let (device_ids, group_id) = match self.script_target {
            ScriptTarget::Device(d) => (vec![d], None),
            ScriptTarget::Group(g) => (Vec::new(), Some(g)),
            ScriptTarget::None => {
                self.script_status = "Elegí en qué equipo o grupo ejecutarlo.".into();
                cx.notify();
                return;
            }
        };
        let body = self.script_body_in.read(cx).value().to_string();
        if body.trim().is_empty() {
            self.script_status = "El script está vacío.".into();
            cx.notify();
            return;
        }
        let when = self.script_when;
        let (schedule_at, every_minutes) = if when == "now" {
            (None, None)
        } else {
            let Some(at) = next_local_time(&self.script_time_in.read(cx).value()) else {
                self.script_status = "Hora inválida: usá HH:MM (24 h).".into();
                cx.notify();
                return;
            };
            if self.script_sel.is_none() {
                self.script_status = "Para programarlo, guardá primero el script.".into();
                cx.notify();
                return;
            }
            (Some(at), Some(match when { "daily" => 1440, "weekly" => 10080, _ => 0 }))
        };
        let req = RunScriptRequest {
            script_id: self.script_sel,
            name: Some(self.script_name_in.read(cx).value().trim().to_string()).filter(|s| !s.is_empty()),
            shell: Some(self.script_shell.to_string()),
            body: if self.script_sel.is_some() { None } else { Some(body) },
            device_ids,
            group_id,
            schedule_at,
            every_minutes,
            ..Default::default()
        };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        self.script_status = if schedule_at.is_some() { "Programando…".into() } else { "Ejecutando…".into() };
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::new()
                        .post(format!("{base}/api/v1/scripts/run"))
                        .bearer_auth(tok)
                        .json(&req)
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(r.text().unwrap_or_default());
                    }
                    r.json::<serde_json::Value>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(v) => {
                        if v.get("scheduled").and_then(|x| x.as_bool()) == Some(true) {
                            this.script_status = "Programado. Lo ves abajo en Programaciones.".into();
                        } else {
                            this.script_status = "En marcha: el resultado de cada equipo aparece abajo.".into();
                            if let Some(id) = v.get("run_id").and_then(|x| x.as_str()).and_then(|s| Uuid::parse_str(s).ok()) {
                                this.open_script_run(id, cx);
                            }
                        }
                        this.load_scripts(cx);
                    }
                    Err(e) => this.script_status = format!("No se pudo ejecutar: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn delete_schedule(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .spawn(async move {
                    let _ = reqwest::blocking::Client::new()
                        .delete(format!("{base}/api/v1/script-schedules/{id}"))
                        .bearer_auth(tok)
                        .send();
                })
                .await;
            this.update(cx, |this, cx| this.load_scripts(cx)).ok();
        })
        .detach();
    }

    fn target_label(&self) -> (IconName, String) {
        match self.script_target {
            ScriptTarget::Device(d) => (
                IconName::Monitor,
                self.devices.iter().find(|x| x.id == d).map(|x| x.hostname.clone()).unwrap_or_else(|| "Equipo".into()),
            ),
            ScriptTarget::Group(g) => (
                IconName::Folder,
                self.groups.iter().find(|x| x.id == g).map(|x| format!("Grupo {}", x.name)).unwrap_or_else(|| "Grupo".into()),
            ),
            ScriptTarget::None => (IconName::Crosshair, "Elegí equipo o grupo".into()),
        }
    }

    /// Sección "Scripts y automatizaciones" de la página Automatización.
    pub fn render_scripts_section(&mut self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let sel = self.script_sel;

        // --- Biblioteca ---
        let mut lib = card(p).flex().flex_col().gap(px(2.)).p(px(8.)).w(px(250.)).flex_none().child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(6.))
                .pb(px(4.))
                .child(div().text_sm().font_semibold().child("Biblioteca"))
                .child(icon_btn_sm("scr-new", IconName::Plus, "Nuevo script", sel.is_none(), p).on_click(cx.listener(
                    |this, _, window, cx| this.select_script(None, window, cx),
                ))),
        );
        if self.scripts.is_empty() {
            lib = lib.child(
                div()
                    .px(px(6.))
                    .py_2()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("Todavía no hay scripts. Escribí uno o pedíselo a la IA."),
            );
        }
        for s in self.scripts.clone() {
            let on = sel == Some(s.id);
            let sc = s.clone();
            lib = lib.child(
                div()
                    .id(SharedString::from(format!("scr-{}", s.id)))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(34.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(on, |d| d.bg(rgb(p.active)))
                    .hover(|d| d.bg(rgb(p.raised)))
                    .child(
                        Icon::new(if s.shell == "bash" { IconName::SquareTerminal } else { IconName::FileCode })
                            .size(px(15.))
                            .text_color(rgb(if on { p.accent } else { p.muted })),
                    )
                    .child(div().flex_1().min_w_0().truncate().text_sm().child(s.name.clone()))
                    .on_click(cx.listener(move |this, _, window, cx| this.select_script(Some(sc.clone()), window, cx))),
            );
        }

        // --- Editor ---
        let shell_seg = div().flex().gap(px(4.)).p(px(3.)).rounded(px(10.)).bg(rgb(p.raised)).children(SHELLS.iter().map(
            |(k, l)| {
                let on = self.script_shell == *k;
                let kk: &'static str = k;
                div()
                    .id(SharedString::from(format!("scr-sh-{k}")))
                    .px(px(10.))
                    .h(px(28.))
                    .flex()
                    .items_center()
                    .rounded(px(8.))
                    .cursor_pointer()
                    .text_xs()
                    .font_medium()
                    .text_color(rgb(if on { p.text } else { p.muted }))
                    .when(on, |d| d.bg(rgb(p.canvas)).shadow_sm())
                    .child(*l)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.script_shell = kk;
                        cx.notify();
                    }))
            },
        ));
        let (t_icon, t_label) = self.target_label();
        let when = self.script_when;
        let target_list = self.script_drop.filter(|d| *d == "target").map(|_| {
            let mut l = drop_list("scr-target-list", 220., p);
            for g in self.groups.clone() {
                let gid = g.id;
                l = l.child(
                    drop_item(
                        SharedString::from(format!("scr-tg-{gid}")),
                        format!("Grupo {}", g.name),
                        self.script_target == ScriptTarget::Group(gid),
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.script_target = ScriptTarget::Group(gid);
                        this.script_drop = None;
                        cx.notify();
                    })),
                );
            }
            for d in self.devices.clone() {
                let did = d.id;
                l = l.child(
                    drop_item(
                        SharedString::from(format!("scr-td-{did}")),
                        format!("{} · {}", d.hostname, crate::os_icons::os_label_short(&d.os_name)),
                        self.script_target == ScriptTarget::Device(did),
                        p,
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.script_target = ScriptTarget::Device(did);
                        this.script_drop = None;
                        cx.notify();
                    })),
                );
            }
            l
        });
        let when_list = self.script_drop.filter(|d| *d == "when").map(|_| {
            drop_list("scr-when-list", 200., p).children(WHEN.iter().map(|(k, l)| {
                let kk: &'static str = k;
                drop_item(SharedString::from(format!("scr-w-{k}")), *l, when == *k, p).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.script_when = kk;
                        this.script_drop = None;
                        cx.notify();
                    },
                ))
            }))
        });

        let generated = self.script_generated.clone();
        let editor = card(p)
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_3()
            .p(px(16.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(Input::new(&self.script_goal_in).flex_1().min_w_0())
                    .child(
                        primary_btn(
                            "scr-ai",
                            Some(IconName::Sparkles),
                            if self.script_busy { "Escribiendo…" } else { "Generar con IA" },
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.generate_script_with_ai(cx))),
                    ),
            )
            .when_some(generated, |d, g| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .p(px(10.))
                        .rounded(px(10.))
                        .border_1()
                        .border_color(rgb(p.accent))
                        .bg(rgb(p.active))
                        .child(Icon::new(IconName::Sparkles).size(px(15.)).text_color(rgb(p.accent)))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .child(format!("La IA propone «{}». {}", g.name, g.description)),
                        )
                        .child(ghost_btn("scr-ai-use", Some(IconName::Check), "Usar", p).on_click(cx.listener(
                            move |this, _, window, cx| {
                                let g = g.clone();
                                this.script_sel = None;
                                this.script_shell = SHELLS.iter().find(|(k, _)| *k == g.shell).map(|(k, _)| *k).unwrap_or("powershell");
                                this.script_name_in.update(cx, |st, cx| st.set_value(g.name.clone(), window, cx));
                                this.script_body_in.update(cx, |st, cx| st.set_value(g.body.clone(), window, cx));
                                this.script_generated = None;
                                cx.notify();
                            },
                        )))
                        .child(icon_btn_sm("scr-ai-drop", IconName::X, "Descartar", false, p).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.script_generated = None;
                                cx.notify();
                            },
                        ))),
                )
            })
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(field_label("Nombre", p))
                            .child(Input::new(&self.script_name_in).w_full()),
                    )
                    .child(div().flex().flex_col().gap(px(5.)).child(field_label("Intérprete", p)).child(shell_seg)),
            )
            .child(
                div()
                    .font_family(MONO)
                    .text_xs()
                    .child(Textarea::new(&self.script_body_in).h(px(200.))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(ghost_btn("scr-save", Some(IconName::Save), "Guardar", p).on_click(cx.listener(
                        |this, _, _, cx| this.save_script(cx),
                    )))
                    .when(sel.is_some(), |d| {
                        d.child(icon_btn_sm("scr-del", IconName::Trash, "Borrar script", false, p).on_click(cx.listener(
                            |this, _, window, cx| this.delete_script(window, cx),
                        )))
                    })
                    .child(div().flex_1())
                    .child(
                        drop_btn("scr-target", t_icon, t_label, self.script_drop == Some("target"), p)
                            .w(px(220.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.script_drop = if this.script_drop == Some("target") { None } else { Some("target") };
                                cx.notify();
                            })),
                    )
                    .child(
                        drop_btn("scr-when", IconName::Clock, when_label(when), self.script_drop == Some("when"), p)
                            .w(px(160.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.script_drop = if this.script_drop == Some("when") { None } else { Some("when") };
                                cx.notify();
                            })),
                    )
                    .when(when != "now", |d| d.child(Input::new(&self.script_time_in).w(px(80.))))
                    .child(
                        primary_btn(
                            "scr-run",
                            Some(if when == "now" { IconName::Play } else { IconName::CalendarClock }),
                            if when == "now" { "Ejecutar" } else { "Programar" },
                            p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.run_selected_script(cx))),
                    ),
            )
            .when_some(target_list, |d, l| d.child(l))
            .when_some(when_list, |d, l| d.child(l))
            .when(!self.script_status.is_empty(), |d| {
                d.child(div().text_xs().text_color(rgb(p.muted)).child(self.script_status.clone()))
            });

        // --- Ejecuciones ---
        let mut runs = card(p).flex().flex_col().p(px(8.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .px(px(6.))
                .pb(px(4.))
                .child(div().text_sm().font_semibold().child("Ejecuciones"))
                .child(icon_btn_sm("scr-refresh", IconName::RefreshCw, "Actualizar", false, p).on_click(cx.listener(
                    |this, _, _, cx| this.load_scripts(cx),
                ))),
        );
        if self.script_runs.is_empty() {
            runs = runs.child(div().px(px(6.)).py_2().text_xs().text_color(rgb(p.muted)).child("Sin ejecuciones todavía."));
        }
        let open_id = self.script_run_open.as_ref().map(|r| r.id);
        for r in self.script_runs.clone().into_iter().take(12) {
            let rid = r.id;
            let (icon, col) = if r.pending > 0 {
                (IconName::LoaderCircle, p.accent)
            } else if r.failed > 0 {
                (IconName::CircleAlert, p.warning)
            } else {
                (IconName::CircleCheck, p.success)
            };
            runs = runs.child(
                div()
                    .id(SharedString::from(format!("run-{rid}")))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(38.))
                    .px(px(8.))
                    .rounded(px(8.))
                    .cursor_pointer()
                    .when(open_id == Some(rid), |d| d.bg(rgb(p.active)))
                    .hover(|d| d.bg(rgb(p.raised)))
                    .child(Icon::new(icon).size(px(16.)).text_color(rgb(col)))
                    .child(div().w(px(200.)).flex_none().truncate().text_sm().font_medium().child(r.script_name.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(rgb(p.muted)).child(r.target_label.clone()))
                    .child(div().text_xs().text_color(rgb(p.muted)).child(format!(
                        "{} ok · {} con error{}",
                        r.ok,
                        r.failed,
                        if r.pending > 0 { format!(" · {} en curso", r.pending) } else { String::new() }
                    )))
                    .child(
                        div()
                            .w(px(90.))
                            .text_right()
                            .font_family(MONO)
                            .text_xs()
                            .text_color(rgb(p.faint))
                            .child(r.created_at.with_timezone(&Local).format("%d/%m %H:%M").to_string()),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.script_run_open.as_ref().map(|x| x.id) == Some(rid) {
                            this.script_run_open = None;
                            cx.notify();
                        } else {
                            this.open_script_run(rid, cx);
                        }
                    })),
            );
            if open_id == Some(rid) {
                if let Some(detail) = self.script_run_open.clone() {
                    let mut box_ = div().flex().flex_col().gap(px(6.)).ml(px(34.)).mb_2().p(px(10.)).rounded(px(10.)).bg(rgb(p.raised));
                    for res in detail.results {
                        let (fg, bg) = match res.status.as_str() {
                            "ok" => (p.success, p.badge_ok_bg),
                            "failed" | "offline" => (p.warning, p.warn_soft),
                            _ => (p.muted, p.canvas),
                        };
                        let label = match res.status.as_str() {
                            "ok" => "OK",
                            "failed" => "Error",
                            "offline" => "Desconectado",
                            "skipped" => "Omitido",
                            "running" => "Ejecutando",
                            _ => "En cola",
                        };
                        let out = if res.stderr.trim().is_empty() { res.stdout.clone() } else { format!("{}\n{}", res.stdout, res.stderr) };
                        let out: String = out.trim().chars().take(600).collect();
                        box_ = box_.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(3.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(div().text_sm().font_medium().child(res.hostname.clone()))
                                        .child(status_pill(label, fg, bg))
                                        .when_some(res.exit_code, |d, c| {
                                            d.child(div().font_family(MONO).text_xs().text_color(rgb(p.faint)).child(format!("código {c}")))
                                        }),
                                )
                                .when(!out.is_empty(), |d| {
                                    d.child(div().font_family(MONO).text_xs().text_color(rgb(p.muted)).child(out))
                                }),
                        );
                    }
                    runs = runs.child(box_);
                }
            }
        }

        // --- Programaciones ---
        let mut sch = card(p).flex().flex_col().p(px(8.)).child(
            div().px(px(6.)).pb(px(4.)).text_sm().font_semibold().child("Programaciones"),
        );
        if self.script_schedules.is_empty() {
            sch = sch.child(
                div()
                    .px(px(6.))
                    .py_2()
                    .text_xs()
                    .text_color(rgb(p.muted))
                    .child("Nada programado. Elegí \"Todos los días\" o \"Cada semana\" al ejecutar un script guardado."),
            );
        }
        for s in self.script_schedules.clone() {
            let sid = s.id;
            sch = sch.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(36.))
                    .px(px(8.))
                    .child(Icon::new(IconName::CalendarClock).size(px(16.)).text_color(rgb(if s.enabled { p.accent } else { p.faint })))
                    .child(div().w(px(200.)).flex_none().truncate().text_sm().child(s.script_name.clone()))
                    .child(div().flex_1().min_w_0().truncate().text_xs().text_color(rgb(p.muted)).child(s.target_label.clone()))
                    .child(div().text_xs().text_color(rgb(p.muted)).child(if s.enabled {
                        format!(
                            "{} · próxima {}",
                            every_label(s.every_minutes),
                            s.next_run_at.with_timezone(&Local).format("%d/%m %H:%M")
                        )
                    } else {
                        "terminada".into()
                    }))
                    .child(icon_btn_sm(SharedString::from(format!("sch-del-{sid}")), IconName::Trash, "Borrar programación", false, p)
                        .on_click(cx.listener(move |this, _, _, cx| this.delete_schedule(sid, cx)))),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_head(IconName::FileCode, "Scripts y automatizaciones", p))
            .child(div().flex().items_start().gap_3().child(lib).child(editor))
            .child(runs)
            .child(sch)
    }
}

/// Crea los campos de la sección (necesitan ventana).
pub fn new_inputs(window: &mut Window, cx: &mut Context<Client>) -> (Entity<InputState>, Entity<TextareaState>, Entity<InputState>, Entity<InputState>) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder("Nombre del script"));
    let body = cx.new(|cx| TextareaState::new(window, cx).placeholder("# Escribí el script acá"));
    let goal = cx.new(|cx| InputState::new(window, cx).placeholder("¿Qué querés automatizar? Ej.: actualizar Chrome en silencio"));
    let time = cx.new(|cx| InputState::new(window, cx).placeholder("HH:MM").default_value("03:00"));
    (name, body, goal, time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn local_times() {
        assert!(next_local_time("03:00").is_some());
        assert!(next_local_time("24:00").is_none());
        assert!(next_local_time("abc").is_none());
        let t = next_local_time("23:59").unwrap();
        assert!(t > chrono::Utc::now());
        assert_eq!(every_label(1440), "todos los días");
    }
}
