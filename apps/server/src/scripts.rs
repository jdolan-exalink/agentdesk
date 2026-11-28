//! Scripts y automatizaciones: biblioteca de scripts (con generación por IA),
//! ejecución en un equipo, varios o un grupo entero (en paralelo, con
//! resultados por equipo) y programaciones (una vez, diaria, semanal).
//!
//! La ejecución reutiliza `RunCommand` del canal de agentes, así que sirve
//! para los hosts Windows, QuickSupport y el agente de servidores Linux.

use crate::auth::AuthContext;
use crate::rmm_ai_api::{dispatch_agent_rpc, ensure_fresh_oauth_token, load_org_ai_config};
use crate::state::{record_audit, ApiError, AppState};
use agentdesk_ai::{ask_copilot, CopilotRequest};
use agentdesk_protocol::{
    GenerateScriptRequest, RunScriptRequest, ScriptDto, ScriptRunDto, ScriptRunResultDto, ScriptScheduleDto,
    ServerToAgentMessage, UpsertScriptRequest,
};
use axum::extract::{Path, State};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde_json::json;
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MAX_BODY: usize = 64 * 1024;
const MAX_TARGETS: usize = 500;

fn ensure_operator(auth: &AuthContext) -> Result<(), ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede gestionar ni ejecutar scripts"));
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

fn script_from_row(r: &sqlx::postgres::PgRow) -> ScriptDto {
    ScriptDto {
        id: r.get("id"),
        name: r.get("name"),
        description: r.get("description"),
        shell: r.get("shell"),
        body: r.get("body"),
        timeout_secs: r.get("timeout_secs"),
        updated_at: r.get("updated_at"),
    }
}

pub async fn list_scripts(State(state): State<AppState>, auth: AuthContext) -> Result<Json<Vec<ScriptDto>>, ApiError> {
    let rows = sqlx::query(
        "SELECT id, name, description, shell, body, timeout_secs, updated_at FROM scripts
         WHERE organization_id = $1 ORDER BY lower(name)",
    )
    .bind(auth.user.organization_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows.iter().map(script_from_row).collect()))
}

fn validate(req: &UpsertScriptRequest) -> Result<(&'static str, i32), ApiError> {
    if req.name.trim().is_empty() {
        return Err(ApiError::bad_request("el script necesita un nombre"));
    }
    if req.body.trim().is_empty() || req.body.len() > MAX_BODY {
        return Err(ApiError::bad_request("el script está vacío o es demasiado largo (64 KB)"));
    }
    Ok((normalize_shell(&req.shell)?, req.timeout_secs.unwrap_or(600).clamp(10, 3600)))
}

pub async fn create_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<UpsertScriptRequest>,
) -> Result<Json<ScriptDto>, ApiError> {
    ensure_operator(&auth)?;
    let (shell, timeout) = validate(&req)?;
    let row = sqlx::query(
        "INSERT INTO scripts (id, organization_id, name, description, shell, body, timeout_secs, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
         RETURNING id, name, description, shell, body, timeout_secs, updated_at",
    )
    .bind(Uuid::new_v4())
    .bind(auth.user.organization_id)
    .bind(req.name.trim())
    .bind(req.description.trim())
    .bind(shell)
    .bind(&req.body)
    .bind(timeout)
    .bind(auth.user.id)
    .fetch_one(&state.pool)
    .await?;
    let dto = script_from_row(&row);
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "script.created",
        "script",
        &dto.id.to_string(),
        "success",
        json!({ "name": dto.name, "shell": dto.shell }),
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
    ensure_operator(&auth)?;
    let (shell, timeout) = validate(&req)?;
    let row = sqlx::query(
        "UPDATE scripts SET name = $3, description = $4, shell = $5, body = $6, timeout_secs = $7, updated_at = now()
         WHERE id = $1 AND organization_id = $2
         RETURNING id, name, description, shell, body, timeout_secs, updated_at",
    )
    .bind(id)
    .bind(auth.user.organization_id)
    .bind(req.name.trim())
    .bind(req.description.trim())
    .bind(shell)
    .bind(&req.body)
    .bind(timeout)
    .fetch_optional(&state.pool)
    .await?
    .ok_or_else(|| ApiError::not_found("script no encontrado"))?;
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
    Ok(Json(script_from_row(&row)))
}

pub async fn delete_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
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

/// La IA escribe un script a partir de un objetivo en lenguaje natural.
pub async fn generate_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<GenerateScriptRequest>,
) -> Result<Json<UpsertScriptRequest>, ApiError> {
    ensure_operator(&auth)?;
    let shell = normalize_shell(&req.shell)?;
    if req.goal.trim().len() < 4 {
        return Err(ApiError::bad_request("contá qué querés que haga el script"));
    }
    let mut cfg = load_org_ai_config(&state.pool, auth.user.organization_id).await?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(90))
        .build()
        .unwrap_or_default();
    ensure_fresh_oauth_token(&state, auth.user.organization_id, &mut cfg, &http, false).await;
    let lang = match shell {
        "powershell" => "PowerShell 5.1 (Windows, se ejecuta como SYSTEM o administrador, sin interacción)",
        "cmd" => "un archivo por lotes de cmd.exe (Windows, sin interacción)",
        _ => "bash (Linux, se ejecuta como root, sin interacción; detectá apt/dnf/yum/zypper si hace falta)",
    };
    let prompt = format!(
        "Escribí un script en {lang} para: {goal}\n\
         Reglas: idempotente (si ya está hecho, no rompe nada), sin pedir datos al usuario, \
         que imprima en una línea clara qué hizo y que termine con código 0 si salió bien y distinto de 0 si falló. \
         Respondé SOLO con: una primera línea `# Nombre: <nombre corto>`, una segunda `# Descripción: <una línea>` \
         y el script completo dentro de un único bloque de código.",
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
    let field = |key: &str| {
        resp.reply
            .lines()
            .find_map(|l| l.trim().trim_start_matches('#').trim().strip_prefix(key).map(|v| v.trim().to_string()))
    };
    let body = extract_code_block(&resp.reply);
    Ok(Json(UpsertScriptRequest {
        name: field("Nombre:").unwrap_or_else(|| req.goal.trim().chars().take(48).collect()),
        description: field("Descripción:").unwrap_or_default(),
        shell: shell.to_string(),
        body,
        timeout_secs: Some(900),
    }))
}

struct Target {
    device_id: Uuid,
    hostname: String,
    os_name: String,
}

/// Equipos destino (explícitos + los del grupo) con permiso de escritura.
async fn resolve_targets(
    state: &AppState,
    auth_org: Uuid,
    user_id: Option<(Uuid, String)>,
    device_ids: &[Uuid],
    group_id: Option<Uuid>,
) -> Result<(Vec<Target>, String), ApiError> {
    let mut ids: Vec<Uuid> = device_ids.to_vec();
    let mut label_parts = Vec::new();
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
        return Err(ApiError::bad_request("demasiados equipos en una sola ejecución (máx. 500)"));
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
    if label_parts.is_empty() || !device_ids.is_empty() {
        if targets.len() == 1 && label_parts.is_empty() {
            label_parts.push(targets[0].hostname.clone());
        } else if !device_ids.is_empty() {
            label_parts.push(format!("{} equipos", device_ids.len()));
        }
    }
    Ok((targets, label_parts.join(" + ")))
}

/// Crea la ejecución y la corre en segundo plano (8 equipos a la vez).
#[allow(clippy::too_many_arguments)]
async fn start_run(
    state: &AppState,
    org: Uuid,
    created_by: Option<Uuid>,
    script_id: Option<Uuid>,
    name: String,
    shell: String,
    body: String,
    timeout: i32,
    targets: Vec<Target>,
    label: String,
    schedule_id: Option<Uuid>,
) -> Result<Uuid, ApiError> {
    let run_id = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO script_runs (id, organization_id, script_id, script_name, shell, body, target_label, created_by, schedule_id)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
    )
    .bind(run_id)
    .bind(org)
    .bind(script_id)
    .bind(&name)
    .bind(&shell)
    .bind(&body)
    .bind(&label)
    .bind(created_by)
    .bind(schedule_id)
    .execute(&state.pool)
    .await?;
    let online: std::collections::HashSet<Uuid> = state.active_agents.read().await.keys().copied().collect();
    let mut runnable = Vec::new();
    for t in &targets {
        let status = if !shell_fits_os(&shell, &t.os_name) {
            "skipped"
        } else if !online.contains(&t.device_id) {
            "offline"
        } else {
            runnable.push(t.device_id);
            "pending"
        };
        sqlx::query(
            "INSERT INTO script_run_results (run_id, device_id, hostname, status, stderr) VALUES ($1, $2, $3, $4, $5)",
        )
        .bind(run_id)
        .bind(t.device_id)
        .bind(&t.hostname)
        .bind(status)
        .bind(match status {
            "skipped" => "este script no es para el sistema de este equipo",
            "offline" => "el equipo estaba desconectado",
            _ => "",
        })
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
        json!({ "script": name, "targets": targets.len(), "runnable": runnable.len(), "schedule_id": schedule_id }),
    )
    .await;

    let st = state.clone();
    tokio::spawn(async move {
        let sem = Arc::new(tokio::sync::Semaphore::new(8));
        let mut tasks = Vec::new();
        for did in runnable {
            let (st, sem, shell, body) = (st.clone(), sem.clone(), shell.clone(), body.clone());
            tasks.push(tokio::spawn(async move {
                let _permit = sem.acquire_owned().await;
                let _ = sqlx::query("UPDATE script_run_results SET status = 'running' WHERE run_id = $1 AND device_id = $2")
                    .bind(run_id)
                    .bind(did)
                    .execute(&st.pool)
                    .await;
                let secs = timeout.clamp(10, 3600) as u64;
                let res = dispatch_agent_rpc(&st, org, did, secs + 15, |request_id| ServerToAgentMessage::RunCommand {
                    request_id,
                    shell: shell.clone(),
                    command: body.clone(),
                    timeout_secs: secs,
                })
                .await;
                let (status, code, out, err, ms) = match res {
                    Ok(v) => {
                        let code = v.get("exit_code").and_then(|x| x.as_i64()).unwrap_or(-1) as i32;
                        let ok = v.get("ok").and_then(|x| x.as_bool()).unwrap_or(code == 0);
                        (
                            if ok && code == 0 { "ok" } else { "failed" },
                            Some(code),
                            v.get("stdout").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                            v.get("stderr").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                            v.get("duration_ms").and_then(|x| x.as_i64()),
                        )
                    }
                    Err(e) => ("failed", None, String::new(), e.message, None),
                };
                let _ = sqlx::query(
                    "UPDATE script_run_results SET status = $3, exit_code = $4, stdout = $5, stderr = $6, duration_ms = $7, finished_at = now()
                     WHERE run_id = $1 AND device_id = $2",
                )
                .bind(run_id)
                .bind(did)
                .bind(status)
                .bind(code)
                .bind(out)
                .bind(err)
                .bind(ms)
                .execute(&st.pool)
                .await;
            }));
        }
        for t in tasks {
            let _ = t.await;
        }
        let _ = sqlx::query("UPDATE script_runs SET finished_at = now() WHERE id = $1")
            .bind(run_id)
            .execute(&st.pool)
            .await;
        st.emit_event("script.run_finished", org, run_id.to_string(), "Ejecución de script terminada".to_string());
    });
    Ok(run_id)
}

/// Ejecuta ya (o programa) un script en equipos y/o un grupo.
pub async fn run_script(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<RunScriptRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let (script_id, name, shell, body, timeout) = if let Some(sid) = req.script_id {
        let r = sqlx::query("SELECT name, shell, body, timeout_secs FROM scripts WHERE id = $1 AND organization_id = $2")
            .bind(sid)
            .bind(org)
            .fetch_optional(&state.pool)
            .await?
            .ok_or_else(|| ApiError::not_found("script no encontrado"))?;
        (Some(sid), r.get::<String, _>("name"), r.get::<String, _>("shell"), r.get::<String, _>("body"), r.get::<i32, _>("timeout_secs"))
    } else {
        let body = req.body.clone().unwrap_or_default();
        if body.trim().is_empty() || body.len() > MAX_BODY {
            return Err(ApiError::bad_request("el script está vacío o es demasiado largo"));
        }
        (
            None,
            req.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| "Script suelto".into()),
            normalize_shell(req.shell.as_deref().unwrap_or("powershell"))?.to_string(),
            body,
            600,
        )
    };
    let (targets, label) = resolve_targets(
        &state,
        org,
        Some((auth.user.id, auth.user.role.clone())),
        &req.device_ids,
        req.group_id,
    )
    .await?;

    if let Some(at) = req.schedule_at {
        let Some(sid) = script_id else {
            return Err(ApiError::bad_request("para programar, guardá primero el script"));
        };
        let every = req.every_minutes.unwrap_or(0).clamp(0, 60 * 24 * 31);
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO script_schedules (id, organization_id, script_id, device_ids, group_id, target_label, next_run_at, every_minutes, created_by)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)",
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
            json!({ "script": name, "next_run_at": at, "every_minutes": every, "targets": targets.len() }),
        )
        .await;
        return Ok(Json(json!({ "scheduled": true, "schedule_id": id })));
    }

    let run_id = start_run(&state, org, Some(auth.user.id), script_id, name, shell, body, timeout, targets, label, None).await?;
    Ok(Json(json!({ "scheduled": false, "run_id": run_id })))
}

async fn run_dto(state: &AppState, org: Uuid, r: &sqlx::postgres::PgRow, with_results: bool) -> Result<ScriptRunDto, ApiError> {
    let id: Uuid = r.get("id");
    let results = if with_results {
        sqlx::query(
            "SELECT device_id, hostname, status, exit_code, stdout, stderr, duration_ms FROM script_run_results
             WHERE run_id = $1 ORDER BY (status = 'failed') DESC, hostname",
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
        })
        .collect()
    } else {
        Vec::new()
    };
    let _ = org;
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
    })
}

const RUN_SELECT: &str = "SELECT r.id, r.script_id, r.script_name, r.shell, r.target_label, r.created_at, r.finished_at,
        count(x.device_id) AS total,
        count(x.device_id) FILTER (WHERE x.status = 'ok') AS ok,
        count(x.device_id) FILTER (WHERE x.status IN ('failed', 'offline')) AS failed,
        count(x.device_id) FILTER (WHERE x.status IN ('pending', 'running')) AS pending
     FROM script_runs r LEFT JOIN script_run_results x ON x.run_id = r.id";

pub async fn list_runs(State(state): State<AppState>, auth: AuthContext) -> Result<Json<Vec<ScriptRunDto>>, ApiError> {
    let org = auth.user.organization_id;
    let rows = sqlx::query(&format!(
        "{RUN_SELECT} WHERE r.organization_id = $1 GROUP BY r.id ORDER BY r.created_at DESC LIMIT 40"
    ))
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let mut out = Vec::new();
    for r in &rows {
        out.push(run_dto(&state, org, r, false).await?);
    }
    Ok(Json(out))
}

pub async fn get_run(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(id): Path<Uuid>,
) -> Result<Json<ScriptRunDto>, ApiError> {
    let org = auth.user.organization_id;
    let r = sqlx::query(&format!("{RUN_SELECT} WHERE r.organization_id = $1 AND r.id = $2 GROUP BY r.id"))
        .bind(org)
        .bind(id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("ejecución no encontrada"))?;
    Ok(Json(run_dto(&state, org, &r, true).await?))
}

pub async fn list_schedules(
    State(state): State<AppState>,
    auth: AuthContext,
) -> Result<Json<Vec<ScriptScheduleDto>>, ApiError> {
    let rows = sqlx::query(
        "SELECT s.id, s.script_id, sc.name AS script_name, s.target_label, s.next_run_at, s.every_minutes, s.enabled
         FROM script_schedules s JOIN scripts sc ON sc.id = s.script_id
         WHERE s.organization_id = $1 ORDER BY s.next_run_at",
    )
    .bind(auth.user.organization_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.iter()
            .map(|r| ScriptScheduleDto {
                id: r.get("id"),
                script_id: r.get("script_id"),
                script_name: r.get("script_name"),
                target_label: r.get("target_label"),
                next_run_at: r.get("next_run_at"),
                every_minutes: r.get("every_minutes"),
                enabled: r.get("enabled"),
            })
            .collect(),
    ))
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

/// Corre las programaciones vencidas una vez por minuto.
pub fn spawn_scheduler(state: AppState) {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(60));
        loop {
            tick.tick().await;
            if let Err(e) = run_due(&state).await {
                tracing::warn!(error = %e.message, "programador de scripts");
            }
        }
    });
}

async fn run_due(state: &AppState) -> Result<(), ApiError> {
    let now = Utc::now();
    let due = sqlx::query(
        "SELECT s.id, s.organization_id, s.script_id, s.device_ids, s.group_id, s.target_label, s.next_run_at, s.every_minutes,
                sc.name, sc.shell, sc.body, sc.timeout_secs
         FROM script_schedules s JOIN scripts sc ON sc.id = s.script_id
         WHERE s.enabled AND s.next_run_at <= $1",
    )
    .bind(now)
    .fetch_all(&state.pool)
    .await?;
    for r in due {
        let id: Uuid = r.get("id");
        let org: Uuid = r.get("organization_id");
        let every: i32 = r.get("every_minutes");
        // Primero mover/desactivar: si algo falla no se repite en bucle.
        match next_after(r.get("next_run_at"), every, now) {
            Some(next) => {
                sqlx::query("UPDATE script_schedules SET next_run_at = $2 WHERE id = $1")
                    .bind(id)
                    .bind(next)
                    .execute(&state.pool)
                    .await?;
            }
            None => {
                sqlx::query("UPDATE script_schedules SET enabled = false WHERE id = $1")
                    .bind(id)
                    .execute(&state.pool)
                    .await?;
            }
        }
        let device_ids: Vec<Uuid> = r.get("device_ids");
        let group_id: Option<Uuid> = r.get("group_id");
        match resolve_targets(state, org, None, &device_ids, group_id).await {
            Ok((targets, _)) => {
                let _ = start_run(
                    state,
                    org,
                    None,
                    Some(r.get("script_id")),
                    r.get("name"),
                    r.get("shell"),
                    r.get("body"),
                    r.get("timeout_secs"),
                    targets,
                    r.get("target_label"),
                    Some(id),
                )
                .await;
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
    fn schedule_next() {
        let t0 = DateTime::parse_from_rfc3339("2026-11-28T03:00:00Z").unwrap().with_timezone(&Utc);
        let now = t0 + ChronoDuration::minutes(1440 * 2 + 5);
        assert_eq!(next_after(t0, 1440, now), Some(t0 + ChronoDuration::minutes(1440 * 3)));
        assert_eq!(next_after(t0, 0, now), None);
    }
}
