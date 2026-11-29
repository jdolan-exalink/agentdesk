//! Actualizaciones de seguridad (0.2.1): el chequeo diario de cada equipo imprime
//! una línea `AGENTDESK_UPDATE: <gravedad>|<KB>|<CVE,CVE>|<título>` por cada
//! actualización que falta. Acá se guardan y se cruzan con el catálogo de
//! vulnerabilidades explotadas activamente de CISA (KEV), que se baja una vez
//! por día. Si un equipo tiene una de esas, el chequeo pasa a crítico.

use crate::auth::AuthContext;
use crate::state::{ApiError, AppState};
use agentdesk_protocol::{DeviceSecurityDto, KevHitDto, MissingUpdateDto, SecurityOverviewDto};
use axum::extract::State;
use axum::Json;
use chrono::{DateTime, Utc};
use sqlx::Row;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};
use std::time::Duration;
use uuid::Uuid;

const KEV_URL: &str = "https://www.cisa.gov/sites/default/files/feeds/known_exploited_vulnerabilities.json";

#[derive(Default)]
struct KevCache {
    /// CVE → nombre de la vulnerabilidad.
    map: HashMap<String, String>,
    fetched_at: Option<DateTime<Utc>>,
    tried_at: Option<DateTime<Utc>>,
}

fn cache() -> &'static RwLock<KevCache> {
    static C: OnceLock<RwLock<KevCache>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(KevCache::default()))
}

/// Interpreta el JSON del catálogo KEV.
pub fn parse_kev(v: &serde_json::Value) -> HashMap<String, String> {
    v.get("vulnerabilities")
        .and_then(|x| x.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|e| {
                    let cve = e.get("cveID")?.as_str()?.trim().to_ascii_uppercase();
                    let name = e.get("vulnerabilityName").and_then(|n| n.as_str()).unwrap_or("").to_string();
                    Some((cve, name))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Baja el catálogo si tiene más de un día (o nunca se bajó). No falla: si no hay
/// internet se sigue con lo que haya.
pub async fn refresh_kev(force: bool) {
    let now = Utc::now();
    {
        let c = cache().read().unwrap();
        let fresh = c.fetched_at.is_some_and(|t| now - t < chrono::Duration::hours(24));
        let tried_recently = c.tried_at.is_some_and(|t| now - t < chrono::Duration::minutes(30));
        if !force && (fresh || tried_recently) {
            return;
        }
    }
    cache().write().unwrap().tried_at = Some(now);
    let http = reqwest::Client::builder().timeout(Duration::from_secs(40)).user_agent("AgentDesk").build().unwrap_or_default();
    let res = async { http.get(KEV_URL).send().await?.error_for_status()?.json::<serde_json::Value>().await }.await;
    match res {
        Ok(v) => {
            let map = parse_kev(&v);
            if !map.is_empty() {
                tracing::info!(entries = map.len(), "catálogo KEV de CISA actualizado");
                let mut c = cache().write().unwrap();
                c.map = map;
                c.fetched_at = Some(now);
            }
        }
        Err(e) => tracing::warn!(error = %e, "no pude bajar el catálogo KEV de CISA"),
    }
}

pub fn spawn_kev_refresher() {
    tokio::spawn(async {
        loop {
            refresh_kev(false).await;
            tokio::time::sleep(Duration::from_secs(3600)).await;
        }
    });
}

/// Líneas `AGENTDESK_UPDATE:` → actualizaciones.
pub fn parse_updates(stdout: &str) -> Vec<MissingUpdateDto> {
    stdout
        .lines()
        .filter_map(|l| l.trim().strip_prefix("AGENTDESK_UPDATE:"))
        .filter_map(|rest| {
            let mut it = rest.trim().splitn(4, '|');
            let sev = it.next()?.trim();
            let kb = it.next().unwrap_or("").trim().to_string();
            let cves = it
                .next()
                .unwrap_or("")
                .split([',', ' '])
                .map(|c| c.trim().to_ascii_uppercase())
                .filter(|c| c.starts_with("CVE-"))
                .collect();
            let title = it.next().unwrap_or("").trim().chars().take(300).collect::<String>();
            let severity = match sev.to_ascii_lowercase().as_str() {
                "critical" | "crítica" | "critica" => "Critical",
                "important" | "importante" | "high" => "Important",
                "moderate" | "moderada" | "medium" => "Moderate",
                "low" | "baja" => "Low",
                // Solo lleva los CVE de un paquete que ya figura en otra línea.
                "info" => "Info",
                _ => "Unspecified",
            };
            Some(MissingUpdateDto { severity: severity.into(), kb, cves, title })
        })
        .take(500)
        .collect()
}

/// Guarda el resultado del chequeo y devuelve los CVE explotados que encontró.
pub async fn record(state: &AppState, org: Uuid, device_id: Uuid, stdout: &str) -> Result<Vec<KevHitDto>, ApiError> {
    refresh_kev(false).await;
    let updates = parse_updates(stdout);
    let kev: Vec<KevHitDto> = {
        let c = cache().read().unwrap();
        let mut hits: Vec<KevHitDto> = updates
            .iter()
            .flat_map(|u| u.cves.iter())
            .filter_map(|cve| c.map.get(cve).map(|name| KevHitDto { cve: cve.clone(), name: name.clone() }))
            .collect();
        hits.sort_by(|a, b| a.cve.cmp(&b.cve));
        hits.dedup_by(|a, b| a.cve == b.cve);
        hits
    };
    let n = |s: &str| updates.iter().filter(|u| u.severity == s).count() as i32;
    let (critical, important) = (n("Critical"), n("Important"));
    let other = updates.len() as i32 - critical - important - n("Info");
    sqlx::query(
        "INSERT INTO device_security (device_id, organization_id, checked_at, critical, important, other, kev, updates)
         VALUES ($1, $2, now(), $3, $4, $5, $6, $7)
         ON CONFLICT (device_id) DO UPDATE SET checked_at = now(), critical = EXCLUDED.critical, important = EXCLUDED.important,
             other = EXCLUDED.other, kev = EXCLUDED.kev, updates = EXCLUDED.updates",
    )
    .bind(device_id)
    .bind(org)
    .bind(critical)
    .bind(important)
    .bind(other)
    .bind(serde_json::to_value(&kev).unwrap_or_default())
    .bind(serde_json::to_value(&updates).unwrap_or_default())
    .execute(&state.pool)
    .await?;
    Ok(kev)
}

pub async fn overview_for(state: &AppState, org: Uuid) -> Result<SecurityOverviewDto, ApiError> {
    let rows = sqlx::query(
        "SELECT s.device_id, d.hostname, d.os_name, s.checked_at, s.critical, s.important, s.other, s.kev, s.updates
         FROM device_security s JOIN devices d ON d.id = s.device_id
         WHERE s.organization_id = $1
         ORDER BY jsonb_array_length(s.kev) DESC, s.critical DESC, s.important DESC, d.hostname",
    )
    .bind(org)
    .fetch_all(&state.pool)
    .await?;
    let devices = rows
        .iter()
        .map(|r| DeviceSecurityDto {
            device_id: r.get("device_id"),
            hostname: r.get("hostname"),
            os_name: r.get("os_name"),
            checked_at: r.get("checked_at"),
            critical: r.get("critical"),
            important: r.get("important"),
            other: r.get("other"),
            kev: serde_json::from_value(r.get("kev")).unwrap_or_default(),
            updates: serde_json::from_value(r.get("updates")).unwrap_or_default(),
        })
        .collect();
    let c = cache().read().unwrap();
    Ok(SecurityOverviewDto { devices, kev_updated_at: c.fetched_at, kev_entries: c.map.len() as i64 })
}

pub async fn overview(State(state): State<AppState>, auth: AuthContext) -> Result<Json<SecurityOverviewDto>, ApiError> {
    if matches!(auth.user.role.as_str(), "client") {
        return Err(ApiError::forbidden("tu rol no puede ver esto"));
    }
    refresh_kev(false).await;
    Ok(Json(overview_for(&state, auth.user.organization_id).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_updates_and_kev() {
        let out = "x\nAGENTDESK_UPDATE: Critical|KB5044284|CVE-2024-43491,CVE-2024-38063|2024-10 Cumulative Update\n\
                   AGENTDESK_UPDATE: Important|KB1||Office\nAGENTDESK_UPDATE: |KB2||Defender\nAGENTDESK_CHECK: critical 1";
        let u = parse_updates(out);
        assert_eq!(u.len(), 3);
        assert_eq!(u[0].severity, "Critical");
        assert_eq!(u[0].cves, vec!["CVE-2024-43491", "CVE-2024-38063"]);
        assert_eq!(u[2].severity, "Unspecified");
        let kev = parse_kev(&serde_json::json!({"vulnerabilities": [{"cveID": "CVE-2024-38063", "vulnerabilityName": "Windows TCP/IP RCE"}]}));
        assert_eq!(kev.get("CVE-2024-38063").map(|s| s.as_str()), Some("Windows TCP/IP RCE"));
    }
}
