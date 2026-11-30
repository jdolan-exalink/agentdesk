//! Credenciales de la terminal remota: los comandos (terminal, acciones aprobadas de la IA)
//! exigen la contraseña del equipo. La primera vez va la contraseña (la guardada en
//! Propiedades o la que se escribe) y el servidor devuelve un token que vale 30 min desde
//! el último comando. Los tokens viven solo en memoria y los comparten todas las ventanas.

use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;

static TOKENS: Mutex<Option<HashMap<Uuid, String>>> = Mutex::new(None);

/// Qué mandar con un comando al equipo `did`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TermCred {
    Token(String),
    Password(String),
}

impl TermCred {
    /// (device_password, terminal_token) para el pedido.
    pub fn split(self) -> (Option<String>, Option<String>) {
        match self {
            TermCred::Token(t) => (None, Some(t)),
            TermCred::Password(p) => (Some(p), None),
        }
    }
}

pub fn token(did: Uuid) -> Option<String> {
    TOKENS.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.get(&did).cloned()
}

pub fn remember(did: Uuid, tok: Option<String>) {
    let mut g = TOKENS.lock().unwrap_or_else(|e| e.into_inner());
    let map = g.get_or_insert_with(HashMap::new);
    match tok {
        Some(t) => {
            map.insert(did, t);
        }
        None => {
            map.remove(&did);
        }
    }
}

pub fn forget(did: Uuid) {
    remember(did, None);
}

/// Credencial a usar: contraseña recién escrita > token vigente > contraseña guardada.
/// `None` = hay que pedirle la contraseña al usuario.
pub fn pick(did: Uuid, typed: Option<String>, saved: Option<String>) -> Option<TermCred> {
    typed
        .filter(|p| !p.trim().is_empty())
        .map(TermCred::Password)
        .or_else(|| token(did).map(TermCred::Token))
        .or_else(|| saved.filter(|p| !p.trim().is_empty()).map(TermCred::Password))
}

/// ¿El servidor pide (de nuevo) la contraseña del equipo?
pub fn needs_password(status: u16, body: &str) -> bool {
    status == 401 && (body.contains("device_password_required") || body.contains("Contraseña del equipo"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn picks_typed_then_token_then_saved() {
        let did = Uuid::from_u128(7);
        forget(did);
        assert_eq!(pick(did, None, None), None, "sin nada hay que pedir la contraseña");
        assert_eq!(pick(did, None, Some("fija".into())), Some(TermCred::Password("fija".into())));
        remember(did, Some("tok".into()));
        assert_eq!(pick(did, None, Some("fija".into())), Some(TermCred::Token("tok".into())));
        assert_eq!(pick(did, Some("nueva".into()), Some("fija".into())), Some(TermCred::Password("nueva".into())));
        forget(did);
        assert_eq!(pick(did, Some("  ".into()), None), None);
        assert!(needs_password(401, r#"{"error":"device_password_required"}"#));
        assert!(!needs_password(403, "device_password_required"));
    }
}
