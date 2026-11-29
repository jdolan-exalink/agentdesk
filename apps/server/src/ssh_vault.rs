//! Usuarios y contraseñas SSH guardados por servidor Linux.
//!
//! Cada técnico guarda sus propios usuarios (no se comparten). La contraseña se
//! cifra con XChaCha20-Poly1305 y una clave de 32 bytes que vive en un archivo
//! aparte (`agentdesk-secrets.key`, junto a la configuración), nunca en la base:
//! un volcado de la base sola no alcanza para leerlas. Solo se descifran para
//! el mismo técnico, con permiso de SSH sobre ese equipo, y queda en auditoría.

use crate::auth::AuthContext;
use crate::state::{record_audit, ApiError, AppState};
use axum::extract::{Path, State};
use axum::Json;
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{Key, XChaCha20Poly1305, XNonce};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use std::path::PathBuf;
use std::sync::OnceLock;
use uuid::Uuid;

static KEY_PATH: OnceLock<PathBuf> = OnceLock::new();
static CIPHER: OnceLock<XChaCha20Poly1305> = OnceLock::new();

/// Dónde está (o se crea) la clave. `AGENTDESK_SECRETS_KEY_FILE` la fuerza.
pub fn init(config_path: Option<&std::path::Path>, artifacts_dir: &std::path::Path) {
    let path = std::env::var_os("AGENTDESK_SECRETS_KEY_FILE")
        .map(PathBuf::from)
        .or_else(|| config_path.and_then(|p| p.parent()).map(|d| d.join("agentdesk-secrets.key")))
        .unwrap_or_else(|| artifacts_dir.parent().unwrap_or(artifacts_dir).join("agentdesk-secrets.key"));
    let _ = KEY_PATH.set(path);
    // Si se puede, se carga (o crea) ya; si no, se reintenta al primer uso.
    match cipher() {
        Ok(_) => tracing::info!(path = %key_path().display(), "Clave de secretos SSH lista"),
        Err(e) => tracing::warn!(error = %e, "Contraseñas SSH guardadas no disponibles todavía"),
    }
}

fn key_path() -> PathBuf {
    KEY_PATH.get().cloned().unwrap_or_else(|| PathBuf::from("agentdesk-secrets.key"))
}

fn load_or_create_key(path: &std::path::Path) -> Result<[u8; 32], String> {
    if let Ok(raw) = std::fs::read(path) {
        let txt = String::from_utf8_lossy(&raw);
        let bytes = hex::decode(txt.trim()).map_err(|_| format!("{} no es una clave válida", path.display()))?;
        return bytes.try_into().map_err(|_| format!("{} no tiene 32 bytes", path.display()));
    }
    let key: [u8; 32] = rand::random();
    write_private(path, hex::encode(key).as_bytes())
        .map_err(|e| format!("no se pudo crear {}: {e}", path.display()))?;
    tracing::info!(path = %path.display(), "Clave de secretos SSH creada (incluila en los respaldos)");
    Ok(key)
}

#[cfg(unix)]
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)?;
    f.write_all(data)
}

#[cfg(not(unix))]
fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
    f.write_all(data)
}

fn cipher() -> Result<&'static XChaCha20Poly1305, String> {
    if let Some(c) = CIPHER.get() {
        return Ok(c);
    }
    let key = load_or_create_key(&key_path())?;
    Ok(CIPHER.get_or_init(|| XChaCha20Poly1305::new(Key::from_slice(&key))))
}

/// Cifra con un nonce aleatorio de 24 bytes; el id de la fila va como dato
/// asociado para que no se pueda mover un secreto a otra fila.
fn seal(row_id: Uuid, plain: &str) -> Result<(Vec<u8>, Vec<u8>), String> {
    let c = cipher()?;
    let nonce: [u8; 24] = rand::random();
    let enc = c
        .encrypt(
            XNonce::from_slice(&nonce),
            chacha20poly1305::aead::Payload { msg: plain.as_bytes(), aad: row_id.as_bytes() },
        )
        .map_err(|_| "no se pudo cifrar".to_string())?;
    Ok((nonce.to_vec(), enc))
}

fn open(row_id: Uuid, nonce: &[u8], enc: &[u8]) -> Result<String, String> {
    if nonce.len() != 24 {
        return Err("secreto dañado".into());
    }
    let c = cipher()?;
    let plain = c
        .decrypt(XNonce::from_slice(nonce), chacha20poly1305::aead::Payload { msg: enc, aad: row_id.as_bytes() })
        .map_err(|_| "no se pudo descifrar (¿cambió la clave del servidor?)".to_string())?;
    String::from_utf8(plain).map_err(|_| "secreto dañado".into())
}

/// Mismas reglas que el cliente: letras, números, punto, guion y guion bajo.
pub fn valid_username(u: &str) -> bool {
    !u.is_empty()
        && u.len() <= 64
        && !u.starts_with('-')
        && u.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SshCredentialDto {
    pub username: String,
    pub has_password: bool,
    pub last_used_at: Option<chrono::DateTime<chrono::Utc>>,
}

#[derive(Debug, Deserialize)]
pub struct SaveSshCredential {
    pub username: String,
    /// Nueva contraseña; `None` deja la que estaba.
    #[serde(default)]
    pub password: Option<String>,
    /// Borra la contraseña guardada pero deja el usuario.
    #[serde(default)]
    pub forget_password: bool,
}

#[derive(Debug, Deserialize)]
pub struct RevealSshCredential {
    pub username: String,
}

#[derive(Debug, Serialize)]
pub struct RevealedSshCredential {
    pub username: String,
    pub password: String,
}

/// Quien guarda o usa contraseñas SSH tiene que poder abrir SSH en ese servidor.
async fn check_access(state: &AppState, auth: &AuthContext, device_id: Uuid) -> Result<(), ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede usar SSH"));
    }
    crate::api::ensure_device_group_access(
        &state.pool,
        auth.user.organization_id,
        auth.user.id,
        &auth.user.role,
        device_id,
        true,
    )
    .await?;
    let kind: Option<String> = sqlx::query_scalar("SELECT kind FROM devices WHERE id = $1 AND organization_id = $2")
        .bind(device_id)
        .bind(auth.user.organization_id)
        .fetch_optional(&state.pool)
        .await?;
    match kind.as_deref() {
        Some("server") => Ok(()),
        Some(_) => Err(ApiError::bad_request("los usuarios SSH son solo para servidores con el agente Linux")),
        None => Err(ApiError::not_found("device not found in organization")),
    }
}

pub async fn list_credentials(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> Result<Json<Vec<SshCredentialDto>>, ApiError> {
    check_access(&state, &auth, device_id).await?;
    let rows = sqlx::query(
        "SELECT username, secret_enc IS NOT NULL AS has_password, last_used_at FROM ssh_credentials
         WHERE device_id = $1 AND owner_user_id = $2 AND organization_id = $3
         ORDER BY last_used_at DESC NULLS LAST, username",
    )
    .bind(device_id)
    .bind(auth.user.id)
    .bind(auth.user.organization_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.into_iter()
            .map(|r| SshCredentialDto {
                username: r.get("username"),
                has_password: r.get("has_password"),
                last_used_at: r.get("last_used_at"),
            })
            .collect(),
    ))
}

pub async fn save_credential(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
    Json(req): Json<SaveSshCredential>,
) -> Result<Json<SshCredentialDto>, ApiError> {
    check_access(&state, &auth, device_id).await?;
    let username = req.username.trim().to_string();
    if !valid_username(&username) {
        return Err(ApiError::bad_request("usuario inválido (solo letras, números, punto, guion y guion bajo)"));
    }
    let existing: Option<Uuid> =
        sqlx::query_scalar("SELECT id FROM ssh_credentials WHERE device_id = $1 AND owner_user_id = $2 AND username = $3")
            .bind(device_id)
            .bind(auth.user.id)
            .bind(&username)
            .fetch_optional(&state.pool)
            .await?;
    let id = existing.unwrap_or_else(Uuid::new_v4);
    let new_secret = match req.password.as_deref().filter(|p| !p.is_empty()) {
        Some(pw) if pw.len() > 1024 => return Err(ApiError::bad_request("contraseña demasiado larga")),
        Some(pw) => Some(seal(id, pw).map_err(ApiError::internal)?),
        None => None,
    };
    if existing.is_none() {
        sqlx::query(
            "INSERT INTO ssh_credentials (id, organization_id, device_id, owner_user_id, username) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(id)
        .bind(auth.user.organization_id)
        .bind(device_id)
        .bind(auth.user.id)
        .bind(&username)
        .execute(&state.pool)
        .await?;
    }
    if let Some((nonce, enc)) = &new_secret {
        sqlx::query("UPDATE ssh_credentials SET secret_nonce = $2, secret_enc = $3, updated_at = now() WHERE id = $1")
            .bind(id)
            .bind(nonce)
            .bind(enc)
            .execute(&state.pool)
            .await?;
    } else if req.forget_password {
        sqlx::query("UPDATE ssh_credentials SET secret_nonce = NULL, secret_enc = NULL, updated_at = now() WHERE id = $1")
            .bind(id)
            .execute(&state.pool)
            .await?;
    }
    let row = sqlx::query("SELECT secret_enc IS NOT NULL AS has_password, last_used_at FROM ssh_credentials WHERE id = $1")
        .bind(id)
        .fetch_one(&state.pool)
        .await?;
    let action = if new_secret.is_some() {
        "ssh.credential_saved"
    } else if req.forget_password {
        "ssh.credential_password_forgotten"
    } else {
        "ssh.credential_user_saved"
    };
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        action,
        "device",
        &device_id.to_string(),
        "success",
        json!({ "username": username }),
    )
    .await;
    Ok(Json(SshCredentialDto { username, has_password: row.get("has_password"), last_used_at: row.get("last_used_at") }))
}

pub async fn reveal_credential(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
    Json(req): Json<RevealSshCredential>,
) -> Result<Json<RevealedSshCredential>, ApiError> {
    check_access(&state, &auth, device_id).await?;
    let row = sqlx::query(
        "SELECT id, secret_nonce, secret_enc FROM ssh_credentials
         WHERE device_id = $1 AND owner_user_id = $2 AND organization_id = $3 AND username = $4",
    )
    .bind(device_id)
    .bind(auth.user.id)
    .bind(auth.user.organization_id)
    .bind(req.username.trim())
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("no hay contraseña guardada para ese usuario"))?;
    let id: Uuid = row.get("id");
    let (Some(nonce), Some(enc)) = (row.get::<Option<Vec<u8>>, _>("secret_nonce"), row.get::<Option<Vec<u8>>, _>("secret_enc")) else {
        return Err(ApiError::not_found("no hay contraseña guardada para ese usuario"));
    };
    let password = open(id, &nonce, &enc).map_err(ApiError::internal)?;
    sqlx::query("UPDATE ssh_credentials SET last_used_at = now() WHERE id = $1").bind(id).execute(&state.pool).await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "ssh.credential_used",
        "device",
        &device_id.to_string(),
        "success",
        json!({ "username": req.username.trim() }),
    )
    .await;
    Ok(Json(RevealedSshCredential { username: req.username.trim().to_string(), password }))
}

pub async fn delete_credential(
    State(state): State<AppState>,
    auth: AuthContext,
    Path((device_id, username)): Path<(Uuid, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    check_access(&state, &auth, device_id).await?;
    let n = sqlx::query("DELETE FROM ssh_credentials WHERE device_id = $1 AND owner_user_id = $2 AND username = $3")
        .bind(device_id)
        .bind(auth.user.id)
        .bind(&username)
        .execute(&state.pool)
        .await?
        .rows_affected();
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "ssh.credential_deleted",
        "device",
        &device_id.to_string(),
        "success",
        json!({ "username": username }),
    )
    .await;
    Ok(Json(json!({ "deleted": n })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seal_and_open_roundtrip() {
        let dir = std::env::temp_dir().join(format!("adv-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let _ = KEY_PATH.set(dir.join("agentdesk-secrets.key"));
        let id = Uuid::new_v4();
        let (n, e) = seal(id, "s3creta ñ").unwrap();
        assert_ne!(e, b"s3creta \xc3\xb1".to_vec());
        assert_eq!(open(id, &n, &e).unwrap(), "s3creta ñ");
        // Con otro id (fila) no abre.
        assert!(open(Uuid::new_v4(), &n, &e).is_err());
        assert!(valid_username("deploy.user-2"));
        assert!(!valid_username("-oProxyCommand"));
        assert!(!valid_username("a b"));
    }
}
