//! Agente para servidores Linux: comando de instalación `curl | sudo sh`, el
//! binario del agente y el túnel SSH por el relay.
//!
//! - `POST /api/v1/agent-install` (técnico logueado) crea un token de alta de 24 h
//!   (hasta 20 servidores, con grupo destino opcional) y devuelve el comando.
//! - `GET /dist/install-agent.sh` y `GET /dist/agent/{archivo}` son públicos: no
//!   llevan secretos; el token de alta viaja como argumento del script.
//! - `POST /api/v1/devices/{id}/ssh` abre una sesión de relay de tipo túnel: el
//!   agente se une como host y conecta 127.0.0.1:22; el cliente se une como visor.

use crate::auth::AuthContext;
use crate::state::{record_audit, ApiError, AppState};
use agentdesk_identity::{generate_high_entropy_token, sha256_hex};
use agentdesk_protocol::{AgentInstallRequest, AgentInstallResponse, ServerToAgentMessage, SshTunnelResponse};
use axum::body::Body;
use axum::extract::{Path, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{Duration, Utc};
use serde_json::json;
use sqlx::Row;
use tokio::fs;
use uuid::Uuid;

const AGENT_SCRIPT: &str = include_str!("../../../installers/linux/install-agent.sh");
const INSTALL_TTL_HOURS: i64 = 24;
const INSTALL_MAX_USES: i32 = 20;

pub fn agent_file() -> String {
    format!("agentdesk-agent-v{}-linux-x64", env!("CARGO_PKG_VERSION"))
}

/// Comando de instalación del agente Linux con un token de alta nuevo.
pub async fn agent_install(
    State(state): State<AppState>,
    auth: AuthContext,
    headers: HeaderMap,
    Json(req): Json<AgentInstallRequest>,
) -> Result<Json<AgentInstallResponse>, ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede instalar agentes"));
    }
    if let Some(gid) = req.group_id {
        let ok: Option<Uuid> = sqlx::query_scalar(
            "SELECT g.id FROM device_groups g
             LEFT JOIN device_group_shares s ON s.group_id = g.id AND s.user_id = $3
             WHERE g.id = $1 AND g.organization_id = $2
               AND (g.owner_user_id = $3 OR s.permission IN ('read_write', 'full_control') OR $4)",
        )
        .bind(gid)
        .bind(auth.user.organization_id)
        .bind(auth.user.id)
        .bind(crate::state::is_admin_role(&auth.user.role))
        .fetch_optional(&state.pool)
        .await?;
        if ok.is_none() {
            return Err(ApiError::forbidden("no podés agregar equipos a ese grupo"));
        }
    }
    let raw = generate_high_entropy_token();
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO enrollments (id, organization_id, token_hash, label, max_uses, expires_at, created_by, group_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
    )
    .bind(id)
    .bind(auth.user.organization_id)
    .bind(sha256_hex(raw.as_bytes()))
    .bind("Agente Linux (curl)")
    .bind(INSTALL_MAX_USES)
    .bind(Utc::now() + Duration::hours(INSTALL_TTL_HOURS))
    .bind(auth.user.id)
    .bind(req.group_id)
    .execute(&state.pool)
    .await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "agent_install.issued",
        "enrollment",
        &id.to_string(),
        "success",
        json!({ "group_id": req.group_id, "max_uses": INSTALL_MAX_USES }),
    )
    .await;
    let base = crate::dist::base_url(&headers, &state);
    let available = fs::metadata(state.artifacts_dir.join(agent_file())).await.is_ok();
    Ok(Json(AgentInstallResponse {
        curl: format!("curl -fsSL '{base}/dist/install-agent.sh' | sudo sh -s -- '{raw}'"),
        expires_hours: INSTALL_TTL_HOURS,
        max_uses: INSTALL_MAX_USES,
        available,
    }))
}

/// Script de instalación con la URL del servidor, la versión y el SHA-256 del binario.
pub async fn install_agent_script(State(state): State<AppState>, headers: HeaderMap) -> Response {
    let base = crate::dist::base_url(&headers, &state);
    let sha = fs::read(state.artifacts_dir.join(agent_file()))
        .await
        .map(|b| sha256_hex(&b))
        .unwrap_or_default();
    let script = AGENT_SCRIPT
        .replace("\r\n", "\n")
        .replace("__AGENTDESK_BASE__", &base)
        .replace("__AGENTDESK_FILE__", &agent_file())
        .replace("__AGENTDESK_SHA256__", &sha)
        .replace("__AGENTDESK_VERSION__", env!("CARGO_PKG_VERSION"));
    (
        [
            (CONTENT_TYPE, "text/x-shellscript; charset=utf-8".to_string()),
            (CACHE_CONTROL, "no-store".to_string()),
        ],
        script,
    )
        .into_response()
}

pub async fn agent_binary(State(state): State<AppState>, Path(filename): Path<String>) -> Result<Response, ApiError> {
    if filename != agent_file() {
        return Err(ApiError::not_found("versión del agente no disponible"));
    }
    let bytes = fs::read(state.artifacts_dir.join(&filename))
        .await
        .map_err(|_| ApiError::not_found("todavía no se publicó el agente Linux"))?;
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

/// Abre un túnel SSH hacia un servidor Linux con agente.
#[derive(Debug, Default, serde::Deserialize)]
pub struct SshTunnelRequest {
    #[serde(default)]
    pub device_password: Option<String>,
}

pub async fn device_ssh_tunnel(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
    body: Option<Json<SshTunnelRequest>>,
) -> Result<Json<SshTunnelResponse>, ApiError> {
    let req = body.map(|b| b.0).unwrap_or_default();
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede abrir SSH"));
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
    let row = sqlx::query("SELECT kind, public_code, hostname, personal_password_hash FROM devices WHERE id = $1 AND organization_id = $2")
        .bind(device_id)
        .bind(auth.user.organization_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("device not found in organization"))?;
    let kind: String = row.get("kind");
    if kind != "server" {
        return Err(ApiError::bad_request("SSH está disponible solo en servidores con el agente Linux"));
    }
    // Si el servidor tiene contraseña de acceso (se fija al instalar el agente), se exige.
    if let Some(hash) = row.get::<Option<String>, _>("personal_password_hash") {
        let pw = req.device_password.as_deref().map(str::trim).unwrap_or("");
        if pw.is_empty() {
            return Err(ApiError::unauthorized("device_password_required"));
        }
        if !agentdesk_identity::verify_password(pw, &hash).unwrap_or(false) {
            record_audit(
                &state.pool,
                Some(auth.user.organization_id),
                Some(auth.user.id),
                "user",
                "ssh.password_rejected",
                "device",
                &device_id.to_string(),
                "denied",
                json!({}),
            )
            .await;
            return Err(ApiError::unauthorized("contraseña del servidor incorrecta"));
        }
    }
    let agent_tx = state
        .active_agents
        .read()
        .await
        .get(&device_id)
        .cloned()
        .ok_or_else(|| ApiError::bad_request("el servidor está desconectado"))?;

    let session_id = Uuid::new_v4();
    let host_relay_token = generate_high_entropy_token();
    let viewer_relay_token = generate_high_entropy_token();
    sqlx::query(
        "INSERT INTO remote_sessions (id, organization_id, device_id, technician_id, allow_control, allow_clipboard, allow_files, host_relay_token, viewer_relay_token, status)
         VALUES ($1, $2, $3, $4, true, false, false, $5, $6, 'pending')",
    )
    .bind(session_id)
    .bind(auth.user.organization_id)
    .bind(device_id)
    .bind(auth.user.id)
    .bind(&host_relay_token)
    .bind(&viewer_relay_token)
    .execute(&state.pool)
    .await?;
    let relay_path = format!("/ws/relay/{session_id}");
    agent_tx
        .send(ServerToAgentMessage::OpenTunnel {
            session_id,
            relay_path: relay_path.clone(),
            host_relay_token,
            target_port: 22,
        })
        .map_err(|_| ApiError::bad_request("el servidor está desconectado"))?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "ssh.tunnel_opened",
        "remote_session",
        &session_id.to_string(),
        "success",
        json!({ "device_id": device_id, "hostname": row.get::<String, _>("hostname") }),
    )
    .await;
    Ok(Json(SshTunnelResponse {
        session_id,
        relay_path,
        viewer_relay_token,
        public_code: row.get("public_code"),
    }))
}
