//! Verificación de la identidad del equipo remoto (SEC-01).
//!
//! El visor compara la identidad Ed25519 que el host probó en el handshake Noise con:
//! 1. la que el servidor dice que tiene ese equipo (`device_pubkey` al abrir la sesión), y
//! 2. la que este visor vio la primera vez que se conectó a ese equipo (TOFU, guardada en
//!    disco). Así, aunque el servidor o el relay estén comprometidos, no pueden cambiar la
//!    identidad de un equipo conocido sin que el técnico se entere.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use thiserror::Error;

pub use agentdesk_identity::identity_fingerprint;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PinnedPeer {
    pubkey: String,
    #[serde(default)]
    label: String,
    #[serde(default)]
    first_seen_unix: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct PinFile {
    #[serde(default)]
    peers: BTreeMap<String, PinnedPeer>,
}

/// Resultado de una verificación que dejó pasar la conexión.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PeerCheck {
    /// El equipo probó su identidad y coincide con lo esperado.
    Verified { fingerprint: String, newly_pinned: bool },
    /// Versión vieja del equipo, sin identidad, y nunca la vimos con identidad: se deja pasar
    /// (compatibilidad) pero no está verificado.
    Unverified,
}

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum PeerTrustError {
    #[error(
        "La identidad del equipo no coincide con la registrada en el servidor (huella {presented}, esperada {expected}). \
         Se cortó la conexión por seguridad: alguien podría estar en el medio."
    )]
    ServerMismatch { expected: String, presented: String },
    #[error(
        "La identidad de este equipo cambió desde la última conexión (antes {pinned}, ahora {presented}). \
         Se cortó la conexión por seguridad. Un equipo reinstalado recibe un ID nuevo: si fue eso, conectate con el ID nuevo."
    )]
    PinMismatch { pinned: String, presented: String },
    #[error(
        "El equipo no presentó su identidad, y antes sí lo hacía (huella {pinned}). \
         Se cortó la conexión por seguridad."
    )]
    Downgrade { pinned: String },
}

fn norm(k: &str) -> String {
    k.trim().to_ascii_lowercase()
}

fn load(path: &Path) -> PinFile {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

fn save(path: &Path, pins: &PinFile) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(bytes) = serde_json::to_vec_pretty(pins) {
        let tmp = path.with_extension("tmp");
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

/// Clave de la libreta de huellas para un equipo de un servidor dado.
pub fn pin_key(server_url: &str, device_ref: &str) -> String {
    let server = server_url.trim().trim_end_matches('/').to_ascii_lowercase();
    let dev: String = device_ref
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_ascii_lowercase();
    format!("{server}|{dev}")
}

/// Archivo por defecto de huellas, al lado de la configuración del cliente.
pub fn default_pin_path(config_dir: &Path) -> PathBuf {
    config_dir.join("known_peers.json")
}

/// Verifica la identidad presentada y, si es la primera vez, la fija.
pub fn check_and_pin(
    path: &Path,
    key: &str,
    label: &str,
    server_pubkey: Option<&str>,
    presented: Option<&str>,
) -> Result<PeerCheck, PeerTrustError> {
    let mut pins = load(path);
    let pinned = pins.peers.get(key).map(|p| norm(&p.pubkey));
    let server = server_pubkey.map(norm).filter(|s| s.len() == 64);

    let Some(presented) = presented.map(norm) else {
        return match pinned {
            Some(p) => Err(PeerTrustError::Downgrade { pinned: identity_fingerprint(&p) }),
            None => Ok(PeerCheck::Unverified),
        };
    };
    if let Some(expected) = &server {
        if *expected != presented {
            return Err(PeerTrustError::ServerMismatch {
                expected: identity_fingerprint(expected),
                presented: identity_fingerprint(&presented),
            });
        }
    }
    if let Some(p) = &pinned {
        if *p != presented {
            return Err(PeerTrustError::PinMismatch {
                pinned: identity_fingerprint(p),
                presented: identity_fingerprint(&presented),
            });
        }
        return Ok(PeerCheck::Verified { fingerprint: identity_fingerprint(&presented), newly_pinned: false });
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    pins.peers.insert(
        key.to_string(),
        PinnedPeer { pubkey: presented.clone(), label: label.to_string(), first_seen_unix: now },
    );
    save(path, &pins);
    Ok(PeerCheck::Verified { fingerprint: identity_fingerprint(&presented), newly_pinned: true })
}

/// Olvida la huella de un equipo (por ejemplo al quitarlo de la libreta tras reinstalarlo).
pub fn forget_pin(path: &Path, key: &str) -> bool {
    let mut pins = load(path);
    let removed = pins.peers.remove(key).is_some();
    if removed {
        save(path, &pins);
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        std::env::temp_dir().join(format!("ad-pins-{}.json", uuid::Uuid::new_v4()))
    }

    #[test]
    fn first_use_pins_and_later_mismatch_is_refused() {
        let p = tmp();
        let a = "aa".repeat(32);
        let b = "bb".repeat(32);
        let k = pin_key("https://srv/", "322 263 248");
        assert_eq!(k, "https://srv|322263248");
        assert!(matches!(
            check_and_pin(&p, &k, "PC", Some(&a), Some(&a)),
            Ok(PeerCheck::Verified { newly_pinned: true, .. })
        ));
        assert!(matches!(
            check_and_pin(&p, &k, "PC", Some(&a), Some(&a)),
            Ok(PeerCheck::Verified { newly_pinned: false, .. })
        ));
        // Servidor comprometido que cambia la clave y el host falso que la usa: el pin lo frena.
        assert!(matches!(
            check_and_pin(&p, &k, "PC", Some(&b), Some(&b)),
            Err(PeerTrustError::PinMismatch { .. })
        ));
        // Intermediario que no manda identidad: degradación, se corta.
        assert!(matches!(check_and_pin(&p, &k, "PC", Some(&a), None), Err(PeerTrustError::Downgrade { .. })));
        assert!(forget_pin(&p, &k));
        assert!(matches!(
            check_and_pin(&p, &k, "PC", Some(&b), Some(&b)),
            Ok(PeerCheck::Verified { newly_pinned: true, .. })
        ));
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn mismatch_with_server_key_is_refused_even_on_first_use() {
        let p = tmp();
        let a = "aa".repeat(32);
        let b = "bb".repeat(32);
        assert!(matches!(
            check_and_pin(&p, "k", "PC", Some(&a), Some(&b)),
            Err(PeerTrustError::ServerMismatch { .. })
        ));
        assert!(!p.exists());
    }

    #[test]
    fn old_host_without_identity_passes_unverified_until_pinned() {
        let p = tmp();
        assert_eq!(check_and_pin(&p, "k", "PC", Some(&"aa".repeat(32)), None), Ok(PeerCheck::Unverified));
        assert!(!p.exists());
    }
}
