//! Asistencia pedida desde la web (`agentdesk://support/SUP-…?t=…`) o con el código de
//! 8 dígitos que muestra la página.
//!
//! - El enlace llega por la línea de comandos (Windows/Linux), por el evento "abrir URL"
//!   de macOS o, si QuickSupport ya estaba abierto, a través de un archivo buzón que la
//!   instancia abierta revisa cada 250 ms. Todo pasa por [`deliver`].
//! - Una vez registrado el equipo, QuickSupport se une al ticket con su credencial
//!   (`x-device-token`). El servidor no acepta enlaces de otros servidores: el enlace no
//!   lleva la dirección del servidor, solo el ticket y un token de un solo uso.

use serde::Deserialize;
use std::path::PathBuf;
use std::time::Duration;
use uuid::Uuid;

/// Lo que se le pasa al servidor para unirse.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JoinSecret {
    /// Token del enlace (con el código del ticket, solo para mostrar).
    Token { ticket: String, token: String },
    /// Los 8 dígitos tipeados.
    Code(String),
}

/// Ticket al que está unido este QuickSupport.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct TicketInfo {
    pub public_code: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub requester_name: String,
    #[serde(default)]
    pub technician_name: Option<String>,
}

/// `agentdesk://support/SUP-123456?t=TOKEN` → (ticket, token).
pub fn parse_url(raw: &str) -> Option<JoinSecret> {
    let rest = raw.trim().trim_matches('"').strip_prefix("agentdesk://")?;
    let rest = rest.strip_prefix("support/")?;
    let (ticket, query) = rest.split_once('?')?;
    let ticket = ticket.trim_end_matches('/');
    if ticket.is_empty() || ticket.len() > 40 || !ticket.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return None;
    }
    let token = query
        .split('&')
        .find_map(|kv| kv.strip_prefix("t="))?
        .trim();
    if token.len() < 16 || token.len() > 200 || !token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some(JoinSecret::Token { ticket: ticket.to_string(), token: token.to_string() })
}

/// Solo dígitos; `Some` si son exactamente 8.
pub fn parse_code(raw: &str) -> Option<JoinSecret> {
    let d: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
    (d.len() == 8 && raw.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-')).then_some(JoinSecret::Code(d))
}

fn inbox_path() -> PathBuf {
    crate::app_data_dir().join("quicksupport-link.txt")
}

/// Deja el enlace en el buzón para la instancia que esté abierta (o para esta misma).
pub fn deliver(url: &str) {
    if parse_url(url).is_none() {
        return;
    }
    let p = inbox_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, url.trim());
}

/// Toma (y borra) el enlace pendiente del buzón.
pub fn take_pending() -> Option<JoinSecret> {
    let p = inbox_path();
    let raw = std::fs::read_to_string(&p).ok()?;
    let _ = std::fs::remove_file(&p);
    parse_url(&raw)
}

/// Enlaces que vinieron en la línea de comandos.
pub fn deliver_from_args() {
    for a in std::env::args().skip(1) {
        if a.starts_with("agentdesk://") {
            deliver(&a);
        }
    }
}

/// Windows: registra `agentdesk://` para este usuario apuntando a este ejecutable (sin
/// permisos de administrador). Si ya apunta acá no hace nada.
#[cfg(windows)]
pub fn register_url_scheme() {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let Ok(exe) = std::env::current_exe() else { return };
    let cmd = format!("\"{}\" \"%1\"", exe.display());
    let key = r"HKCU\Software\Classes\agentdesk";
    let current = std::process::Command::new("reg")
        .args(["query", &format!(r"{key}\shell\open\command"), "/ve"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).to_string())
        .unwrap_or_default();
    if current.contains(&exe.display().to_string()) {
        return;
    }
    let run = |args: &[&str]| {
        let _ = std::process::Command::new("reg").args(args).creation_flags(CREATE_NO_WINDOW).status();
    };
    run(&["add", key, "/ve", "/d", "URL:AgentDesk", "/f"]);
    run(&["add", key, "/v", "URL Protocol", "/d", "", "/f"]);
    run(&["add", &format!(r"{key}\shell\open\command"), "/ve", "/d", &cmd, "/f"]);
}

#[cfg(not(windows))]
pub fn register_url_scheme() {}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder().timeout(Duration::from_secs(12)).build().map_err(|e| e.to_string())
}

fn error_text(r: reqwest::blocking::Response) -> String {
    let status = r.status();
    r.json::<serde_json::Value>()
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_string))
        .unwrap_or_else(|| format!("HTTP {status}"))
}

/// Une este equipo al ticket. Bloqueante: llamarlo desde un hilo de fondo.
pub fn join(base: &str, device_id: Uuid, device_token: &str, secret: &JoinSecret) -> Result<TicketInfo, String> {
    let body = match secret {
        JoinSecret::Token { token, .. } => serde_json::json!({ "device_id": device_id, "join_token": token }),
        JoinSecret::Code(c) => serde_json::json!({ "device_id": device_id, "link_code": c }),
    };
    let r = client()?
        .post(format!("{base}/api/v1/support/join"))
        .header("x-device-token", device_token)
        .json(&body)
        .send()
        .map_err(|e| e.to_string())?;
    if r.status().is_success() {
        r.json::<TicketInfo>().map_err(|e| e.to_string())
    } else {
        Err(error_text(r))
    }
}

/// Ticket abierto al que está unido el equipo (o `None`).
pub fn current_ticket(base: &str, device_id: Uuid, device_token: &str) -> Result<Option<TicketInfo>, String> {
    let r = client()?
        .get(format!("{base}/api/v1/support/device-ticket?device_id={device_id}"))
        .header("x-device-token", device_token)
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(error_text(r));
    }
    r.json::<Option<TicketInfo>>().map_err(|e| e.to_string())
}

/// Pide el enlace de una solicitud recién creada (con su token de seguimiento) y devuelve
/// el token de un solo uso para unirse enseguida.
pub fn request_join_token(base: &str, public_code: &str, tracking_token: &str) -> Result<JoinSecret, String> {
    let r = client()?
        .post(format!(
            "{base}/api/v1/support/requests/{}/link?token={}",
            urlencode(public_code),
            urlencode(tracking_token)
        ))
        .send()
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(error_text(r));
    }
    let v: serde_json::Value = r.json().map_err(|e| e.to_string())?;
    v["deep_link"].as_str().and_then(parse_url).ok_or_else(|| "respuesta inválida".to_string())
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// "Ana Pérez · SUP-123456" → ("Ana Pérez", Some("SUP-123456")).
pub fn split_caller(caller: &str) -> (String, Option<String>) {
    match caller.rsplit_once(" · ") {
        Some((name, code)) if code.starts_with("SUP-") => (name.to_string(), Some(code.to_string())),
        _ => (caller.to_string(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        assert_eq!(
            parse_url("agentdesk://support/SUP-123456?t=abcdefghijklmnopqrstuvwxyz012345"),
            Some(JoinSecret::Token { ticket: "SUP-123456".into(), token: "abcdefghijklmnopqrstuvwxyz012345".into() })
        );
        assert!(parse_url("\"agentdesk://support/SUP-1/?t=abcdefghijklmnopqrstuvwxyz\"").is_some());
        assert!(parse_url("agentdesk://support/SUP-1?t=short").is_none());
        assert!(parse_url("agentdesk://connect/123").is_none());
        assert!(parse_url("https://evil/support/SUP-1?t=abcdefghijklmnopqrstuvwxyz").is_none());
        assert!(parse_url("agentdesk://support/SUP 1?t=abcdefghijklmnopqrstuvwxyz").is_none());
        assert!(parse_url("agentdesk://support/SUP-1?t=abc<script>defghijklmnopqrstu").is_none());
    }

    #[test]
    fn codes() {
        assert_eq!(parse_code("1234 5678"), Some(JoinSecret::Code("12345678".into())));
        assert_eq!(parse_code("1234-5678"), Some(JoinSecret::Code("12345678".into())));
        assert_eq!(parse_code("1234567"), None);
        assert_eq!(parse_code("1234567a"), None);
    }

    #[test]
    fn callers() {
        assert_eq!(split_caller("Ana · SUP-12"), ("Ana".into(), Some("SUP-12".into())));
        assert_eq!(split_caller("Cliente AgentDesk"), ("Cliente AgentDesk".into(), None));
    }
}
