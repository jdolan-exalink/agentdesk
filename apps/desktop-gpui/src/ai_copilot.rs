//! Copiloto IA flotante dentro de la ventana de sesión (estilo Copilot):
//! conversa sobre el equipo conectado, puede mirar la pantalla, leer sus
//! logs y diagnósticos, y ejecutar en ese equipo los comandos que propone
//! (siempre con un clic del técnico). Sirve para sesiones Windows y para
//! servidores Linux (SSH).

use crate::theme::{Palette, DARK, LIGHT};
use crate::ui::*;
use agentdesk_protocol::{AiChatRequest, AiChatResponse, AiExecuteActionRequest, AiProposedActionDto, RmmCommandDto};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Duration;
use uuid::Uuid;

/// A qué equipo apunta el copiloto.
#[derive(Debug, Clone)]
pub enum CopilotTarget {
    Device(Uuid),
    /// Conexión por ID: se resuelve a un equipo gestionado la primera vez.
    ConnectionId(String),
}

#[derive(Debug, Clone)]
enum Msg {
    User(String),
    Ai { text: String, actions: Vec<AiProposedActionDto> },
    Result { title: String, ok: bool, output: String },
    Note(String),
}

pub struct Copilot {
    server_url: String,
    token: Option<String>,
    target: CopilotTarget,
    device_id: Option<Uuid>,
    label: String,
    linux: bool,
    dark: bool,
    pub visible: bool,
    minimized: bool,
    busy: bool,
    with_screen: bool,
    chat_session_id: Option<Uuid>,
    msgs: Vec<Msg>,
    input: Entity<InputState>,
    scroll: ScrollHandle,
}

impl Copilot {
    pub fn new(
        server_url: String,
        token: Option<String>,
        target: CopilotTarget,
        label: String,
        linux: bool,
        dark: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Pedile algo sobre este equipo…"));
        cx.subscribe_in(&input, window, |this, _, ev: &InputEvent, window, cx| {
            if matches!(ev, InputEvent::PressEnter { .. }) {
                this.send_typed(window, cx);
            }
        })
        .detach();
        let device_id = match &target {
            CopilotTarget::Device(d) => Some(*d),
            _ => None,
        };
        Self {
            server_url: server_url.trim_end_matches('/').to_string(),
            token,
            target,
            device_id,
            label,
            linux,
            dark,
            visible: true,
            minimized: false,
            busy: false,
            // En Windows mirar la pantalla ayuda mucho; en SSH no hay pantalla.
            with_screen: !linux,
            chat_session_id: None,
            msgs: vec![Msg::Note(if linux {
                "Puedo revisar logs, servicios y recursos del servidor, y ejecutar los comandos que te proponga cuando los apruebes.".into()
            } else {
                "Puedo ver la pantalla, revisar logs y diagnóstico del equipo, y ejecutar los comandos que te proponga cuando los apruebes.".into()
            })],
            input,
            scroll: ScrollHandle::new(),
        }
    }

    pub fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.visible && !self.minimized {
            self.visible = false;
        } else {
            self.visible = true;
            self.minimized = false;
        }
        cx.notify();
    }

    fn base(&self) -> String {
        self.server_url.clone()
    }

    /// Resuelve el equipo (para conexiones por ID) consultando la lista de equipos.
    fn resolve_device(base: &str, token: &str, target: &CopilotTarget) -> Option<Uuid> {
        match target {
            CopilotTarget::Device(d) => Some(*d),
            CopilotTarget::ConnectionId(cid) => {
                let norm: String = cid.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase();
                let devs: Vec<agentdesk_protocol::DeviceDto> = reqwest::blocking::Client::builder()
                    .timeout(Duration::from_secs(15))
                    .build()
                    .ok()?
                    .get(format!("{base}/api/v1/devices"))
                    .bearer_auth(token)
                    .send()
                    .ok()?
                    .json()
                    .ok()?;
                devs.into_iter()
                    .find(|d| {
                        d.public_code.chars().filter(|c| c.is_ascii_alphanumeric()).collect::<String>().to_uppercase() == norm
                    })
                    .map(|d| d.id)
            }
        }
    }

    fn send_typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.input.read(cx).value().trim().to_string();
        if text.is_empty() || self.busy {
            return;
        }
        self.input.update(cx, |st, cx| st.set_value("", window, cx));
        self.ask(text, None, cx);
    }

    fn ask(&mut self, prompt: String, diag_kind: Option<&'static str>, cx: &mut Context<Self>) {
        let Some(token) = self.token.clone() else {
            self.msgs.push(Msg::Note("Iniciá sesión en el cliente para usar AgentDesk AI.".into()));
            cx.notify();
            return;
        };
        self.msgs.push(Msg::User(prompt.clone()));
        self.busy = true;
        cx.notify();
        let base = self.base();
        let target = self.target.clone();
        let known = self.device_id;
        let with_screen = self.with_screen && !self.linux;
        let session = self.chat_session_id;
        let hint = if self.linux {
            "(Equipo: servidor Linux conectado por SSH; proponé comandos con shell \"bash\".)"
        } else {
            "(Equipo: Windows en sesión remota; proponé comandos con shell \"powershell\".)"
        };
        let full_prompt = format!("{hint}\n{prompt}");
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let device_id = known.or_else(|| Self::resolve_device(&base, &token, &target));
                    let r = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(150))
                        .build()
                        .map_err(|e| e.to_string())?
                        .post(format!("{base}/api/v1/ai/chat"))
                        .bearer_auth(&token)
                        .json(&AiChatRequest {
                            device_id,
                            ticket_id: None,
                            prompt: full_prompt,
                            include_diagnostics: device_id.is_some(),
                            include_screenshot: with_screen && device_id.is_some(),
                            chat_session_id: session,
                            model: None,
                            reasoning_effort: None,
                            diagnostic_kind: diag_kind.map(str::to_string),
                        })
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        let t = r.text().unwrap_or_default();
                        return Err(serde_json::from_str::<serde_json::Value>(&t)
                            .ok()
                            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                            .unwrap_or(t));
                    }
                    let a: AiChatResponse = r.json().map_err(|e| e.to_string())?;
                    Ok((device_id, a))
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok((did, a)) => {
                        this.device_id = this.device_id.or(did);
                        this.chat_session_id = a.chat_session_id.or(this.chat_session_id);
                        // Sacar el bloque JSON de acciones del texto visible.
                        let text = match a.reply.find("```agentdesk-actions") {
                            Some(i) => a.reply[..i].trim_end().to_string(),
                            None => a.reply.clone(),
                        };
                        this.msgs.push(Msg::Ai { text, actions: a.proposed_actions });
                    }
                    Err(e) => this.msgs.push(Msg::Note(format!("No pude consultar a la IA: {e}"))),
                }
                this.scroll.scroll_to_bottom();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn execute(&mut self, act: AiProposedActionDto, cx: &mut Context<Self>) {
        let (Some(token), Some(device_id)) = (self.token.clone(), self.device_id) else {
            self.msgs.push(Msg::Note("No sé a qué equipo gestionado corresponde esta conexión.".into()));
            cx.notify();
            return;
        };
        let base = self.base();
        let title = if act.title.is_empty() { act.command.clone() } else { act.title.clone() };
        self.busy = true;
        self.msgs.push(Msg::Note(format!("Ejecutando: {}", act.command)));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(120))
                        .build()
                        .map_err(|e| e.to_string())?
                        .post(format!("{base}/api/v1/ai/execute-action"))
                        .bearer_auth(token)
                        .json(&AiExecuteActionRequest {
                            device_id,
                            shell: act.shell.clone(),
                            command: act.command.clone(),
                            rationale: act.rationale.clone(),
                        })
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(r.text().unwrap_or_default());
                    }
                    r.json::<RmmCommandDto>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(r) => {
                        let out = if r.stderr.trim().is_empty() { r.stdout } else { format!("{}\n{}", r.stdout, r.stderr) };
                        this.msgs.push(Msg::Result {
                            title,
                            ok: r.exit_code == 0,
                            output: out.trim().chars().take(4000).collect(),
                        });
                    }
                    Err(e) => this.msgs.push(Msg::Result { title, ok: false, output: e }),
                }
                this.scroll.scroll_to_bottom();
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Pide a la IA que interprete el último resultado de un comando.
    fn explain_last(&mut self, cx: &mut Context<Self>) {
        let last = self.msgs.iter().rev().find_map(|m| match m {
            Msg::Result { title, output, .. } => Some(format!("Resultado de «{title}»:\n{output}")),
            _ => None,
        });
        if let Some(r) = last {
            self.ask(format!("{r}\n\nInterpretá este resultado y decime el próximo paso."), None, cx);
        }
    }
}

impl Render for Copilot {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p: Palette = if self.dark { DARK } else { LIGHT };
        if !self.visible {
            return div();
        }
        if self.minimized {
            return div().absolute().right(px(20.)).bottom(px(20.)).child(
                div()
                    .id("cop-bubble")
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(52.))
                    .rounded_full()
                    .bg(rgb(p.accent))
                    .text_color(rgb(0xFFFFFF))
                    .shadow_lg()
                    .cursor_pointer()
                    .child(Icon::new(IconName::Bot).size(px(24.)))
                    .tooltip(tip("Abrir el copiloto"))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.minimized = false;
                        cx.notify();
                    })),
            );
        }

        let chips: Vec<(&'static str, IconName, &'static str, Option<&'static str>)> = if self.linux {
            vec![
                ("cop-q-logs", IconName::ScrollText, "Revisar logs", Some("logs")),
                ("cop-q-health", IconName::Activity, "¿Está todo bien?", None),
                ("cop-q-disk", IconName::HardDrive, "Espacio en disco", None),
            ]
        } else {
            vec![
                ("cop-q-screen", IconName::ScanEye, "¿Qué hay en pantalla?", None),
                ("cop-q-logs", IconName::ScrollText, "Revisar logs", Some("logs")),
                ("cop-q-slow", IconName::Gauge, "¿Por qué está lento?", None),
            ]
        };

        let mut list = div()
            .id("cop-list")
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_h_0()
            .p(px(12.))
            .track_scroll(&self.scroll)
            .overflow_y_scroll();
        let last_result = self.msgs.iter().rposition(|m| matches!(m, Msg::Result { .. }));
        for (i, m) in self.msgs.clone().into_iter().enumerate() {
            list = list.child(match m {
                Msg::User(t) => div()
                    .flex()
                    .justify_end()
                    .child(div().max_w(px(280.)).px(px(12.)).py(px(8.)).rounded(px(12.)).bg(rgb(p.accent)).text_color(rgb(0xFFFFFF)).text_sm().child(t)),
                Msg::Note(t) => div().text_xs().text_color(rgb(p.muted)).child(t),
                Msg::Ai { text, actions } => {
                    let mut b = div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .px(px(12.))
                        .py(px(10.))
                        .rounded(px(12.))
                        .bg(rgb(p.raised))
                        .text_sm()
                        .child(text);
                    for (k, a) in actions.into_iter().enumerate() {
                        let a2 = a.clone();
                        let risky = a.risk_level.eq_ignore_ascii_case("high");
                        b = b.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .p(px(8.))
                                .rounded(px(9.))
                                .border_1()
                                .border_color(rgb(if risky { p.warning } else { p.border }))
                                .bg(rgb(p.canvas))
                                .child(div().text_xs().font_semibold().child(if a.title.is_empty() { "Acción propuesta".to_string() } else { a.title.clone() }))
                                .child(div().font_family(MONO).text_xs().text_color(rgb(p.muted)).child(a.command.clone()))
                                .when(!a.rationale.is_empty(), |d| d.child(div().text_xs().text_color(rgb(p.faint)).child(a.rationale.clone())))
                                .child(
                                    div().flex().justify_end().child(
                                        ghost_btn(SharedString::from(format!("cop-run-{i}-{k}")), Some(IconName::Play), if risky { "Ejecutar (riesgo alto)" } else { "Ejecutar" }, p)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if !this.busy {
                                                    this.execute(a2.clone(), cx);
                                                }
                                            })),
                                    ),
                                ),
                        );
                    }
                    b
                }
                Msg::Result { title, ok, output } => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .p(px(10.))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(rgb(if ok { p.success } else { p.warning }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(Icon::new(if ok { IconName::CircleCheck } else { IconName::CircleAlert }).size(px(14.)).text_color(rgb(if ok { p.success } else { p.warning })))
                            .child(div().flex_1().min_w_0().truncate().text_xs().font_semibold().child(title)),
                    )
                    .when(!output.is_empty(), |d| d.child(div().font_family(MONO).text_xs().text_color(rgb(p.muted)).child(output)))
                    .when(last_result == Some(i), |d| {
                        d.child(div().flex().justify_end().child(
                            ghost_btn(SharedString::from(format!("cop-explain-{i}")), Some(IconName::Sparkles), "Interpretar", p)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if !this.busy {
                                        this.explain_last(cx);
                                    }
                                })),
                        ))
                    }),
            });
        }
        if self.busy {
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(rgb(p.accent))
                    .child(Icon::new(IconName::LoaderCircle).size(px(14.)))
                    .child("Pensando…"),
            );
        }

        div().absolute().right(px(20.)).bottom(px(20.)).child(
            div()
                .id("copilot")
                .flex()
                .flex_col()
                .w(px(400.))
                .h(px(560.))
                .rounded(px(16.))
                .border_1()
                .border_color(rgb(p.border))
                .bg(rgb(p.panel))
                .text_color(rgb(p.text))
                .shadow_lg()
                .overflow_hidden()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .on_key_down(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px(px(14.))
                        .py(px(10.))
                        .border_b_1()
                        .border_color(rgb(p.border))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(30.))
                                .rounded_full()
                                .bg(rgb(p.active))
                                .text_color(rgb(p.accent))
                                .child(Icon::new(IconName::Bot).size(px(17.))),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .child(div().text_sm().font_semibold().child("Copiloto"))
                                .child(div().text_xs().text_color(rgb(p.muted)).truncate().child(self.label.clone())),
                        )
                        .when(!self.linux, |d| {
                            d.child(
                                icon_btn_sm(
                                    "cop-screen",
                                    IconName::ScanEye,
                                    if self.with_screen { "Mira la pantalla al responder (clic para no)" } else { "No mira la pantalla (clic para que sí)" },
                                    self.with_screen,
                                    p,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.with_screen = !this.with_screen;
                                    cx.notify();
                                })),
                            )
                        })
                        .child(icon_btn_sm("cop-new", IconName::SquarePen, "Nueva conversación", false, p).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.chat_session_id = None;
                                this.msgs.retain(|m| matches!(m, Msg::Note(_)));
                                this.msgs.truncate(1);
                                cx.notify();
                            },
                        )))
                        .child(icon_btn_sm("cop-min", IconName::Minus, "Minimizar", false, p).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.minimized = true;
                                cx.notify();
                            },
                        )))
                        .child(icon_btn_sm("cop-close", IconName::X, "Cerrar", false, p).on_click(cx.listener(
                            |this, _, _, cx| {
                                this.visible = false;
                                cx.notify();
                            },
                        ))),
                )
                .child(list)
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(6.))
                        .px(px(12.))
                        .pb(px(8.))
                        .children(chips.into_iter().map(|(id, icon, text, kind)| {
                            div()
                                .id(id)
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .h(px(28.))
                                .px(px(10.))
                                .rounded_full()
                                .border_1()
                                .border_color(rgb(p.border))
                                .cursor_pointer()
                                .text_xs()
                                .hover(|s| s.bg(rgb(p.raised)))
                                .child(Icon::new(icon).size(px(13.)).text_color(rgb(p.accent)))
                                .child(text)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if this.busy {
                                        return;
                                    }
                                    let prompt = match kind {
                                        Some("logs") => crate::LOGS_ANALYSIS_PROMPT.to_string(),
                                        _ => format!("{text} Revisalo en este equipo y decime qué hacer."),
                                    };
                                    if id == "cop-q-screen" {
                                        this.with_screen = true;
                                    }
                                    this.ask(prompt, kind, cx);
                                }))
                        })),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .p(px(10.))
                        .border_t_1()
                        .border_color(rgb(p.border))
                        .child(Input::new(&self.input).flex_1().min_w_0())
                        .child(icon_btn_sm("cop-mic", IconName::Mic, "Dictar (dictado de Windows)", false, p).on_click(cx.listener(
                            |this, _, window, cx| {
                                this.input.update(cx, |st, cx| st.focus(window, cx));
                                crate::ai_config::trigger_voice_typing();
                            },
                        )))
                        .child(
                            div()
                                .id("cop-send")
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(32.))
                                .rounded(px(9.))
                                .bg(rgb(p.accent))
                                .text_color(rgb(0xFFFFFF))
                                .cursor_pointer()
                                .child(Icon::new(IconName::SendHorizontal).size(px(16.)))
                                .on_click(cx.listener(|this, _, window, cx| this.send_typed(window, cx))),
                        ),
                ),
        )
    }
}

/// `agentdesk-desktop-gpui --copilot-demo [--linux]`: el copiloto con una charla de ejemplo, sin servidor.
pub fn run_copilot_demo(linux: bool) {
    struct Host {
        c: Entity<Copilot>,
    }
    impl Render for Host {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().relative().bg(rgb(0x0B0E14)).child(self.c.clone())
        }
    }
    gpui_kit::platform::application().with_assets(crate::os_icons::AppAssets).run(move |cx| {
        gpui_kit::init(cx);
        let opts = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, size(px(900.), px(700.)), cx))),
            ..Default::default()
        };
        let _ = cx.open_window(opts, move |window, cx| {
            let c = cx.new(|cx| {
                let mut c = Copilot::new(
                    "http://127.0.0.1:9".into(),
                    None,
                    CopilotTarget::ConnectionId("510000000".into()),
                    if linux { "SERVER01 (AD-106562)".into() } else { "ADM1 (510 000 000)".into() },
                    linux,
                    false,
                    window,
                    cx,
                );
                c.msgs.push(Msg::User("¿Por qué no imprime?".into()));
                c.msgs.push(Msg::Ai {
                    text: "La cola de impresión tiene 3 trabajos trabados y el servicio Spooler se reinició dos veces hoy. Conviene vaciar la cola y reiniciar el servicio.".into(),
                    actions: vec![AiProposedActionDto {
                        id: "a1".into(),
                        title: "Vaciar la cola y reiniciar Spooler".into(),
                        shell: "powershell".into(),
                        command: r"Stop-Service Spooler; Remove-Item C:\Windows\System32\spool\PRINTERS\* -Force; Start-Service Spooler".into(),
                        risk_level: "medium".into(),
                        rationale: "Libera los trabajos trabados sin reiniciar el equipo.".into(),
                    }],
                });
                c.msgs.push(Msg::Result { title: "Vaciar la cola y reiniciar Spooler".into(), ok: true, output: "Status: Running".into() });
                c
            });
            cx.new(|_| Host { c })
        });
    });
}
