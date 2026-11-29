//! Distribución del servidor (instalador de Windows y script de Linux).
//!
//! Solo el administrador de la instancia (`instance_admin`) la ve: `GET /api/v1/server-dist`
//! le entrega enlaces con un token de un día. Los archivos y el script `curl | sudo bash`
//! se sirven únicamente con ese token, así el comando se puede pegar en una consola de
//! Linux sin sesión iniciada pero no queda público.

use crate::auth::AuthContext;
use crate::state::{record_audit, ApiError, AppState};
use agentdesk_identity::{generate_high_entropy_token, sha256_hex};
use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Deserialize;
use serde_json::json;
use std::time::{Duration, Instant};
use tokio::fs;

const TOKEN_TTL: Duration = Duration::from_secs(24 * 3600);
const LINUX_SCRIPT: &str = include_str!("../../../installers/linux/install-server.sh");

pub fn windows_file() -> String {
    format!("agentdesk-server-v{}-windows-x64.zip", env!("CARGO_PKG_VERSION"))
}

pub fn linux_file() -> String {
    format!("agentdesk-server-v{}-linux-x64", env!("CARGO_PKG_VERSION"))
}

/// URL pública con la que el navegador llegó (respeta el proxy inverso).
pub(crate) fn base_url(headers: &HeaderMap, state: &AppState) -> String {
    let host = headers
        .get("x-forwarded-host")
        .or_else(|| headers.get("host"))
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|h| !h.is_empty() && h.chars().all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c)));
    // Si llegaron por el dominio público, usar su URL (con https) aunque el
    // proxy inverso no mande X-Forwarded-Proto o mande "http".
    let public = state.public_url.trim_end_matches('/');
    if let Some(h) = host {
        if public.split("://").nth(1).is_some_and(|p| p.eq_ignore_ascii_case(h)) {
            return public.to_string();
        }
    }
    match host {
        Some(h) => {
            let proto = headers
                .get("x-forwarded-proto")
                .and_then(|v| v.to_str().ok())
                .filter(|p| *p == "https" || *p == "http")
                .unwrap_or(if h.contains(':') { "http" } else { "https" });
            format!("{proto}://{h}")
        }
        None => state.public_url.trim_end_matches('/').to_string(),
    }
}

fn token_ok(state: &AppState, token: &str) -> bool {
    let mut map = state.dist_tokens.lock().unwrap();
    map.retain(|_, at| at.elapsed() < TOKEN_TTL);
    !token.is_empty() && map.contains_key(token)
}

async fn file_info(state: &AppState, name: &str) -> (bool, u64, String) {
    match fs::read(state.artifacts_dir.join(name)).await {
        Ok(bytes) => (true, bytes.len() as u64, sha256_hex(&bytes)),
        Err(_) => (false, 0, String::new()),
    }
}

/// Enlaces de descarga del servidor (solo administrador de la instancia).
pub async fn server_dist_info(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    if auth.user.role != "instance_admin" {
        return Err(ApiError::forbidden("solo el administrador de la instancia"));
    }
    let token = generate_high_entropy_token();
    state.dist_tokens.lock().unwrap().insert(token.clone(), Instant::now());
    let base = base_url(&headers, &state);
    let (win, lin) = (windows_file(), linux_file());
    let (win_ok, win_size, win_sha) = file_info(&state, &win).await;
    let (lin_ok, lin_size, lin_sha) = file_info(&state, &lin).await;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "server_dist.link_issued",
        "server_dist",
        env!("CARGO_PKG_VERSION"),
        "success",
        json!({}),
    )
    .await;
    Ok(Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "expires_hours": TOKEN_TTL.as_secs() / 3600,
        "windows": {
            "available": win_ok,
            "filename": win,
            "size_bytes": win_size,
            "sha256": win_sha,
            "url": format!("{base}/dist/server/{win}?t={token}"),
        },
        "linux": {
            "available": lin_ok,
            "filename": lin,
            "size_bytes": lin_size,
            "sha256": lin_sha,
            "curl": format!("curl -fsSL '{base}/dist/install-server.sh?t={token}' | sudo bash"),
        },
    })))
}

#[derive(Deserialize)]
pub struct TokenQuery {
    #[serde(default)]
    t: String,
}

pub async fn server_dist_file(
    State(state): State<AppState>,
    Path(filename): Path<String>,
    Query(q): Query<TokenQuery>,
) -> Result<Response, ApiError> {
    if !token_ok(&state, &q.t) {
        return Err(ApiError::forbidden("enlace vencido o inválido: generalo de nuevo en Descargas"));
    }
    if filename != windows_file() && filename != linux_file() {
        return Err(ApiError::not_found("artifact not found"));
    }
    let bytes = fs::read(state.artifacts_dir.join(&filename))
        .await
        .map_err(|_| ApiError::not_found("todavía no se publicó este paquete"))?;
    Ok((
        [
            (CONTENT_TYPE, "application/octet-stream".to_string()),
            (CONTENT_DISPOSITION, format!("attachment; filename=\"{filename}\"")),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from(bytes),
    )
        .into_response())
}

/// Script de instalación para Linux con la URL de este servidor y el token ya puestos.
pub async fn install_script(
    State(state): State<AppState>,
    Query(q): Query<TokenQuery>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    if !token_ok(&state, &q.t) {
        return Err(ApiError::forbidden("enlace vencido o inválido: generalo de nuevo en Descargas"));
    }
    let base = base_url(&headers, &state);
    let script = LINUX_SCRIPT
        .replace("\r\n", "\n")
        .replace("__AGENTDESK_BASE__", &base)
        .replace("__AGENTDESK_TOKEN__", &q.t)
        .replace("__AGENTDESK_VERSION__", env!("CARGO_PKG_VERSION"));
    Ok((
        [
            (CONTENT_TYPE, "text/x-shellscript; charset=utf-8".to_string()),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
        script,
    )
        .into_response())
}
