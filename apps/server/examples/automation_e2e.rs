//! Prueba de punta a punta de la automatización 0.2.0 contra un servidor real y
//! el agente de servidores (`agentdesk-agent`) corriendo en esta PC.
//!
//! ```text
//! createdb agentdesk_e2e; agentdesk-server con AGENTDESK_BOOTSTRAP_TOKEN=e2e-boot-token
//! AGENTDESK_E2E_URL=http://127.0.0.1:18080 cargo run -p agentdesk-server --example automation_e2e
//! ```
//! Usa una carpeta temporal para el agente (no toca la política real del equipo).

use agentdesk_identity::DeviceIdentity;
use agentdesk_protocol::*;
use base64::Engine;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::process::{Child, Command};
use std::time::{Duration, Instant};
use uuid::Uuid;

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
        let v = resp.json::<Value>().await.unwrap_or(Value::Null);
        (code, v)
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

fn b64(b: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(b)
}

fn pk(id: &DeviceIdentity) -> String {
    b64(&hex::decode(id.public_key_hex()).unwrap())
}

fn agent_bin() -> String {
    std::env::var("AGENTDESK_E2E_AGENT").unwrap_or_else(|_| "target/debug/agentdesk-agent.exe".into())
}

fn start_agent(dir: &std::path::Path) -> Child {
    Command::new(agent_bin())
        .args(["--dir", dir.to_str().unwrap(), "run"])
        .env("RUST_LOG", "agentdesk_agent=info")
        .stdout(std::fs::File::create(dir.join("agent.log")).unwrap())
        .stderr(std::fs::File::create(dir.join("agent.err")).unwrap())
        .spawn()
        .expect("arrancar agente")
}

async fn wait_run(api: &Api, run: &str, secs: u64) -> ScriptRunDto {
    let t0 = Instant::now();
    loop {
        let v = api.get(&format!("/api/v1/script-runs/{run}")).await;
        let r: ScriptRunDto = serde_json::from_value(v).unwrap();
        let busy = r.results.iter().any(|x| matches!(x.status.as_str(), "pending" | "running"));
        if !busy || t0.elapsed() > Duration::from_secs(secs) {
            return r;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn run(api: &Api, body: Value) -> String {
    let v = api.post("/api/v1/scripts/run", body).await;
    v["run_id"].as_str().expect("run_id").to_string()
}

async fn sign(api: &Api, org: Uuid, key: &DeviceIdentity, s: &ScriptDto) -> ScriptDto {
    let p = TaskPayload {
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
    };
    let sig = TaskSignature { signer: pk(key), signature: b64(&key.sign(&p.signing_bytes())) };
    serde_json::from_value(api.post(&format!("/api/v1/scripts/{}/sign", s.id), json!({ "version": s.version, "signature": sig })).await).unwrap()
}

fn ok(step: &str) {
    println!("✓ {step}");
}

#[tokio::main]
async fn main() {
    let base = std::env::var("AGENTDESK_E2E_URL").unwrap_or_else(|_| "http://127.0.0.1:18080".into());
    let mut api = Api { base: base.clone(), tok: String::new(), c: reqwest::Client::new() };
    // 1. Organización y admin.
    let (c, _) = api
        .req(
            reqwest::Method::POST,
            "/api/v1/setup/bootstrap",
            Some(json!({ "organization_name": "E2E", "organization_slug": "e2e", "admin_email": "admin@e2e.test",
                         "admin_name": "Admin E2E", "admin_password": "E2e-pass-12345!", "bootstrap_token": "e2e-boot-token" })),
        )
        .await;
    println!("bootstrap: {c}");
    let login = api.post("/api/v1/auth/login", json!({ "email": "admin@e2e.test", "password": "E2e-pass-12345!" })).await;
    api.tok = login["token"].as_str().expect("token").to_string();
    let org: Uuid = serde_json::from_value(login["user"]["organization_id"].clone()).unwrap();
    ok("login");

    // 2. Agente en una carpeta temporal.
    let dir = std::env::temp_dir().join(format!("ade2e-agent-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    let en = api.post("/api/v1/enrollments", json!({ "label": "e2e", "max_uses": 5, "expires_hours": 1 })).await;
    let token = en["enrollment_token"].as_str().unwrap();
    let st = Command::new(agent_bin())
        .args(["--dir", dir.to_str().unwrap(), "enroll", "--server", &base, "--token", token])
        .status()
        .unwrap();
    assert!(st.success(), "enroll");
    let mut agent = start_agent(&dir);
    let t0 = Instant::now();
    let device = loop {
        let devs: Vec<DeviceDto> = serde_json::from_value(api.get("/api/v1/devices").await).unwrap();
        if let Some(d) = devs.into_iter().find(|d| d.status == "online" && d.task_policy.is_some()) {
            break d;
        }
        assert!(t0.elapsed() < Duration::from_secs(30), "el agente no se conectó");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    assert_eq!(device.task_policy.as_deref(), Some("signed"));
    ok("agente en línea con política «signed»");

    // 3. Tarea con campo (chequeo).
    let task: ScriptDto = serde_json::from_value(
        api.post(
            "/api/v1/scripts",
            json!({ "name": "Chequeo e2e", "shell": "bash", "kind": "check", "timeout_secs": 60,
                    "params": [{ "name": "umbral", "label": "Umbral", "kind": "number", "required": true, "default": "85" }],
                    "body": "echo \"AGENTDESK_VALUE: 42\"\necho \"AGENTDESK_CHECK: warning disco al ${AD_UMBRAL}%\"" }),
        )
        .await,
    )
    .unwrap();
    let fix: ScriptDto = serde_json::from_value(
        api.post("/api/v1/scripts", json!({ "name": "Arreglo e2e", "shell": "bash", "body": "echo \"AGENTDESK_RESULT: limpio\"" })).await,
    )
    .unwrap();

    // 3a. Sin firmar: el servidor ya sabe que el equipo la rechaza.
    let r = run(&api, json!({ "script_id": task.id, "device_ids": [device.id], "params": { "umbral": "90" } })).await;
    let r = wait_run(&api, &r, 20).await;
    assert_eq!(r.results[0].status, "blocked", "{:?}", r.results[0]);
    ok("tarea sin firmar → rechazada");

    // 3b. Campo inválido: lo frena el servidor.
    let (c, v) = api
        .req(reqwest::Method::POST, "/api/v1/scripts/run", Some(json!({ "script_id": task.id, "device_ids": [device.id], "params": { "umbral": "90; rm -rf /" } })))
        .await;
    assert_eq!(c, 400, "{v}");
    ok("valor de campo inválido → 400");

    // 4. Firmante raíz y firma.
    let root = DeviceIdentity::generate();
    let s: TaskSignerDto = serde_json::from_value(api.post("/api/v1/task-signers", json!({ "name": "Admin E2E", "pubkey": pk(&root) })).await).unwrap();
    assert!(s.active, "la primera clave es la raíz");
    let task = sign(&api, org, &root, &task).await;
    let fix = sign(&api, org, &root, &fix).await;
    assert!(task.signature.is_some());
    ok("clave raíz registrada y tareas firmadas");

    // 5. Ejecutar firmada con arreglo automático.
    let r = run(
        &api,
        json!({ "script_id": task.id, "device_ids": [device.id], "params": { "umbral": "90" },
                "remediation_script_id": fix.id, "auto_remediate": true }),
    )
    .await;
    let r = wait_run(&api, &r, 60).await;
    let x = &r.results[0];
    assert_eq!(x.status, "warning", "{x:?}");
    assert_eq!(x.summary, "disco al 90%");
    ok("firmada → el agente verifica, ejecuta y el chequeo da «aviso» con el valor del campo");
    let trust: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("task-trust.json")).unwrap()).unwrap();
    assert_eq!(trust["signers"].as_array().unwrap().len(), 1);
    ok("el equipo fijó la clave raíz en task-trust.json");
    let alerts = api.get(&format!("/api/v1/devices/{}/alerts", device.id)).await;
    let a = alerts.as_array().unwrap().iter().find(|a| a["fingerprint"].as_str().unwrap_or("").starts_with("task:")).expect("alerta");
    assert_eq!(a["severity"], "warning");
    assert_eq!(a["remediation_script_id"].as_str().unwrap(), fix.id.to_string());
    ok("el chequeo abrió una alerta con su arreglo");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let runs: Vec<ScriptRunDto> = serde_json::from_value(api.get("/api/v1/script-runs").await).unwrap();
    let auto = runs.iter().find(|r| r.script_id == Some(fix.id)).expect("arreglo automático lanzado");
    let auto = wait_run(&api, &auto.id.to_string(), 30).await;
    assert_eq!(auto.results[0].status, "ok", "{:?}", auto.results[0]);
    assert_eq!(auto.results[0].summary, "limpio");
    ok("arreglo automático ejecutado");

    // 6. Modificada después de firmar → vuelve a quedar sin firmar.
    let edited: ScriptDto = serde_json::from_value(
        api.req(
            reqwest::Method::PUT,
            &format!("/api/v1/scripts/{}", fix.id),
            Some(json!({ "name": "Arreglo e2e", "shell": "bash", "body": "echo hackeado" })),
        )
        .await
        .1,
    )
    .unwrap();
    assert!(edited.signature.is_none() && edited.version == fix.version + 1);
    ok("editar una tarea firmada la deja sin firmar");

    // 7. Segundo firmante autorizado por la raíz.
    let second = DeviceIdentity::generate();
    let s2: TaskSignerDto = serde_json::from_value(api.post("/api/v1/task-signers", json!({ "name": "Ana", "pubkey": pk(&second) })).await).unwrap();
    assert!(!s2.active);
    let (c, _) = api
        .req(
            reqwest::Method::POST,
            &format!("/api/v1/scripts/{}/sign", edited.id),
            Some(json!({ "version": edited.version, "signature": { "signer": pk(&second), "signature": b64(&second.sign(b"x")) } })),
        )
        .await;
    assert_eq!(c, 403);
    let msg = SignerCert::endorsement_bytes(org, &s2.cert.pubkey, &s2.cert.name);
    let s2: TaskSignerDto = serde_json::from_value(
        api.post(&format!("/api/v1/task-signers/{}/endorse", s2.id), json!({ "endorsed_by": pk(&root), "endorsement": b64(&root.sign(&msg)) }))
            .await,
    )
    .unwrap();
    assert!(s2.active);
    let edited = sign(&api, org, &second, &edited).await;
    let r = run(&api, json!({ "script_id": edited.id, "device_ids": [device.id] })).await;
    let r = wait_run(&api, &r, 30).await;
    assert_eq!(r.results[0].status, "ok", "{:?}", r.results[0]);
    let trust: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("task-trust.json")).unwrap()).unwrap();
    assert_eq!(trust["signers"].as_array().unwrap().len(), 2);
    ok("segundo firmante autorizado por la raíz: el equipo lo acepta por la cadena");

    // 8. Equipo apagado → en cola → corre al volver.
    let _ = agent.kill();
    let _ = agent.wait();
    let t0 = Instant::now();
    loop {
        let devs: Vec<DeviceDto> = serde_json::from_value(api.get("/api/v1/devices").await).unwrap();
        if devs.iter().any(|d| d.id == device.id && d.status != "online") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    let r = run(&api, json!({ "script_id": task.id, "device_ids": [device.id], "params": { "umbral": "70" } })).await;
    let q = wait_run(&api, &r, 5).await;
    assert_eq!(q.results[0].status, "queued", "{:?}", q.results[0]);
    ok("equipo apagado → la tarea queda en cola");
    agent = start_agent(&dir);
    let t0 = Instant::now();
    let done = loop {
        let v = wait_run(&api, &r, 5).await;
        if v.results[0].status != "queued" && v.results[0].status != "pending" && v.results[0].status != "running" {
            break v;
        }
        assert!(t0.elapsed() < Duration::from_secs(40), "la cola no se vació");
        tokio::time::sleep(Duration::from_secs(1)).await;
    };
    assert_eq!(done.results[0].status, "warning", "{:?}", done.results[0]);
    assert_eq!(done.results[0].summary, "disco al 70%");
    assert!(done.finished_at.is_some());
    ok("al volver el equipo, corrió lo que estaba en cola y la ejecución terminó");

    // 9. Peligrosa → espera aprobación (único admin: puede aprobarla él).
    let mut danger = serde_json::from_value::<ScriptDto>(
        api.post("/api/v1/scripts", json!({ "name": "Peligrosa e2e", "shell": "bash", "dangerous": true, "body": "echo AGENTDESK_RESULT: hecho" })).await,
    )
    .unwrap();
    danger = sign(&api, org, &root, &danger).await;
    let v = api.post("/api/v1/scripts/run", json!({ "script_id": danger.id, "device_ids": [device.id] })).await;
    assert_eq!(v["awaiting_approval"], true);
    let rid = v["run_id"].as_str().unwrap().to_string();
    tokio::time::sleep(Duration::from_secs(2)).await;
    let w = wait_run(&api, &rid, 1).await;
    assert_eq!(w.status, "awaiting_approval");
    assert_eq!(w.results[0].status, "pending");
    api.post(&format!("/api/v1/script-runs/{rid}/approve"), json!({})).await;
    let w = wait_run(&api, &rid, 30).await;
    assert_eq!(w.results[0].status, "ok", "{:?}", w.results[0]);
    ok("peligrosa: espera la aprobación y recién después corre");

    // 10. Política local «off».
    let _ = agent.kill();
    let _ = agent.wait();
    let st = Command::new(agent_bin()).args(["--dir", dir.to_str().unwrap(), "tasks", "--policy", "off"]).status().unwrap();
    assert!(st.success());
    agent = start_agent(&dir);
    let t0 = Instant::now();
    loop {
        let devs: Vec<DeviceDto> = serde_json::from_value(api.get("/api/v1/devices").await).unwrap();
        if devs.iter().any(|d| d.id == device.id && d.status == "online" && d.task_policy.as_deref() == Some("off")) {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(30));
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    let r = run(&api, json!({ "script_id": task.id, "device_ids": [device.id], "params": { "umbral": "70" } })).await;
    let r = wait_run(&api, &r, 10).await;
    assert_eq!(r.results[0].status, "blocked");
    ok("política local «off»: el equipo no acepta tareas");

    // 11. Plantillas y resumen del día.
    let t: Vec<TaskTemplateDto> = serde_json::from_value(api.get("/api/v1/task-templates").await).unwrap();
    assert!(t.len() >= 10);
    let b: DailyBriefDto = serde_json::from_value(api.get("/api/v1/automation/brief").await).unwrap();
    assert!(b.items.iter().any(|i| i.kind == "alert" || i.kind == "disk"), "{:?}", b.items);
    ok(&format!("{} plantillas y resumen del día con {} líneas", t.len(), b.items.len()));

    // 12. Política programada en ventana.
    let mut params = BTreeMap::new();
    params.insert("umbral".to_string(), "80".to_string());
    let v = api
        .post(
            "/api/v1/scripts/run",
            json!({ "script_id": task.id, "device_ids": [device.id], "schedule_at": chrono::Utc::now(), "every_minutes": 360, "params": params,
                    "window": { "start_min": 0, "end_min": 1439, "tz_offset_min": -180 } }),
        )
        .await;
    assert_eq!(v["scheduled"], true);
    let sch: Vec<ScriptScheduleDto> = serde_json::from_value(api.get("/api/v1/script-schedules").await).unwrap();
    assert_eq!(sch[0].params.get("umbral").map(|s| s.as_str()), Some("80"));
    assert!(sch[0].window.is_some());
    ok("política programada con campos y ventana");

    // 13. Varios equipos: piloto que falla → se frena y no toca al resto.
    let mut extra = Vec::new();
    for _ in 0..3 {
        let d = std::env::temp_dir().join(format!("ade2e-agent-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&d).unwrap();
        let st = Command::new(agent_bin()).args(["--dir", d.to_str().unwrap(), "enroll", "--server", &base, "--token", token]).status().unwrap();
        assert!(st.success());
        extra.push((start_agent(&d), d));
    }
    let t0 = Instant::now();
    let ids: Vec<Uuid> = loop {
        let devs: Vec<DeviceDto> = serde_json::from_value(api.get("/api/v1/devices").await).unwrap();
        let on: Vec<Uuid> = devs.iter().filter(|d| d.id != device.id && d.status == "online" && d.task_policy.is_some()).map(|d| d.id).collect();
        if on.len() == 3 {
            break on;
        }
        assert!(t0.elapsed() < Duration::from_secs(40), "faltan agentes");
        tokio::time::sleep(Duration::from_millis(500)).await;
    };
    let mut bad = serde_json::from_value::<ScriptDto>(
        api.post("/api/v1/scripts", json!({ "name": "Falla e2e", "shell": "bash", "body": "echo AGENTDESK_RESULT: no; exit 1" })).await,
    )
    .unwrap();
    bad = sign(&api, org, &root, &bad).await;
    let r = run(&api, json!({ "script_id": bad.id, "device_ids": ids, "rollout": { "pilot_count": 1, "stop_fail_pct": 20, "parallel": 5 } })).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    let w = wait_run(&api, &r, 20).await;
    assert_eq!(w.status, "stopped", "{w:?}");
    assert_eq!(w.results.iter().filter(|x| x.status == "failed").count(), 1);
    assert_eq!(w.results.iter().filter(|x| x.status == "cancelled").count(), 2);
    ok(&format!("piloto que falla → ejecución frenada ({})", w.stop_reason));
    let good = run(&api, json!({ "script_id": task.id, "device_ids": ids, "params": { "umbral": "50" }, "rollout": { "pilot_count": 1, "parallel": 2 } })).await;
    let g = wait_run(&api, &good, 60).await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let g = wait_run(&api, &g.id.to_string(), 60).await;
    assert_eq!(g.results.iter().filter(|x| x.status == "warning").count(), 3, "{:?}", g.results);
    assert_eq!(g.results.iter().filter(|x| x.stage == 1).count(), 1);
    ok("piloto que sale bien → sigue con el resto");
    let rt = api.post(&format!("/api/v1/script-runs/{r}/retry"), json!({})).await;
    assert!(rt["run_id"].is_string());
    ok("reintentar crea una ejecución nueva con los que fallaron");
    // 14. Actualizaciones de seguridad cruzadas con el catálogo KEV de CISA (0.2.1).
    let mut sec_task = serde_json::from_value::<ScriptDto>(
        api.post(
            "/api/v1/scripts",
            json!({ "name": "Seguridad e2e", "shell": "bash", "kind": "check", "template": "security",
                    "body": "echo 'AGENTDESK_UPDATE: Critical|KB500|CVE-2021-44228|Log4j'\necho 'AGENTDESK_UPDATE: Important|KB501||Otra'\necho 'AGENTDESK_UPDATES_SCANNED: 2'\necho 'AGENTDESK_CHECK: critical faltan 1 críticas, 1 importantes y 0 otras actualizaciones'" }),
        )
        .await,
    )
    .unwrap();
    sec_task = sign(&api, org, &root, &sec_task).await;
    let r = run(&api, json!({ "script_id": sec_task.id, "all_devices": true })).await;
    let w = wait_run(&api, &r, 60).await;
    let on: Vec<&ScriptRunResultDto> = w.results.iter().filter(|x| ids.contains(&x.device_id)).collect();
    assert_eq!(on.len(), 3, "todos los equipos: {:?}", w.results);
    assert!(on.iter().all(|x| x.status == "critical"), "{on:?}");
    let sec: SecurityOverviewDto = serde_json::from_value(api.get("/api/v1/automation/security").await).unwrap();
    let d0 = sec.devices.iter().find(|d| d.device_id == ids[0]).expect("estado de seguridad");
    assert_eq!((d0.critical, d0.important), (1, 1));
    if sec.kev_entries > 0 {
        assert_eq!(d0.kev.first().map(|k| k.cve.as_str()), Some("CVE-2021-44228"));
        assert!(on[0].summary.contains("explotada"), "{}", on[0].summary);
        let b: DailyBriefDto = serde_json::from_value(api.get("/api/v1/automation/brief").await).unwrap();
        assert!(b.items.iter().any(|i| i.kind == "security" && i.level == "critical"), "{:?}", b.items);
        ok(&format!("seguridad: Log4Shell detectada como explotada (catálogo KEV con {} entradas) y en el resumen del día", sec.kev_entries));
    } else {
        ok("seguridad: guardada (sin internet para bajar el catálogo KEV)");
    }
    let v = api.post("/api/v1/scripts/run", json!({ "script_id": sec_task.id, "all_devices": true, "schedule_at": chrono::Utc::now(), "every_minutes": 1440 })).await;
    assert_eq!(v["scheduled"], true);
    let sch: Vec<ScriptScheduleDto> = serde_json::from_value(api.get("/api/v1/script-schedules").await).unwrap();
    assert!(sch.iter().any(|s| s.all_devices && s.template == "security" && s.target_label == "todos los equipos"));
    ok("política diaria para todos los equipos");

    for (mut c, d) in extra {
        let _ = c.kill();
        let _ = c.wait();
        let _ = std::fs::remove_dir_all(&d);
    }

    let _ = agent.kill();
    let _ = std::fs::remove_dir_all(&dir);
    println!("\nTODO OK");
}
