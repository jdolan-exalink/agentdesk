//! Agente AgentDesk para servidores Linux.
//!
//! Sin pantalla: se registra como equipo `kind = "server"`, mantiene el canal
//! `/ws/agent`, responde diagnósticos (inventario, métricas, servicios, logs),
//! ejecuta comandos aprobados y abre túneles SSH por el relay (`OpenTunnel`):
//! se une como "host" y copia bytes entre el relay y 127.0.0.1:22.
//!
//! Archivos (todos solo root): /etc/agentdesk/agent.json (credenciales del
//! equipo) y /etc/agentdesk/agent-identity.key (clave ed25519).

use agentdesk_identity::DeviceIdentity;
use agentdesk_protocol::{AgentToServerMessage, EnrollDeviceRequest, EnrollDeviceResponse, ServerToAgentMessage};
use anyhow::{bail, Context};
use clap::{Parser, Subcommand};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;
use uuid::Uuid;

#[derive(Parser)]
#[command(name = "agentdesk-agent", version, about = "Agente AgentDesk para servidores Linux")]
struct Cli {
    /// Carpeta de configuración.
    #[arg(long, default_value = "/etc/agentdesk", global = true)]
    dir: PathBuf,
    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Da de alta este servidor con un token de AgentDesk.
    Enroll {
        #[arg(long)]
        server: String,
        #[arg(long, conflicts_with = "token_file")]
        token: Option<String>,
        #[arg(long)]
        token_file: Option<PathBuf>,
    },
    /// Corre el agente (lo usa el servicio systemd).
    Run,
    /// Muestra el servidor y el ID de este equipo.
    Status,
}

fn default_true() -> bool {
    true
}
fn default_ssh_port() -> u16 {
    22
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct AgentConfig {
    server_url: String,
    device_id: Option<Uuid>,
    device_token: Option<String>,
    public_code: Option<String>,
    /// Permite abrir SSH desde AgentDesk (túnel a 127.0.0.1:ssh_port).
    #[serde(default = "default_true")]
    allow_ssh: bool,
    #[serde(default = "default_ssh_port")]
    ssh_port: u16,
}

impl AgentConfig {
    fn path(dir: &Path) -> PathBuf {
        dir.join("agent.json")
    }

    fn load(dir: &Path) -> anyhow::Result<Self> {
        let raw = std::fs::read_to_string(Self::path(dir)).context("no hay configuración: corré `agentdesk-agent enroll`")?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn save(&self, dir: &Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(dir)?;
        let p = Self::path(dir);
        let tmp = p.with_extension("json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        restrict(&tmp);
        std::fs::rename(&tmp, &p)?;
        Ok(())
    }
}

/// Deja un archivo legible solo por su dueño (root).
fn restrict(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = p;
}

fn normalize_server_url(raw: &str) -> String {
    let t = raw.trim().trim_end_matches('/');
    if t.starts_with("http://") || t.starts_with("https://") {
        t.to_string()
    } else {
        format!("https://{t}")
    }
}

fn ws_base(server: &str) -> String {
    if let Some(rest) = server.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = server.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        server.to_string()
    }
}

/// "Ubuntu 24.04.1 LTS" (de /etc/os-release) o "Linux <kernel>".
fn os_pretty_name() -> String {
    if let Ok(s) = std::fs::read_to_string("/etc/os-release") {
        for line in s.lines() {
            if let Some(v) = line.strip_prefix("PRETTY_NAME=") {
                let v = v.trim().trim_matches('"');
                if !v.is_empty() {
                    return if v.to_ascii_lowercase().contains("linux") { v.to_string() } else { format!("{v} (Linux)") };
                }
            }
        }
    }
    "Linux".to_string()
}

fn host_name() -> String {
    hostname::get()
        .ok()
        .and_then(|s| s.into_string().ok())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "servidor-linux".into())
}

/// MACs (para Wake-on-LAN desde otros equipos) e IPv4 de la LAN.
fn lan_info() -> (Vec<String>, Vec<String>) {
    let mut macs = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/sys/class/net") {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if name == "lo" || name.starts_with("docker") || name.starts_with("veth") || name.starts_with("br-") {
                continue;
            }
            if let Ok(mac) = std::fs::read_to_string(e.path().join("address")) {
                let mac = mac.trim().to_ascii_uppercase();
                if !mac.is_empty() && mac != "00:00:00:00:00:00" {
                    macs.push(mac);
                }
            }
        }
    }
    let ips = std::process::Command::new("hostname")
        .arg("-I")
        .output()
        .ok()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter(|ip| ip.contains('.') && !ip.starts_with("127.") && !ip.starts_with("172.17."))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    (macs, ips)
}

fn rss_mb() -> f64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|kb| kb.parse::<f64>().ok())
        })
        .map(|kb| kb / 1024.0)
        .unwrap_or(0.0)
}

async fn enroll(dir: &Path, server: &str, token: String) -> anyhow::Result<()> {
    let server = normalize_server_url(server);
    let identity = DeviceIdentity::load_or_create(&dir.join("agent-identity.key"))?;
    restrict(&dir.join("agent-identity.key"));
    let (mac_addresses, lan_ips) = lan_info();
    let resp = reqwest::Client::new()
        .post(format!("{server}/api/v1/devices/enroll"))
        .json(&EnrollDeviceRequest {
            enrollment_token: Some(token),
            support_code: None,
            ed25519_pubkey: identity.public_key_hex(),
            hostname: host_name(),
            os_name: os_pretty_name(),
            os_arch: std::env::consts::ARCH.to_string(),
            agent_version: env!("CARGO_PKG_VERSION").to_string(),
            kind: "server".into(),
            screen_width: 0,
            screen_height: 0,
            private_mem_mb: rss_mb(),
            mac_addresses,
            lan_ips,
        })
        .send()
        .await
        .context("no pude conectar con el servidor AgentDesk")?;
    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        bail!("el servidor rechazó el alta ({code}): {body}");
    }
    let r: EnrollDeviceResponse = resp.json().await?;
    let mut cfg = AgentConfig::load(dir).unwrap_or_else(|_| AgentConfig { allow_ssh: true, ssh_port: 22, ..Default::default() });
    cfg.server_url = server;
    cfg.device_id = Some(r.device_id);
    cfg.device_token = Some(r.device_token);
    cfg.public_code = Some(r.public_code.clone());
    cfg.save(dir)?;
    println!("Alta correcta. ID de este servidor en AgentDesk: {}", r.public_code);
    Ok(())
}

fn run_diagnostic(kind: &str) -> serde_json::Value {
    match kind {
        "inventory" => agentdesk_rmm::collect_inventory(),
        "metrics" => agentdesk_rmm::collect_metrics(),
        "services" => agentdesk_rmm::collect_services(),
        "events" | "logs" => agentdesk_rmm::collect_logs(),
        "resources" => agentdesk_rmm::collect_hardware_resources(),
        _ => serde_json::json!({
            "inventory": agentdesk_rmm::collect_inventory(),
            "metrics": agentdesk_rmm::collect_metrics(),
            "services": agentdesk_rmm::collect_services(),
            "logs": agentdesk_rmm::collect_logs(),
        }),
    }
}

/// Copia bytes entre 127.0.0.1:`port` y el relay hasta que una punta cierre.
async fn run_tunnel(url: String, port: u16) -> anyhow::Result<()> {
    let tcp = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .with_context(|| format!("no hay nada escuchando en 127.0.0.1:{port}"))?;
    let _ = tcp.set_nodelay(true);
    let (ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.context("relay")?;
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
        while let Some(msg) = wrx.next().await {
            match msg? {
                Message::Binary(b) => tw.write_all(&b).await?,
                Message::Close(_) => break,
                _ => {}
            }
        }
        let _ = tw.shutdown().await;
        anyhow::Ok(())
    };
    tokio::select! {
        r = up => r?,
        r = down => r?,
    }
    Ok(())
}

async fn handle(msg: ServerToAgentMessage, cfg: &AgentConfig, tx: &mpsc::UnboundedSender<AgentToServerMessage>) {
    match msg {
        ServerToAgentMessage::Welcome { public_code, .. } => {
            tracing::info!(%public_code, "conectado al canal de control");
        }
        ServerToAgentMessage::IncomingSession { session_id, .. } => {
            let _ = tx.send(AgentToServerMessage::SessionConsentResult {
                session_id,
                accepted: false,
                reason: Some("Servidor Linux sin escritorio: usá el botón SSH".into()),
            });
        }
        ServerToAgentMessage::TerminateSession { .. } => {}
        ServerToAgentMessage::RunDiagnostic { request_id, kind } => {
            let tx = tx.clone();
            tokio::spawn(async move {
                let res = tokio::task::spawn_blocking(move || run_diagnostic(&kind)).await;
                let (ok, data, error) = match res {
                    Ok(d) => (true, d, None),
                    Err(e) => (false, serde_json::json!({}), Some(e.to_string())),
                };
                let _ = tx.send(AgentToServerMessage::DiagnosticResult {
                    request_id,
                    ok,
                    data,
                    screenshot_jpeg_b64: None,
                    error,
                });
            });
        }
        ServerToAgentMessage::RunCommand { request_id, shell, command, timeout_secs } => {
            let tx = tx.clone();
            tokio::spawn(async move {
                tracing::info!(%request_id, "ejecutando comando aprobado");
                let r = tokio::task::spawn_blocking(move || {
                    agentdesk_rmm::execute_shell_command(&shell, &command, timeout_secs)
                })
                .await;
                let r = r.unwrap_or_else(|e| agentdesk_rmm::CommandExecResult {
                    ok: false,
                    exit_code: -1,
                    stdout: String::new(),
                    stderr: e.to_string(),
                    duration_ms: 0,
                });
                let _ = tx.send(AgentToServerMessage::CommandResult {
                    request_id,
                    ok: r.ok,
                    exit_code: r.exit_code,
                    stdout: r.stdout,
                    stderr: r.stderr,
                    duration_ms: r.duration_ms,
                });
            });
        }
        ServerToAgentMessage::SendWakeOnLan { request_id, .. } => {
            let _ = tx.send(AgentToServerMessage::WolResult {
                request_id,
                ok: false,
                sent_count: 0,
                detail: "el agente Linux todavía no envía Wake-on-LAN".into(),
            });
        }
        ServerToAgentMessage::OpenTunnel { session_id, relay_path, host_relay_token, target_port } => {
            if !cfg.allow_ssh || target_port != cfg.ssh_port {
                tracing::warn!(%session_id, target_port, "túnel rechazado (SSH deshabilitado o puerto no permitido)");
                return;
            }
            let url = format!("{}{}?role=host&token={}", ws_base(&cfg.server_url), relay_path, host_relay_token);
            tokio::spawn(async move {
                tracing::info!(%session_id, "túnel SSH abierto");
                match run_tunnel(url, target_port).await {
                    Ok(()) => tracing::info!(%session_id, "túnel SSH cerrado"),
                    Err(e) => tracing::warn!(%session_id, error = %e, "túnel SSH con error"),
                }
            });
        }
    }
}

async fn run(dir: &Path) -> anyhow::Result<()> {
    let cfg = AgentConfig::load(dir)?;
    let (Some(device_id), Some(token)) = (cfg.device_id, cfg.device_token.clone()) else {
        bail!("este servidor no está dado de alta: corré el comando de instalación de AgentDesk");
    };
    let url = format!("{}/ws/agent?device_id={device_id}&token={token}", ws_base(&cfg.server_url));
    tracing::info!(server = %cfg.server_url, code = cfg.public_code.as_deref().unwrap_or("?"), "agente AgentDesk iniciado");
    let mut backoff = 2u64;
    loop {
        match tokio_tungstenite::connect_async(url.as_str()).await {
            Ok((ws, _)) => {
                backoff = 2;
                let (mut ws_tx, mut ws_rx) = ws.split();
                let (tx, mut rx) = mpsc::unbounded_channel::<AgentToServerMessage>();
                let writer = tokio::spawn(async move {
                    while let Some(m) = rx.recv().await {
                        let Ok(txt) = serde_json::to_string(&m) else { continue };
                        if ws_tx.send(Message::Text(txt.into())).await.is_err() {
                            break;
                        }
                    }
                });
                let hb_tx = tx.clone();
                let heartbeat = tokio::spawn(async move {
                    let mut iv = tokio::time::interval(Duration::from_secs(10));
                    loop {
                        iv.tick().await;
                        let (mac_addresses, lan_ips) = tokio::task::spawn_blocking(lan_info).await.unwrap_or_default();
                        if hb_tx
                            .send(AgentToServerMessage::Heartbeat {
                                screen_width: 0,
                                screen_height: 0,
                                private_mem_mb: rss_mb(),
                                mac_addresses,
                                lan_ips,
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                while let Some(Ok(msg)) = ws_rx.next().await {
                    match msg {
                        Message::Text(txt) => {
                            if let Ok(m) = serde_json::from_str::<ServerToAgentMessage>(&txt) {
                                handle(m, &cfg, &tx).await;
                            }
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                heartbeat.abort();
                writer.abort();
                tracing::warn!("canal de control cerrado; reconectando");
            }
            Err(e) => tracing::warn!(error = %e, "no pude conectar con el servidor"),
        }
        tokio::time::sleep(Duration::from_secs(backoff)).await;
        backoff = (backoff * 2).min(60);
    }
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("agentdesk_agent=info")),
        )
        .with_ansi(false)
        .init();
    let cli = Cli::parse();
    match cli.cmd.unwrap_or(Cmd::Run) {
        Cmd::Enroll { server, token, token_file } => {
            let token = match (token, token_file) {
                (Some(t), _) => t,
                (None, Some(f)) => std::fs::read_to_string(&f).with_context(|| format!("leyendo {}", f.display()))?,
                (None, None) => bail!("pasá --token o --token-file"),
            };
            let token = token.trim().to_string();
            if token.is_empty() {
                bail!("el token de alta está vacío");
            }
            enroll(&cli.dir, &server, token).await
        }
        Cmd::Status => {
            let cfg = AgentConfig::load(&cli.dir)?;
            println!("Servidor:  {}", cfg.server_url);
            println!("ID:        {}", cfg.public_code.as_deref().unwrap_or("(sin alta)"));
            println!("Sistema:   {}", os_pretty_name());
            println!("SSH:       {}", if cfg.allow_ssh { format!("permitido (puerto {})", cfg.ssh_port) } else { "deshabilitado".into() });
            Ok(())
        }
        Cmd::Run => run(&cli.dir).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(normalize_server_url("agentdesk.example.com/"), "https://agentdesk.example.com");
        assert_eq!(ws_base("http://192.168.99.8:8080"), "ws://192.168.99.8:8080");
        assert_eq!(ws_base("https://a.b"), "wss://a.b");
    }

    #[test]
    fn config_defaults_allow_ssh() {
        let c: AgentConfig = serde_json::from_str(r#"{"server_url":"https://x","device_id":null,"device_token":null,"public_code":null}"#).unwrap();
        assert!(c.allow_ssh);
        assert_eq!(c.ssh_port, 22);
    }

    #[tokio::test]
    async fn tunnel_pipes_bytes() {
        // Eco TCP local + relay falso (websocket) que reenvía lo que recibe.
        let echo = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (mut s, _) = echo.accept().await.unwrap();
            let mut buf = [0u8; 64];
            let n = s.read(&mut buf).await.unwrap();
            s.write_all(&buf[..n]).await.unwrap();
        });
        let relay = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let raddr = relay.local_addr().unwrap();
        let (got_tx, mut got_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        tokio::spawn(async move {
            let (s, _) = relay.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            ws.send(Message::Binary(b"hola".to_vec().into())).await.unwrap();
            while let Some(Ok(m)) = ws.next().await {
                if let Message::Binary(b) = m {
                    got_tx.send(b.to_vec()).unwrap();
                    break;
                }
            }
        });
        let url = format!("ws://{raddr}/ws/relay/x?role=host&token=t");
        tokio::spawn(run_tunnel(url, port));
        let got = tokio::time::timeout(Duration::from_secs(5), got_rx.recv()).await.unwrap().unwrap();
        assert_eq!(got, b"hola");
    }
}
