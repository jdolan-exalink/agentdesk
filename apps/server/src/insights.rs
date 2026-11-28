//! Información de sesiones (estilo "Automatización e información") y revisión
//! de salud con IA de un grupo de equipos.
//!
//! - `GET /api/v1/ai/insights?days=30`: sesiones, equipos más atendidos, tipos
//!   de problema (tickets + consultas a la IA), scripts y uso de la IA.
//! - `POST /api/v1/ai/insights/summary`: la IA resume el período en un párrafo.
//! - `POST /api/v1/ai/health-check`: junta los logs de los equipos en línea de
//!   un grupo (o una lista) y la IA arma un informe por equipo.

use crate::auth::AuthContext;
use crate::rmm_ai_api::{dispatch_agent_rpc, ensure_fresh_oauth_token, load_org_ai_config};
use crate::state::{record_audit, ApiError, AppState};
use agentdesk_ai::{ask_copilot, CopilotRequest};
use agentdesk_protocol::ServerToAgentMessage;
use axum::extract::{Query, State};
use axum::Json;
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Categoría de un problema a partir del texto (consultas a la IA, tickets).
pub fn classify_problem(text: &str) -> &'static str {
    let t = text.to_lowercase();
    let has = |ks: &[&str]| ks.iter().any(|k| t.contains(k));
    if has(&["impresora", "imprim", "printer", "spooler", "escáner", "escaner"]) {
        "Impresoras"
    } else if has(&["internet", "red ", "wifi", "wi-fi", "dns", "vpn", "conexión", "conexion", "ping", "ip "]) {
        "Red e internet"
    } else if has(&["outlook", "correo", "mail", "exchange", "gmail"]) {
        "Correo"
    } else if has(&["lent", "cpu", "memoria", "ram", "rendimiento", "se cuelga", "congela"]) {
        "Rendimiento"
    } else if has(&["disco", "espacio", "almacenamiento", "ssd", "smart"]) {
        "Discos y espacio"
    } else if has(&["actualiz", "update", "upgrade", "parche", "winget", "apt "]) {
        "Actualizaciones"
    } else if has(&["contraseña", "password", "usuario", "login", "inicio de sesión", "bloquead", "cuenta"]) {
        "Cuentas y accesos"
    } else if has(&["virus", "malware", "defender", "antivirus", "ransom", "seguridad"]) {
        "Seguridad"
    } else if has(&["log", "evento", "error", "pantallazo", "bsod", "crash", "se cierra"]) {
        "Errores del sistema"
    } else if has(&["instal", "programa", "aplicación", "aplicacion", "office", "licencia"]) {
        "Programas"
    } else {
        "Otros"
    }
}

#[derive(Deserialize)]
pub struct InsightsQuery {
    #[serde(default)]
    pub days: Option<i64>,
}

async fn collect(state: &AppState, org: Uuid, days: i64) -> Result<Value, ApiError> {
    let sess = sqlx::query(
        "SELECT count(*) AS n,
                coalesce(sum(extract(epoch FROM (coalesce(ended_at, started_at) - started_at))) FILTER (WHERE started_at IS NOT NULL), 0)::float8 AS secs,
                count(DISTINCT device_id) AS devices
         FROM remote_sessions WHERE organization_id = $1 AND created_at > now() - make_interval(days => $2::int)",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_one(&state.pool)
    .await?;
    let n: i64 = sess.get("n");
    let secs: f64 = sess.get("secs");
    let top_devices: Vec<Value> = sqlx::query(
        "SELECT d.hostname, d.os_name, d.kind, count(*) AS n,
                coalesce(sum(extract(epoch FROM (coalesce(s.ended_at, s.started_at) - s.started_at))) FILTER (WHERE s.started_at IS NOT NULL), 0)::float8 AS secs
         FROM remote_sessions s JOIN devices d ON d.id = s.device_id
         WHERE s.organization_id = $1 AND s.created_at > now() - make_interval(days => $2::int)
         GROUP BY d.hostname, d.os_name, d.kind ORDER BY n DESC LIMIT 6",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_all(&state.pool)
    .await?
    .iter()
    .map(|r| {
        json!({
            "hostname": r.get::<String, _>("hostname"),
            "os_name": r.get::<String, _>("os_name"),
            "kind": r.get::<String, _>("kind"),
            "sessions": r.get::<i64, _>("n"),
            "minutes": (r.get::<f64, _>("secs") / 60.0).round(),
        })
    })
    .collect();

    // Tipos de problema: categorías de tickets + consultas a la IA clasificadas.
    let mut problems: std::collections::BTreeMap<String, i64> = Default::default();
    for r in sqlx::query(
        "SELECT category, description FROM support_requests WHERE organization_id = $1 AND created_at > now() - make_interval(days => $2::int)",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_all(&state.pool)
    .await?
    {
        let desc: String = r.get("description");
        *problems.entry(classify_problem(&desc).to_string()).or_default() += 1;
    }
    let prompts: Vec<String> = sqlx::query_scalar(
        "SELECT prompt FROM ai_conversations WHERE organization_id = $1 AND created_at > now() - make_interval(days => $2::int) ORDER BY created_at DESC LIMIT 400",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_all(&state.pool)
    .await?;
    for p in &prompts {
        *problems.entry(classify_problem(p).to_string()).or_default() += 1;
    }
    let mut problems: Vec<(String, i64)> = problems.into_iter().filter(|(k, _)| k != "Otros").collect();
    problems.sort_by(|a, b| b.1.cmp(&a.1));
    problems.truncate(6);

    let runs = sqlx::query(
        "SELECT count(DISTINCT r.id) AS runs,
                count(x.device_id) FILTER (WHERE x.status = 'ok') AS ok,
                count(x.device_id) FILTER (WHERE x.status IN ('failed', 'offline')) AS failed
         FROM script_runs r LEFT JOIN script_run_results x ON x.run_id = r.id
         WHERE r.organization_id = $1 AND r.created_at > now() - make_interval(days => $2::int)",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_one(&state.pool)
    .await?;

    let recent: Vec<Value> = sqlx::query(
        "SELECT c.prompt, c.created_at, d.hostname FROM ai_conversations c LEFT JOIN devices d ON d.id = c.device_id
         WHERE c.organization_id = $1 AND c.created_at > now() - make_interval(days => $2::int)
         ORDER BY c.created_at DESC LIMIT 8",
    )
    .bind(org)
    .bind(days as i32)
    .fetch_all(&state.pool)
    .await?
    .iter()
    .map(|r| {
        let p: String = r.get("prompt");
        json!({
            "prompt": p.chars().take(140).collect::<String>(),
            "category": classify_problem(&p),
            "hostname": r.get::<Option<String>, _>("hostname"),
            "created_at": r.get::<chrono::DateTime<Utc>, _>("created_at"),
        })
    })
    .collect();

    Ok(json!({
        "days": days,
        "sessions": n,
        "session_minutes": (secs / 60.0).round(),
        "avg_minutes": if n > 0 { (secs / 60.0 / n as f64 * 10.0).round() / 10.0 } else { 0.0 },
        "devices_attended": sess.get::<i64, _>("devices"),
        "top_devices": top_devices,
        "problem_types": problems.iter().map(|(k, v)| json!({ "category": k, "count": v })).collect::<Vec<_>>(),
        "ai_queries": prompts.len(),
        "script_runs": runs.get::<i64, _>("runs"),
        "script_ok": runs.get::<i64, _>("ok"),
        "script_failed": runs.get::<i64, _>("failed"),
        "recent_ai": recent,
    }))
}

pub async fn get_insights(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(q): Query<InsightsQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = q.days.unwrap_or(30).clamp(1, 365);
    Ok(Json(collect(&state, auth.user.organization_id, days).await?))
}

async fn ask(state: &AppState, org: Uuid, prompt: String, context: String, effort: &str) -> Result<String, ApiError> {
    let mut cfg = load_org_ai_config(&state.pool, org).await?;
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()
        .unwrap_or_default();
    ensure_fresh_oauth_token(state, org, &mut cfg, &http, false).await;
    let resp = ask_copilot(
        &http,
        &cfg,
        CopilotRequest {
            prompt,
            machine_context: Some(context),
            screenshot_jpeg_b64: None,
            model_override: None,
            reasoning_effort_override: Some(effort.into()),
            history: Vec::new(),
        },
    )
    .await
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if let Some(u) = resp.usage.clone() {
        state.ai_usage.lock().unwrap().insert(org, (u, Utc::now()));
    }
    Ok(resp.reply)
}

pub async fn insights_summary(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(q): Json<InsightsQuery>,
) -> Result<Json<Value>, ApiError> {
    let days = q.days.unwrap_or(30).clamp(1, 365);
    let org = auth.user.organization_id;
    let data = collect(&state, org, days).await?;
    let reply = ask(
        &state,
        org,
        format!(
            "Con estos datos de los últimos {days} días de soporte, escribí un resumen breve para el técnico: \
             qué tipos de problema dominan, qué equipos demandan más atención y por qué podría ser, \
             y 3 acciones concretas para reducir pedidos (por ejemplo scripts programados o revisiones). \
             Sin repetir números innecesarios; máximo 8 líneas."
        ),
        serde_json::to_string_pretty(&data).unwrap_or_default(),
        "medium",
    )
    .await?;
    Ok(Json(json!({ "summary": reply })))
}

#[derive(Deserialize)]
pub struct HealthCheckRequest {
    #[serde(default)]
    pub group_id: Option<Uuid>,
    #[serde(default)]
    pub device_ids: Vec<Uuid>,
}

/// Reduce el JSON de logs de un equipo a lo más útil para que entren varios.
fn compact_logs(v: &Value, max: usize) -> String {
    let mut s = v.to_string();
    if s.len() > max {
        s.truncate(max);
        s.push_str("…(recortado)");
    }
    s
}

pub async fn health_check(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<HealthCheckRequest>,
) -> Result<Json<Value>, ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede revisar equipos"));
    }
    let org = auth.user.organization_id;
    let mut ids = req.device_ids.clone();
    if let Some(gid) = req.group_id {
        let g: Vec<Uuid> = sqlx::query_scalar("SELECT id FROM devices WHERE group_id = $1 AND organization_id = $2")
            .bind(gid)
            .bind(org)
            .fetch_all(&state.pool)
            .await?;
        ids.extend(g);
    }
    ids.sort();
    ids.dedup();
    if ids.is_empty() {
        return Err(ApiError::bad_request("elegí un grupo o equipos"));
    }
    for id in &ids {
        crate::api::ensure_device_group_access(&state.pool, org, auth.user.id, &auth.user.role, *id, false).await?;
    }
    let online: std::collections::HashSet<Uuid> = state.active_agents.read().await.keys().copied().collect();
    let rows = sqlx::query("SELECT id, hostname, os_name FROM devices WHERE organization_id = $1 AND id = ANY($2)")
        .bind(org)
        .bind(&ids)
        .fetch_all(&state.pool)
        .await?;
    let mut offline = Vec::new();
    let mut tasks = Vec::new();
    let sem = Arc::new(tokio::sync::Semaphore::new(6));
    for r in rows.iter().take(40) {
        let id: Uuid = r.get("id");
        let host: String = r.get("hostname");
        if !online.contains(&id) {
            offline.push(host);
            continue;
        }
        let (st, sem) = (state.clone(), sem.clone());
        let os: String = r.get("os_name");
        tasks.push(tokio::spawn(async move {
            let _p = sem.acquire_owned().await;
            let v = dispatch_agent_rpc(&st, org, id, 55, |request_id| ServerToAgentMessage::RunDiagnostic {
                request_id,
                kind: "logs".into(),
            })
            .await;
            (host, os, v.map(|v| v.get("data").cloned().unwrap_or(v)))
        }));
    }
    let mut blocks = Vec::new();
    let mut checked = Vec::new();
    for t in tasks {
        if let Ok((host, os, res)) = t.await {
            match res {
                Ok(v) => {
                    blocks.push(format!("### {host} ({os})\n{}", compact_logs(&v, 7000)));
                    checked.push(host);
                }
                Err(e) => offline.push(format!("{host} (sin respuesta: {})", e.message)),
            }
        }
    }
    if blocks.is_empty() {
        return Ok(Json(json!({
            "report": "Ningún equipo en línea respondió, así que no hay logs para revisar.",
            "checked": checked,
            "offline": offline,
        })));
    }
    let report = ask(
        &state,
        org,
        "Revisá los logs de estos equipos y armá un informe de salud. Para cada equipo con problemas reales: \
         una línea con el equipo y la gravedad (🔴 crítico, 🟠 atención, 🟢 bien), qué pasa y cómo resolverlo. \
         Agrupá los equipos que están bien en una sola línea al final. Ignorá el ruido habitual de Windows/Linux. \
         Si un problema se repite en varios equipos, decilo primero y sugerí un script para corregirlo en todos."
            .into(),
        blocks.join("\n\n"),
        "high",
    )
    .await?;
    record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "ai.health_check",
        "device_group",
        &req.group_id.map(|g| g.to_string()).unwrap_or_else(|| "devices".into()),
        "success",
        json!({ "checked": checked.len(), "offline": offline.len() }),
    )
    .await;
    Ok(Json(json!({ "report": report, "checked": checked, "offline": offline })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies() {
        assert_eq!(classify_problem("La impresora no imprime"), "Impresoras");
        assert_eq!(classify_problem("Outlook no sincroniza el correo"), "Correo");
        assert_eq!(classify_problem("La PC está muy lenta"), "Rendimiento");
        assert_eq!(classify_problem("Analizá los logs de este equipo"), "Errores del sistema");
        assert_eq!(classify_problem("hola"), "Otros");
    }
}
