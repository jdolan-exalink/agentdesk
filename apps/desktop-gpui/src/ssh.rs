//! Servidores Linux: SSH por el relay y comando de instalación del agente.
//!
//! SSH: el servidor abre una sesión de relay de tipo túnel y le pide al agente
//! que se una como host (conecta 127.0.0.1:22 del servidor). Acá escuchamos en
//! 127.0.0.1:<puerto libre>, nos unimos al relay como visor y abrimos la
//! terminal con `ssh -p <puerto> usuario@127.0.0.1`. Funciona detrás de NAT y
//! sin abrir puertos; el tráfico SSH ya va cifrado de punta a punta.

use crate::ai_config::{drop_btn, drop_item, drop_list, field_label};
use crate::theme::Palette;
use crate::ui::*;
use crate::Client;
use agentdesk_protocol::{AgentInstallRequest, AgentInstallResponse, SshTunnelResponse};
use futures_util::{SinkExt, StreamExt};
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt;
use gpui_kit::component::input::Input;
use gpui_kit::component::Icon;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

fn ws_base(server: &str) -> String {
    if let Some(rest) = server.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = server.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        server.to_string()
    }
}

/// Usuario SSH válido (sin espacios ni caracteres de shell).
pub fn valid_ssh_user(u: &str) -> bool {
    !u.is_empty() && u.len() <= 32 && u.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

/// Escucha en 127.0.0.1:0 y, cuando el cliente SSH se conecta, lo une al relay.
/// Al terminar, `on_end` corre en el hilo del túnel.
fn spawn_tunnel(ws_url: String, on_end: impl FnOnce() + Send + 'static) -> anyhow::Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    listener.set_nonblocking(true)?;
    let port = listener.local_addr()?.port();
    std::thread::Builder::new().name("ssh-tunnel".into()).spawn(move || {
        let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
            Ok(rt) => rt,
            Err(_) => return on_end(),
        };
        let _ = rt.block_on(async move {
            let l = tokio::net::TcpListener::from_std(listener)?;
            // La terminal tarda un poco en abrir; si nadie se conecta, se cierra.
            let (tcp, _) = tokio::time::timeout(Duration::from_secs(120), l.accept()).await??;
            drop(l);
            let _ = tcp.set_nodelay(true);
            let (ws, _) = tokio_tungstenite::connect_async(ws_url.as_str()).await?;
            let (mut wtx, mut wrx) = ws.split();
            let (mut tr, mut tw) = tcp.into_split();
            let up = async move {
                let mut buf = vec![0u8; 32 * 1024];
                loop {
                    let n = tr.read(&mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    wtx.send(Message::Binary(buf[..n].to_vec().into())).await?;
                }
                let _ = wtx.send(Message::Close(None)).await;
                anyhow::Ok(())
            };
            let down = async move {
                while let Some(m) = wrx.next().await {
                    match m? {
                        Message::Binary(b) => tw.write_all(&b).await?,
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                let _ = tw.shutdown().await;
                anyhow::Ok(())
            };
            tokio::select! { r = up => r?, r = down => r? }
            anyhow::Ok(())
        });
        on_end();
    })?;
    Ok(port)
}

/// Abre una terminal con el cliente OpenSSH de Windows apuntando al túnel.
fn open_terminal(port: u16, user: &str, code: &str, title: &str) -> anyhow::Result<()> {
    let ssh_args = vec![
        "-p".to_string(),
        port.to_string(),
        "-o".into(),
        format!("HostKeyAlias=agentdesk-{code}"),
        "-o".into(),
        "ServerAliveInterval=30".into(),
        format!("{user}@127.0.0.1"),
    ];
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let has = |exe: &str| {
            std::process::Command::new("where")
                .arg(exe)
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if !has("ssh") {
            anyhow::bail!("falta el cliente SSH de Windows (Configuración › Aplicaciones › Características opcionales › Cliente OpenSSH)");
        }
        // Preferimos WezTerm (GPU, copiar/pegar, pestañas) y si no Windows Terminal.
        if has("wezterm") {
            std::process::Command::new("wezterm")
                .args(["start", "--", "ssh"])
                .args(&ssh_args)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
        } else if has("wt") {
            std::process::Command::new("wt")
                .args(["-w", "new", "--title", title, "ssh"])
                .args(&ssh_args)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
        } else {
            std::process::Command::new("cmd")
                .args(["/C", "start", title, "ssh"])
                .args(&ssh_args)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()?;
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = title;
        std::process::Command::new("x-terminal-emulator").arg("-e").arg("ssh").args(&ssh_args).spawn()?;
        Ok(())
    }
}

impl Client {
    pub fn open_ssh_prompt(&mut self, device_id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        let Some(d) = self.devices.iter().find(|d| d.id == device_id).cloned() else { return };
        let user = self.cfg.ssh_users.get(&device_id.to_string()).cloned().unwrap_or_else(|| "root".into());
        self.ssh_user_in = cx.new(|cx| {
            gpui_kit::component::input::InputState::new(window, cx)
                .placeholder("usuario (ej. root)")
                .default_value(user)
        });
        self.ssh_status.clear();
        self.ssh_prompt = Some((device_id, d.hostname));
        cx.notify();
    }

}

/// Huellas SSH conocidas (código del equipo → SHA256), en su propio archivo.
fn known_hosts_path() -> std::path::PathBuf {
    crate::config::DesktopConfig::config_path().with_file_name("ssh_known_hosts.json")
}

pub fn known_fingerprint(code: &str) -> Option<String> {
    let raw = std::fs::read_to_string(known_hosts_path()).ok()?;
    let map: std::collections::HashMap<String, String> = serde_json::from_str(&raw).ok()?;
    map.get(code).cloned()
}

pub fn remember_fingerprint(code: &str, fp: &str) {
    let path = known_hosts_path();
    let mut map: std::collections::HashMap<String, String> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|r| serde_json::from_str(&r).ok())
        .unwrap_or_default();
    map.insert(code.to_string(), fp.to_string());
    if let Ok(txt) = serde_json::to_string_pretty(&map) {
        let _ = std::fs::write(path, txt);
    }
}

impl Client {
    /// Abre la terminal SSH integrada como pestaña (la opción por defecto).
    fn start_ssh_tab(&mut self, cx: &mut Context<Self>) {
        let Some((device_id, hostname)) = self.ssh_prompt.clone() else { return };
        let Some(auth) = &self.auth else { return };
        let user = self.ssh_user_in.read(cx).value().trim().to_string();
        if !valid_ssh_user(&user) {
            self.ssh_status = "Usuario inválido (solo letras, números, punto, guion y guion bajo).".into();
            cx.notify();
            return;
        }
        self.cfg.ssh_users.insert(device_id.to_string(), user.clone());
        let _ = self.cfg.save(&self.config_path);
        let code = self.devices.iter().find(|d| d.id == device_id).map(|d| d.public_code.clone()).unwrap_or_default();
        let launch = crate::ssh_term::SshLaunch {
            device_id,
            hostname,
            public_code: code.clone(),
            user,
            device_password: Some(self.ssh_pw_in.read(cx).value().trim().to_string()).filter(|p| !p.is_empty()),
            server_url: self.base_url(cx),
            auth_token: auth.token.clone(),
            dark: self.dark,
            known_fingerprint: known_fingerprint(&code),
            on_fingerprint: std::sync::Arc::new(|code: String, fp: String| remember_fingerprint(&code, &fp)),
        };
        self.ssh_prompt = None;
        self.open_ssh_tab(launch, cx);
        cx.notify();
    }
}

impl Client {
    fn start_ssh(&mut self, cx: &mut Context<Self>) {
        let Some((device_id, hostname)) = self.ssh_prompt.clone() else { return };
        let Some(auth) = &self.auth else { return };
        let user = self.ssh_user_in.read(cx).value().trim().to_string();
        if !valid_ssh_user(&user) {
            self.ssh_status = "Usuario inválido (solo letras, números, punto, guion y guion bajo).".into();
            cx.notify();
            return;
        }
        self.cfg.ssh_users.insert(device_id.to_string(), user.clone());
        let _ = self.cfg.save(&self.config_path);
        let device_password = Some(self.ssh_pw_in.read(cx).value().trim().to_string()).filter(|p| !p.is_empty());
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        self.ssh_status = "Abriendo el túnel…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::builder()
                        .timeout(Duration::from_secs(20))
                        .build()
                        .map_err(|e| e.to_string())?
                        .post(format!("{base}/api/v1/devices/{device_id}/ssh"))
                        .bearer_auth(&tok)
                        .json(&serde_json::json!({ "device_password": device_password }))
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        let t = r.text().unwrap_or_default();
                        let msg = serde_json::from_str::<serde_json::Value>(&t)
                            .ok()
                            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
                            .unwrap_or(t);
                        if msg.contains("device_password_required") {
                            return Err("este servidor tiene contraseña de acceso: escribila abajo".into());
                        }
                        return Err(msg);
                    }
                    let t: SshTunnelResponse = r.json().map_err(|e| e.to_string())?;
                    let url = format!("{}{}?role=viewer&token={}", ws_base(&base), t.relay_path, t.viewer_relay_token);
                    let sid = t.session_id;
                    let (b2, tok2) = (base.clone(), tok.clone());
                    let port = spawn_tunnel(url, move || {
                        let _ = reqwest::blocking::Client::new()
                            .post(format!("{b2}/api/v1/sessions/{sid}/terminate"))
                            .bearer_auth(tok2)
                            .send();
                    })
                    .map_err(|e| e.to_string())?;
                    open_terminal(port, &user, &t.public_code, &format!("SSH · {hostname}")).map_err(|e| e.to_string())?;
                    Ok::<_, String>(())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.ssh_prompt = None;
                        this.connect_status = "SSH abierto en una terminal nueva".into();
                        this.load_sessions(cx);
                    }
                    Err(e) => this.ssh_status = format!("No se pudo abrir SSH: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn render_ssh_popup(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let (_, hostname) = self.ssh_prompt.clone()?;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0066))
                .child(
                    div()
                        .id("ssh-popup")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w(px(400.))
                        .p(px(20.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.panel))
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Icon::new(IconName::SquareTerminal).size(px(18.)).text_color(rgb(p.accent)))
                                .child(div().flex_1().min_w_0().truncate().text_base().font_semibold().child(format!("SSH · {hostname}")))
                                .child(icon_btn_sm("ssh-close", IconName::X, "Cerrar", false, p).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.ssh_prompt = None;
                                        cx.notify();
                                    },
                                ))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(rgb(p.muted))
                                .child("Se abre una terminal conectada por el relay de AgentDesk; no hace falta abrir puertos."),
                        )
                        .child(div().flex().flex_col().gap(px(5.)).child(field_label("Usuario", p)).child(Input::new(&self.ssh_user_in).w_full()))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(field_label("Contraseña del servidor (la que se fijó al instalar el agente)", p))
                                .child(Input::new(&self.ssh_pw_in).w_full().mask_toggle()),
                        )
                        .when(!self.ssh_status.is_empty(), |d| {
                            d.child(div().text_xs().text_color(rgb(p.muted)).child(self.ssh_status.clone()))
                        })
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(ghost_btn("ssh-cancel", None, "Cancelar", p).on_click(cx.listener(|this, _, _, cx| {
                                    this.ssh_prompt = None;
                                    cx.notify();
                                })))
                                .child(
                                    ghost_btn("ssh-ext", Some(IconName::ExternalLink), "En WezTerm", p)
                                        .tooltip(tip("Abrir con la terminal del sistema (WezTerm o Windows Terminal)"))
                                        .on_click(cx.listener(|this, _, _, cx| this.start_ssh(cx))),
                                )
                                .child(
                                    primary_btn("ssh-go", Some(IconName::SquareTerminal), "Abrir terminal", p)
                                        .on_click(cx.listener(|this, _, _, cx| this.start_ssh_tab(cx))),
                                ),
                        ),
                ),
        )
    }

    /// Abre el popup del comando de instalación (grupo destino opcional).
    pub fn open_agent_install(&mut self, group_id: Option<Uuid>, cx: &mut Context<Self>) {
        self.agent_install_open = true;
        self.agent_install = None;
        self.agent_install_status.clear();
        self.agent_install_group = group_id;
        self.agent_install_known = self.devices.iter().filter(|d| d.kind == "server").map(|d| d.id).collect();
        self.request_agent_install(cx);
        self.poll_new_servers(cx);
    }

    /// Mientras el popup está abierto, refresca equipos cada 4 s para mostrar
    /// el servidor apenas termina la instalación.
    fn poll_new_servers(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_secs(4)).await;
            let open = this
                .update(cx, |this, cx| {
                    if this.agent_install_open {
                        this.load_devices(cx);
                    }
                    this.agent_install_open
                })
                .unwrap_or(false);
            if !open {
                break;
            }
        })
        .detach();
    }

    /// Agrega a la carpeta elegida un servidor que ya tiene el agente (por su ID).
    fn assign_linux_by_id(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let cid = self.agent_assign_id_in.read(cx).value().trim().to_string();
        if cid.is_empty() {
            self.agent_install_status = "Escribí el ID que muestra el servidor (agentdesk-agent id).".into();
            cx.notify();
            return;
        }
        let gid = self.agent_install_group;
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        self.agent_install_status = "Agregando…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::new()
                        .post(format!("{base}/api/v1/devices/assign"))
                        .bearer_auth(tok)
                        .json(&serde_json::json!({ "connection_id": cid, "group_id": gid }))
                        .send()
                        .map_err(|e| e.to_string())?;
                    if r.status().is_success() {
                        Ok(())
                    } else {
                        let body = r.text().unwrap_or_default();
                        Err(serde_json::from_str::<serde_json::Value>(&body)
                            .ok()
                            .and_then(|v| v.get("error")?.as_str().map(str::to_owned))
                            .unwrap_or(body))
                    }
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(()) => {
                        this.agent_install_status = "Servidor agregado a la carpeta.".into();
                        if let Some(g) = gid {
                            this.expanded_groups.insert(g);
                        }
                        this.load_devices(cx);
                    }
                    Err(e) => this.agent_install_status = format!("No se pudo agregar: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn new_servers(&self) -> Vec<agentdesk_protocol::DeviceDto> {
        self.devices
            .iter()
            .filter(|d| d.kind == "server" && !self.agent_install_known.contains(&d.id))
            .cloned()
            .collect()
    }

    fn request_agent_install(&mut self, cx: &mut Context<Self>) {
        let Some(auth) = &self.auth else { return };
        let base = self.base_url(cx);
        let tok = auth.token.clone();
        let group_id = self.agent_install_group;
        self.agent_install_status = "Generando comando…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let res = cx
                .background_executor()
                .spawn(async move {
                    let r = reqwest::blocking::Client::new()
                        .post(format!("{base}/api/v1/agent-install"))
                        .bearer_auth(tok)
                        .json(&AgentInstallRequest { group_id })
                        .send()
                        .map_err(|e| e.to_string())?;
                    if !r.status().is_success() {
                        return Err(r.text().unwrap_or_default());
                    }
                    r.json::<AgentInstallResponse>().map_err(|e| e.to_string())
                })
                .await;
            this.update(cx, |this, cx| {
                match res {
                    Ok(r) => {
                        this.agent_install_status = if r.available {
                            format!("Vale {} h y sirve para hasta {} servidores.", r.expires_hours, r.max_uses)
                        } else {
                            "El servidor todavía no tiene publicado el agente Linux.".into()
                        };
                        this.agent_install = Some(r);
                    }
                    Err(e) => this.agent_install_status = format!("No se pudo generar: {e}"),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn render_agent_install_popup(&mut self, p: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if !self.agent_install_open {
            return None;
        }
        let cmd = self.agent_install.as_ref().map(|r| r.curl.clone());
        let group_name = self
            .agent_install_group
            .and_then(|g| self.groups.iter().find(|x| x.id == g))
            .map(|g| g.name.clone())
            .unwrap_or_else(|| "Sin grupo".into());
        let new_servers = self.new_servers();
        let waiting = new_servers.is_empty() && self.agent_install.as_ref().is_some_and(|r| r.available);
        let drop_open = self.agent_install_group_drop;
        let mut groups_list = None;
        if drop_open {
            let mut l = drop_list("ai-grp-list", 180., p).child(
                drop_item("ai-grp-none", "Sin grupo", self.agent_install_group.is_none(), p).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.agent_install_group = None;
                        this.agent_install_group_drop = false;
                        this.request_agent_install(cx);
                    },
                )),
            );
            for g in self.groups.clone() {
                let gid = g.id;
                l = l.child(
                    drop_item(SharedString::from(format!("ai-grp-{gid}")), g.name.clone(), self.agent_install_group == Some(gid), p)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.agent_install_group = Some(gid);
                            this.agent_install_group_drop = false;
                            this.request_agent_install(cx);
                        })),
                );
            }
            groups_list = Some(l);
        }
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(rgba(0x0000_0066))
                .child(
                    div()
                        .id("agent-install-popup")
                        .flex()
                        .flex_col()
                        .gap_3()
                        .w(px(560.))
                        .p(px(20.))
                        .rounded(px(14.))
                        .border_1()
                        .border_color(rgb(p.border))
                        .bg(rgb(p.panel))
                        .shadow_lg()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(Icon::new(IconName::SquareTerminal).size(px(18.)).text_color(rgb(p.accent)))
                                .child(div().flex_1().text_base().font_semibold().child("Agregar servidor Linux"))
                                .child(icon_btn_sm("agi-close", IconName::X, "Cerrar", false, p).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.agent_install_open = false;
                                        cx.notify();
                                    },
                                ))),
                        )
                        .child(div().text_xs().text_color(rgb(p.muted)).child(
                            "Pegá este comando en el servidor (Debian, Ubuntu, RHEL, Rocky, Alpine con systemd…). Instala el agente como servicio: estado, métricas, logs con IA, comandos y SSH sin abrir puertos.",
                        ))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(field_label("Grupo", p))
                                .child(
                                    drop_btn("agi-group", IconName::Folder, group_name, drop_open, p).on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.agent_install_group_drop = !this.agent_install_group_drop;
                                            cx.notify();
                                        },
                                    )),
                                ),
                        )
                        .when_some(groups_list, |d, l| d.child(l))
                        .child(
                            div()
                                .flex()
                                .items_start()
                                .gap_2()
                                .p(px(12.))
                                .rounded(px(10.))
                                .bg(rgb(p.raised))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .font_family(MONO)
                                        .text_xs()
                                        .text_color(rgb(p.text))
                                        .child(cmd.clone().unwrap_or_else(|| "…".into())),
                                )
                                .when_some(cmd, |d, c| {
                                    d.child(icon_btn_sm("agi-copy", IconName::Copy, "Copiar comando", false, p).on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(c.clone()));
                                            this.agent_install_status = "Comando copiado".into();
                                            cx.notify();
                                        }),
                                    ))
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(5.))
                                .child(field_label("¿Ya está instalado? Agregalo por su ID a la carpeta elegida", p))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(Input::new(&self.agent_assign_id_in).flex_1().min_w_0())
                                        .child(ghost_btn("agi-assign", Some(IconName::FolderInput), "Agregar", p).on_click(
                                            cx.listener(|this, _, _, cx| this.assign_linux_by_id(cx)),
                                        )),
                                ),
                        )
                        .children(new_servers.into_iter().map(|d| {
                            let did = d.id;
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .p(px(10.))
                                .rounded(px(10.))
                                .bg(rgb(p.badge_ok_bg))
                                .child(Icon::new(IconName::CircleCheck).size(px(16.)).text_color(rgb(p.success)))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_sm()
                                        .child(format!("{} se conectó · ID {} · {}", d.hostname, d.public_code, d.os_name)),
                                )
                                .child(ghost_btn(SharedString::from(format!("agi-see-{did}")), Some(IconName::ArrowRight), "Ver", p).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        this.agent_install_open = false;
                                        this.selected_device_id = Some(did);
                                        this.devices_filter = crate::shell::DevFilter::All;
                                        this.go(crate::Page::Devices, cx);
                                    }),
                                ))
                        }))
                        .when(waiting, |d| {
                            d.child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .text_color(rgb(p.muted))
                                    .child(Icon::new(IconName::LoaderCircle).size(px(14.)))
                                    .child("Esperando que el servidor se conecte… aparece acá solo cuando termine el comando."),
                            )
                        })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(div().flex_1().text_xs().text_color(rgb(p.faint)).child(self.agent_install_status.clone()))
                                .child(primary_btn("agi-done", Some(IconName::Check), "Listo", p).on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.agent_install_open = false;
                                        this.load_devices(cx);
                                        cx.notify();
                                    },
                                ))),
                        ),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn ssh_users() {
        assert!(valid_ssh_user("root"));
        assert!(valid_ssh_user("juan.dolan-2"));
        assert!(!valid_ssh_user("root; rm"));
        assert!(!valid_ssh_user(""));
        assert_eq!(ws_base("http://h:8080"), "ws://h:8080");
    }
}
