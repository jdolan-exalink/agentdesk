//! Contexto de IA por tipo de equipo (Windows / Linux): qué revisar y cómo
//! responder. Hay un texto por defecto y cada organización puede ajustarlo
//! (`GET/PUT /api/v1/ai/contexts`).

use crate::auth::AuthContext;
use crate::state::{record_audit, ApiError, AppState};
use axum::extract::State;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use uuid::Uuid;

pub const DEFAULT_WINDOWS: &str = "Equipo Windows. Al diagnosticar revisá en este orden: uso de CPU y RAM (y qué procesos/servicios lo causan), espacio en discos, tráfico de red por interfaz, servicios automáticos detenidos, y los errores y eventos críticos del Visor de eventos de las últimas 24 h (Kernel-Power 41, BugCheck, disco/NTFS, WHEA, cierres de aplicaciones, Windows Update). Considerá normales: svchost con varios servicios, Memory Compression con RAM alta, DCOM 10016. Proponé comandos PowerShell no destructivos primero (Get-*) y marcá con risk_level \"high\" cualquier cosa que reinicie, borre o cambie configuración.";

pub const DEFAULT_LINUX: &str = "Servidor Linux. Al diagnosticar revisá: carga y uso de CPU (load average vs núcleos), RAM y swap, espacio en discos e inodos, tráfico de red por interfaz, unidades systemd fallidas, servicios que más consumen, errores de journalctl de las últimas 24 h, OOM killer, intentos de login fallidos y actualizaciones pendientes. Proponé comandos bash no destructivos primero (systemctl status, journalctl, df, ss) y marcá con risk_level \"high\" cualquier cosa que reinicie servicios, borre o cambie configuración.";

/// Formato pedido a la IA para que el cliente lo muestre lindo.
pub const RESPONSE_FORMAT: &str = "Respondé en Markdown breve y escaneable: empezá con una línea de estado con emoji (🟢 todo bien / 🟠 atención / 🔴 crítico) y un resumen de una oración; después `## Problemas` con viñetas (**qué pasa** — causa probable — cómo resolverlo) ordenadas por gravedad, y `## Recomendaciones` con 1 a 3 viñetas. No repitas tablas de números: el técnico ya ve los medidores. Si no hay problemas, decilo en una línea.";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AiContextsDto {
    pub windows: String,
    pub linux: String,
    #[serde(default)]
    pub windows_default: String,
    #[serde(default)]
    pub linux_default: String,
}

/// Contexto vigente para un tipo ("windows" | "linux").
pub async fn context_for(pool: &sqlx::PgPool, org: Uuid, family: &str) -> String {
    let custom: Option<String> = sqlx::query_scalar(
        "SELECT body FROM ai_device_contexts WHERE organization_id = $1 AND family = $2",
    )
    .bind(org)
    .bind(family)
    .fetch_optional(pool)
    .await
    .ok()
    .flatten()
    .filter(|b: &String| !b.trim().is_empty());
    custom.unwrap_or_else(|| if family == "linux" { DEFAULT_LINUX.into() } else { DEFAULT_WINDOWS.into() })
}

/// Familia del equipo a partir de su sistema operativo.
pub fn family_of(os_name: &str, kind: &str) -> &'static str {
    let o = os_name.to_ascii_lowercase();
    let unix = kind == "server"
        || ["linux", "ubuntu", "debian", "centos", "fedora", "rhel", "red hat", "alpine", "suse", "rocky", "alma"]
            .iter()
            .any(|k| o.contains(k));
    if unix {
        "linux"
    } else {
        "windows"
    }
}

pub async fn get_contexts(State(state): State<AppState>, auth: AuthContext) -> Result<Json<AiContextsDto>, ApiError> {
    let rows = sqlx::query("SELECT family, body FROM ai_device_contexts WHERE organization_id = $1")
        .bind(auth.user.organization_id)
        .fetch_all(&state.pool)
        .await?;
    let get = |f: &str| {
        rows.iter()
            .find(|r| r.get::<String, _>("family") == f)
            .map(|r| r.get::<String, _>("body"))
            .unwrap_or_default()
    };
    Ok(Json(AiContextsDto {
        windows: get("windows"),
        linux: get("linux"),
        windows_default: DEFAULT_WINDOWS.into(),
        linux_default: DEFAULT_LINUX.into(),
    }))
}

pub async fn put_contexts(
    State(state): State<AppState>,
    auth: AuthContext,
    Json(req): Json<AiContextsDto>,
) -> Result<Json<AiContextsDto>, ApiError> {
    if !crate::state::is_admin_role(&auth.user.role) && auth.user.role != "technician" {
        return Err(ApiError::forbidden("tu rol no puede cambiar el contexto de la IA"));
    }
    for (family, body) in [("windows", &req.windows), ("linux", &req.linux)] {
        if body.len() > 8000 {
            return Err(ApiError::bad_request("el contexto es demasiado largo (8000 caracteres)"));
        }
        sqlx::query(
            "INSERT INTO ai_device_contexts (organization_id, family, body, updated_at) VALUES ($1, $2, $3, now())
             ON CONFLICT (organization_id, family) DO UPDATE SET body = EXCLUDED.body, updated_at = now()",
        )
        .bind(auth.user.organization_id)
        .bind(family)
        .bind(body.trim())
        .execute(&state.pool)
        .await?;
    }
    record_audit(
        &state.pool,
        Some(auth.user.organization_id),
        Some(auth.user.id),
        "user",
        "ai.contexts_updated",
        "ai_settings",
        "contexts",
        "success",
        json!({}),
    )
    .await;
    get_contexts(State(state), auth).await
}

#[cfg(test)]
mod tests {
    #[test]
    fn families() {
        assert_eq!(super::family_of("Debian GNU/Linux 12", "server"), "linux");
        assert_eq!(super::family_of("Windows 11 Pro", "desktop"), "windows");
        assert_eq!(super::family_of("windows", "server"), "linux");
    }
}
