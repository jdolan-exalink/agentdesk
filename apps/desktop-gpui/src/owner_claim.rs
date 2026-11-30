//! Desde 0.3.0 el servidor ya no asigna dueño a un equipo nuevo solo porque el registro
//! anónimo trae `owner_email` (cualquiera podía plantar un equipo en la libreta de otro).
//! La app, con la sesión iniciada, reclama su propio equipo con `/devices/assign`, que sí
//! exige login. Solo si el dueño configurado es el usuario que inició sesión.

use std::sync::Mutex;

static CLAIMED: Mutex<Option<String>> = Mutex::new(None);

pub fn maybe_claim(base_url: String, token: String, auth_email: &str, owner_email: &str, connection_id: &str) {
    let owner = owner_email.trim();
    if owner.is_empty() || !owner.eq_ignore_ascii_case(auth_email.trim()) || connection_id.trim().is_empty() {
        return;
    }
    let key = format!("{base_url}|{connection_id}|{owner}").to_ascii_lowercase();
    {
        let Ok(mut g) = CLAIMED.lock() else { return };
        if g.as_deref() == Some(key.as_str()) {
            return;
        }
        *g = Some(key);
    }
    let cid = connection_id.to_string();
    let owner = owner.to_string();
    std::thread::spawn(move || {
        let res = reqwest::blocking::Client::new()
            .post(format!("{base_url}/api/v1/devices/assign"))
            .bearer_auth(token)
            .json(&serde_json::json!({ "connection_id": cid, "owner_email": owner }))
            .send();
        let msg = match res {
            Ok(r) => format!("claim own device: HTTP {}", r.status()),
            Err(e) => format!("claim own device failed: {e}"),
        };
        agentdesk_protocol::telemetry::tlog("host", msg);
    });
}
