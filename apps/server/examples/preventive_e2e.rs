//! Prueba de punta a punta de las alertas preventivas (0.2.6): agente real
//! (`agentdesk-agent`) en una carpeta temporal contra un servidor real.
//!
//! ```text
//! createdb agentdesk_e2e; agentdesk-server con AGENTDESK_BOOTSTRAP_TOKEN=e2e-boot-token
//! cargo run -p agentdesk-server --example preventive_e2e
//! ```

use agentdesk_protocol::*;
use serde_json::{json, Value};
use std::process::Command;
use std::time::{Duration, Instant};

struct Api {
    base: String,
    tok: String,
    c: reqwest::Client,
}

impl Api {
    async fn req(&self, m: reqwest::Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let mut r = self.c.request(m, format!("{}{}", self.base, path));
        if !self.tok.is_empty() {
            r = r.bearer_auth(&self.tok);
        }
        if let Some(b) = body {
            r = r.json(&b);
        }
        let resp = r.send().await.expect("http");
        let code = resp.status().as_u16();
        (code, resp.json::<Value>().await.unwrap_or(Value::Null))
    }
    async fn get(&self, p: &str) -> Value {
        let (c, v) = self.req(reqwest::Method::GET, p, None).await;
        assert!(c < 300, "GET {p}: {c} {v}");
        v
    }
    async fn post(&self, p: &str, b: Value) -> Value {
        let (c, v) = self.req(reqwest::Method::POST, p, Some(b)).await;
        assert!(c < 300, "POST {p}: {c} {v}");
        v
    }
}

fn agent_bin() -> String {
    std::env::var("AGENTDESK_E2E_AGENT").unwrap_or_else(|_| "target/debug/agentdesk-agent.exe".into())
}

fn ok(step: &str) {
    println!("✓ {step}");
}

fn feed_has(feed: &Value, fp_prefix: &str) -> bool {
    feed.as_array().unwrap().iter().any(|a| a["fingerprint"].as_str().unwrap_or("").starts_with(fp_prefix))
}

#[tokio::main]
async fn main() {
    let base = std::env::var("AGENTDESK_E2E_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into());
    let mut api = Api { base: base.clone(), tok: String::new(), c: reqwest::Client::new() };
    let _ = api
        .req(
            reqwest::Method::POST,
            "/api/v1/setup/bootstrap",
            Some(json!({ "organization_name": "E2E", "organization_slug": "e2e", "admin_email": "admin@e2e.test",
                         "admin_name": "Admin E2E", "admin_password": "E2e-pass-12345!", "bootstrap_token": "e2e-boot-token" })),
        )
        .await;
    let login = api.post("/api/v1/auth/login", json!({ "email": "admin@e2e.test", "password": "E2e-pass-12345!" })).await;
    api.tok = login["token"].as_str().expect("token").to_string();
    ok("login");

    let dir = std::env::temp_dir().join(format!("ade2e-prev-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let en = api.post("/api/v1/enrollments", json!({ "label": "e2e-prev", "max_uses": 1, "expires_hours": 1 })).await;
    let token = en["enrollment_token"].as_str().unwrap();
    assert!(Command::new(agent_bin()).args(["--dir", dir.to_str().unwrap(), "enroll", "--server", &base, "--token", token]).status().unwrap().success());
    let mut agent = Command::new(agent_bin())
        .args(["--dir", dir.to_str().unwrap(), "run"])
        .stdout(std::fs::File::create(dir.join("agent.log")).unwrap())
        .stderr(std::fs::File::create(dir.join("agent.err")).unwrap())
        .spawn()
        .unwrap();
    let t0 = Instant::now();
    let device = loop {
        let devs: Vec<DeviceDto> = serde_json::from_value(api.get("/api/v1/devices").await).unwrap();
        if let Some(d) = devs.into_iter().find(|d| d.status == "online") {
            break d;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "el agente no se conectó");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let did = device.id;
    ok("agente en línea");

    // Panel en vivo: dos lecturas seguidas.
    let a = api.get(&format!("/api/v1/devices/{did}/live")).await;
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let b = api.get(&format!("/api/v1/devices/{did}/live")).await;
    assert_eq!(b["kind"], "live", "{b}");
    assert!(b["ram_total_mb"].as_f64().unwrap() > 0.0 && b["disks"].as_array().is_some_and(|d| !d.is_empty()), "{b}");
    println!("  live: cpu {} ram {} gpu {} disk_active {} ({}ms entre lecturas)", b["cpu_pct"], b["ram_pct"], b["gpu_pct"], b["disk_active_pct"], 1100);
    let _ = a;
    ok("panel en vivo (/live)");

    // Umbral de disco imposible: cualquier volumen queda «casi lleno».
    let (c, v) = api
        .req(
            reqwest::Method::PUT,
            "/api/v1/rmm/alert-settings",
            Some(json!({ "cpu_warning_pct": 85, "cpu_critical_pct": 95, "ram_warning_pct": 85, "ram_critical_pct": 95,
                         "disk_free_warning_pct": 100, "disk_free_critical_pct": 99.99 })),
        )
        .await;
    assert!(c < 300, "{c} {v}");
    api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "live" })).await;
    let feed = api.get("/api/v1/alerts/feed").await;
    assert!(feed_has(&feed, "disk_low:"), "{feed}");
    let alert = feed.as_array().unwrap().iter().find(|a| a["fingerprint"].as_str().unwrap().starts_with("disk_low:")).unwrap().clone();
    assert_eq!(alert["hostname"].as_str().unwrap(), device.hostname);
    ok("muestra de 1 min guardada y alerta de disco en la bandeja");

    // Ignorar 1 día: sale de la bandeja y no vuelve con la próxima muestra.
    let fp = alert["fingerprint"].as_str().unwrap().to_string();
    api.post(&format!("/api/v1/alerts/{}/ignore", alert["id"].as_str().unwrap()), json!({ "duration": "day" })).await;
    api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "live" })).await;
    let feed = api.get("/api/v1/alerts/feed").await;
    assert!(!feed.as_array().unwrap().iter().any(|a| a["fingerprint"] == fp.as_str()), "{feed}");
    let ign = api.get(&format!("/api/v1/devices/{did}/alert-ignores")).await;
    assert!(ign.as_array().unwrap().iter().any(|i| i["fingerprint"] == fp.as_str() && i["until_at"].is_string()));
    ok("ignorar 1 día");

    // Volver a avisar todo: reaparece.
    let (c, _) = api.req(reqwest::Method::DELETE, &format!("/api/v1/devices/{did}/alert-ignores"), None).await;
    assert!(c < 300);
    api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "live" })).await;
    let feed = api.get("/api/v1/alerts/feed").await;
    let again = feed.as_array().unwrap().iter().find(|a| a["fingerprint"] == fp.as_str()).expect("reaparece").clone();
    ok("borrar ignoradas: la alerta vuelve");

    // Borrar una activa: se oculta aunque siga pasando.
    api.post("/api/v1/alerts/delete", json!({ "ids": [again["id"]] })).await;
    api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "live" })).await;
    let feed = api.get("/api/v1/alerts/feed").await;
    assert!(!feed.as_array().unwrap().iter().any(|a| a["fingerprint"] == fp.as_str()), "{feed}");
    ok("borrar notificación activa");

    // Umbral normal: se resuelve; borrar una resuelta la elimina.
    api.req(
        reqwest::Method::PUT,
        "/api/v1/rmm/alert-settings",
        Some(json!({ "cpu_warning_pct": 85, "cpu_critical_pct": 95, "ram_warning_pct": 85, "ram_critical_pct": 95,
                     "disk_free_warning_pct": 0.02, "disk_free_critical_pct": 0.01 })),
    )
    .await;
    api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "live" })).await;
    let rep = api.get(&format!("/api/v1/devices/{did}/report")).await;
    let st = rep["alerts"].as_array().unwrap().iter().find(|a| a["fingerprint"] == fp.as_str()).unwrap()["status"].clone();
    assert_eq!(st, "resolved", "{rep}");
    ok("la alerta se resuelve sola al bajar el uso");

    // Señales preventivas (SMART, cuelgues, etc.) del agente real.
    let t1 = Instant::now();
    let pv = api.post(&format!("/api/v1/devices/{did}/diagnostics"), json!({ "kind": "preventive" })).await;
    let data = pv.get("data").cloned().unwrap_or(pv.clone());
    assert_eq!(data["kind"], "preventive", "{pv}");
    println!(
        "  preventive en {:.1}s: smart={} discos, cuelgues={}, apagados={}, hw={}, e/s={}, oom={}, reinicio pendiente={}",
        t1.elapsed().as_secs_f32(),
        data["smart"].as_array().map_or(0, |a| a.len()),
        data["crashes"].as_array().map_or(0, |a| a.len()),
        data["unexpected_shutdowns"]["count"],
        data["hardware_errors"]["count"],
        data["disk_errors"]["count"],
        data["out_of_memory"]["count"],
        data["pending_reboot"]
    );
    ok("informe preventivo del agente");

    let rep = api.get(&format!("/api/v1/devices/{did}/report")).await;
    assert!(rep["stats_24h"]["samples"].as_i64().unwrap() >= 4, "{}", rep["stats_24h"]);
    assert!(!rep["series_24h"].as_array().unwrap().is_empty());
    assert!(rep["audit"].as_array().unwrap().iter().any(|e| e["action"] == "rmm.alert_ignored"));
    println!("  informe: {} muestras, {} alertas, {} eventos de auditoría", rep["stats_24h"]["samples"], rep["alerts"].as_array().unwrap().len(), rep["audit"].as_array().unwrap().len());
    ok("informe por equipo");

    let _ = agent.kill();
    println!("TODO OK");
}
