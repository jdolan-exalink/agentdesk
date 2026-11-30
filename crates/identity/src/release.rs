//! Manifiesto firmado de actualizaciones del cliente.
//!
//! El manifiesto lo genera y firma `agentdesk-release-sign` en la PC de
//! compilación (clave ed25519 protegida con DPAPI, nunca sale de esa PC). El
//! servidor solo lo sirve tal cual: el cliente verifica la firma contra la clave
//! pública compilada en el binario, así que un servidor comprometido no puede
//! ofrecer un ejecutable propio.

use crate::{DeviceIdentity, IdentityError};
use serde::{Deserialize, Serialize};

/// Separador de dominio: una firma de actualización no sirve para otra cosa.
pub const UPDATE_SIGNING_DOMAIN: &[u8] = b"agentdesk-update-v1\n";

/// Lo que publica el servidor en `/api/v1/updates/{producto}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedUpdateManifest {
    /// JSON de [`UpdateInfo`], firmado byte a byte.
    pub payload: String,
    /// Firma ed25519 en hex sobre `UPDATE_SIGNING_DOMAIN || payload`.
    pub signature: String,
    /// Clave pública que firmó (solo informativa; el cliente usa la suya).
    #[serde(default)]
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateInfo {
    /// "desktop" (cliente de técnicos).
    pub product: String,
    pub version: String,
    pub filename: String,
    pub sha256: String,
    pub size_bytes: u64,
    /// Ruta relativa al servidor, siempre bajo `/downloads/file/`.
    pub download_path: String,
    /// Unix seconds.
    pub published_at: i64,
    #[serde(default)]
    pub changelog: Vec<ChangelogEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChangelogEntry {
    pub version: String,
    #[serde(default)]
    pub date: String,
    pub items: Vec<String>,
}

impl SignedUpdateManifest {
    pub fn sign(info: &UpdateInfo, key: &DeviceIdentity) -> Result<Self, IdentityError> {
        let payload = serde_json::to_string(info)?;
        let mut msg = UPDATE_SIGNING_DOMAIN.to_vec();
        msg.extend_from_slice(payload.as_bytes());
        Ok(Self {
            payload,
            signature: hex::encode(key.sign(&msg)),
            key: key.public_key_hex(),
        })
    }

    /// Verifica la firma con `trusted_pubkey_hex` y devuelve el contenido.
    pub fn verify(&self, trusted_pubkey_hex: &str) -> Result<UpdateInfo, IdentityError> {
        let sig = hex::decode(self.signature.trim())
            .map_err(|e| IdentityError::Crypto(format!("firma inválida: {e}")))?;
        let mut msg = UPDATE_SIGNING_DOMAIN.to_vec();
        msg.extend_from_slice(self.payload.as_bytes());
        if !DeviceIdentity::verify_hex(trusted_pubkey_hex, &msg, &sig)? {
            return Err(IdentityError::Crypto("firma de actualización no válida".into()));
        }
        let info: UpdateInfo = serde_json::from_str(&self.payload)?;
        if !info.download_path.starts_with("/downloads/file/")
            || info.download_path.contains("..")
            || info.sha256.len() != 64
        {
            return Err(IdentityError::Crypto("manifiesto mal formado".into()));
        }
        Ok(info)
    }
}

/// "0.1.8" -> (0, 1, 8). Ignora sufijos tipo "-beta".
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let core = v.trim().trim_start_matches('v').split(['-', '+']).next()?;
    let mut it = core.split('.').map(|p| p.parse::<u64>());
    let a = it.next()?.ok()?;
    let b = it.next().unwrap_or(Ok(0)).ok()?;
    let c = it.next().unwrap_or(Ok(0)).ok()?;
    Some((a, b, c))
}

/// Sufijo de prerelease ("0.3.1-beta.2" -> Some("beta.2")); sin sufijo, None.
pub fn prerelease(v: &str) -> Option<&str> {
    let v = v.trim().trim_start_matches('v');
    let v = v.split('+').next().unwrap_or(v);
    v.split_once('-').map(|(_, p)| p).filter(|p| !p.is_empty())
}

/// ¿Es una versión beta (o cualquier prerelease)?
pub fn is_prerelease(v: &str) -> bool {
    prerelease(v).is_some()
}

/// Orden de semver entre dos sufijos de prerelease (identificadores separados por punto;
/// los numéricos se comparan como números y van antes que los de texto).
fn cmp_prerelease(a: &str, b: &str) -> std::cmp::Ordering {
    use std::cmp::Ordering;
    let mut ia = a.split('.');
    let mut ib = b.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(nx), Ok(ny)) => nx.cmp(&ny),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if o != Ordering::Equal {
                    return o;
                }
            }
        }
    }
}

/// Compara dos versiones con semver: 0.3.0-beta.1 < 0.3.0-beta.2 < 0.3.0 < 0.3.1-beta.1.
pub fn compare_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    let (ca, cb) = (parse_version(a)?, parse_version(b)?);
    Some(match ca.cmp(&cb) {
        Ordering::Equal => match (prerelease(a), prerelease(b)) {
            (None, None) => Ordering::Equal,
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (Some(x), Some(y)) => cmp_prerelease(x, y),
        },
        o => o,
    })
}

/// `candidate` es estrictamente más nueva que `current` (nunca downgrade), con semver.
pub fn is_newer(candidate: &str, current: &str) -> bool {
    compare_versions(candidate, current) == Some(std::cmp::Ordering::Greater)
}

/// Solo la parte X.Y.Z de `candidate` es más nueva (ignora el sufijo beta).
pub fn core_is_newer(candidate: &str, current: &str) -> bool {
    match (parse_version(candidate), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// ¿Hay que instalar `candidate` en un equipo con `current`? Siempre si es más nueva. Además,
/// un equipo que pasa al canal beta instala la beta de su misma versión (0.3.0 -> 0.3.0-beta.1)
/// para que se vea el cambio de canal; al volver a estable, la estable ya es «más nueva».
pub fn should_install(candidate: &str, current: &str, beta_channel: bool) -> bool {
    if is_newer(candidate, current) {
        return true;
    }
    beta_channel
        && is_prerelease(candidate)
        && !is_prerelease(current)
        && parse_version(candidate).is_some()
        && parse_version(candidate) == parse_version(current)
}

/// Separador de dominio del índice firmado de descargas (`SHA256SUMS.json`).
pub const SUMS_SIGNING_DOMAIN: &[u8] = b"agentdesk-downloads-v1\n";

/// Un archivo del índice de descargas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SumsFile {
    pub filename: String,
    pub sha256: String,
    #[serde(default)]
    pub size_bytes: u64,
}

/// Contenido del índice de descargas.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SumsPayload {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub published_at: i64,
    pub files: Vec<SumsFile>,
}

/// `SHA256SUMS.json`: índice de descargas firmado con la clave de releases.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SignedSums {
    pub payload: String,
    pub signature: String,
    #[serde(default)]
    pub key: String,
}

impl SignedSums {
    pub fn sign(p: &SumsPayload, key: &DeviceIdentity) -> Result<Self, IdentityError> {
        let payload = serde_json::to_string(p)?;
        let mut msg = SUMS_SIGNING_DOMAIN.to_vec();
        msg.extend_from_slice(payload.as_bytes());
        Ok(Self { payload, signature: hex::encode(key.sign(&msg)), key: key.public_key_hex() })
    }

    pub fn verify(&self, trusted_pubkey_hex: &str) -> Result<SumsPayload, IdentityError> {
        let sig = hex::decode(self.signature.trim()).map_err(|e| IdentityError::Crypto(format!("firma inválida: {e}")))?;
        let mut msg = SUMS_SIGNING_DOMAIN.to_vec();
        msg.extend_from_slice(self.payload.as_bytes());
        if !DeviceIdentity::verify_hex(trusted_pubkey_hex, &msg, &sig)? {
            return Err(IdentityError::Crypto("firma del índice no válida".into()));
        }
        Ok(serde_json::from_str(&self.payload)?)
    }
}

/// Lee un CHANGELOG.md con secciones `## 0.1.8 — 2026-11-28` y viñetas `- ...`.
pub fn parse_changelog_md(text: &str) -> Vec<ChangelogEntry> {
    let mut out: Vec<ChangelogEntry> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if let Some(head) = l.strip_prefix("## ") {
            let head = head.trim();
            let mut parts = head.splitn(2, |c: char| c.is_whitespace());
            let ver = parts.next().unwrap_or("").trim_start_matches('v').to_string();
            if parse_version(&ver).is_none() {
                continue;
            }
            let date = parts
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches(['—', '-', '–', '·'])
                .trim()
                .to_string();
            out.push(ChangelogEntry { version: ver, date, items: Vec::new() });
        } else if let Some(item) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
            if let Some(cur) = out.last_mut() {
                cur.items.push(item.trim().to_string());
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("0.1.8", "0.1.7"));
        assert!(is_newer("0.2.0", "0.1.17"));
        assert!(!is_newer("0.1.7", "0.1.7"));
        assert!(!is_newer("0.1.6", "0.1.7"));
        assert!(!is_newer("basura", "0.1.7"));
    }

    #[test]
    fn beta_versions() {
        assert!(is_newer("0.3.0-beta.2", "0.3.0-beta.1"));
        assert!(is_newer("0.3.0-beta.10", "0.3.0-beta.9"));
        assert!(is_newer("0.3.0", "0.3.0-beta.3"));
        assert!(is_newer("0.3.1-beta.1", "0.3.0"));
        assert!(!is_newer("0.3.0-beta.1", "0.3.0"));
        assert!(!core_is_newer("0.3.0", "0.3.0-beta.1"));
        assert!(core_is_newer("0.3.1", "0.3.0-beta.1"));
        assert_eq!(prerelease("0.3.0-beta.1"), Some("beta.1"));
        assert!(!is_prerelease("0.3.0"));
        // Pasar a beta instala la beta de la misma versión; en estable, no.
        assert!(should_install("0.3.0-beta.1", "0.3.0", true));
        assert!(!should_install("0.3.0-beta.1", "0.3.0", false));
        assert!(!should_install("0.3.0-beta.1", "0.3.0-beta.1", true));
        assert!(should_install("0.3.0", "0.3.0-beta.1", false));
        assert!(!should_install("0.2.9-beta.1", "0.3.0", true));
    }

    #[test]
    fn sums_sign_and_verify() {
        let key = DeviceIdentity::generate();
        let p = SumsPayload {
            version: "0.3.0".into(),
            published_at: 1,
            files: vec![SumsFile { filename: "a.exe".into(), sha256: "b".repeat(64), size_bytes: 3 }],
        };
        let s = SignedSums::sign(&p, &key).unwrap();
        assert_eq!(s.verify(&key.public_key_hex()).unwrap().files.len(), 1);
        let other = DeviceIdentity::generate();
        assert!(s.verify(&other.public_key_hex()).is_err());
    }

    #[test]
    fn sign_and_verify() {
        let key = DeviceIdentity::generate();
        let info = UpdateInfo {
            product: "desktop".into(),
            version: "0.1.8".into(),
            filename: "agentdesk-desktop-v0.1.8-x64.exe".into(),
            sha256: "a".repeat(64),
            size_bytes: 10,
            download_path: "/downloads/file/agentdesk-desktop-v0.1.8-x64.exe".into(),
            published_at: 0,
            changelog: vec![],
        };
        let m = SignedUpdateManifest::sign(&info, &key).unwrap();
        assert_eq!(m.verify(&key.public_key_hex()).unwrap().version, "0.1.8");
        let other = DeviceIdentity::generate();
        assert!(m.verify(&other.public_key_hex()).is_err());
        let mut tampered = m.clone();
        tampered.payload = tampered.payload.replace("0.1.8", "0.1.9");
        assert!(tampered.verify(&key.public_key_hex()).is_err());
    }

    #[test]
    fn changelog() {
        let md = "# Cambios\n\n## 0.1.8 — 2026-11-28\n- Uno\n- Dos\n\n## 0.1.7\n* Tres\n";
        let c = parse_changelog_md(md);
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].date, "2026-11-28");
        assert_eq!(c[0].items, vec!["Uno", "Dos"]);
        assert_eq!(c[1].items, vec!["Tres"]);
    }
}
