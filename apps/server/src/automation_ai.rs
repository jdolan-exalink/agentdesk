//! Asistente de administración y resumen del día.
//!
//! - `POST /api/v1/automation/assistant`: un pedido en castellano ("instalá 7-Zip
//!   en todo ALBA") se convierte en un plan concreto (tarea + campos + equipos +
//!   cuándo). No ejecuta nada: el cliente muestra el plan y, si la persona lo
//!   aprueba, lo manda tal cual a `/api/v1/scripts/run`.
//! - `GET /api/v1/automation/brief`: lo que hay que mirar hoy (alertas, equipos
//!   que no se conectan, ejecuciones que fallaron, aprobaciones pendientes).
//! - `POST /api/v1/automation/brief/summary`: un párrafo de la IA sobre eso.

use crate::auth::AuthContext;
use crate::rmm_ai_api::{ensure_fresh_oauth_token, load_org_ai_config};
use crate::scripts::{list_schedules_for, list_scripts_for, APPROVAL_MIN_TARGETS};
use crate::state::{ApiError, AppState};
use agentdesk_ai::{ask_copilot, ChatHistoryTurn, CopilotRequest};
use agentdesk_protocol::{
    AssistantPlan, AssistantRequest, AssistantResponse, BriefItem, DailyBriefDto, MaintenanceWindow, RolloutOptions,
    RunScriptRequest, UpsertScriptRequest,
};
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::Deserialize;
use serde_json::json;
use sqlx::Row;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use uuid::Uuid;

fn ensure_operator(auth: &AuthContext) -> Result<(), ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede usar la automatización"));
    }
    Ok(())
}

struct Dev {
    id: Uuid,
    hostname: String,
    os: String,
    group_id: Option<Uuid>,
    online: bool,
}

async fn devices(state: &AppState, org: Uuid) -> Result<Vec<Dev>, ApiError> {
    let online: HashSet<Uuid> = state.active_agents.read().await.keys().copied().collect();
    Ok(sqlx::query("SELECT id, hostname, os_name, group_id FROM devices WHERE organization_id = $1 ORDER BY hostname")
        .bind(org)
        .fetch_all(&state.pool)
        .await?
        .iter()
        .map(|r| {
            let id: Uuid = r.get("id");
            Dev { id, hostname: r.get("hostname"), os: r.get("os_name"), group_id: r.get("group_id"), online: online.contains(&id) }
        })
        .collect())
}

/// Lo que devuelve la IA (dentro de un bloque ```json).
#[derive(Debug, Default, Deserialize)]
struct AiPlan {
    #[serde(default)]
    reply: String,
    #[serde(default)]
    plan: Option<AiPlanBody>,
}

#[derive(Debug, Default, Deserialize)]
struct AiPlanBody {
    #[serde(default)]
    summary: String,
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    template: Option<String>,
    #[serde(default)]
    os: Option<String>,
    #[serde(default)]
    params: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    group_id: Option<String>,
    #[serde(default)]
    devices: Vec<String>,
    #[serde(default)]
    every_minutes: Option<i32>,
    #[serde(default)]
    start_at: Option<String>,
    #[serde(default)]
    window: Option<String>,
    #[serde(default)]
    pilot: Option<i32>,
}

/// Saca el primer objeto JSON de la respuesta (con o sin bloque de código).
fn extract_json(reply: &str) -> Option<serde_json::Value> {
    let body = crate::scripts::extract_code_block(reply);
    if let Ok(v) = serde_json::from_str(&body) {
        return Some(v);
    }
    let (a, b) = (reply.find('{')?, reply.rfind('}')?);
    serde_json::from_str(&reply[a..=b]).ok()
}

/// "22:00-06:00" → ventana en hora local de Argentina por defecto.
fn parse_window(s: &str, tz: i32) -> Option<MaintenanceWindow> {
    let (a, b) = s.split_once('-')?;
    let hm = |x: &str| {
        let (h, m) = x.trim().split_once(':').unwrap_or((x.trim(), "0"));
        Some(h.parse::<i32>().ok()? * 60 + m.parse::<i32>().ok()?)
    };
    Some(MaintenanceWindow { start_min: hm(a)?, end_min: hm(b)?, tz_offset_min: tz })
}

pub async fn assistant(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<AssistantRequest>,
) -> Result<Json<AssistantResponse>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    if req.message.trim().is_empty() {
        return Err(ApiError::bad_request("escribí qué necesitás"));
    }
    let tasks = list_scripts_for(&state, org).await?;
    let templates = crate::task_templates::templates();
    let devs = devices(&state, org).await?;
    let groups: Vec<(Uuid, String)> = sqlx::query("SELECT id, name FROM device_groups WHERE organization_id = $1 ORDER BY name")
        .bind(org)
        .fetch_all(&state.pool)
        .await?
        .iter()
        .map(|r| (r.get("id"), r.get("name")))
        .collect();
    let policies = list_schedules_for(&state, org).await.unwrap_or_default();

    let mut ctx = String::new();
    ctx.push_str("TAREAS DE LA BIBLIOTECA (id | nombre | tipo | sistema | campos | firmada):\n");
    for t in &tasks {
        let f: Vec<String> = t.params.iter().map(|p| format!("{}:{}", p.name, p.kind)).collect();
        ctx.push_str(&format!(
            "{} | {} | {} | {} | {} | {}\n",
            t.id,
            t.name,
            t.kind,
            if t.shell == "bash" { "linux" } else { "windows" },
            f.join(","),
            if t.signature.is_some() { "sí" } else { "no" }
        ));
    }
    ctx.push_str("\nPLANTILLAS (id | nombre | tipo | campos):\n");
    for t in &templates {
        let f: Vec<String> = t.variants[0].params.clone().unwrap_or_default().iter().map(|p| format!("{}:{}", p.name, p.kind)).collect();
        ctx.push_str(&format!("{} | {} | {} | {}\n", t.id, t.name, t.kind, f.join(",")));
    }
    ctx.push_str("\nGRUPOS (id | nombre | equipos | en línea):\n");
    for (gid, name) in &groups {
        let n = devs.iter().filter(|d| d.group_id == Some(*gid)).count();
        let on = devs.iter().filter(|d| d.group_id == Some(*gid) && d.online).count();
        ctx.push_str(&format!("{gid} | {name} | {n} | {on}\n"));
    }
    ctx.push_str(&format!("\nEQUIPOS ({} en total; nombre | sistema | grupo | en línea):\n", devs.len()));
    for d in devs.iter().take(400) {
        let g = d.group_id.and_then(|g| groups.iter().find(|x| x.0 == g)).map(|x| x.1.as_str()).unwrap_or("-");
        ctx.push_str(&format!("{} | {} | {} | {}\n", d.hostname, d.os, g, if d.online { "sí" } else { "no" }));
    }
    ctx.push_str("\nPOLÍTICAS ACTIVAS (tarea | destino | cada minutos):\n");
    for p in policies.iter().filter(|p| p.enabled) {
        ctx.push_str(&format!("{} | {} | {}\n", p.script_name, p.target_label, p.every_minutes));
    }

    let prompt = format!(
        "Sos el asistente de administración de AgentDesk. Ayudás a un técnico a administrar muchos equipos. \
         NUNCA ejecutás nada: proponés un plan y la persona lo aprueba.\n\
         Pedido: {msg}\n\n{ctx}\n\
         Respondé SOLO con un bloque ```json con este formato:\n\
         {{\"reply\": \"respuesta breve en castellano rioplatense\", \"plan\": null o {{\n\
           \"summary\": \"qué se va a hacer, en una línea\",\n\
           \"task_id\": \"id de una tarea de la biblioteca\" (preferí una existente; si no hay, usá \"template\"),\n\
           \"template\": \"id de plantilla\", \"os\": \"windows|linux\",\n\
           \"params\": {{\"campo\": \"valor\"}},\n\
           \"group_id\": \"id de grupo o null\", \"devices\": [\"nombres de equipos\"],\n\
           \"every_minutes\": 0 (una vez) o 1440 (diario) o 10080 (semanal) u otro número,\n\
           \"start_at\": \"now\" o fecha ISO 8601 UTC,\n\
           \"window\": \"HH:MM-HH:MM\" ventana de mantenimiento en hora local o null,\n\
           \"pilot\": cantidad de equipos de prueba antes del resto (0 si son pocos)\n\
         }}}}\n\
         Si el pedido es una pregunta, respondé en reply y plan null. Para instalar un programa en Windows el campo \
         'programa' es el ID de winget (por ejemplo 7zip.7zip, Google.Chrome, Mozilla.Firefox).",
        msg = req.message.trim()
    );
    let mut cfg = load_org_ai_config(&state.pool, org).await?;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(120)).build().unwrap_or_default();
    ensure_fresh_oauth_token(&state, org, &mut cfg, &http, false).await;
    let resp = ask_copilot(
        &http,
        &cfg,
        CopilotRequest {
            prompt,
            machine_context: None,
            screenshot_jpeg_b64: None,
            model_override: None,
            reasoning_effort_override: Some("medium".into()),
            history: req.history.iter().rev().take(6).rev().map(|(p, r)| ChatHistoryTurn { prompt: p.clone(), reply: r.clone() }).collect(),
        },
    )
    .await
    .map_err(|e| ApiError::bad_request(e.to_string()))?;
    if let Some(u) = resp.usage.clone() {
        state.ai_usage.lock().unwrap().insert(org, (u, Utc::now()));
    }
    let parsed: AiPlan = extract_json(&resp.reply).and_then(|v| serde_json::from_value(v).ok()).unwrap_or(AiPlan {
        reply: resp.reply.clone(),
        plan: None,
    });
    let plan = match parsed.plan {
        Some(p) => build_plan(p, &tasks, &templates, &devs, &groups).await,
        None => None,
    };
    crate::state::record_audit(
        &state.pool,
        Some(org),
        Some(auth.user.id),
        "user",
        "automation.assistant",
        "assistant",
        "",
        "success",
        json!({ "message": req.message.chars().take(300).collect::<String>(), "plan": plan.as_ref().map(|p| p.summary.clone()) }),
    )
    .await;
    Ok(Json(AssistantResponse { reply: parsed.reply, plan }))
}

async fn build_plan(
    p: AiPlanBody,
    tasks: &[agentdesk_protocol::ScriptDto],
    templates: &[agentdesk_protocol::TaskTemplateDto],
    devs: &[Dev],
    groups: &[(Uuid, String)],
) -> Option<AssistantPlan> {
    let params: BTreeMap<String, String> = p
        .params
        .iter()
        .map(|(k, v)| (k.clone(), v.as_str().map(|s| s.to_string()).unwrap_or_else(|| v.to_string())))
        .collect();
    let task = p.task_id.as_deref().and_then(|id| Uuid::parse_str(id).ok()).and_then(|id| tasks.iter().find(|t| t.id == id));
    let (script_id, script_name, signed, dangerous, new_task, shell): (Option<Uuid>, String, bool, bool, Option<UpsertScriptRequest>, String) =
        match task {
            Some(t) => (Some(t.id), t.name.clone(), t.signature.is_some(), t.dangerous, None, t.shell.clone()),
            None => {
                let tpl = templates.iter().find(|t| Some(t.id.as_str()) == p.template.as_deref())?;
                let linux = p.os.as_deref() == Some("linux");
                let v = tpl
                    .variants
                    .iter()
                    .find(|v| (v.shell == "bash") == linux)
                    .or_else(|| tpl.variants.first())?
                    .clone();
                (None, v.name.clone(), false, v.dangerous.unwrap_or(false), Some(v.clone()), v.shell.clone())
            }
        };
    let group_id = p.group_id.as_deref().and_then(|g| Uuid::parse_str(g).ok()).filter(|g| groups.iter().any(|x| x.0 == *g));
    let wanted: Vec<String> = p.devices.iter().map(|d| d.trim().to_lowercase()).collect();
    let device_ids: Vec<Uuid> = devs.iter().filter(|d| wanted.contains(&d.hostname.to_lowercase())).map(|d| d.id).collect();
    if group_id.is_none() && device_ids.is_empty() {
        return Some(AssistantPlan {
            summary: format!("{} · no encontré los equipos", p.summary),
            script_id,
            script_name,
            ..Default::default()
        });
    }
    let fits = |d: &Dev| crate::scripts::shell_fits_os(&shell, &d.os);
    let targets: Vec<&Dev> = devs
        .iter()
        .filter(|d| (group_id.is_some() && d.group_id == group_id) || device_ids.contains(&d.id))
        .filter(|d| fits(d))
        .collect();
    let total = targets.len() as i64;
    let online = targets.iter().filter(|d| d.online).count() as i64;
    let mut label = Vec::new();
    if let Some(g) = group_id.and_then(|g| groups.iter().find(|x| x.0 == g)) {
        label.push(format!("grupo {}", g.1));
    }
    if !device_ids.is_empty() {
        let names: Vec<String> = devs.iter().filter(|d| device_ids.contains(&d.id)).map(|d| d.hostname.clone()).take(4).collect();
        label.push(names.join(", "));
    }
    let every = p.every_minutes.unwrap_or(0).max(0);
    let start: Option<DateTime<Utc>> = match p.start_at.as_deref() {
        Some("now") | None => None,
        Some(s) => DateTime::parse_from_rfc3339(s).ok().map(|d| d.with_timezone(&Utc)),
    };
    let window = p.window.as_deref().and_then(|w| parse_window(w, -180));
    let schedule = every > 0 || start.is_some();
    let schedule_label = match (every, start) {
        (0, None) => "ahora".to_string(),
        (0, Some(t)) => format!("una vez, {}", (t + ChronoDuration::minutes(-180)).format("%d/%m %H:%M")),
        (1440, _) => "todos los días".into(),
        (10080, _) => "todas las semanas".into(),
        (m, _) if m % 60 == 0 => format!("cada {} h", m / 60),
        (m, _) => format!("cada {m} min"),
    } + &window.as_ref().map(|w| format!(" · ventana {:02}:{:02}–{:02}:{:02}", w.start_min / 60, w.start_min % 60, w.end_min / 60, w.end_min % 60)).unwrap_or_default();
    let pilot = p.pilot.unwrap_or(if total > 20 { 3 } else { 0 }).clamp(0, 50);
    Some(AssistantPlan {
        summary: p.summary,
        script_id,
        script_name,
        target_label: label.join(" + "),
        total,
        online,
        schedule_label,
        needs_signature: !signed,
        needs_second_admin: !schedule && (dangerous || total as usize > APPROVAL_MIN_TARGETS),
        run: Some(RunScriptRequest {
            script_id,
            device_ids,
            group_id,
            schedule_at: if schedule { Some(start.unwrap_or_else(Utc::now)) } else { None },
            every_minutes: schedule.then_some(every),
            params,
            rollout: Some(RolloutOptions { pilot_count: pilot, pilot_wait_minutes: if pilot > 0 { 10 } else { 0 }, stop_fail_pct: 20, parallel: 25 }),
            window,
            queue_hours: Some(48),
            ..Default::default()
        }),
        new_task,
    })
}

// ---------------------------------------------------------------------------
// Resumen del día
// ---------------------------------------------------------------------------

async fn build_brief(state: &AppState, org: Uuid) -> Result<DailyBriefDto, ApiError> {
    let mut items = Vec::new();

    // Ejecuciones que esperan la aprobación de un admin.
    for r in sqlx::query(
        "SELECT r.id, r.script_name, r.target_label, u.display_name FROM script_runs r LEFT JOIN users u ON u.id = r.created_by
         WHERE r.organization_id = $1 AND r.status = 'awaiting_approval' ORDER BY r.created_at",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?
    {
        items.push(BriefItem {
            level: "warning".into(),
            kind: "approval".into(),
            title: format!("«{}» espera aprobación", r.get::<String, _>("script_name")),
            detail: format!("{} · pedida por {}", r.get::<String, _>("target_label"), r.get::<Option<String>, _>("display_name").unwrap_or_default()),
            run_id: Some(r.get("id")),
            ..Default::default()
        });
    }

    // Alertas abiertas, agrupadas por tipo.
    let mut by_kind: HashMap<(String, String), (String, Vec<Uuid>, Vec<String>, Option<Uuid>)> = HashMap::new();
    for r in sqlx::query(
        "SELECT a.fingerprint, a.severity, a.summary, a.device_id, a.remediation_script_id, d.hostname
         FROM device_alerts a JOIN devices d ON d.id = a.device_id
         WHERE a.organization_id = $1 AND a.status = 'open' ORDER BY a.severity, a.last_seen_at DESC",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?
    {
        let key = (r.get::<String, _>("severity"), r.get::<String, _>("fingerprint"));
        let e = by_kind.entry(key).or_insert_with(|| (r.get("summary"), Vec::new(), Vec::new(), r.get("remediation_script_id")));
        e.1.push(r.get("device_id"));
        e.2.push(r.get("hostname"));
    }
    let mut alerts: Vec<_> = by_kind.into_iter().collect();
    alerts.sort_by(|a, b| (a.0 .0 != "critical", std::cmp::Reverse(a.1 .1.len())).cmp(&(b.0 .0 != "critical", std::cmp::Reverse(b.1 .1.len()))));
    for ((sev, fp), (summary, ids, hosts, fix)) in alerts.into_iter().take(8) {
        let n = ids.len();
        let what = summary.split(':').next().unwrap_or(&summary).to_string();
        items.push(BriefItem {
            level: sev.clone(),
            kind: if fp.contains("disk") || summary.to_lowercase().contains("disco") { "disk".into() } else { "alert".into() },
            title: if n == 1 { summary.clone() } else { format!("{what} en {n} equipos") },
            detail: hosts.iter().take(6).cloned().collect::<Vec<_>>().join(", ") + if n > 6 { "…" } else { "" },
            device_ids: ids,
            fix_script_id: fix,
            fix_label: if fix.is_some() { "Arreglar".into() } else { String::new() },
            ..Default::default()
        });
    }

    // Actualizaciones de seguridad (chequeo diario + catálogo KEV de CISA).
    let fix_updates: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM scripts WHERE organization_id = $1 AND template = 'updates' ORDER BY (shell = 'powershell') DESC, updated_at DESC LIMIT 1",
    )
    .bind(org)
    .fetch_optional(&state.pool)
    .await?;
    let sec = sqlx::query(
        "SELECT s.device_id, d.hostname, s.critical, s.important, jsonb_array_length(s.kev) AS kev_n, s.kev
         FROM device_security s JOIN devices d ON d.id = s.device_id
         WHERE s.organization_id = $1 AND (s.critical > 0 OR jsonb_array_length(s.kev) > 0)
         ORDER BY jsonb_array_length(s.kev) DESC, s.critical DESC",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let exploited: Vec<&sqlx::postgres::PgRow> = sec.iter().filter(|r| r.get::<i32, _>("kev_n") > 0).collect();
    if !exploited.is_empty() {
        let mut cves: Vec<String> = exploited
            .iter()
            .flat_map(|r| {
                serde_json::from_value::<Vec<agentdesk_protocol::KevHitDto>>(r.get("kev")).unwrap_or_default().into_iter().map(|k| k.cve)
            })
            .collect();
        cves.sort();
        cves.dedup();
        items.push(BriefItem {
            level: "critical".into(),
            kind: "security".into(),
            title: format!("{} equipos con vulnerabilidades que se están explotando", exploited.len()),
            detail: format!(
                "{} · {}",
                exploited.iter().take(5).map(|r| r.get::<String, _>("hostname")).collect::<Vec<_>>().join(", "),
                cves.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
            ),
            device_ids: exploited.iter().map(|r| r.get("device_id")).collect(),
            fix_script_id: fix_updates,
            fix_label: if fix_updates.is_some() { "Instalar".into() } else { String::new() },
            ..Default::default()
        });
    }
    let crit: Vec<&sqlx::postgres::PgRow> = sec.iter().filter(|r| r.get::<i32, _>("kev_n") == 0 && r.get::<i32, _>("critical") > 0).collect();
    if !crit.is_empty() {
        let total: i32 = crit.iter().map(|r| r.get::<i32, _>("critical")).sum();
        items.push(BriefItem {
            level: "warning".into(),
            kind: "security".into(),
            title: format!("{} equipos sin parches críticos ({total} en total)", crit.len()),
            detail: crit.iter().take(6).map(|r| r.get::<String, _>("hostname")).collect::<Vec<_>>().join(", "),
            device_ids: crit.iter().map(|r| r.get("device_id")).collect(),
            fix_script_id: fix_updates,
            fix_label: if fix_updates.is_some() { "Instalar".into() } else { String::new() },
            ..Default::default()
        });
    }

    // Equipos que no se conectan hace una semana.
    let stale: Vec<(Uuid, String)> = sqlx::query(
        "SELECT id, hostname FROM devices WHERE organization_id = $1 AND last_heartbeat_at < now() - interval '7 days' ORDER BY last_heartbeat_at",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?
    .iter()
    .map(|r| (r.get("id"), r.get("hostname")))
    .collect();
    if !stale.is_empty() {
        items.push(BriefItem {
            level: "warning".into(),
            kind: "offline".into(),
            title: format!("{} equipos sin conectarse hace más de 7 días", stale.len()),
            detail: stale.iter().take(6).map(|s| s.1.clone()).collect::<Vec<_>>().join(", "),
            device_ids: stale.iter().map(|s| s.0).collect(),
            ..Default::default()
        });
    }

    // Ejecuciones de las últimas 24 h con fallas.
    for r in sqlx::query(
        "SELECT r.id, r.script_name, count(*) FILTER (WHERE x.status IN ('failed', 'expired')) AS bad,
                count(*) FILTER (WHERE x.status = 'blocked') AS blocked, count(*) AS total, max(x.stderr) AS err
         FROM script_runs r JOIN script_run_results x ON x.run_id = r.id
         WHERE r.organization_id = $1 AND r.created_at > now() - interval '24 hours'
         GROUP BY r.id HAVING count(*) FILTER (WHERE x.status IN ('failed', 'expired', 'blocked')) > 0
         ORDER BY r.created_at DESC LIMIT 6",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?
    {
        let bad: i64 = r.get("bad");
        let blocked: i64 = r.get("blocked");
        let total: i64 = r.get("total");
        let mut detail = format!("{bad} de {total} equipos");
        if blocked > 0 {
            detail.push_str(&format!(" · {blocked} la rechazaron por su política (¿está firmada?)"));
        }
        items.push(BriefItem {
            level: if bad * 2 > total { "critical".into() } else { "warning".into() },
            kind: "failed_run".into(),
            title: format!("«{}» falló", r.get::<String, _>("script_name")),
            detail,
            run_id: Some(r.get("id")),
            fix_label: "Reintentar".into(),
            ..Default::default()
        });
    }

    let queued: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM script_run_results x JOIN script_runs r ON r.id = x.run_id WHERE r.organization_id = $1 AND x.status = 'queued'",
    )
    .bind(org)
    .fetch_one(&state.pool)
    .await?;
    if queued > 0 {
        items.push(BriefItem {
            level: "info".into(),
            kind: "queued".into(),
            title: format!("{queued} tareas esperando que su equipo se conecte"),
            ..Default::default()
        });
    }

    // Lo que salió bien en las políticas (para que no sea todo malas noticias).
    let ok_checks: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM script_run_results x JOIN script_runs r ON r.id = x.run_id
         WHERE r.organization_id = $1 AND r.created_at > now() - interval '24 hours' AND x.status = 'ok'",
    )
    .bind(org)
    .fetch_one(&state.pool)
    .await?;
    if ok_checks > 0 {
        items.push(BriefItem {
            level: "ok".into(),
            kind: "policy".into(),
            title: format!("{ok_checks} tareas y chequeos salieron bien en las últimas 24 h"),
            ..Default::default()
        });
    }
    Ok(DailyBriefDto { generated_at: Some(Utc::now()), items, ai_summary: String::new() })
}

pub async fn brief(State(state): State<AppState>, auth: AuthContext) -> Result<Json<DailyBriefDto>, ApiError> {
    ensure_operator(&auth)?;
    Ok(Json(build_brief(&state, auth.user.organization_id).await?))
}

pub async fn brief_summary(State(state): State<AppState>, auth: AuthContext) -> Result<Json<DailyBriefDto>, ApiError> {
    ensure_operator(&auth)?;
    let org = auth.user.organization_id;
    let mut b = build_brief(&state, org).await?;
    if b.items.is_empty() {
        b.ai_summary = "Todo tranquilo: no hay alertas abiertas ni tareas con problemas.".into();
        return Ok(Json(b));
    }
    let lines: Vec<String> = b.items.iter().map(|i| format!("[{}] {} — {}", i.level, i.title, i.detail)).collect();
    let prompt = format!(
        "Sos el asistente de administración de AgentDesk. Este es el resumen del día de la red:\n{}\n\n\
         Escribí 2 o 3 oraciones en castellano rioplatense para el técnico: qué es lo más urgente y qué haría primero. \
         Sin listas ni títulos.",
        lines.join("\n")
    );
    let mut cfg = load_org_ai_config(&state.pool, org).await?;
    let http = reqwest::Client::builder().timeout(Duration::from_secs(90)).build().unwrap_or_default();
    ensure_fresh_oauth_token(&state, org, &mut cfg, &http, false).await;
    match ask_copilot(
        &http,
        &cfg,
        CopilotRequest {
            prompt,
            machine_context: None,
            screenshot_jpeg_b64: None,
            model_override: None,
            reasoning_effort_override: Some("low".into()),
            history: Vec::new(),
        },
    )
    .await
    {
        Ok(r) => {
            if let Some(u) = r.usage.clone() {
                state.ai_usage.lock().unwrap().insert(org, (u, Utc::now()));
            }
            b.ai_summary = r.reply.trim().to_string();
        }
        Err(e) => b.ai_summary = format!("(la IA no respondió: {e})"),
    }
    Ok(Json(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_and_window() {
        let r = "Listo.\n```json\n{\"reply\":\"ok\",\"plan\":{\"summary\":\"x\",\"template\":\"install\",\"params\":{\"programa\":\"7zip.7zip\"},\"devices\":[\"ADM1\"],\"pilot\":0}}\n```";
        let v: AiPlan = serde_json::from_value(extract_json(r).unwrap()).unwrap();
        assert_eq!(v.plan.unwrap().params["programa"], "7zip.7zip");
        let w = parse_window("22:00-06:30", -180).unwrap();
        assert_eq!((w.start_min, w.end_min), (1320, 390));
    }
}
