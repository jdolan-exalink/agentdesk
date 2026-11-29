//! Alertas preventivas y bandeja de notificaciones.
//!
//! - Muestras de 1 minuto (kind "live" en agentes 0.2.6+, "metrics" en los
//!   viejos) guardadas 24 h en `device_metric_samples`.
//! - Reglas sobre la ventana: CPU y RAM altas sostenidas 15 min, disco
//!   crítico por volumen y disco que se llena (tendencia de 24 h).
//! - Señales del agente cada 15 min (kind "preventive"): SMART, pantallazo
//!   azul / kernel panic, apagados inesperados, errores de hardware, errores
//!   de E/S de disco, falta de memoria y reinicio pendiente.
//! - Bandeja: alertas del último día de todos los equipos visibles para el
//!   usuario por sus grupos, borrar, ignorar 1 día/semana/mes/siempre.

use crate::auth::AuthContext;
use crate::rmm_ai_api::{dispatch_agent_rpc, load_rmm_alert_thresholds, RmmAlertThresholds};
use crate::state::{record_audit, ApiError, AppState};
use agentdesk_protocol::ServerToAgentMessage;
use axum::extract::{Path, Query, State};
use axum::Json;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

/// Una regla que salta.
pub struct Hit {
    pub critical: bool,
    pub summary: String,
    pub value: f64,
    pub threshold: f64,
    pub unit: &'static str,
}

fn hit(critical: bool, summary: String, value: f64, threshold: f64, unit: &'static str) -> Option<Hit> {
    Some(Hit { critical, summary, value, threshold, unit })
}

/// Abre/actualiza (Some) o resuelve (None) la alerta `fingerprint` del equipo,
/// respetando las alertas ignoradas.
pub async fn sync_alert(
    state: &AppState,
    organization_id: Uuid,
    device_id: Uuid,
    rule: &str,
    fingerprint: &str,
    outcome: Option<Hit>,
) -> Result<(), ApiError> {
    let ignored: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM device_alert_ignores
                        WHERE device_id = $1 AND fingerprint = $2 AND (until_at IS NULL OR until_at > now()))",
    )
    .bind(device_id)
    .bind(fingerprint)
    .fetch_one(&state.pool)
    .await?;

    let Some(h) = outcome.filter(|_| !ignored) else {
        let resolved = sqlx::query(
            "UPDATE device_alerts SET status = 'resolved', resolved_at = now(), updated_at = now()
             WHERE device_id = $1 AND fingerprint = $2 AND status IN ('open', 'acknowledged')
             RETURNING id",
        )
        .bind(device_id)
        .bind(fingerprint)
        .fetch_optional(&state.pool)
        .await?;
        if let Some(row) = resolved {
            let id: Uuid = row.get("id");
            record_audit(
                &state.pool,
                Some(organization_id),
                None,
                "system",
                "rmm.alert_resolved",
                "device_alert",
                &id.to_string(),
                "success",
                json!({ "device_id": device_id, "fingerprint": fingerprint, "ignored": ignored }),
            )
            .await;
            state.emit_event("device.alert_resolved", organization_id, id.to_string(), format!("Alerta resuelta: {fingerprint}"));
        }
        return Ok(());
    };

    let severity = if h.critical { "critical" } else { "warning" };
    let row = sqlx::query(
        "INSERT INTO device_alerts (
             id, organization_id, device_id, fingerprint, severity, status, summary,
             current_value, threshold, unit, rule
         ) VALUES ($1, $2, $3, $4, $5, 'open', $6, $7, $8, $9, $10)
         ON CONFLICT (device_id, fingerprint) WHERE status IN ('open', 'acknowledged')
         DO UPDATE SET severity = EXCLUDED.severity, summary = EXCLUDED.summary,
             current_value = EXCLUDED.current_value, threshold = EXCLUDED.threshold,
             unit = EXCLUDED.unit, rule = EXCLUDED.rule,
             last_seen_at = now(), occurrence_count = device_alerts.occurrence_count + 1,
             updated_at = now()
         RETURNING id, (xmax = 0) AS inserted",
    )
    .bind(Uuid::new_v4())
    .bind(organization_id)
    .bind(device_id)
    .bind(fingerprint)
    .bind(severity)
    .bind(&h.summary)
    .bind(if h.value.is_finite() { h.value } else { 0.0 })
    .bind(if h.threshold.is_finite() { h.threshold } else { 0.0 })
    .bind(h.unit)
    .bind(rule)
    .fetch_one(&state.pool)
    .await?;
    let id: Uuid = row.get("id");
    if row.get::<bool, _>("inserted") {
        record_audit(
            &state.pool,
            Some(organization_id),
            None,
            "system",
            "rmm.alert_opened",
            "device_alert",
            &id.to_string(),
            "success",
            json!({ "device_id": device_id, "fingerprint": fingerprint, "severity": severity, "rule": rule }),
        )
        .await;
        state.emit_event("device.alert_opened", organization_id, id.to_string(), format!("Alerta {severity}: {}", h.summary));
    }
    Ok(())
}

fn f(v: &Value, k: &str) -> Option<f64> {
    v.get(k).and_then(Value::as_f64).filter(|x| x.is_finite())
}

/// Normaliza una muestra "live" o "metrics" y la guarda.
pub async fn record_sample(state: &AppState, organization_id: Uuid, device_id: Uuid, payload: &Value) -> Result<(), ApiError> {
    let cpu = f(payload, "cpu_pct").or_else(|| f(payload, "cpu_load_pct")).map(|v| v.clamp(0.0, 100.0));
    let ram = f(payload, "ram_pct").or_else(|| match (f(payload, "ram_used_mb"), f(payload, "ram_total_mb")) {
        (Some(u), Some(t)) if t > 0.0 => Some((u * 100.0 / t).clamp(0.0, 100.0)),
        _ => None,
    });
    let gpu = f(payload, "gpu_pct").map(|v| v.clamp(0.0, 100.0));
    let disks = payload.get("disks").filter(|d| d.is_array()).cloned().unwrap_or_else(|| {
        f(payload, "c_drive_free_pct")
            .map(|p| json!([{ "mount": if payload.get("load_avg_1m").is_some() { "/" } else { "C:" }, "free_pct": p }]))
            .unwrap_or_else(|| json!([]))
    });
    let min_free = f(payload, "disk_min_free_pct").or_else(|| {
        disks.as_array()?.iter().filter_map(|d| f(d, "free_pct")).reduce(f64::min)
    });
    sqlx::query(
        "INSERT INTO device_metric_samples (organization_id, device_id, cpu_pct, ram_pct, gpu_pct, disk_min_free_pct, disks)
         VALUES ($1, $2, $3, $4, $5, $6, $7)",
    )
    .bind(organization_id)
    .bind(device_id)
    .bind(cpu)
    .bind(ram)
    .bind(gpu)
    .bind(min_free)
    .bind(&disks)
    .execute(&state.pool)
    .await?;
    Ok(())
}

struct Sample {
    at: DateTime<Utc>,
    cpu: Option<f64>,
    ram: Option<f64>,
    disks: Value,
}

/// Regla "alto sostenido": la media de los últimos 15 min supera el umbral y
/// al menos el 80 % de las muestras también.
fn sustained(values: &[f64], warn: f64, crit: f64, label: &str) -> Option<Hit> {
    if values.len() < 10 {
        return None;
    }
    let avg = values.iter().sum::<f64>() / values.len() as f64;
    let over = values.iter().filter(|v| **v >= warn).count() as f64 / values.len() as f64;
    if avg < warn || over < 0.8 {
        return None;
    }
    let critical = avg >= crit;
    let th = if critical { crit } else { warn };
    hit(critical, format!("{label} alto sostenido: media {avg:.0}% en 15 min (umbral {th:.0}%)"), avg, th, "%")
}

/// Evalúa las reglas que salen de las muestras de las últimas 24 h.
pub async fn evaluate_sample_rules(state: &AppState, organization_id: Uuid, device_id: Uuid) -> Result<(), ApiError> {
    let t: RmmAlertThresholds = load_rmm_alert_thresholds(state, organization_id).await?;
    let rows = sqlx::query(
        "SELECT sampled_at, cpu_pct, ram_pct, disks FROM device_metric_samples
         WHERE device_id = $1 AND sampled_at > now() - interval '24 hours' ORDER BY sampled_at",
    )
    .bind(device_id)
    .fetch_all(&state.pool)
    .await?;
    let samples: Vec<Sample> = rows
        .into_iter()
        .map(|r| Sample { at: r.get("sampled_at"), cpu: r.get("cpu_pct"), ram: r.get("ram_pct"), disks: r.get("disks") })
        .collect();
    let Some(last) = samples.last() else { return Ok(()) };
    let now = Utc::now();
    let recent: Vec<&Sample> = samples.iter().filter(|s| now - s.at <= ChronoDuration::minutes(15)).collect();
    let cpu: Vec<f64> = recent.iter().filter_map(|s| s.cpu).collect();
    let ram: Vec<f64> = recent.iter().filter_map(|s| s.ram).collect();
    if cpu.len() >= 10 || cpu.is_empty() {
        sync_alert(state, organization_id, device_id, "cpu_sustained", "cpu_sustained",
            sustained(&cpu, t.cpu_warning_pct, t.cpu_critical_pct, "Uso de CPU")).await?;
    }
    if ram.len() >= 10 || ram.is_empty() {
        sync_alert(state, organization_id, device_id, "ram_sustained", "ram_sustained",
            sustained(&ram, t.ram_warning_pct, t.ram_critical_pct, "Uso de RAM")).await?;
    }

    // Disco por volumen: espacio crítico ahora y tendencia de llenado.
    for d in last.disks.as_array().cloned().unwrap_or_default() {
        let Some(mount) = d.get("mount").and_then(Value::as_str).map(str::to_string) else { continue };
        let Some(free_pct) = f(&d, "free_pct") else { continue };
        let low = if free_pct <= t.disk_free_warning_pct {
            let critical = free_pct <= t.disk_free_critical_pct;
            let th = if critical { t.disk_free_critical_pct } else { t.disk_free_warning_pct };
            let gb = f(&d, "free_gb").map(|g| format!(" ({g:.1} GB libres)")).unwrap_or_default();
            hit(critical, format!("Disco {mount} casi lleno: {free_pct:.1}% libre{gb} (umbral {th:.0}%)"), free_pct, th, "%")
        } else {
            None
        };
        sync_alert(state, organization_id, device_id, "disk_low", &format!("disk_low:{mount}"), low).await?;

        // Regresión lineal de GB libres contra horas.
        let pts: Vec<(f64, f64)> = samples
            .iter()
            .filter_map(|s| {
                let g = s.disks.as_array()?.iter().find(|x| x.get("mount").and_then(Value::as_str) == Some(mount.as_str()))?;
                Some(((s.at - samples[0].at).num_seconds() as f64 / 3600.0, f(g, "free_gb")?))
            })
            .collect();
        let trend = disk_trend(&pts).and_then(|(slope, free_now, span_h)| {
            if slope >= 0.0 || -slope * span_h < 1.0 {
                return None;
            }
            let hours_left = free_now / -slope;
            if hours_left > 24.0 * 7.0 {
                return None;
            }
            let days = hours_left / 24.0;
            let when = if hours_left < 48.0 { format!("{hours_left:.0} h") } else { format!("{days:.1} días") };
            hit(hours_left < 48.0, format!("Disco {mount} se llena rápido: {:.1} GB/día, lleno en ~{when}", -slope * 24.0), days, 7.0, "días")
        });
        sync_alert(state, organization_id, device_id, "disk_trend", &format!("disk_trend:{mount}"), trend).await?;
    }
    Ok(())
}

/// (pendiente GB/h, GB libres ahora, horas cubiertas) si hay datos suficientes.
fn disk_trend(pts: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    if pts.len() < 60 {
        return None;
    }
    let span = pts.last()?.0 - pts.first()?.0;
    if span < 6.0 {
        return None;
    }
    let n = pts.len() as f64;
    let (sx, sy) = pts.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + x, b + y));
    let (mx, my) = (sx / n, sy / n);
    let (num, den) = pts.iter().fold((0.0, 0.0), |(a, b), (x, y)| (a + (x - mx) * (y - my), b + (x - mx) * (x - mx)));
    if den <= 0.0 {
        return None;
    }
    Some((num / den, pts.last()?.1, span))
}

fn count_of(v: &Value, k: &str) -> (u64, String) {
    let o = v.get(k).cloned().unwrap_or(Value::Null);
    (o.get("count").and_then(Value::as_u64).unwrap_or(0), o.get("message").and_then(Value::as_str).unwrap_or("").to_string())
}

fn short(s: &str) -> String {
    let t: String = s.chars().take(140).collect();
    if t.is_empty() { String::new() } else { format!(" · {t}") }
}

/// Aplica el informe "preventive" del agente.
pub async fn apply_preventive_report(state: &AppState, organization_id: Uuid, device_id: Uuid, v: &Value) -> Result<(), ApiError> {
    if v.get("error").is_some() || v.get("kind").and_then(Value::as_str) != Some("preventive") {
        return Ok(());
    }
    // SMART por disco.
    for d in v.get("smart").and_then(Value::as_array).cloned().unwrap_or_default() {
        let disk = d.get("disk").and_then(Value::as_str).unwrap_or("disco").to_string();
        let model = d.get("model").and_then(Value::as_str).unwrap_or("").trim().to_string();
        let name = if model.is_empty() { disk.clone() } else { format!("{disk} ({model})") };
        let health = d.get("health").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
        let predict = d.get("predict_failure").and_then(Value::as_bool).unwrap_or(false);
        let uncorrected = f(&d, "read_errors_uncorrected").unwrap_or(0.0) + f(&d, "write_errors_uncorrected").unwrap_or(0.0);
        let realloc = f(&d, "reallocated_sectors").unwrap_or(0.0);
        let temp = f(&d, "temperature_c").unwrap_or(0.0);
        let wear = f(&d, "wear_pct").unwrap_or(0.0);
        let outcome = if predict || health == "unhealthy" {
            hit(true, format!("SMART: {name} anuncia una falla, hacé copia y reemplazalo"), 1.0, 0.0, "")
        } else if uncorrected > 0.0 || realloc > 0.0 || health == "warning" {
            hit(false, format!("SMART: {name} con errores ({uncorrected:.0} sin corregir, {realloc:.0} sectores reasignados)"), uncorrected + realloc, 0.0, "errores")
        } else if temp >= 70.0 {
            hit(temp >= 80.0, format!("SMART: {name} muy caliente ({temp:.0} °C)"), temp, 70.0, "°C")
        } else if wear >= 90.0 {
            hit(wear >= 100.0, format!("SMART: {name} gastado ({wear:.0}% de vida usada)"), wear, 90.0, "%")
        } else {
            None
        };
        sync_alert(state, organization_id, device_id, "smart", &format!("smart:{disk}"), outcome).await?;
    }

    let crashes = v.get("crashes").and_then(Value::as_array).cloned().unwrap_or_default();
    let crash = crashes.first().map(|c| {
        let kind = c.get("kind").and_then(Value::as_str).unwrap_or("");
        let code = c.get("code").and_then(Value::as_str).unwrap_or("");
        let what = if kind == "kernel_panic" { "Kernel panic".to_string() } else if code.is_empty() { "Pantallazo azul (BSOD)".to_string() } else { format!("Pantallazo azul (BSOD) {code}") };
        Hit {
            critical: true,
            summary: format!("{what} en las últimas 24 h ({} en total){}", crashes.len(), short(c.get("message").and_then(Value::as_str).unwrap_or(""))),
            value: crashes.len() as f64,
            threshold: 0.0,
            unit: "eventos",
        }
    });
    let had_crash = crash.is_some();
    sync_alert(state, organization_id, device_id, "crash", "crash", crash).await?;

    let (n, msg) = count_of(v, "unexpected_shutdowns");
    sync_alert(state, organization_id, device_id, "unexpected_shutdown", "unexpected_shutdown",
        (n > 0 && !had_crash).then(|| Hit { critical: n >= 3, summary: format!("{n} {} en 24 h{}", if n == 1 { "apagado inesperado" } else { "apagados inesperados" }, short(&msg)), value: n as f64, threshold: 0.0, unit: "eventos" })).await?;

    let (n, msg) = count_of(v, "hardware_errors");
    sync_alert(state, organization_id, device_id, "hardware_errors", "hardware_errors",
        (n > 0).then(|| Hit { critical: n >= 10, summary: format!("{n} {} de hardware en 24 h (WHEA/MCE){}", if n == 1 { "error" } else { "errores" }, short(&msg)), value: n as f64, threshold: 0.0, unit: "eventos" })).await?;

    let (n, msg) = count_of(v, "disk_errors");
    sync_alert(state, organization_id, device_id, "disk_errors", "disk_errors",
        (n > 0).then(|| Hit { critical: n >= 20, summary: format!("{n} {} de lectura/escritura de disco en 24 h{}", if n == 1 { "error" } else { "errores" }, short(&msg)), value: n as f64, threshold: 0.0, unit: "eventos" })).await?;

    let (n, msg) = count_of(v, "out_of_memory");
    sync_alert(state, organization_id, device_id, "out_of_memory", "out_of_memory",
        (n > 0).then(|| Hit { critical: n >= 5, summary: format!("Memoria agotada {} en 24 h{}", if n == 1 { "1 vez".to_string() } else { format!("{n} veces") }, short(&msg)), value: n as f64, threshold: 0.0, unit: "eventos" })).await?;

    let pending = v.get("pending_reboot").and_then(Value::as_bool).unwrap_or(false);
    let uptime = f(v, "uptime_days").unwrap_or(0.0);
    sync_alert(state, organization_id, device_id, "pending_reboot", "pending_reboot",
        (pending && uptime >= 7.0).then(|| Hit { critical: false, summary: format!("Reinicio pendiente por actualizaciones, encendido hace {uptime:.0} días"), value: uptime, threshold: 7.0, unit: "días" })).await?;
    Ok(())
}

/// ¿El agente entiende "live" y "preventive"? (0.2.6 o posterior)
pub fn agent_supports_preventive(version: &str) -> bool {
    let nums: Vec<u64> = version.trim().trim_start_matches('v').split(['.', '-', '+']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let v = (nums.first().copied().unwrap_or(0), nums.get(1).copied().unwrap_or(0), nums.get(2).copied().unwrap_or(0));
    v >= (0, 2, 6)
}

/// Pide el informe preventivo y lo aplica.
pub async fn collect_preventive(state: &AppState, organization_id: Uuid, device_id: Uuid) {
    let res = dispatch_agent_rpc(state, organization_id, device_id, 150, |request_id| ServerToAgentMessage::RunDiagnostic {
        request_id,
        kind: "preventive".to_string(),
    })
    .await;
    let Ok(value) = res else { return };
    if value.get("ok").and_then(Value::as_bool) != Some(true) {
        return;
    }
    let payload = value.get("data").cloned().unwrap_or(value);
    if let Err(e) = apply_preventive_report(state, organization_id, device_id, &payload).await {
        tracing::warn!(error = %e.message, %device_id, "no se pudo aplicar el informe preventivo");
    }
}

/// Borra muestras de más de 25 h.
pub async fn prune_samples(state: &AppState) {
    if let Err(e) = sqlx::query("DELETE FROM device_metric_samples WHERE sampled_at < now() - interval '25 hours'")
        .execute(&state.pool)
        .await
    {
        tracing::warn!(error = %e, "no se pudieron podar las muestras de métricas");
    }
}

// ---------------------------------------------------------------------------
// API de la bandeja
// ---------------------------------------------------------------------------

const VISIBLE_DEVICES: &str = "d.organization_id = $1
    AND (d.group_id IS NULL OR g.owner_user_id = $2 OR s.user_id IS NOT NULL OR $3 IN ('instance_admin', 'admin', 'org_admin'))";

#[derive(Deserialize)]
pub struct FeedQuery {
    pub hours: Option<i64>,
}

fn alert_json(r: &sqlx::postgres::PgRow) -> Value {
    json!({
        "id": r.get::<Uuid, _>("id"),
        "device_id": r.get::<Uuid, _>("device_id"),
        "hostname": r.get::<Option<String>, _>("hostname").unwrap_or_default(),
        "public_code": r.get::<Option<String>, _>("public_code").unwrap_or_default(),
        "fingerprint": r.get::<String, _>("fingerprint"),
        "rule": r.get::<Option<String>, _>("rule"),
        "severity": r.get::<String, _>("severity"),
        "status": r.get::<String, _>("status"),
        "summary": r.get::<String, _>("summary"),
        "current_value": r.get::<f64, _>("current_value"),
        "threshold": r.get::<f64, _>("threshold"),
        "unit": r.get::<String, _>("unit"),
        "occurrence_count": r.get::<i32, _>("occurrence_count"),
        "first_seen_at": r.get::<DateTime<Utc>, _>("first_seen_at"),
        "last_seen_at": r.get::<DateTime<Utc>, _>("last_seen_at"),
        "resolved_at": r.get::<Option<DateTime<Utc>>, _>("resolved_at"),
        "remediation_script_id": r.get::<Option<Uuid>, _>("remediation_script_id"),
    })
}

/// Alertas del último día de todos los equipos que el usuario ve por sus grupos.
pub async fn alerts_feed(
    State(state): State<AppState>,
    auth: AuthContext,
    Query(q): Query<FeedQuery>,
) -> Result<Json<Vec<Value>>, ApiError> {
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 31);
    let rows = sqlx::query(&format!(
        "SELECT a.id, a.device_id, d.hostname, d.public_code, a.fingerprint, a.rule, a.severity, a.status,
                a.summary, a.current_value, a.threshold, a.unit, a.occurrence_count, a.first_seen_at,
                a.last_seen_at, a.resolved_at, a.remediation_script_id
         FROM device_alerts a
         JOIN devices d ON d.id = a.device_id
         LEFT JOIN device_groups g ON g.id = d.group_id AND g.organization_id = d.organization_id
         LEFT JOIN device_group_shares s ON s.group_id = g.id AND s.user_id = $2
         WHERE {VISIBLE_DEVICES} AND a.dismissed_at IS NULL
           AND a.last_seen_at > now() - make_interval(hours => $4::int)
         ORDER BY CASE a.status WHEN 'open' THEN 0 WHEN 'acknowledged' THEN 1 ELSE 2 END,
                  CASE a.severity WHEN 'critical' THEN 0 ELSE 1 END, a.last_seen_at DESC
         LIMIT 300"
    ))
    .bind(auth.user.organization_id)
    .bind(auth.user.id)
    .bind(&auth.user.role)
    .bind(hours as i32)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(rows.iter().map(alert_json).collect()))
}

/// Carga el equipo de la alerta y exige permiso de escritura sobre él.
async fn alert_device_for_write(state: &AppState, auth: &AuthContext, alert_id: Uuid) -> Result<(Uuid, String, String), ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede cambiar alertas"));
    }
    let row = sqlx::query("SELECT device_id, fingerprint, summary FROM device_alerts WHERE id = $1 AND organization_id = $2")
        .bind(alert_id)
        .bind(auth.user.organization_id)
        .fetch_optional(&state.pool)
        .await?
        .ok_or_else(|| ApiError::not_found("alerta no encontrada"))?;
    let device_id: Uuid = row.get("device_id");
    crate::api::ensure_device_group_access(&state.pool, auth.user.organization_id, auth.user.id, &auth.user.role, device_id, true).await?;
    Ok((device_id, row.get("fingerprint"), row.get("summary")))
}

#[derive(Deserialize)]
pub struct DeleteAlertsRequest {
    pub ids: Vec<Uuid>,
}

/// Borra alertas de la bandeja: las resueltas se eliminan; las activas se
/// ocultan hasta que se resuelvan y vuelvan a pasar.
pub async fn delete_alerts(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<DeleteAlertsRequest>,
) -> Result<Json<Value>, ApiError> {
    let mut deleted = 0u32;
    for id in req.ids.into_iter().take(500) {
        let Ok((device_id, fingerprint, _)) = alert_device_for_write(&state, &auth, id).await else { continue };
        let gone = sqlx::query("DELETE FROM device_alerts WHERE id = $1 AND status = 'resolved'")
            .bind(id)
            .execute(&state.pool)
            .await?
            .rows_affected();
        if gone == 0 {
            sqlx::query("UPDATE device_alerts SET dismissed_at = now(), updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&state.pool)
                .await?;
        }
        deleted += 1;
        record_audit(&state.pool, Some(auth.user.organization_id), Some(auth.user.id), "user", "rmm.alert_deleted",
            "device_alert", &id.to_string(), "success", json!({ "device_id": device_id, "fingerprint": fingerprint })).await;
    }
    Ok(Json(json!({ "ok": true, "deleted": deleted })))
}

#[derive(Deserialize)]
pub struct IgnoreAlertRequest {
    /// "day" | "week" | "month" | "forever"
    pub duration: String,
}

pub async fn ignore_alert(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(alert_id): Path<Uuid>,
    Json(req): Json<IgnoreAlertRequest>,
) -> Result<Json<Value>, ApiError> {
    let (device_id, fingerprint, summary) = alert_device_for_write(&state, &auth, alert_id).await?;
    let until: Option<DateTime<Utc>> = match req.duration.as_str() {
        "day" => Some(Utc::now() + ChronoDuration::days(1)),
        "week" => Some(Utc::now() + ChronoDuration::weeks(1)),
        "month" => Some(Utc::now() + ChronoDuration::days(30)),
        "forever" => None,
        _ => return Err(ApiError::bad_request("duración no válida (day, week, month, forever)")),
    };
    sqlx::query(
        "INSERT INTO device_alert_ignores (id, organization_id, device_id, fingerprint, summary, until_at, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         ON CONFLICT (device_id, fingerprint) DO UPDATE SET until_at = EXCLUDED.until_at,
             summary = EXCLUDED.summary, created_by = EXCLUDED.created_by, created_at = now()",
    )
    .bind(Uuid::new_v4())
    .bind(auth.user.organization_id)
    .bind(device_id)
    .bind(&fingerprint)
    .bind(&summary)
    .bind(until)
    .bind(auth.user.id)
    .execute(&state.pool)
    .await?;
    // La alerta deja de estar activa y sale de la bandeja.
    sqlx::query(
        "UPDATE device_alerts SET status = 'resolved', resolved_at = COALESCE(resolved_at, now()),
             dismissed_at = now(), updated_at = now()
         WHERE device_id = $1 AND fingerprint = $2 AND (status IN ('open', 'acknowledged') OR id = $3)",
    )
    .bind(device_id)
    .bind(&fingerprint)
    .bind(alert_id)
    .execute(&state.pool)
    .await?;
    record_audit(&state.pool, Some(auth.user.organization_id), Some(auth.user.id), "user", "rmm.alert_ignored",
        "device_alert", &alert_id.to_string(), "success",
        json!({ "device_id": device_id, "fingerprint": fingerprint, "duration": req.duration })).await;
    Ok(Json(json!({ "ok": true, "until": until })))
}

pub async fn list_alert_ignores(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> Result<Json<Vec<Value>>, ApiError> {
    crate::api::ensure_device_group_access(&state.pool, auth.user.organization_id, auth.user.id, &auth.user.role, device_id, false).await?;
    let rows = sqlx::query(
        "SELECT i.fingerprint, i.summary, i.until_at, i.created_at, u.display_name
         FROM device_alert_ignores i LEFT JOIN users u ON u.id = i.created_by
         WHERE i.device_id = $1 AND i.organization_id = $2 AND (i.until_at IS NULL OR i.until_at > now())
         ORDER BY i.created_at DESC",
    )
    .bind(device_id)
    .bind(auth.user.organization_id)
    .fetch_all(&state.pool)
    .await?;
    Ok(Json(
        rows.iter()
            .map(|r| json!({
                "fingerprint": r.get::<String, _>("fingerprint"),
                "summary": r.get::<String, _>("summary"),
                "until_at": r.get::<Option<DateTime<Utc>>, _>("until_at"),
                "created_at": r.get::<DateTime<Utc>, _>("created_at"),
                "created_by": r.get::<Option<String>, _>("display_name"),
            }))
            .collect(),
    ))
}

/// Vuelve a avisar todo en el equipo (borra sus alertas ignoradas).
pub async fn clear_alert_ignores(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    if matches!(auth.user.role.as_str(), "client" | "auditor") {
        return Err(ApiError::forbidden("tu rol no puede cambiar alertas"));
    }
    crate::api::ensure_device_group_access(&state.pool, auth.user.organization_id, auth.user.id, &auth.user.role, device_id, true).await?;
    let n = sqlx::query("DELETE FROM device_alert_ignores WHERE device_id = $1 AND organization_id = $2")
        .bind(device_id)
        .bind(auth.user.organization_id)
        .execute(&state.pool)
        .await?
        .rows_affected();
    record_audit(&state.pool, Some(auth.user.organization_id), Some(auth.user.id), "user", "rmm.alert_ignores_cleared",
        "device", &device_id.to_string(), "success", json!({ "count": n })).await;
    Ok(Json(json!({ "ok": true, "cleared": n })))
}

/// Muestra en vivo (panel de salud del cliente, cada segundo).
pub async fn device_live(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    crate::api::ensure_device_group_access(&state.pool, auth.user.organization_id, auth.user.id, &auth.user.role, device_id, false).await?;
    let v = dispatch_agent_rpc(&state, auth.user.organization_id, device_id, 6, |request_id| ServerToAgentMessage::RunDiagnostic {
        request_id,
        kind: "live".to_string(),
    })
    .await?;
    if v.get("ok").and_then(Value::as_bool) != Some(true) {
        return Err(ApiError::conflict("el agente de este equipo no tiene el panel en vivo: actualizalo a 0.2.6"));
    }
    let data = v.get("data").cloned().unwrap_or(v);
    if data.get("kind").and_then(Value::as_str) != Some("live") {
        return Err(ApiError::conflict("el agente de este equipo no tiene el panel en vivo: actualizalo a 0.2.6"));
    }
    Ok(Json(data))
}

/// Informe detallado de un equipo: datos, resumen y serie de 24 h, alertas,
/// ignoradas, sesiones, comandos, tareas y auditoría.
pub async fn device_report(
    State(state): State<AppState>,
    auth: AuthContext,
    Path(device_id): Path<Uuid>,
) -> Result<Json<Value>, ApiError> {
    let org = auth.user.organization_id;
    crate::api::ensure_device_group_access(&state.pool, org, auth.user.id, &auth.user.role, device_id, false).await?;
    let d = sqlx::query(
        "SELECT hostname, public_code, os_name, os_arch, agent_version, kind, status, last_heartbeat_at, created_at
         FROM devices WHERE id = $1 AND organization_id = $2",
    )
    .bind(device_id)
    .bind(org)
    .fetch_one(&state.pool)
    .await?;
    let online = state.active_agents.read().await.contains_key(&device_id);
    let device = json!({
        "id": device_id,
        "hostname": d.get::<String, _>("hostname"),
        "public_code": d.get::<String, _>("public_code"),
        "os_name": d.get::<String, _>("os_name"),
        "os_arch": d.get::<String, _>("os_arch"),
        "agent_version": d.get::<String, _>("agent_version"),
        "kind": d.get::<String, _>("kind"),
        "online": online,
        "last_heartbeat_at": d.get::<Option<DateTime<Utc>>, _>("last_heartbeat_at"),
        "created_at": d.get::<DateTime<Utc>, _>("created_at"),
        "live_supported": agent_supports_preventive(&d.get::<String, _>("agent_version")),
    });

    let s = sqlx::query(
        "SELECT count(*) AS n, avg(cpu_pct) AS cpu_avg, max(cpu_pct) AS cpu_max, avg(ram_pct) AS ram_avg,
                max(ram_pct) AS ram_max, max(gpu_pct) AS gpu_max, avg(gpu_pct) AS gpu_avg, min(disk_min_free_pct) AS disk_min
         FROM device_metric_samples WHERE device_id = $1 AND sampled_at > now() - interval '24 hours'",
    )
    .bind(device_id)
    .fetch_one(&state.pool)
    .await?;
    let stats = json!({
        "samples": s.get::<i64, _>("n"),
        "cpu_avg": s.get::<Option<f64>, _>("cpu_avg"), "cpu_max": s.get::<Option<f64>, _>("cpu_max"),
        "ram_avg": s.get::<Option<f64>, _>("ram_avg"), "ram_max": s.get::<Option<f64>, _>("ram_max"),
        "gpu_avg": s.get::<Option<f64>, _>("gpu_avg"), "gpu_max": s.get::<Option<f64>, _>("gpu_max"),
        "disk_min_free": s.get::<Option<f64>, _>("disk_min"),
    });

    // Serie de 24 h en tramos de 10 minutos.
    let series_rows = sqlx::query(
        "SELECT to_timestamp(floor(extract(epoch FROM sampled_at) / 600) * 600) AS t,
                avg(cpu_pct) AS cpu, avg(ram_pct) AS ram, avg(gpu_pct) AS gpu, min(disk_min_free_pct) AS disk
         FROM device_metric_samples WHERE device_id = $1 AND sampled_at > now() - interval '24 hours'
         GROUP BY 1 ORDER BY 1",
    )
    .bind(device_id)
    .fetch_all(&state.pool)
    .await?;
    let series: Vec<Value> = series_rows
        .iter()
        .map(|r| json!({
            "t": r.get::<DateTime<Utc>, _>("t"),
            "cpu": r.get::<Option<f64>, _>("cpu"), "ram": r.get::<Option<f64>, _>("ram"),
            "gpu": r.get::<Option<f64>, _>("gpu"), "disk": r.get::<Option<f64>, _>("disk"),
        }))
        .collect();

    let alerts = sqlx::query(
        "SELECT a.id, a.device_id, d.hostname, d.public_code, a.fingerprint, a.rule, a.severity, a.status,
                a.summary, a.current_value, a.threshold, a.unit, a.occurrence_count, a.first_seen_at,
                a.last_seen_at, a.resolved_at, a.remediation_script_id
         FROM device_alerts a JOIN devices d ON d.id = a.device_id
         WHERE a.device_id = $1 AND a.organization_id = $2 AND a.last_seen_at > now() - interval '30 days'
         ORDER BY a.last_seen_at DESC LIMIT 100",
    )
    .bind(device_id)
    .bind(org)
    .fetch_all(&state.pool)
    .await?;

    let sessions = sqlx::query(
        "SELECT r.status, r.started_at, r.ended_at, r.created_at, u.display_name
         FROM remote_sessions r LEFT JOIN users u ON u.id = r.technician_id
         WHERE r.device_id = $1 AND r.organization_id = $2 ORDER BY r.created_at DESC LIMIT 30",
    )
    .bind(device_id)
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let sessions: Vec<Value> = sessions
        .iter()
        .map(|r| json!({
            "status": r.get::<String, _>("status"),
            "technician": r.get::<Option<String>, _>("display_name"),
            "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            "started_at": r.get::<Option<DateTime<Utc>>, _>("started_at"),
            "ended_at": r.get::<Option<DateTime<Utc>>, _>("ended_at"),
        }))
        .collect();

    let commands = sqlx::query(
        "SELECT c.shell, c.command, c.exit_code, c.duration_ms, c.created_at, u.display_name
         FROM rmm_commands c LEFT JOIN users u ON u.id = c.requested_by
         WHERE c.device_id = $1 AND c.organization_id = $2 ORDER BY c.created_at DESC LIMIT 30",
    )
    .bind(device_id)
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let commands: Vec<Value> = commands
        .iter()
        .map(|r| json!({
            "shell": r.get::<String, _>("shell"),
            "command": r.get::<String, _>("command").chars().take(300).collect::<String>(),
            "exit_code": r.get::<i32, _>("exit_code"),
            "duration_ms": r.get::<i64, _>("duration_ms"),
            "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            "by": r.get::<Option<String>, _>("display_name"),
        }))
        .collect();

    let tasks = sqlx::query(
        "SELECT r.script_name, x.status, x.exit_code, x.finished_at, r.created_at
         FROM script_run_results x JOIN script_runs r ON r.id = x.run_id
         WHERE x.device_id = $1 AND r.organization_id = $2 ORDER BY r.created_at DESC LIMIT 30",
    )
    .bind(device_id)
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let tasks: Vec<Value> = tasks
        .iter()
        .map(|r| json!({
            "name": r.get::<String, _>("script_name"),
            "status": r.get::<String, _>("status"),
            "exit_code": r.get::<Option<i32>, _>("exit_code"),
            "created_at": r.get::<DateTime<Utc>, _>("created_at"),
            "finished_at": r.get::<Option<DateTime<Utc>>, _>("finished_at"),
        }))
        .collect();

    let audit = sqlx::query(
        "SELECT action, outcome, actor_type, occurred_at FROM audit_events
         WHERE organization_id = $1 AND (resource_id = $2 OR metadata->>'device_id' = $2)
           AND occurred_at > now() - interval '30 days'
         ORDER BY occurred_at DESC LIMIT 60",
    )
    .bind(org)
    .bind(device_id.to_string())
    .fetch_all(&state.pool)
    .await?;
    let audit: Vec<Value> = audit
        .iter()
        .map(|r| json!({
            "action": r.get::<String, _>("action"),
            "outcome": r.get::<String, _>("outcome"),
            "actor_type": r.get::<String, _>("actor_type"),
            "occurred_at": r.get::<DateTime<Utc>, _>("occurred_at"),
        }))
        .collect();

    let ignores = list_alert_ignores(State(state.clone()), auth, Path(device_id)).await?.0;

    Ok(Json(json!({
        "device": device,
        "stats_24h": stats,
        "series_24h": series,
        "alerts": alerts.iter().map(alert_json).collect::<Vec<_>>(),
        "ignores": ignores,
        "sessions": sessions,
        "commands": commands,
        "tasks": tasks,
        "audit": audit,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_gate() {
        assert!(agent_supports_preventive("0.2.6"));
        assert!(agent_supports_preventive("0.3.0"));
        assert!(!agent_supports_preventive("0.2.5"));
        assert!(!agent_supports_preventive(""));
    }

    #[test]
    fn sustained_needs_most_samples_over() {
        let hot = vec![96.0; 15];
        assert!(sustained(&hot, 85.0, 95.0, "CPU").is_some_and(|h| h.critical));
        let spiky: Vec<f64> = (0..15).map(|i| if i % 3 == 0 { 100.0 } else { 70.0 }).collect();
        assert!(sustained(&spiky, 85.0, 95.0, "CPU").is_none());
        assert!(sustained(&[99.0; 5], 85.0, 95.0, "CPU").is_none());
    }

    #[test]
    fn trend_detects_filling_disk() {
        // 10 GB libres que bajan 2 GB/h durante 8 h.
        let pts: Vec<(f64, f64)> = (0..480).map(|m| (m as f64 / 60.0, 26.0 - 2.0 * m as f64 / 60.0)).collect();
        let (slope, now, span) = disk_trend(&pts).unwrap();
        assert!((slope + 2.0).abs() < 0.01 && span > 7.9 && now < 11.0);
        assert!(disk_trend(&pts[..30]).is_none());
    }
}
