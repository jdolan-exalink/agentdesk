//! Automatización: biblioteca de tareas (con campos, plantillas y firma de un
//! admin), ejecución en uno o muchos equipos (por etapas, con freno, cola para
//! los apagados y aprobación de un segundo admin), políticas por grupo con
//! ventana de mantenimiento, y chequeos que abren alertas con su arreglo.
//!
//! A los agentes 0.2.0+ se les manda `RunTask` (el agente verifica la firma y
//! aplica su política local); a los anteriores, `RunCommand` como siempre.

use crate::auth::AuthContext;
use crate::rmm_ai_api::{dispatch_agent_rpc, ensure_fresh_oauth_token, load_org_ai_config};
use crate::state::{is_admin_role, record_audit, ApiError, AppState};
use agentdesk_ai::{ask_copilot, CopilotRequest};
use agentdesk_protocol::{
    EndorseSignerRequest, GenerateScriptRequest, MaintenanceWindow, RegisterSignerRequest, RolloutOptions, RunScriptRequest,
    ScriptDto, ScriptRunDto, ScriptRunResultDto, ScriptScheduleDto, ServerToAgentMessage, SignTaskRequest, SignerCert,
    TaskParamDef, TaskPayload, TaskSignature, TaskSignerDto, TaskTemplateDto, UpdateScheduleRequest, UpsertScriptRequest,
};
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Timelike, Utc};
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use uuid::Uuid;

const MAX_BODY: usize = 64 * 1024;
const MAX_TARGETS: usize = 2000;
/// Lanzamientos a más equipos que esto piden la aprobación de otro admin.
pub const APPROVAL_MIN_TARGETS: usize = 100;
const DEFAULT_PARALLEL: i32 = 25;
const DEFAULT_QUEUE_HOURS: i32 = 48;

// ---------------------------------------------------------------------------
// Permisos
// ---------------------------------------------------------------------------

fn ensure_operator(auth: &AuthContext) -> Result<(), ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede gestionar ni ejecutar tareas"));
    }
    Ok(())
}

fn ensure_admin(auth: &AuthContext, what: &str) -> Result<(), ApiError> {
    if !is_admin_role(&auth.user.role) {
        return Err(ApiError::forbidden(format!("solo un administrador puede {what}")));
    }
    Ok(())
}

fn normalize_shell(s: &str) -> Result<&'static str, ApiError> {
    match s.trim().to_ascii_lowercase().as_str() {
        "powershell" | "ps" | "ps1" => Ok("powershell"),
        "cmd" | "bat" => Ok("cmd"),
        "bash" | "sh" | "shell" => Ok("bash"),
        _ => Err(ApiError::bad_request("shell debe ser powershell, cmd o bash")),
    }
}

/// ¿El equipo puede correr ese intérprete? (PowerShell/cmd en Windows; bash en Linux/macOS.)
pub fn shell_fits_os(shell: &str, os_name: &str) -> bool {
    let o = os_name.to_ascii_lowercase();
    let unix = ["linux", "ubuntu", "debian", "centos", "fedora", "rhel", "red hat", "alpine", "suse", "rocky", "alma", "mac", "darwin"]
        .iter()
        .any(|k| o.contains(k));
    if shell == "bash" {
        unix
    } else {
        !unix
    }
}

// ---------------------------------------------------------------------------
// Biblioteca
// ---------------------------------------------------------------------------

const SCRIPT_SELECT: &str = "SELECT s.id, s.organization_id, s.name, s.description, s.shell, s.body, s.timeout_secs, s.updated_at,
        s.kind, s.params, s.dangerous, s.template, s.version, s.signature, s.signed_version, ts.name AS signer_name
     FROM scripts s
     LEFT JOIN task_signers ts ON ts.organization_id = s.organization_id AND ts.pubkey = s.signature->>'signer'";

fn script_from_row(r: &sqlx::postgres::PgRow) -> ScriptDto {
    let version: i32 = r.get("version");
    let signed_version: Option<i32> = r.get("signed_version");
    let signature = r
        .get::<Option<serde_json::Value>, _>("signature")
        .and_then(|v| serde_json::from_value::<TaskSignature>(v).ok())
        .filter(|_| signed_version == Some(version));
    ScriptDto {
        id: r.get("id"),
        name: r.get("name"),
        description: r.get("description"),
        shell: r.get("shell"),
        body: r.get("body"),
        timeout_secs: r.get("timeout_secs"),
        updated_at: r.get("updated_at"),
        kind: r.get("kind"),
        params: serde_json::from_value(r.get::<serde_json::Value, _>("params")).unwrap_or_default(),
        dangerous: r.get("dangerous"),
        template: r.get("template"),
        version,
        signer_name: signature.as_ref().and_then(|_| r.get("signer_name")),
        signature,
    }
}

/// Lo que se firma de una tarea guardada.
pub fn payload_of(org: Uuid, s: &ScriptDto) -> TaskPayload {
    TaskPayload {
        task_id: s.id,
        org_id: org,
        version: s.version,
        name: s.name.clone(),
        kind: s.kind.clone(),
        shell: s.shell.clone(),
        body: s.body.clone(),
        params: s.params.clone(),
        timeout_secs: s.timeout_secs,
        dangerous: s.dangerous,
    }
}

pub async fn load_script(state: &AppState, org: Uuid, id: Uuid) -> Result<ScriptDto, ApiError> {
    let r = sqlx::query(&format!("{SCRIPT_SELECT} WHERE s.id = $1 AND s.organization_id = $2"))
        .bind(id)
        .bind(org)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("tarea no encontrada"))?;
    Ok(script_from_row(&r))
}

pub async fn list_scripts_for(state: &AppState, org: Uuid) -> Result<Vec<ScriptDto>, ApiError> {
    let rows = sqlx::query(&format!("{SCRIPT_SELECT} WHERE s.organization_id = $1 ORDER BY lower(s.name)"))
        .bind(org)
        .fetch_all(&state.pool)
        .await?;
    Ok(rows.iter().map(script_from_row).collect())
}

pub async fn list_scripts(State(state): State<AppState>, auth: AuthContext) -> Result<Json<Vec<ScriptDto>>, ApiError> {
    Ok(Json(list_scripts_for(&state, auth.user.organization_id).await?))
}

fn validate_params_defs(defs: &[TaskParamDef]) -> Result<(), ApiError> {
    let mut seen = HashSet::new();
    for d in defs {
        let ok = !d.name.is_empty() && d.name.len() <= 32 && d.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(ApiError::bad_request(format!("nombre de campo inválido: «{}» (letras, números y _)", d.name)));
        }
        if !seen.insert(d.name.to_ascii_lowercase()) {
            return Err(ApiError::bad_request(format!("el campo «{}» está repetido", d.name)));
        }
        if !matches!(d.kind.as_str(), "" | "text" | "package" | "number" | "url" | "path" | "choice" | "sha256") {
            return Err(ApiError::bad_request(format!("tipo de campo desconocido: {}", d.kind)));
        }
        if d.kind == "choice" && d.choices.is_empty() {
            return Err(ApiError::bad_request(format!("el campo «{}» necesita opciones", d.name)));
        }
    }
    if defs.len() > 12 {
        return Err(ApiError::bad_request("demasiados campos (máx. 12)"));
    }
    Ok(())
}

struct Validated {
    shell: &'static str,
    timeout: i32,
    kind: &'static str,
    params: Vec<TaskParamDef>,
}

fn validate(req: &UpsertScriptRequest) -> Result<Validated, ApiError> {
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request("la tarea necesita un nombre"));
    }
    if req.body.trim().is_empty() || req.body.len() > MAX_BODY {
        return Err(ApiError::bad_request("el script está vacío o es demasiado largo (64 KB)"));
    }
    let params = req.params.clone().unwrap_or_default();
    validate_params_defs(&params)?;
    let kind = match req.kind.as_deref().unwrap_or("action") {
        "check" => "check",
        _ => "action",
    };
    Ok(Validated { shell: normalize_shell(&req.shell)?, timeout: req.timeout_secs.unwrap_or(600).clamp(10, 3600), kind, params })
}

pub async fn create_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpsertScriptRequest>,
) -> Result<Json<ScriptDto>, ApiError> {
    ensure_admin(&auth, "crear tareas")?;
    let v = validate(&req)?;
    let id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO scripts (id, organization_id, name, description, shell, body, timeout_secs, created_by, kind, params, dangerous, template)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12)",
    )
    .bind(id)
    .bind(auth.user.organization_id)
    .bind(req.name.trim())
    .bind(req.description.trim())
    .bind(v.shell)
    .bind(&req.body)
    .bind(v.timeout)
    .bind(auth.user.id)
    .bind(v.kind)
    .bind(serde_json::to_value(&v.params).unwrap_or_default())
    .bind(req.dangerous.unwrap_or(false))
    .bind(req.template.clone().unwrap_or_default())
    .execute(&state.pool)
    .await?;
    let dto = load_script(&state, auth.user.organization_id, id).await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "script.created",
        "script",
        &dto.id.to_string(),
        "success",
        json!({ "name": dto.name, "shell": dto.shell, "kind": dto.kind }),
    )
    .await;
    Ok(Json(dto))
}

pub async fn update_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    Json(req): Json<UpsertScriptRequest>,
) -> Result<Json<ScriptDto>, ApiError> {
    ensure_admin(&auth, "editar tareas")?;
    let v = validate(&req)?;
    // Cualquier cambio sube la versión y deja la tarea sin firmar.
    let res = sqlx::query(
        "UPDATE scripts SET name = $3, description = $4, shell = $5, body = $6, timeout_secs = $7, kind = $8, params = $9,
                dangerous = $10, template = COALESCE($11, template), version = version + 1, updated_at = now()
         WHERE id = $1 AND organization_id = $2",
    )
    .bind(id)
    .bind(auth.user.organization_id)
    .bind(req.name.trim())
    .bind(req.description.trim())
    .bind(v.shell)
    .bind(&req.body)
    .bind(v.timeout)
    .bind(v.kind)
    .bind(serde_json::to_value(&v.params).unwrap_or_default())
    .bind(req.dangerous.unwrap_or(false))
    .bind(req.template.clone())
    .execute(&state.pool)
    .await?;
    if res.rows_affected() == 0 {
        return Err(ApiError::not_found("tarea no encontrada"));
    }
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "script.updated",
        "script",
        &id.to_string(),
        "success",
        json!({}),
    )
    .await;
    Ok(Json(load_script(&state, auth.user.organization_id, id).await?))
}

pub async fn delete_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_admin(&auth, "borrar tareas")?;
    sqlx::query("DELETE FROM scripts WHERE id = $1 AND organization_id = $2")
        .bind(id)
        .bind(auth.user.organization_id)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "script.deleted",
        "script",
        &id.to_string(),
        "success",
        json!({}),
    )
    .await;
    Ok(Json(json!({ "ok": true })))
}

pub async fn list_templates(_auth: AuthContext) -> Json<Vec<TaskTemplateDto>> {
    Json(crate::task_templates::templates())
}

// ---------------------------------------------------------------------------
// Firmantes y firma
// ---------------------------------------------------------------------------

fn signer_from_row(r: &sqlx::postgres::PgRow) -> TaskSignerDto {
    TaskSignerDto {
        id: r.get("id"),
        user_id: r.get("user_id"),
        user_name: r.get::<Option<String>, _>("user_name").unwrap_or_default(),
        cert: SignerCert {
            name: r.get("name"),
            pubkey: r.get("pubkey"),
            endorsed_by: r.get("endorsed_by"),
            endorsement: r.get("endorsement"),
        },
        active: r.get("active"),
        created_at: r.get("created_at"),
    }
}

const SIGNER_SELECT: &str = "SELECT t.id, t.user_id, u.display_name AS user_name, t.name, t.pubkey, t.endorsed_by, t.endorsement,
        t.active, t.created_at
     FROM task_signers t LEFT JOIN users u ON u.id = t.user_id";

pub async fn list_signers(State(state): State<AppState>, auth: AuthContext) -> Result<Json<Vec<TaskSignerDto>>, ApiError> {
    ensure_operator(&auth)?;
    let rows = sqlx::query(&format!("{SIGNER_SELECT} WHERE t.organization_id = $1 ORDER BY t.created_at"))
        .bind(auth.user.organization_id)
        .fetch_all(&state.pool)
        .await?;
    Ok(Json(rows.iter().map(signer_from_row).collect()))
}

/// Cadena para los agentes: todos los firmantes activos.
async fn signer_chain(state: &AppState, org: Uuid) -> Vec<SignerCert> {
    sqlx::query(&format!("{SIGNER_SELECT} WHERE t.organization_id = $1 AND t.active"))
        .bind(org)
        .fetch_all(&state.pool)
        .await
        .map(|rows| rows.iter().map(|r| signer_from_row(r).cert).collect())
        .unwrap_or_default()
}

fn valid_pubkey(pk: &str) -> bool {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.decode(pk.trim()).is_ok_and(|b| b.len() == 32)
}

/// Un admin registra la clave pública de su cliente. La primera de la organización queda
/// activa (raíz); las demás esperan que un firmante activo las autorice.
pub async fn register_signer(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<RegisterSignerRequest>,
) -> Result<Json<TaskSignerDto>, ApiError> {
    ensure_admin(&auth, "firmar tareas")?;
    let org = auth.user.organization_id;
    let pk = req.pubkey.trim().to_string();
    if !valid_pubkey(&pk) {
        return Err(ApiError::bad_request("clave pública inválida"));
    }
    let name: String = req.name.trim().chars().take(60).collect();
    if name.is_empty() {
        return Err(ApiError::bad_request("el firmante necesita un nombre"));
    }
    let existing = sqlx::query(&format!("{SIGNER_SELECT} WHERE t.organization_id = $1 AND t.pubkey = $2"))
        .bind(org)
        .bind(&pk)
        .fetch_optional(&state.pool)
        .await?;
    if let Some(r) = existing {
        return Ok(Json(signer_from_row(&r)));
    }
    let any_active: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM task_signers WHERE organization_id = $1 AND active)")
        .bind(org)
        .fetch_one(&state.pool)
        .await?;
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO task_signers (id, organization_id, user_id, name, pubkey, active) VALUES ($1, $2, $3, $4, $5, $6)")
        .bind(id)
        .bind(org)
        .bind(auth.user.id)
        .bind(&name)
        .bind(&pk)
        .bind(!any_active)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "task_signer.registered",
        "task_signer",
        &id.to_string(),
        "success",
        json!({ "name": name, "root": !any_active }),
    )
    .await;
    let r = sqlx::query(&format!("{SIGNER_SELECT} WHERE t.id = $1")).bind(id).fetch_one(&state.pool).await?;
    Ok(Json(signer_from_row(&r)))
}

/// Un firmante activo autoriza a otro (firma su clave).
pub async fn endorse_signer(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    Json(req): Json<EndorseSignerRequest>,
) -> Result<Json<TaskSignerDto>, ApiError> {
    ensure_admin(&auth, "autorizar firmantes")?;
    let org = auth.user.organization_id;
    let target = sqlx::query(&format!("{SIGNER_SELECT} WHERE t.id = $1 AND t.organization_id = $2"))
        .bind(id)
        .bind(org)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("firmante no encontrado"))?;
    let target = signer_from_row(&target);
    let endorser_ok: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM task_signers WHERE organization_id = $1 AND pubkey = $2 AND active AND user_id = $3)",
    )
    .bind(org)
    .bind(&req.endorsed_by)
    .bind(auth.user.id)
    .fetch_one(&state.pool)
    .await?;
    if !endorser_ok {
        return Err(ApiError::forbidden("tu clave de firma no está activa en esta organización"));
    }
    let msg = SignerCert::endorsement_bytes(org, &target.cert.pubkey, &target.cert.name);
    if !agentdesk_rmm::tasks::verify_sig(&req.endorsed_by, &msg, &req.endorsement) {
        return Err(ApiError::bad_request("la autorización no es válida"));
    }
    sqlx::query("UPDATE task_signers SET endorsed_by = $2, endorsement = $3, active = true WHERE id = $1")
        .bind(id)
        .bind(&req.endorsed_by)
        .bind(&req.endorsement)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "task_signer.endorsed",
        "task_signer",
        &id.to_string(),
        "success",
        json!({ "name": target.cert.name }),
    )
    .await;
    let r = sqlx::query(&format!("{SIGNER_SELECT} WHERE t.id = $1")).bind(id).fetch_one(&state.pool).await?;
    Ok(Json(signer_from_row(&r)))
}

pub async fn revoke_signer(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_admin(&auth, "quitar firmantes")?;
    sqlx::query("UPDATE task_signers SET active = false WHERE id = $1 AND organization_id = $2")
        .bind(id)
        .bind(auth.user.organization_id)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "task_signer.revoked",
        "task_signer",
        &id.to_string(),
        "success",
        json!({}),
    )
    .await;
    Ok(Json(json!({ "ok": true })))
}

/// Guarda la firma que hizo el cliente de un admin con su clave local.
pub async fn sign_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    Json(req): Json<SignTaskRequest>,
) -> Result<Json<ScriptDto>, ApiError> {
    ensure_admin(&auth, "firmar tareas")?;
    let org = auth.user.organization_id;
    let s = load_script(&state, org, id).await?;
    if s.version != req.version {
        return Err(ApiError::conflict("la tarea cambió mientras la firmabas; volvé a abrirla"));
    }
    let mine: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM task_signers WHERE organization_id = $1 AND pubkey = $2 AND active AND user_id = $3)",
    )
    .bind(org)
    .bind(&req.signature.signer)
    .bind(auth.user.id)
    .fetch_one(&state.pool)
    .await?;
    if !mine {
        return Err(ApiError::forbidden("tu clave de firma todavía no está autorizada"));
    }
    if !agentdesk_rmm::tasks::verify_sig(&req.signature.signer, &payload_of(org, &s).signing_bytes(), &req.signature.signature) {
        return Err(ApiError::bad_request("la firma no corresponde a esta versión de la tarea"));
    }
    sqlx::query("UPDATE scripts SET signature = $3, signed_version = $4, signed_by = $5 WHERE id = $1 AND organization_id = $2")
        .bind(id)
        .bind(org)
        .bind(serde_json::to_value(&req.signature).unwrap_or_default())
        .bind(req.version)
        .bind(auth.user.id)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "script.signed",
        "script",
        &id.to_string(),
        "success",
        json!({ "version": req.version, "name": s.name }),
    )
    .await;
    Ok(Json(load_script(&state, org, id).await?))
}

// ---------------------------------------------------------------------------
// IA: escribir una tarea
// ---------------------------------------------------------------------------

/// Saca el primer bloque de código ```...``` (o todo el texto si no hay).
pub fn extract_code_block(reply: &str) -> String {
    if let Some(start) = reply.find("```") {
        let after = &reply[start + 3..];
        let after = after.split_once('\n').map(|(_, rest)| rest).unwrap_or(after);
        if let Some(end) = after.find("```") {
            return after[..end].trim_end().to_string();
        }
    }
    reply.trim().to_string()
}

/// La IA escribe una tarea a partir de un objetivo en lenguaje natural.
pub async fn generate_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<GenerateScriptRequest>,
) -> Result<Json<UpsertScriptRequest>, ApiError> {
    ensure_operator(&auth)?;
    let shell = normalize_shell(&req.shell)?;
    if req.goal.trim().len() < 4 {
        return Err(ApiError::bad_request("contá qué querés que haga la tarea"));
    }
    let mut cfg = load_org_ai_config(&state.pool, auth.user.organization_id).await?;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap_or_default();
    ensure_fresh_oauth_token(&state, auth.user.organization_id, &mut cfg, &http, false).await;
    let lang = match shell {
        "powershell" => "PowerShell 5.1 (Windows, se ejecuta como SYSTEM, sin interacción)",
        "cmd" => "un archivo por lotes de cmd.exe (Windows, sin interacción)",
        _ => "bash (Linux, se ejecuta como root, sin interacción; detectá apt/dnf/yum/zypper si hace falta)",
    };
    let env_ref = if shell == "powershell" { "$env:AD_NOMBRE" } else if shell == "cmd" { "%AD_NOMBRE%" } else { "\"$AD_NOMBRE\"" };
    let prompt = format!(
        "Escribí una tarea en {lang} para: {goal}\n\
         Reglas: idempotente (si ya está hecho, no rompe nada), sin pedir datos al usuario.\n\
         Si conviene que quien la ejecute elija valores (un programa, una ruta, un umbral), NO los pongas fijos: \
         declaralos como campos y leelos de variables de entorno {env_ref} (el nombre en mayúsculas con prefijo AD_).\n\
         Si es una acción: imprimí al final `AGENTDESK_RESULT: <qué hizo>` y terminá con 0 si salió bien o distinto de 0 si falló.\n\
         Si es un chequeo (mide algo): imprimí `AGENTDESK_CHECK: ok|warning|critical <detalle>` y opcionalmente `AGENTDESK_VALUE: <número>`.\n\
         Respondé SOLO con estas líneas y después el script en un único bloque de código:\n\
         # Nombre: <nombre corto>\n# Descripción: <una línea>\n# Tipo: accion|chequeo\n\
         # Campo: <nombre_en_minusculas> | <etiqueta> | <text|package|number|url|path> | <valor por defecto o vacío>   (una línea por campo, o ninguna)",
        goal = req.goal.trim()
    );
    let resp = ask_copilot(
        &http,
        &cfg,
        CopilotRequest {
            prompt,
            machine_context: None,
            screenshot_jpeg_b64: None,
            model_override: None,
            reasoning_effort_override: Some("medium".into()),
            history: Vec::new(),
        },
    )
    .await
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if let Some(u) = resp.usage.clone() {
        state.ai_usage.lock().unwrap().insert(auth.user.organization_id, (u, Utc::now()));
    }
    Ok(Json(parse_generated(&resp.reply, shell, req.goal.trim())))
}

/// Interpreta la respuesta de la IA (encabezados + bloque de código).
pub fn parse_generated(reply: &str, shell: &str, goal: &str) -> UpsertScriptRequest {
    let head: Vec<&str> = reply.split("```").next().unwrap_or("").lines().collect();
    let field = |key: &str| {
        head.iter()
            .find_map(|l| l.trim().trim_start_matches('#').trim().strip_prefix(key).map(|v| v.trim().to_string()))
    };
    let mut params = Vec::new();
    for l in &head {
        if let Some(rest) = l.trim().trim_start_matches('#').trim().strip_prefix("Campo:") {
            let parts: Vec<&str> = rest.split('|').map(|x| x.trim()).collect();
            let name: String = parts
                .first()
                .unwrap_or(&"")
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
                .collect();
            if name.is_empty() {
                continue;
            }
            let kind = parts.get(2).copied().unwrap_or("text");
            params.push(TaskParamDef {
                label: parts.get(1).map(|s| s.to_string()).unwrap_or_else(|| name.clone()),
                kind: if matches!(kind, "text" | "package" | "number" | "url" | "path") { kind.into() } else { "text".into() },
                default: parts.get(3).map(|s| s.to_string()).unwrap_or_default(),
                required: parts.get(3).is_none_or(|d| d.is_empty()),
                name,
                ..Default::default()
            });
        }
    }
    let is_check = field("Tipo:").is_some_and(|t| t.to_lowercase().starts_with("cheq") || t.to_lowercase().starts_with("check"));
    UpsertScriptRequest {
        name: field("Nombre:").unwrap_or_else(|| goal.chars().take(48).collect()),
        description: field("Descripción:").unwrap_or_default(),
        shell: shell.to_string(),
        body: extract_code_block(reply),
        timeout_secs: Some(900),
        kind: Some(if is_check { "check" } else { "action" }.into()),
        params: Some(params),
        dangerous: Some(false),
        template: Some(String::new()),
    }
}

// ---------------------------------------------------------------------------
// Ejecución
// ---------------------------------------------------------------------------

pub struct Target {
    pub device_id: Uuid,
    pub hostname: String,
    pub os_name: String,
}

/// Equipos destino (explícitos + los del grupo) con permiso de escritura.
pub async fn resolve_targets(
    state: &AppState,
    auth_org: Uuid,
    user_id: Option<(Uuid, String)>,
    device_ids: &[Uuid],
    group_id: Option<Uuid>,
    all: bool,
) -> Result<(Vec<Target>, String), ApiError> {
    let mut ids: Vec<Uuid> = device_ids.to_vec();
    let mut label_parts = Vec::new();
    if all {
        label_parts.push("todos los equipos".to_string());
        let every: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM devices WHERE organization_id = $1")
            .bind(auth_org)
            .fetch_all(&state.pool)
            .await?;
        ids.extend(every);
    }
    if let Some(gid) = group_id {
        let name: Option<String> = sqlx::query_scalar("SELECT name FROM device_groups WHERE id = $1 AND organization_id = $2")
            .bind(gid)
            .bind(auth_org)
            .fetch_optional(&state.pool)
            .await?;
        let name = name.ok_or_else(|| ApiError::not_found("grupo no encontrado"))?;
        label_parts.push(format!("grupo {name}"));
        let gids: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM devices WHERE group_id = $1 AND organization_id = $2")
            .bind(gid)
            .bind(auth_org)
            .fetch_all(&state.pool)
            .await?;
        ids.extend(gids);
    }
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(ApiError::bad_request("elegí al menos un equipo o un grupo"));
    }
    if ids.len() > MAX_TARGETS {
        return Err(ApiError::bad_request(format!("demasiados equipos en una sola ejecución (máx. {MAX_TARGETS})")));
    }
    if let Some((uid, role)) = &user_id {
        for id in &ids {
            crate::api::ensure_device_group_access(&state.pool, auth_org, *uid, role, *id, true).await?;
        }
    }
    let rows = sqlx::query("SELECT id, hostname, os_name FROM devices WHERE organization_id = $1 AND id = ANY($2)")
        .bind(auth_org)
        .bind(&ids)
        .fetch_all(&state.pool)
        .await?;
    let targets: Vec<Target> = rows
        .iter()
        .map(|r| Target { device_id: r.get("id"), hostname: r.get("hostname"), os_name: r.get("os_name") })
        .collect();
    if !all && (label_parts.is_empty() || !device_ids.is_empty()) {
        if targets.len() == 1 && label_parts.is_empty() {
            label_parts.push(targets[0].hostname.clone());
        } else if !device_ids.is_empty() {
            label_parts.push(format!("{} equipos", device_ids.len()));
        }
    }
    Ok((targets, label_parts.join(" + ")))
}

/// Lo que se va a ejecutar (copia fija al momento de lanzar).
#[derive(Clone)]
pub struct TaskSpec {
    pub script_id: Option<Uuid>,
    pub name: String,
    pub kind: String,
    pub shell: String,
    pub timeout: i32,
    pub dangerous: bool,
    pub payload: TaskPayload,
    pub signature: Option<TaskSignature>,
}

impl TaskSpec {
    pub fn from_script(org: Uuid, s: &ScriptDto) -> Self {
        TaskSpec {
            script_id: Some(s.id),
            name: s.name.clone(),
            kind: s.kind.clone(),
            shell: s.shell.clone(),
            timeout: s.timeout_secs,
            dangerous: s.dangerous,
            payload: payload_of(org, s),
            signature: s.signature.clone(),
        }
    }
}

pub struct LaunchOptions {
    pub params: BTreeMap<String, String>,
    pub rollout: RolloutOptions,
    pub queue_hours: i32,
    pub remediation_script_id: Option<Uuid>,
    pub auto_remediate: bool,
    pub schedule_id: Option<Uuid>,
    pub needs_approval: bool,
}

fn rollout_or_default(r: Option<RolloutOptions>) -> RolloutOptions {
    let mut r = r.unwrap_or_default();
    r.pilot_count = r.pilot_count.clamp(0, 500);
    r.pilot_wait_minutes = r.pilot_wait_minutes.clamp(0, 24 * 60);
    r.stop_fail_pct = r.stop_fail_pct.clamp(0, 100);
    r.parallel = if r.parallel <= 0 { DEFAULT_PARALLEL } else { r.parallel.min(100) };
    r
}

/// Crea la ejecución y, salvo que espere aprobación, la arranca en segundo plano.
pub async fn start_run(
    state: &AppState,
    org: Uuid,
    created_by: Option<Uuid>,
    spec: TaskSpec,
    targets: Vec<Target>,
    label: String,
    opts: LaunchOptions,
) -> Result<Uuid, ApiError> {
    let run_id = Uuid::new_v4();
    let status = if opts.needs_approval { "awaiting_approval" } else { "running" };
    let rollout = rollout_or_default(Some(opts.rollout.clone()));
    sqlx::query(
        "INSERT INTO script_runs (id, organization_id, script_id, script_name, shell, body, target_label, created_by, schedule_id,
                status, kind, timeout_secs, params, payload, signature, rollout, remediation_script_id, auto_remediate, queue_hours)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17, $18, $19)",
    )
    .bind(run_id)
    .bind(org)
    .bind(spec.script_id)
    .bind(&spec.name)
    .bind(&spec.shell)
    .bind(&spec.payload.body)
    .bind(&label)
    .bind(created_by)
    .bind(opts.schedule_id)
    .bind(status)
    .bind(&spec.kind)
    .bind(spec.timeout)
    .bind(serde_json::to_value(&opts.params).unwrap_or_default())
    .bind(serde_json::to_value(&spec.payload).unwrap_or_default())
    .bind(spec.signature.as_ref().and_then(|s| serde_json::to_value(s).ok()))
    .bind(serde_json::to_value(&rollout).unwrap_or_default())
    .bind(opts.remediation_script_id)
    .bind(opts.auto_remediate)
    .bind(opts.queue_hours)
    .execute(&state.pool)
    .await?;

    let ids: Vec<Uuid> = targets.iter().map(|t| t.device_id).collect();
    let policies: HashMap<Uuid, Option<String>> = sqlx::query("SELECT id, task_policy FROM devices WHERE id = ANY($1)")
        .bind(&ids)
        .fetch_all(&state.pool)
        .await?
        .iter()
        .map(|r| (r.get("id"), r.get("task_policy")))
        .collect();
    let online: HashSet<Uuid> = state.active_agents.read().await.keys().copied().collect();
    let queue_until = (opts.queue_hours > 0).then(|| Utc::now() + ChronoDuration::hours(opts.queue_hours as i64));

    let mut rows: Vec<(Uuid, String, &'static str, String, i32)> = Vec::new();
    let mut pilot_left = rollout.pilot_count;
    // Primero los que están en línea, así el piloto sale de ahí.
    let mut sorted: Vec<&Target> = targets.iter().collect();
    sorted.sort_by_key(|t| !online.contains(&t.device_id));
    let mut runnable = 0;
    for t in sorted {
        let policy = policies.get(&t.device_id).cloned().flatten();
        let (st, why): (&'static str, String) = if !shell_fits_os(&spec.shell, &t.os_name) {
            ("skipped", "esta tarea no es para el sistema de este equipo".into())
        } else if policy.as_deref() == Some("off") {
            ("blocked", "el equipo no acepta tareas automáticas (política local)".into())
        } else if policy.as_deref() == Some("signed") && spec.signature.is_none() {
            ("blocked", "el equipo solo acepta tareas firmadas y esta no lo está".into())
        } else if online.contains(&t.device_id) {
            runnable += 1;
            ("pending", String::new())
        } else if queue_until.is_some() {
            runnable += 1;
            ("queued", "esperando que el equipo se conecte".into())
        } else {
            ("offline", "el equipo estaba desconectado".into())
        };
        let stage = if st == "pending" && pilot_left > 0 {
            pilot_left -= 1;
            1
        } else {
            2
        };
        rows.push((t.device_id, t.hostname.clone(), st, why, stage));
    }
    for (did, host, st, why, stage) in &rows {
        sqlx::query(
            "INSERT INTO script_run_results (run_id, device_id, hostname, status, stderr, stage, queued_until)
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(run_id)
        .bind(did)
        .bind(host)
        .bind(st)
        .bind(why)
        .bind(stage)
        .bind(if *st == "queued" { queue_until } else { None })
        .execute(&state.pool)
        .await?;
    }
    record_audit(
        &state.pool,
        Some(org),
        created_by,
        if created_by.is_some() { "user" } else { "system" },
        "script.run_started",
        "script_run",
        &run_id.to_string(),
        "success",
        json!({
            "script": spec.name, "targets": targets.len(), "runnable": runnable, "schedule_id": opts.schedule_id,
            "signed": spec.signature.is_some(), "awaiting_approval": opts.needs_approval, "params": opts.params,
        }),
    )
    .await;
    if opts.needs_approval {
        state.emit_event("script.run_awaiting_approval", org, run_id.to_string(), format!("«{}» espera la aprobación de un admin", spec.name));
    } else {
        spawn_worker(state.clone(), run_id);
    }
    Ok(run_id)
}

/// Ejecuta ya (o programa) una tarea en equipos y/o un grupo.
pub async fn run_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<RunScriptRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let spec = if let Some(sid) = req.script_id {
        TaskSpec::from_script(org, &load_script(&state, org, sid).await?)
    } else {
        ensure_admin(&auth, "ejecutar un script fuera de la biblioteca")?;
        let body = req.body.clone().unwrap_or_default();
        if body.trim().is_empty() || body.len() > MAX_BODY {
            return Err(ApiError::bad_request("el script está vacío o es demasiado largo"));
        }
        let shell = normalize_shell(req.shell.as_deref().unwrap_or("powershell"))?.to_string();
        let name = req.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Script suelto".into());
        TaskSpec {
            script_id: None,
            payload: TaskPayload {
                task_id: Uuid::nil(),
                org_id: org,
                version: 0,
                name: name.clone(),
                kind: "action".into(),
                shell: shell.clone(),
                body,
                params: Vec::new(),
                timeout_secs: 600,
                dangerous: false,
            },
            name,
            kind: "action".into(),
            shell,
            timeout: 600,
            dangerous: false,
            signature: None,
        }
    };
    // Los valores se validan igual que en el equipo (así el error sale acá y no en 300 equipos).
    agentdesk_rmm::tasks::validate_params(&spec.payload.params, &req.params).map_err(ApiError::bad_request)?;
    if let Some(rid) = req.remediation_script_id {
        load_script(&state, org, rid).await?;
    }
    let (targets, label) =
        resolve_targets(&state, org, Some((auth.user.id, auth.user.role.clone())), &req.device_ids, req.group_id, req.all_devices).await?;
    let queue_hours = req.queue_hours.unwrap_or(DEFAULT_QUEUE_HOURS).clamp(0, 24 * 14);

    if let Some(at) = req.schedule_at {
        let Some(sid) = spec.script_id else {
            return Err(ApiError::bad_request("para programar, guardá primero la tarea"));
        };
        let every = req.every_minutes.unwrap_or(0).clamp(0, 60 * 24 * 31);
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO script_schedules (id, organization_id, script_id, device_ids, group_id, target_label, next_run_at, every_minutes,
                    created_by, params, maint_window, rollout, remediation_script_id, auto_remediate, queue_hours, all_devices)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16)",
        )
        .bind(id)
        .bind(org)
        .bind(sid)
        .bind(&req.device_ids)
        .bind(req.group_id)
        .bind(&label)
        .bind(at)
        .bind(every)
        .bind(auth.user.id)
        .bind(serde_json::to_value(&req.params).unwrap_or_default())
        .bind(req.window.as_ref().and_then(|w| serde_json::to_value(w).ok()))
        .bind(req.rollout.as_ref().and_then(|r| serde_json::to_value(r).ok()))
        .bind(req.remediation_script_id)
        .bind(req.auto_remediate)
        .bind(queue_hours)
        .bind(req.all_devices)
        .execute(&state.pool)
        .await?;
        record_audit(
            &state.pool,
            Some(org),
            Some(auth.user.id),
            "user",
            "script.scheduled",
            "script_schedule",
            &id.to_string(),
            "success",
            json!({ "script": spec.name, "next_run_at": at, "every_minutes": every, "targets": targets.len(), "params": req.params }),
        )
        .await;
        return Ok(Json(json!({ "scheduled": true, "schedule_id": id })));
    }

    let needs_approval = spec.dangerous || targets.len() > APPROVAL_MIN_TARGETS;
    let run_id = start_run(
        &state,
        org,
        Some(auth.user.id),
        spec,
        targets,
        label,
        LaunchOptions {
            params: req.params.clone(),
            rollout: req.rollout.clone().unwrap_or_default(),
            queue_hours,
            remediation_script_id: req.remediation_script_id,
            auto_remediate: req.auto_remediate,
            schedule_id: None,
            needs_approval,
        },
    )
    .await?;
    Ok(Json(json!({ "scheduled": false, "run_id": run_id, "awaiting_approval": needs_approval })))
}

// ---------------------------------------------------------------------------
// Trabajador de cada ejecución
// ---------------------------------------------------------------------------

fn active_workers() -> &'static Mutex<HashSet<Uuid>> {
    static W: OnceLock<Mutex<HashSet<Uuid>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashSet::new()))
}

pub fn spawn_worker(state: AppState, run_id: Uuid) {
    if !active_workers().lock().unwrap().insert(run_id) {
        return;
    }
    tokio::spawn(async move {
        if let Err(e) = work(&state, run_id).await {
            tracing::warn!(%run_id, error = %e.message, "ejecución de tarea");
        }
        active_workers().lock().unwrap().remove(&run_id);
        // Si mientras cerraba llegó trabajo (un equipo que se conectó), seguir.
        let more: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM script_run_results x JOIN script_runs r ON r.id = x.run_id
             WHERE x.run_id = $1 AND x.status = 'pending' AND r.status = 'running')",
        )
        .bind(run_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(false);
        if more {
            spawn_worker(state.clone(), run_id);
        } else {
            let _ = finalize_if_done(&state, run_id).await;
        }
    });
}

struct RunCtl {
    org: Uuid,
    status: String,
    rollout: RolloutOptions,
    pilot_done_at: Option<DateTime<Utc>>,
}

async fn load_ctl(state: &AppState, run_id: Uuid) -> Result<RunCtl, ApiError> {
    let r = sqlx::query("SELECT organization_id, status, rollout, pilot_done_at FROM script_runs WHERE id = $1")
        .bind(run_id)
        .fetch_one(&state.pool)
        .await?;
    Ok(RunCtl {
        org: r.get("organization_id"),
        status: r.get("status"),
        rollout: rollout_or_default(r.get::<Option<serde_json::Value>, _>("rollout").and_then(|v| serde_json::from_value(v).ok())),
        pilot_done_at: r.get("pilot_done_at"),
    })
}

async fn count(state: &AppState, run_id: Uuid, stage: Option<i32>, statuses: &[&str]) -> i64 {
    let st: Vec<String> = statuses.iter().map(|s| s.to_string()).collect();
    sqlx::query_scalar(
        "SELECT count(*) FROM script_run_results WHERE run_id = $1 AND ($2::int IS NULL OR stage = $2) AND status = ANY($3)",
    )
    .bind(run_id)
    .bind(stage)
    .bind(&st)
    .fetch_one(&state.pool)
    .await
    .unwrap_or(0)
}

const EXECUTED: &[&str] = &["ok", "warning", "critical", "failed"];
const FAILED: &[&str] = &["failed"];

/// ¿Hay que frenar? Mira el % de fallas entre los que ya terminaron.
async fn should_stop(state: &AppState, run_id: Uuid, stage: Option<i32>, pct: i32, min_done: i64) -> Option<String> {
    if pct <= 0 {
        return None;
    }
    let done = count(state, run_id, stage, EXECUTED).await;
    if done < min_done.max(1) {
        return None;
    }
    let failed = count(state, run_id, stage, FAILED).await;
    (failed * 100 > pct as i64 * done).then(|| {
        format!(
            "frenada: falló en {failed} de {done} equipos{} (más del {pct} %)",
            if stage == Some(1) { " del piloto" } else { "" }
        )
    })
}

async fn stop_run(state: &AppState, run_id: Uuid, org: Uuid, reason: &str, status: &str) -> Result<(), ApiError> {
    sqlx::query("UPDATE script_runs SET status = $2, stop_reason = $3 WHERE id = $1 AND status IN ('running', 'awaiting_approval')")
        .bind(run_id)
        .bind(status)
        .bind(reason)
        .execute(&state.pool)
        .await?;
    sqlx::query(
        "UPDATE script_run_results SET status = 'cancelled', stderr = $2
         WHERE run_id = $1 AND status IN ('pending', 'queued', 'waiting')",
    )
    .bind(run_id)
    .bind(reason)
    .execute(&state.pool)
    .await?;
    state.emit_event("script.run_stopped", org, run_id.to_string(), reason.to_string());
    Ok(())
}

async fn work(state: &AppState, run_id: Uuid) -> Result<(), ApiError> {
    loop {
        let ctl = load_ctl(state, run_id).await?;
        if ctl.status != "running" {
            return Ok(());
        }
        let r = &ctl.rollout;
        if count(state, run_id, Some(1), &["pending", "running"]).await > 0 {
            process_stage(state, run_id, &ctl, 1).await?;
            continue;
        }
        let had_pilot = count(state, run_id, Some(1), &[]).await > 0 || sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM script_run_results WHERE run_id = $1 AND stage = 1",
        )
        .bind(run_id)
        .fetch_one(&state.pool)
        .await
        .unwrap_or(0)
            > 0;
        if had_pilot {
            let done_at = match ctl.pilot_done_at {
                Some(t) => t,
                None => {
                    let now = Utc::now();
                    sqlx::query("UPDATE script_runs SET pilot_done_at = $2 WHERE id = $1").bind(run_id).bind(now).execute(&state.pool).await?;
                    if let Some(why) = should_stop(state, run_id, Some(1), r.stop_fail_pct, 1).await {
                        stop_run(state, run_id, ctl.org, &why, "stopped").await?;
                        return Ok(());
                    }
                    state.emit_event("script.run_pilot_done", ctl.org, run_id.to_string(), "Piloto terminado".to_string());
                    now
                }
            };
            let resume = done_at + ChronoDuration::minutes(r.pilot_wait_minutes as i64);
            let now = Utc::now();
            if resume > now {
                let wait = (resume - now).to_std().unwrap_or_default().min(Duration::from_secs(30));
                tokio::time::sleep(wait).await;
                continue;
            }
        }
        if count(state, run_id, Some(2), &["pending"]).await > 0 {
            process_stage(state, run_id, &ctl, 2).await?;
            continue;
        }
        return Ok(());
    }
}

async fn process_stage(state: &AppState, run_id: Uuid, ctl: &RunCtl, stage: i32) -> Result<(), ApiError> {
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "SELECT device_id FROM script_run_results WHERE run_id = $1 AND stage = $2 AND status = 'pending' ORDER BY hostname",
    )
    .bind(run_id)
    .bind(stage)
    .fetch_all(&state.pool)
    .await?;
    let mut set = tokio::task::JoinSet::new();
    let mut it = ids.into_iter();
    let parallel = ctl.rollout.parallel.max(1) as usize;
    let mut stopped = false;
    loop {
        while !stopped && set.len() < parallel {
            let Some(did) = it.next() else { break };
            let st = state.clone();
            set.spawn(async move { exec_item(&st, run_id, did).await });
        }
        let Some(res) = set.join_next().await else { break };
        if let Ok(Err(e)) = res {
            tracing::warn!(%run_id, error = %e.message, "tarea en un equipo");
        }
        if stopped {
            continue;
        }
        let status: String = sqlx::query_scalar("SELECT status FROM script_runs WHERE id = $1")
            .bind(run_id)
            .fetch_one(&state.pool)
            .await
            .unwrap_or_default();
        if status != "running" {
            stopped = true;
            continue;
        }
        let min_done = if stage == 1 { i64::MAX } else { 5 };
        if let Some(why) = should_stop(state, run_id, Some(stage), ctl.rollout.stop_fail_pct, min_done).await {
            stop_run(state, run_id, ctl.org, &why, "stopped").await?;
            stopped = true;
        }
    }
    Ok(())
}

/// Línea `CLAVE: valor` (la última que aparezca).
fn marker<'a>(out: &'a str, key: &str) -> Option<&'a str> {
    out.lines().rev().find_map(|l| l.trim().strip_prefix(key).map(|v| v.trim()))
}

/// (estado, resumen, valor) a partir de lo que devolvió el equipo.
pub fn interpret(kind: &str, exit_code: i32, ok: bool, stdout: &str) -> (&'static str, String, Option<f64>) {
    let value = marker(stdout, "AGENTDESK_VALUE:").and_then(|v| v.replace(',', ".").parse::<f64>().ok());
    if exit_code == agentdesk_rmm::tasks::EXIT_REJECTED {
        return ("blocked", String::new(), None);
    }
    if kind == "check" {
        if let Some(c) = marker(stdout, "AGENTDESK_CHECK:") {
            let (lvl, rest) = c.split_once(' ').unwrap_or((c, ""));
            let st = match lvl.to_ascii_lowercase().as_str() {
                "ok" => "ok",
                "warning" | "aviso" | "warn" => "warning",
                "critical" | "critico" | "crítico" | "crit" => "critical",
                _ => "failed",
            };
            return (st, rest.trim().to_string(), value);
        }
        let st = match exit_code {
            0 => "ok",
            1 => "warning",
            2 => "critical",
            _ => "failed",
        };
        return (st, String::new(), value);
    }
    let summary = marker(stdout, "AGENTDESK_RESULT:").unwrap_or("").to_string();
    (if ok && exit_code == 0 { "ok" } else { "failed" }, summary, value)
}

fn ps_quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "''"))
}

fn sh_quote(v: &str) -> String {
    format!("'{}'", v.replace('\'', "'\\''"))
}

/// Para agentes anteriores a 0.2.0: los campos van como variables al principio del script.
pub fn legacy_command(shell: &str, body: &str, env: &[(String, String)]) -> String {
    let mut pre = String::new();
    for (k, v) in env {
        match shell {
            "bash" => pre.push_str(&format!("export {k}={}\n", sh_quote(v))),
            "cmd" => pre.push_str(&format!("set \"{k}={}\"\r\n", v.replace(['"', '%', '^', '&', '|', '<', '>'], ""))),
            _ => pre.push_str(&format!("$env:{k} = {}\n", ps_quote(v))),
        }
    }
    format!("{pre}{body}")
}

async fn exec_item(state: &AppState, run_id: Uuid, device_id: Uuid) -> Result<(), ApiError> {
    let claimed = sqlx::query(
        "UPDATE script_run_results SET status = 'running' WHERE run_id = $1 AND device_id = $2 AND status = 'pending'",
    )
    .bind(run_id)
    .bind(device_id)
    .execute(&state.pool)
    .await?;
    if claimed.rows_affected() == 0 {
        return Ok(());
    }
    let run = sqlx::query(
        "SELECT r.organization_id, r.kind, r.timeout_secs, r.params, r.payload, r.signature, r.shell, r.body, r.script_id,
                r.script_name, r.remediation_script_id, r.auto_remediate, r.queue_hours, d.task_policy
         FROM script_runs r JOIN devices d ON d.id = $2 WHERE r.id = $1",
    )
    .bind(run_id)
    .bind(device_id)
    .fetch_one(&state.pool)
    .await?;
    let org: Uuid = run.get("organization_id");
    let kind: String = run.get("kind");
    let timeout = run.get::<i32, _>("timeout_secs").clamp(10, 3600) as u64;
    let params: BTreeMap<String, String> = serde_json::from_value(run.get("params")).unwrap_or_default();
    let payload: Option<TaskPayload> = run.get::<Option<serde_json::Value>, _>("payload").and_then(|v| serde_json::from_value(v).ok());
    let signature: Option<TaskSignature> =
        run.get::<Option<serde_json::Value>, _>("signature").and_then(|v| serde_json::from_value(v).ok());
    let shell: String = run.get("shell");
    let policy: Option<String> = run.get("task_policy");

    if !state.active_agents.read().await.contains_key(&device_id) {
        // Se desconectó entre que se lanzó y le tocó el turno: vuelve a la cola.
        let h: i32 = run.get("queue_hours");
        let until = (h > 0).then(|| Utc::now() + ChronoDuration::hours(h as i64));
        sqlx::query("UPDATE script_run_results SET status = $3, queued_until = $4, stderr = $5 WHERE run_id = $1 AND device_id = $2")
            .bind(run_id)
            .bind(device_id)
            .bind(if until.is_some() { "queued" } else { "offline" })
            .bind(until)
            .bind(if until.is_some() { "esperando que el equipo se conecte" } else { "el equipo estaba desconectado" })
            .execute(&state.pool)
            .await?;
        return Ok(());
    }

    let res = match (&payload, policy.is_some()) {
        (Some(p), true) => {
            let chain = signer_chain(state, org).await;
            let (p, sig, prm) = (p.clone(), signature.clone(), params.clone());
            dispatch_agent_rpc(state, org, device_id, timeout + 20, move |request_id| ServerToAgentMessage::RunTask {
                request_id,
                payload: p,
                signature: sig,
                chain,
                params: prm,
                timeout_secs: timeout,
            })
            .await
        }
        _ => {
            let body = payload.as_ref().map(|p| p.body.clone()).unwrap_or_else(|| run.get("body"));
            let defs = payload.as_ref().map(|p| p.params.clone()).unwrap_or_default();
            let env = agentdesk_rmm::tasks::validate_params(&defs, &params).unwrap_or_default();
            let command = legacy_command(&shell, &body, &env);
            dispatch_agent_rpc(state, org, device_id, timeout + 15, move |request_id| ServerToAgentMessage::RunCommand {
                request_id,
                shell,
                command,
                timeout_secs: timeout,
            })
            .await
        }
    };
    let (status, code, out, err, ms, summary, value) = match res {
        Ok(v) => {
            let code = v.get("exit_code").and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
            let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(code == 0);
            let out = v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let err = v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let (mut st, mut summary, value) = interpret(&kind, code, ok, &out);
            if st == "blocked" {
                summary = err.clone();
            }
            // Chequeo de actualizaciones: guardar lo que falta y cruzarlo con el catálogo KEV.
            if out.contains("AGENTDESK_UPDATE") {
                match crate::security::record(state, org, device_id, &out).await {
                    Ok(kev) if !kev.is_empty() => {
                        let ids: Vec<&str> = kev.iter().take(3).map(|k| k.cve.as_str()).collect();
                        summary = format!(
                            "{} vulnerabilidad(es) explotada(s) activamente ({}{}) · {summary}",
                            kev.len(),
                            ids.join(", "),
                            if kev.len() > 3 { "…" } else { "" }
                        );
                        if matches!(st, "ok" | "warning") {
                            st = "critical";
                        }
                    }
                    Ok(_) => {}
                    Err(e) => tracing::warn!(%device_id, error = %e.message, "estado de seguridad"),
                }
            }
            (st, Some(code), out, err, v.get("duration_ms").and_then(|x| x.as_i64()), summary, value)
        }
        Err(e) => ("failed", None, String::new(), e.message, None, String::new(), None),
    };
    sqlx::query(
        "UPDATE script_run_results SET status = $3, exit_code = $4, stdout = $5, stderr = $6, duration_ms = $7, summary = $8,
                finished_at = now()
         WHERE run_id = $1 AND device_id = $2",
    )
    .bind(run_id)
    .bind(device_id)
    .bind(status)
    .bind(code)
    .bind(&out)
    .bind(&err)
    .bind(ms)
    .bind(&summary)
    .execute(&state.pool)
    .await?;
    if kind == "check" && matches!(status, "ok" | "warning" | "critical") {
        let script_id: Option<Uuid> = run.get("script_id");
        let name: String = run.get("script_name");
        let remediation: Option<Uuid> = run.get("remediation_script_id");
        let auto: bool = run.get("auto_remediate");
        sync_check_alert(state, org, device_id, script_id, &name, status, &summary, value, remediation, auto).await?;
    }
    Ok(())
}

/// Un chequeo en aviso/crítico abre (o actualiza) una alerta; en ok la resuelve.
#[allow(clippy::too_many_arguments)]
async fn sync_check_alert(
    state: &AppState,
    org: Uuid,
    device_id: Uuid,
    script_id: Option<Uuid>,
    name: &str,
    status: &str,
    summary: &str,
    value: Option<f64>,
    remediation: Option<Uuid>,
    auto_remediate: bool,
) -> Result<(), ApiError> {
    let fp = format!("task:{}", script_id.map(|s| s.to_string()).unwrap_or_else(|| name.to_string()));
    if status == "ok" {
        let res = sqlx::query(
            "UPDATE device_alerts SET status = 'resolved', resolved_at = now(), updated_at = now()
             WHERE device_id = $1 AND fingerprint = $2 AND status IN ('open', 'acknowledged')",
        )
        .bind(device_id)
        .bind(&fp)
        .execute(&state.pool)
        .await?;
        if res.rows_affected() > 0 {
            state.emit_event("device.alert_resolved", org, device_id.to_string(), format!("{name}: volvió a estar bien"));
        }
        return Ok(());
    }
    let text = if summary.is_empty() { name.to_string() } else { format!("{name}: {summary}") };
    let row = sqlx::query(
        "INSERT INTO device_alerts (id, organization_id, device_id, fingerprint, severity, status, summary, current_value,
                threshold, unit, remediation_script_id)
         VALUES ($1, $2, $3, $4, $5, 'open', $6, $7, 0, '', $8)
         ON CONFLICT (device_id, fingerprint) WHERE status IN ('open', 'acknowledged')
         DO UPDATE SET severity = EXCLUDED.severity, summary = EXCLUDED.summary, current_value = EXCLUDED.current_value,
             remediation_script_id = EXCLUDED.remediation_script_id, last_seen_at = now(),
             occurrence_count = device_alerts.occurrence_count + 1, updated_at = now()
         RETURNING id, (xmax = 0) AS inserted",
    )
    .bind(Uuid::new_v4())
    .bind(org)
    .bind(device_id)
    .bind(&fp)
    .bind(status)
    .bind(&text)
    .bind(value.unwrap_or(0.0))
    .bind(remediation)
    .fetch_one(&state.pool)
    .await?;
    let alert_id: Uuid = row.get("id");
    if row.get::<bool, _>("inserted") {
        state.emit_event("device.alert_opened", org, alert_id.to_string(), format!("Alerta {status}: {text}"));
    }
    if auto_remediate {
        if let Some(rid) = remediation {
            // No repetir el mismo arreglo en el mismo equipo más de una vez por hora.
            let recent: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM script_run_results x JOIN script_runs r ON r.id = x.run_id
                 WHERE r.script_id = $1 AND x.device_id = $2 AND r.created_at > now() - interval '1 hour')",
            )
            .bind(rid)
            .bind(device_id)
            .fetch_one(&state.pool)
            .await?;
            if !recent {
                let _ = remediate(state, org, None, rid, device_id, &format!("arreglo automático · {text}")).await;
            }
        }
    }
    Ok(())
}

/// Corre una tarea de arreglo en un equipo (con los valores por defecto de sus campos).
async fn remediate(state: &AppState, org: Uuid, by: Option<Uuid>, script_id: Uuid, device_id: Uuid, label: &str) -> Result<Uuid, ApiError> {
    let s = load_script(state, org, script_id).await?;
    let (targets, _) = resolve_targets(state, org, None, &[device_id], None, false).await?;
    start_run(
        state,
        org,
        by,
        TaskSpec::from_script(org, &s),
        targets,
        label.chars().take(200).collect(),
        LaunchOptions {
            params: BTreeMap::new(),
            rollout: RolloutOptions::default(),
            queue_hours: DEFAULT_QUEUE_HOURS,
            remediation_script_id: None,
            auto_remediate: false,
            schedule_id: None,
            needs_approval: false,
        },
    )
    .await
}

/// Botón "Arreglar" de una alerta que salió de un chequeo.
pub async fn remediate_alert(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(alert_id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let r = sqlx::query("SELECT device_id, remediation_script_id, summary FROM device_alerts WHERE id = $1 AND organization_id = $2")
        .bind(alert_id)
        .bind(org)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("alerta no encontrada"))?;
    let device_id: Uuid = r.get("device_id");
    let rid: Uuid = r
        .get::<Option<Uuid>, _>("remediation_script_id")
        .ok_or_else(|| ApiError::bad_request("esta alerta no tiene un arreglo asociado"))?;
    crate::api::ensure_device_group_access(&state.pool, org, auth.user.id, &auth.user.role, device_id, true).await?;
    let summary: String = r.get("summary");
    let run_id = remediate(&state, org, Some(auth.user.id), rid, device_id, &format!("arreglo · {summary}")).await?;
    Ok(Json(json!({ "run_id": run_id })))
}

async fn finalize_if_done(state: &AppState, run_id: Uuid) -> Result<(), ApiError> {
    let open = count(state, run_id, None, &["pending", "running", "queued", "waiting"]).await;
    if open > 0 {
        return Ok(());
    }
    let r = sqlx::query(
        "UPDATE script_runs SET finished_at = now(), status = CASE WHEN status = 'running' THEN 'done' ELSE status END
         WHERE id = $1 AND finished_at IS NULL AND status IN ('running', 'stopped', 'cancelled')
         RETURNING organization_id, script_name, schedule_id",
    )
    .bind(run_id)
    .fetch_optional(&state.pool)
    .await?;
    if let Some(r) = r {
        let org: Uuid = r.get("organization_id");
        let name: String = r.get("script_name");
        state.emit_event("script.run_finished", org, run_id.to_string(), format!("«{name}» terminó"));
    }
    Ok(())
}

/// Al conectarse un equipo: corre lo que tenía en cola.
pub async fn on_agent_connected(state: &AppState, device_id: Uuid) {
    let runs: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE script_run_results x SET status = 'pending', stderr = ''
         FROM script_runs r
         WHERE x.run_id = r.id AND r.status = 'running' AND x.device_id = $1 AND x.status = 'queued' AND x.queued_until > now()
         RETURNING x.run_id",
    )
    .bind(device_id)
    .fetch_all(&state.pool)
    .await
    .unwrap_or_default();
    for run_id in runs {
        spawn_worker(state.clone(), run_id);
    }
}

pub async fn approve_run(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_admin(&auth, "aprobar ejecuciones")?;
    let org = auth.user.organization_id;
    let r = sqlx::query("SELECT status, created_by, script_name FROM script_runs WHERE id = $1 AND organization_id = $2")
        .bind(id)
        .bind(org)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("ejecución no encontrada"))?;
    if r.get::<String, _>("status") != "awaiting_approval" {
        return Err(ApiError::conflict("esta ejecución no está esperando aprobación"));
    }
    if r.get::<Option<Uuid>, _>("created_by") == Some(auth.user.id) {
        let admins: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM users WHERE organization_id = $1 AND is_active AND role IN ('instance_admin', 'admin', 'org_admin')",
        )
        .bind(org)
        .fetch_one(&state.pool)
        .await?;
        if admins > 1 {
            return Err(ApiError::forbidden("la tiene que aprobar otro administrador"));
        }
    }
    sqlx::query("UPDATE script_runs SET status = 'running', approved_by = $2 WHERE id = $1")
        .bind(id)
        .bind(auth.user.id)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "script.run_approved",
        "script_run",
        &id.to_string(),
        "success",
        json!({ "script": r.get::<String, _>("script_name") }),
    )
    .await;
    spawn_worker(state.clone(), id);
    Ok(Json(json!({ "ok": true })))
}

pub async fn cancel_run(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let exists: bool = sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM script_runs WHERE id = $1 AND organization_id = $2)")
        .bind(id)
        .bind(org)
        .fetch_one(&state.pool)
        .await?;
    if !exists {
        return Err(ApiError::not_found("ejecución no encontrada"));
    }
    stop_run(&state, id, org, &format!("cancelada por {}", auth.user.display_name), "cancelled").await?;
    record_audit(&state.pool, Some(org), Some(auth.user.id), "user", "script.run_cancelled", "script_run", &id.to_string(), "success", json!({}))
        .await;
    finalize_if_done(&state, id).await?;
    Ok(Json(json!({ "ok": true })))
}

/// Vuelve a lanzar la misma tarea (la misma versión firmada) en los equipos que fallaron.
pub async fn retry_run(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let r = sqlx::query(
        "SELECT script_id, script_name, shell, kind, timeout_secs, params, payload, signature, rollout, remediation_script_id,
                auto_remediate, queue_hours
         FROM script_runs WHERE id = $1 AND organization_id = $2",
    )
    .bind(id)
    .bind(org)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("ejecución no encontrada"))?;
    let failed: Vec<Uuid> = sqlx::query_scalar(
        "SELECT device_id FROM script_run_results WHERE run_id = $1 AND status IN ('failed', 'expired', 'offline', 'cancelled')",
    )
    .bind(id)
    .fetch_all(&state.pool)
    .await?;
    if failed.is_empty() {
        return Err(ApiError::bad_request("no hay equipos para reintentar"));
    }
    let payload: TaskPayload = r
        .get::<Option<serde_json::Value>, _>("payload")
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or_else(|| ApiError::bad_request("esta ejecución es anterior a 0.2.0; lanzala de nuevo desde la biblioteca"))?;
    if payload.task_id.is_nil() {
        ensure_admin(&auth, "reintentar un script fuera de la biblioteca")?;
    }
    let (targets, _) = resolve_targets(&state, org, Some((auth.user.id, auth.user.role.clone())), &failed, None, false).await?;
    let name: String = r.get("script_name");
    let spec = TaskSpec {
        script_id: r.get("script_id"),
        kind: r.get("kind"),
        shell: r.get("shell"),
        timeout: r.get("timeout_secs"),
        dangerous: payload.dangerous,
        signature: r.get::<Option<serde_json::Value>, _>("signature").and_then(|v| serde_json::from_value(v).ok()),
        payload,
        name: name.clone(),
    };
    let needs_approval = spec.dangerous || targets.len() > APPROVAL_MIN_TARGETS;
    let run_id = start_run(
        &state,
        org,
        Some(auth.user.id),
        spec,
        targets,
        format!("reintento de {} equipos", failed.len()),
        LaunchOptions {
            params: serde_json::from_value(r.get("params")).unwrap_or_default(),
            rollout: r.get::<Option<serde_json::Value>, _>("rollout").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
            queue_hours: r.get("queue_hours"),
            remediation_script_id: r.get("remediation_script_id"),
            auto_remediate: r.get("auto_remediate"),
            schedule_id: None,
            needs_approval,
        },
    )
    .await?;
    Ok(Json(json!({ "run_id": run_id, "awaiting_approval": needs_approval })))
}

// ---------------------------------------------------------------------------
// Consultas
// ---------------------------------------------------------------------------

async fn run_dto(state: &AppState, r: &sqlx::postgres::PgRow, with_results: bool) -> Result<ScriptRunDto, ApiError> {
    let id: Uuid = r.get("id");
    let results = if with_results {
        sqlx::query(
            "SELECT device_id, hostname, status, exit_code, stdout, stderr, duration_ms, stage, summary FROM script_run_results
             WHERE run_id = $1
             ORDER BY CASE status WHEN 'critical' THEN 0 WHEN 'failed' THEN 1 WHEN 'warning' THEN 2 WHEN 'blocked' THEN 3
                                  WHEN 'running' THEN 4 ELSE 5 END, hostname",
        )
        .bind(id)
        .fetch_all(&state.pool)
        .await?
        .iter()
        .map(|x| ScriptRunResultDto {
            device_id: x.get("device_id"),
            hostname: x.get("hostname"),
            status: x.get("status"),
            exit_code: x.get("exit_code"),
            stdout: x.get("stdout"),
            stderr: x.get("stderr"),
            duration_ms: x.get("duration_ms"),
            stage: x.get("stage"),
            summary: x.get("summary"),
        })
        .collect()
    } else {
        Vec::new()
    };
    Ok(ScriptRunDto {
        id,
        script_id: r.get("script_id"),
        script_name: r.get("script_name"),
        shell: r.get("shell"),
        target_label: r.get("target_label"),
        created_at: r.get("created_at"),
        finished_at: r.get("finished_at"),
        total: r.get("total"),
        ok: r.get("ok"),
        failed: r.get("failed"),
        pending: r.get("pending"),
        results,
        status: r.get("status"),
        kind: r.get("kind"),
        queued: r.get("queued"),
        warning: r.get("warning"),
        created_by_name: r.get::<Option<String>, _>("created_by_name").unwrap_or_default(),
        approved_by_name: r.get::<Option<String>, _>("approved_by_name").unwrap_or_default(),
        stop_reason: r.get("stop_reason"),
        rollout: r.get::<Option<serde_json::Value>, _>("rollout").and_then(|v| serde_json::from_value(v).ok()),
    })
}

const RUN_SELECT: &str = "SELECT r.id, r.script_id, r.script_name, r.shell, r.target_label, r.created_at, r.finished_at, r.status,
        r.kind, r.stop_reason, r.rollout, cu.display_name AS created_by_name, au.display_name AS approved_by_name,
        count(x.device_id) AS total,
        count(x.device_id) FILTER (WHERE x.status = 'ok') AS ok,
        count(x.device_id) FILTER (WHERE x.status = 'warning') AS warning,
        count(x.device_id) FILTER (WHERE x.status IN ('failed', 'critical', 'offline', 'expired', 'blocked')) AS failed,
        count(x.device_id) FILTER (WHERE x.status IN ('pending', 'running', 'waiting')) AS pending,
        count(x.device_id) FILTER (WHERE x.status = 'queued') AS queued
     FROM script_runs r
     LEFT JOIN script_run_results x ON x.run_id = r.id
     LEFT JOIN users cu ON cu.id = r.created_by
     LEFT JOIN users au ON au.id = r.approved_by";
const RUN_GROUP: &str = "GROUP BY r.id, cu.display_name, au.display_name";

pub async fn list_runs(State(state): State<AppState>, auth: AuthContext) -> Result<Json<Vec<ScriptRunDto>>, ApiError> {
    let org = auth.user.organization_id;
    let rows = sqlx::query(&format!(
        "{RUN_SELECT} WHERE r.organization_id = $1 {RUN_GROUP}
         ORDER BY (r.status = 'awaiting_approval') DESC, r.created_at DESC LIMIT 60"
    ))
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let mut out = Vec::new();
    for r in &rows {
        out.push(run_dto(&state, r, false).await?);
    }
    Ok(Json(out))
}

pub async fn get_run(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<ScriptRunDto>, ApiError> {
    let org = auth.user.organization_id;
    let r = sqlx::query(&format!("{RUN_SELECT} WHERE r.organization_id = $1 AND r.id = $2 {RUN_GROUP}"))
        .bind(org)
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("ejecución no encontrada"))?;
    Ok(Json(run_dto(&state, &r, true).await?))
}

pub async fn list_schedules_for(state: &AppState, org: Uuid) -> Result<Vec<ScriptScheduleDto>, ApiError> {
    let rows = sqlx::query(
        "SELECT s.id, s.script_id, sc.name AS script_name, sc.kind, s.target_label, s.next_run_at, s.every_minutes, s.enabled,
                s.group_id, s.params, s.maint_window, s.remediation_script_id, rs.name AS remediation_name, s.auto_remediate,
                s.queue_hours, s.last_run_id, s.all_devices, sc.template
         FROM script_schedules s
         JOIN scripts sc ON sc.id = s.script_id
         LEFT JOIN scripts rs ON rs.id = s.remediation_script_id
         WHERE s.organization_id = $1 ORDER BY s.next_run_at",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let last_ids: Vec<Uuid> = rows.iter().filter_map(|r| r.get::<Option<Uuid>, _>("last_run_id")).collect();
    let mut counts: HashMap<Uuid, BTreeMap<String, i64>> = HashMap::new();
    for c in sqlx::query("SELECT run_id, status, count(*) AS n FROM script_run_results WHERE run_id = ANY($1) GROUP BY run_id, status")
        .bind(&last_ids)
        .fetch_all(&state.pool)
        .await?
    {
        counts.entry(c.get("run_id")).or_default().insert(c.get("status"), c.get("n"));
    }
    Ok(rows
        .iter()
        .map(|r| {
            let last: Option<Uuid> = r.get("last_run_id");
            ScriptScheduleDto {
                id: r.get("id"),
                script_id: r.get("script_id"),
                script_name: r.get("script_name"),
                target_label: r.get("target_label"),
                next_run_at: r.get("next_run_at"),
                every_minutes: r.get("every_minutes"),
                enabled: r.get("enabled"),
                group_id: r.get("group_id"),
                kind: r.get("kind"),
                params: serde_json::from_value(r.get("params")).unwrap_or_default(),
                window: r.get::<Option<serde_json::Value>, _>("maint_window").and_then(|v| serde_json::from_value(v).ok()),
                remediation_script_id: r.get("remediation_script_id"),
                remediation_name: r.get("remediation_name"),
                auto_remediate: r.get("auto_remediate"),
                queue_hours: r.get("queue_hours"),
                last_run_id: last,
                counts: last.and_then(|id| counts.get(&id).cloned()).unwrap_or_default(),
                all_devices: r.get("all_devices"),
                template: r.get("template"),
            }
        })
        .collect())
}

pub async fn list_schedules(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<ScriptScheduleDto>>, ApiError> {
    Ok(Json(list_schedules_for(&state, auth.user.organization_id).await?))
}

pub async fn update_schedule(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
    Json(req): Json<UpdateScheduleRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    if let Some(en) = req.enabled {
        sqlx::query(
            "UPDATE script_schedules SET enabled = $3,
                    next_run_at = CASE WHEN $3 AND next_run_at < now() THEN now() ELSE next_run_at END
             WHERE id = $1 AND organization_id = $2",
        )
        .bind(id)
        .bind(auth.user.organization_id)
        .bind(en)
        .execute(&state.pool)
        .await?;
        record_audit(
            &state.pool,
            Some(auth.user.organization_id),
            Some(auth.user.id),
            "user",
            if en { "script.schedule_enabled" } else { "script.schedule_paused" },
            "script_schedule",
            &id.to_string(),
            "success",
            json!({}),
        )
        .await;
    }
    Ok(Json(json!({ "ok": true })))
}

pub async fn delete_schedule(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    sqlx::query("DELETE FROM script_schedules WHERE id = $1 AND organization_id = $2")
        .bind(id)
        .bind(auth.user.organization_id)
        .execute(&state.pool)
        .await?;
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "script.schedule_deleted",
        "script_schedule",
        &id.to_string(),
        "success",
        json!({}),
    )
    .await;
    Ok(Json(json!({ "ok": true })))
}

// ---------------------------------------------------------------------------
// Programador
// ---------------------------------------------------------------------------

/// Próxima ejecución de una programación repetitiva (salta las que se perdieron).
pub fn next_after(prev: DateTime<Utc>, every_minutes: i32, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if every_minutes <= 0 {
        return None;
    }
    let step = ChronoDuration::minutes(every_minutes as i64);
    let mut next = prev + step;
    while next <= now {
        next += step;
    }
    Some(next)
}

/// Minutos que faltan para que abra la ventana (0 si ya está abierta).
pub fn minutes_until_window(w: &MaintenanceWindow, now: DateTime<Utc>) -> i64 {
    let local = ((now.hour() * 60 + now.minute()) as i64 + w.tz_offset_min as i64).rem_euclid(1440);
    let (s, e) = (w.start_min.rem_euclid(1440) as i64, w.end_min.rem_euclid(1440) as i64);
    let inside = if s == e {
        true
    } else if s < e {
        local >= s && local < e
    } else {
        local >= s || local < e
    };
    if inside {
        0
    } else {
        (s - local).rem_euclid(1440)
    }
}

/// Corre las programaciones vencidas una vez por minuto y vence las colas viejas.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        if let Err(e) = recover(&state).await {
            tracing::warn!(error = %e.message, "recuperando ejecuciones");
        }
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            if let Err(e) = run_due(&state).await {
                tracing::warn!(error = %e.message, "programador de tareas");
            }
            if let Err(e) = expire_queue(&state).await {
                tracing::warn!(error = %e.message, "cola de tareas");
            }
        }
    });
}

/// Al arrancar el servidor: lo que estaba corriendo se perdió; lo pendiente sigue.
async fn recover(state: &AppState) -> Result<(), ApiError> {
    sqlx::query(
        "UPDATE script_run_results SET status = 'failed', stderr = 'el servidor se reinició mientras corría', finished_at = now()
         WHERE status = 'running'",
    )
    .execute(&state.pool)
    .await?;
    let runs: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM script_runs WHERE status = 'running' AND finished_at IS NULL")
        .fetch_all(&state.pool)
        .await?;
    for r in runs {
        spawn_worker(state.clone(), r);
    }
    Ok(())
}

async fn expire_queue(state: &AppState) -> Result<(), ApiError> {
    let runs: Vec<Uuid> = sqlx::query_scalar(
        "UPDATE script_run_results SET status = 'expired', stderr = 'el equipo no se conectó antes de que venciera la espera'
         WHERE status = 'queued' AND queued_until <= now()
         RETURNING run_id",
    )
    .fetch_all(&state.pool)
    .await?;
    let uniq: HashSet<Uuid> = runs.into_iter().collect();
    for r in uniq {
        finalize_if_done(state, r).await?;
    }
    Ok(())
}

async fn run_due(state: &AppState) -> Result<(), ApiError> {
    let now = Utc::now();
    let due = sqlx::query(
        "SELECT id, organization_id, script_id, device_ids, group_id, target_label, next_run_at, every_minutes, params,
                maint_window, rollout, remediation_script_id, auto_remediate, queue_hours, all_devices
         FROM script_schedules WHERE enabled AND next_run_at <= $1",
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await?;
    for r in due {
        let id: Uuid = r.get("id");
        let org: Uuid = r.get("organization_id");
        let every: i32 = r.get("every_minutes");
        let window: Option<MaintenanceWindow> = r.get::<Option<serde_json::Value>, _>("maint_window").and_then(|v| serde_json::from_value(v).ok());
        if let Some(w) = &window {
            let wait = minutes_until_window(w, now);
            if wait > 0 {
                // Fuera de la ventana: correrla cuando abra.
                sqlx::query("UPDATE script_schedules SET next_run_at = $2 WHERE id = $1")
                    .bind(id)
                    .bind(now + ChronoDuration::minutes(wait))
                    .execute(&state.pool)
                    .await?;
                continue;
            }
        }
        // Primero mover/desactivar: si algo falla no se repite en bucle.
        match next_after(r.get("next_run_at"), every, now) {
            Some(next) => {
                sqlx::query("UPDATE script_schedules SET next_run_at = $2 WHERE id = $1").bind(id).bind(next).execute(&state.pool).await?;
            }
            None => {
                sqlx::query("UPDATE script_schedules SET enabled = false WHERE id = $1").bind(id).execute(&state.pool).await?;
            }
        }
        let script = match load_script(state, org, r.get("script_id")).await {
            Ok(s) => s,
            Err(e) => {
                tracing::warn!(schedule = %id, error = %e.message, "programación sin tarea");
                continue;
            }
        };
        let device_ids: Vec<Uuid> = r.get("device_ids");
        let group_id: Option<Uuid> = r.get("group_id");
        match resolve_targets(state, org, None, &device_ids, group_id, r.get("all_devices")).await {
            Ok((targets, _)) => {
                let run = start_run(
                    state,
                    org,
                    None,
                    TaskSpec::from_script(org, &script),
                    targets,
                    r.get("target_label"),
                    LaunchOptions {
                        params: serde_json::from_value(r.get("params")).unwrap_or_default(),
                        rollout: r.get::<Option<serde_json::Value>, _>("rollout").and_then(|v| serde_json::from_value(v).ok()).unwrap_or_default(),
                        queue_hours: r.get("queue_hours"),
                        remediation_script_id: r.get("remediation_script_id"),
                        auto_remediate: r.get("auto_remediate"),
                        schedule_id: Some(id),
                        needs_approval: false,
                    },
                )
                .await;
                if let Ok(run_id) = run {
                    let _ = sqlx::query("UPDATE script_schedules SET last_run_id = $2 WHERE id = $1").bind(id).bind(run_id).execute(&state.pool).await;
                }
            }
            Err(e) => tracing::warn!(schedule = %id, error = %e.message, "programación sin equipos"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shells_and_os() {
        assert!(shell_fits_os("powershell", "Windows 11 Pro"));
        assert!(!shell_fits_os("powershell", "Ubuntu 24.04 LTS"));
        assert!(shell_fits_os("bash", "Debian GNU/Linux 12"));
        assert!(shell_fits_os("bash", "macOS 15"));
        assert!(!shell_fits_os("bash", "windows"));
        assert_eq!(normalize_shell("PS").unwrap(), "powershell");
        assert!(normalize_shell("python").is_err());
    }

    #[test]
    fn code_block() {
        let r = "# Nombre: X\n```powershell\nwinget upgrade --all\n```\nlisto";
        assert_eq!(extract_code_block(r), "winget upgrade --all");
        assert_eq!(extract_code_block("echo hola"), "echo hola");
    }

    #[test]
    fn generated_with_fields() {
        let r = "# Nombre: Revisar backup\n# Descripción: mira el último backup\n# Tipo: chequeo\n# Campo: carpeta | Carpeta | path | D:\\Backups\n# Campo: horas | Horas máximas | number |\n```powershell\nWrite-Output 'AGENTDESK_CHECK: ok'\n```";
        let t = parse_generated(r, "powershell", "x");
        assert_eq!(t.name, "Revisar backup");
        assert_eq!(t.kind.as_deref(), Some("check"));
        let p = t.params.unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].name, "carpeta");
        assert_eq!(p[0].default, "D:\\Backups");
        assert!(!p[0].required);
        assert_eq!(p[1].kind, "number");
        assert!(p[1].required);
    }

    #[test]
    fn schedule_next() {
        let t0 = DateTime::parse_from_rfc3339("2026-11-28T03:00:00Z").unwrap().with_timezone(&Utc);
        let now = t0 + ChronoDuration::minutes(1440 * 2 + 5);
        assert_eq!(next_after(t0, 1440, now), Some(t0 + ChronoDuration::minutes(1440 * 3)));
        assert_eq!(next_after(t0, 0, now), None);
    }

    #[test]
    fn maintenance_window() {
        // 22:00 a 06:00 hora argentina (UTC-3).
        let w = MaintenanceWindow { start_min: 22 * 60, end_min: 6 * 60, tz_offset_min: -180 };
        let at = |h: u32, m: u32| DateTime::parse_from_rfc3339(&format!("2026-11-28T{h:02}:{m:02}:00Z")).unwrap().with_timezone(&Utc);
        assert_eq!(minutes_until_window(&w, at(2, 0)), 0); // 23:00 local
        assert_eq!(minutes_until_window(&w, at(8, 30)), 0); // 05:30 local
        assert_eq!(minutes_until_window(&w, at(9, 0)), 16 * 60); // 06:00 local → abre 22:00
        assert_eq!(minutes_until_window(&w, at(0, 30)), 30); // 21:30 local
    }

    #[test]
    fn interpret_results() {
        assert_eq!(interpret("check", 0, true, "x\nAGENTDESK_VALUE: 91,5\nAGENTDESK_CHECK: warning C: 91% usado").0, "warning");
        let (st, s, v) = interpret("check", 0, true, "AGENTDESK_VALUE: 91,5\nAGENTDESK_CHECK: critical C: lleno");
        assert_eq!((st, s.as_str(), v), ("critical", "C: lleno", Some(91.5)));
        assert_eq!(interpret("check", 2, false, "").0, "critical");
        assert_eq!(interpret("check", 9, false, "").0, "failed");
        assert_eq!(interpret("action", 0, true, "AGENTDESK_RESULT: 7zip instalado").1, "7zip instalado");
        assert_eq!(interpret("action", 1, false, "").0, "failed");
        assert_eq!(interpret("action", -3, false, "").0, "blocked");
    }

    #[test]
    fn legacy_env() {
        let env = vec![("AD_X".to_string(), "it's".to_string())];
        assert_eq!(legacy_command("powershell", "echo", &env), "$env:AD_X = 'it''s'\necho");
        assert_eq!(legacy_command("bash", "echo", &env), "export AD_X='it'\\''s'\necho");
    }
}
