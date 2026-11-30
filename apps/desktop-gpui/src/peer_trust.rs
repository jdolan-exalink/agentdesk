//! SEC-01: el visor comprueba que el equipo remoto es el que dice ser.
//!
//! Al abrir una sesión, el servidor manda la clave pública Ed25519 del equipo
//! (`device_pubkey`). La guardamos acá por id de sesión y, cuando el túnel Noise termina el
//! handshake, comparamos la identidad que probó el host con esa clave y con la huella que
//! fijamos la primera vez (TOFU, `known_peers.json`).

use crate::viewer::ReconnectTarget;
use agentdesk_transport::trust::{check_and_pin, default_pin_path, pin_key, PeerCheck};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

static EXPECTED: Mutex<Option<HashMap<Uuid, String>>> = Mutex::new(None);

/// Recuerda la clave que el servidor informó para esta sesión.
pub fn expect(session_id: Uuid, device_pubkey: &str) {
    if let Ok(mut g) = EXPECTED.lock() {
        g.get_or_insert_with(HashMap::new).insert(session_id, device_pubkey.trim().to_string());
    }
}

fn take_expected(session_id: Uuid) -> Option<String> {
    EXPECTED.lock().ok()?.as_mut()?.remove(&session_id)
}

/// Verifica la identidad del host tras el handshake. `Err` trae el texto para el técnico.
pub fn verify(
    session_id: Uuid,
    server_url: &str,
    target: Option<&ReconnectTarget>,
    label: &str,
    presented: Option<&str>,
) -> Result<PeerCheck, String> {
    let expected = take_expected(session_id);
    let device_ref = match target {
        Some(ReconnectTarget::Direct { connection_id, .. }) => connection_id.clone(),
        Some(ReconnectTarget::Managed { device_id, .. }) => device_id.to_string(),
        None => String::new(),
    };
    let path = default_pin_path(&crate::config::app_data_dir());
    if device_ref.is_empty() {
        // Sin referencia estable del equipo no se puede fijar huella: solo se compara con el servidor.
        let tmp = std::env::temp_dir().join(format!("agentdesk-pin-{session_id}.json"));
        let r = check_and_pin(&tmp, "once", label, expected.as_deref(), presented);
        let _ = std::fs::remove_file(&tmp);
        return r.map_err(|e| e.to_string());
    }
    check_and_pin(&path, &pin_key(server_url, &device_ref), label, expected.as_deref(), presented)
        .map_err(|e| e.to_string())
}
