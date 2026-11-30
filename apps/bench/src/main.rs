//! Benchmark reproducible del motor remoto de AgentDesk.
//!
//! Usa las mismas piezas que una sesión real: WebSocket por un relay, Noise (E2EE), el
//! codificador H.264 de la plataforma (Media Foundation / VideoToolbox / ffmpeg), el
//! decodificador del visor (`ViewerFrameCanvas`) y el formato de paquetes del protocolo.
//!
//! Mide:
//! * **Conexión**: desde que el visor abre el WebSocket hasta la primera imagen decodificada
//!   (desglosado en relay, Noise y primera imagen). Objetivo del PRD: p95 ≤ 2 s en LAN.
//! * **Entrada → imagen**: el visor manda una "sonda" (como un clic), el host la ve, cambia un
//!   cuadro de su imagen y el visor cronometra hasta decodificar el cuadro cambiado. Todo con
//!   el reloj del visor, así que sirve entre equipos distintos. No incluye el refresco del
//!   monitor. Objetivo del PRD: ≤ 40 ms en LAN.
//! * fps decodificados, kB/s, tiempo de decodificación y RTT (Ping/Pong).
//!
//! Modos:
//! * `agentdesk-bench` (o `local`): relay, host y visor en este proceso (loopback).
//! * `agentdesk-bench relay --listen 0.0.0.0:7700` en un equipo,
//!   `agentdesk-bench host --relay ws://IP:7700` en otro y
//!   `agentdesk-bench viewer --relay ws://IP:7700` en un tercero (o el mismo del relay):
//!   mide la LAN de verdad.
//!
//! Opciones: `--sessions N` (conexiones a medir, 20), `--seconds S` (duración de la prueba de
//! latencia, 20), `--size 1920x1080`, `--fps 30`, `--source synthetic|screen` (host; con
//! `screen` se usa la captura real de pantalla y no hay prueba de latencia), `--json archivo`.

use agentdesk_capture::{MfH264Encoder, ViewerFrameCanvas};
use agentdesk_protocol::{ControlMessage, DataPacket, FrameEncoding, VideoFrame};
use agentdesk_transport::RelayTunnel;
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::net::{TcpListener, TcpStream};

const PROBE_BLOCK: u32 = 96;

#[derive(Clone)]
struct Opts {
    sessions: usize,
    seconds: u64,
    width: u32,
    height: u32,
    fps: u32,
    screen: bool,
    json: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn parse() -> Result<(String, Opts, Option<String>, String)> {
    let mut args = std::env::args().skip(1).peekable();
    let mode = match args.peek() {
        Some(a) if !a.starts_with("--") => args.next().unwrap(),
        _ => "local".into(),
    };
    let mut o = Opts { sessions: 20, seconds: 20, width: 1920, height: 1080, fps: 30, screen: false, json: None };
    let (mut relay, mut listen) = (None, "0.0.0.0:7700".to_string());
    while let Some(a) = args.next() {
        let mut val = || args.next().ok_or_else(|| anyhow!("falta el valor de {a}"));
        match a.as_str() {
            "--sessions" => o.sessions = val()?.parse()?,
            "--seconds" => o.seconds = val()?.parse()?,
            "--fps" => o.fps = val()?.parse()?,
            "--size" => {
                let v = val()?;
                let (w, h) = v.split_once('x').ok_or_else(|| anyhow!("--size ANCHOxALTO"))?;
                (o.width, o.height) = (w.parse()?, h.parse()?);
            }
            "--source" => o.screen = val()? == "screen",
            "--json" => o.json = Some(val()?),
            "--relay" => relay = Some(val()?.trim_end_matches('/').to_string()),
            "--listen" => listen = val()?,
            "-h" | "--help" => {
                println!("{}", include_str!("main.rs").lines().take_while(|l| l.starts_with("//!")).map(|l| l.trim_start_matches("//!").trim_start()).collect::<Vec<_>>().join("\n"));
                std::process::exit(0);
            }
            other => bail!("opción desconocida: {other}"),
        }
    }
    Ok((mode, o, relay, listen))
}

#[tokio::main]
async fn main() -> Result<()> {
    let (mode, o, relay, listen) = parse()?;
    match mode.as_str() {
        "relay" => {
            let l = TcpListener::bind(&listen).await?;
            println!("relay escuchando en {}", l.local_addr()?);
            run_relay(l).await
        }
        "host" => run_host_loop(&relay.context("--relay ws://IP:PUERTO")?, &o, o.sessions + 1).await,
        "viewer" => {
            let report = run_viewer_suite(&relay.context("--relay ws://IP:PUERTO")?, &o).await?;
            finish(report, &o)
        }
        "local" => {
            let l = TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("ws://{}", l.local_addr()?);
            tokio::spawn(run_relay(l));
            let (u, oh) = (url.clone(), o.clone());
            tokio::spawn(async move {
                if let Err(e) = run_host_loop(&u, &oh, oh.sessions + 1).await {
                    eprintln!("host: {e:#}");
                }
            });
            let report = run_viewer_suite(&url, &o).await?;
            finish(report, &o)
        }
        m => bail!("modo desconocido: {m} (local, relay, host, viewer)"),
    }
}

// ---------------------------------------------------------------------- relay

type Pending = Arc<Mutex<HashMap<String, tokio::sync::oneshot::Sender<tokio_tungstenite::WebSocketStream<TcpStream>>>>>;

/// Relay mínimo como el del servidor: empareja las dos primeras conexiones a la misma ruta
/// y pasa los mensajes binarios sin mirarlos (van cifrados con Noise).
async fn run_relay(l: TcpListener) -> Result<()> {
    let pending: Pending = Default::default();
    loop {
        let (sock, _) = l.accept().await?;
        let _ = sock.set_nodelay(true);
        let pending = pending.clone();
        tokio::spawn(async move {
            let mut path = String::new();
            let cb = |req: &tokio_tungstenite::tungstenite::handshake::server::Request,
                      resp: tokio_tungstenite::tungstenite::handshake::server::Response| {
                path = req.uri().path().to_string();
                Ok(resp)
            };
            let Ok(ws) = tokio_tungstenite::accept_hdr_async(sock, cb).await else { return };
            let waiting = pending.lock().unwrap().remove(&path);
            match waiting {
                Some(tx) => {
                    let _ = tx.send(ws);
                }
                None => {
                    let (tx, rx) = tokio::sync::oneshot::channel();
                    pending.lock().unwrap().insert(path, tx);
                    if let Ok(peer) = rx.await {
                        pipe(ws, peer).await;
                    }
                }
            }
        });
    }
}

async fn pipe(a: tokio_tungstenite::WebSocketStream<TcpStream>, b: tokio_tungstenite::WebSocketStream<TcpStream>) {
    let (mut a_tx, mut a_rx) = a.split();
    let (mut b_tx, mut b_rx) = b.split();
    let ab = async {
        while let Some(Ok(m)) = a_rx.next().await {
            if m.is_close() || b_tx.send(m).await.is_err() {
                break;
            }
        }
        let _ = b_tx.close().await;
    };
    let ba = async {
        while let Some(Ok(m)) = b_rx.next().await {
            if m.is_close() || a_tx.send(m).await.is_err() {
                break;
            }
        }
        let _ = a_tx.close().await;
    };
    tokio::join!(ab, ba);
}

// ---------------------------------------------------------------------- host

async fn run_host_loop(relay: &str, o: &Opts, sessions: usize) -> Result<()> {
    for k in 0..sessions {
        let url = format!("{relay}/s/{k}");
        let mut tunnel = RelayTunnel::connect(&url, false).await.with_context(|| format!("host: {url}"))?;
        let r = if o.screen { host_screen_session(&mut tunnel).await } else { host_synthetic_session(&mut tunnel, o).await };
        if let Err(e) = r {
            eprintln!("host sesión {k}: {e:#}");
        }
    }
    Ok(())
}

/// Imagen de prueba tipo escritorio: fondo con degradé, una "ventana" que se mueve y el
/// cuadro de la sonda arriba a la izquierda (blanco = sonda impar, negro = par).
fn paint(buf: &mut [u8], w: u32, h: u32, t: u32, probe: u64) {
    let (wx, wy) = ((t * 7) % (w - 400), (t * 3) % (h - 300));
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            let (r, g, b) = if x < PROBE_BLOCK && y < PROBE_BLOCK {
                if probe % 2 == 1 { (255, 255, 255) } else { (0, 0, 0) }
            } else if x >= wx && x < wx + 400 && y >= wy && y < wy + 300 {
                (240, 240, 245)
            } else {
                (30 + (x * 60 / w) as u8, 60 + (y * 80 / h) as u8, 120)
            };
            buf[i] = b;
            buf[i + 1] = g;
            buf[i + 2] = r;
            buf[i + 3] = 255;
        }
    }
}

async fn host_synthetic_session<S>(tunnel: &mut RelayTunnel<S>, o: &Opts) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let (w, h) = (o.width & !1, o.height & !1);
    let bitrate = (w * h * 4).clamp(2_000_000, 12_000_000);
    let mut enc = MfH264Encoder::try_new(w, h, o.fps, bitrate).ok_or_else(|| anyhow!("no hay codificador H.264 en este equipo"))?;
    eprintln!("host: codificador {} ({})", enc.codec_name, if enc.is_hardware { "hardware" } else { "software" });
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let mut tick = tokio::time::interval(Duration::from_millis(1000 / o.fps.max(1) as u64));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let (mut seq, mut t, mut probe, mut force_kf) = (0u64, 0u32, 0u64, true);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                t += 1;
                paint(&mut buf, w, h, t, probe);
                let kf = std::mem::take(&mut force_kf);
                let nal = tokio::task::block_in_place(|| enc.encode_bgra(&buf, w, h, kf)).map_err(|e| anyhow!("{e}"))?;
                if let Some(payload) = nal {
                    seq += 1;
                    let vf = VideoFrame { seq, timestamp_ms: now_ms(), width: w, height: h, encoding: FrameEncoding::H264AnnexB, payload };
                    tunnel.send_packet(&DataPacket::VideoFrame(vf)).await?;
                }
            }
            pkt = tunnel.recv_packet() => match pkt {
                Ok(DataPacket::Control(ControlMessage::Ping { ts_ms })) => {
                    tunnel.send_packet(&DataPacket::Control(ControlMessage::Pong { ts_ms })).await?;
                }
                Ok(DataPacket::Control(ControlMessage::Chat { text, .. })) => {
                    if let Some(n) = text.strip_prefix("probe:").and_then(|n| n.parse().ok()) {
                        // Como una entrada de mouse: se dibuja en el próximo cuadro, que
                        // sale ya (no espera al tic) para no sumar hasta 33 ms de reloj.
                        probe = n;
                        paint(&mut buf, w, h, t, probe);
                        let nal = tokio::task::block_in_place(|| enc.encode_bgra(&buf, w, h, false)).map_err(|e| anyhow!("{e}"))?;
                        if let Some(payload) = nal {
                            seq += 1;
                            let vf = VideoFrame { seq, timestamp_ms: now_ms(), width: w, height: h, encoding: FrameEncoding::H264AnnexB, payload };
                            tunnel.send_packet(&DataPacket::VideoFrame(vf)).await?;
                        }
                        tick.reset();
                    }
                }
                Ok(DataPacket::Control(ControlMessage::RequestKeyframe)) => force_kf = true,
                Ok(DataPacket::Control(ControlMessage::Terminate { .. })) | Err(_) => return Ok(()),
                _ => {}
            }
        }
    }
}

/// Captura real de pantalla con el mismo hilo que usa el host de AgentDesk.
async fn host_screen_session<S>(tunnel: &mut RelayTunnel<S>) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize};
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let (pkt_tx, mut pkt_rx) = tokio::sync::mpsc::channel(2);
    let (cur_tx, mut cur_rx) = tokio::sync::mpsc::channel(4);
    let abr = Arc::new(Mutex::new(agentdesk_capture::AbrController::new()));
    let kf = Arc::new(AtomicBool::new(true));
    agentdesk_capture::spawn_capture_worker(stop_rx, abr.clone(), Arc::new(AtomicUsize::new(0)), kf.clone(), Arc::new(AtomicU8::new(0)), pkt_tx, cur_tx);
    let r: Result<()> = async {
        loop {
            tokio::select! {
                Some(p) = pkt_rx.recv() => tunnel.send_packet(&p).await?,
                Some(_) = cur_rx.recv() => {}
                pkt = tunnel.recv_packet() => match pkt {
                    Ok(DataPacket::Control(ControlMessage::Ping { ts_ms })) => tunnel.send_packet(&DataPacket::Control(ControlMessage::Pong { ts_ms })).await?,
                    Ok(DataPacket::Control(ControlMessage::FrameAck { seq, decode_ms })) => abr.lock().unwrap().on_ack_measured(seq, decode_ms),
                    Ok(DataPacket::Control(ControlMessage::RequestKeyframe)) => kf.store(true, std::sync::atomic::Ordering::Relaxed),
                    Ok(DataPacket::Control(ControlMessage::Terminate { .. })) | Err(_) => return Ok(()),
                    _ => {}
                }
            }
        }
    }
    .await;
    let _ = stop_tx.send(true);
    r
}

// ---------------------------------------------------------------------- visor

#[derive(Default)]
struct Samples(Vec<f64>);

impl Samples {
    fn pct(&self, p: f64) -> f64 {
        if self.0.is_empty() {
            return f64::NAN;
        }
        let mut v = self.0.clone();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // Percentil por rango más cercano.
        let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
        v[rank.min(v.len()) - 1]
    }
    fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "n": self.0.len(),
            "p50": self.pct(50.0), "p95": self.pct(95.0), "p99": self.pct(99.0),
            "max": self.0.iter().cloned().fold(f64::NAN, f64::max),
        })
    }
}

#[derive(Default)]
struct Report {
    connect_total: Samples,
    connect_ws: Samples,
    connect_noise: Samples,
    connect_first_frame: Samples,
    input_to_photon: Samples,
    decode_ms: Samples,
    rtt_ms: Samples,
    fps: f64,
    kbps: f64,
    probes_lost: usize,
    codec: String,
}

async fn run_viewer_suite(relay: &str, o: &Opts) -> Result<Report> {
    let mut rep = Report::default();
    for k in 0..o.sessions {
        let url = format!("{relay}/s/{k}");
        let t0 = Instant::now();
        let (ws, _) = agentdesk_transport::connect_ws(&url).await.with_context(|| format!("visor: {url}"))?;
        let t_ws = t0.elapsed();
        let mut tunnel = RelayTunnel::handshake_over_ws(ws, true).await?;
        let t_noise = t0.elapsed();
        let mut canvas = ViewerFrameCanvas::new();
        loop {
            match tokio::time::timeout(Duration::from_secs(15), tunnel.recv_packet()).await {
                Ok(Ok(DataPacket::VideoFrame(vf))) => {
                    let (enc, w, h, p) = (vf.encoding, vf.width, vf.height, vf.payload);
                    if tokio::task::block_in_place(|| canvas.apply_frame(enc, w, h, &p)).is_ok() {
                        break;
                    }
                }
                Ok(Ok(_)) => {}
                Ok(Err(e)) => bail!("sesión {k}: {e}"),
                Err(_) => bail!("sesión {k}: sin imagen en 15 s"),
            }
        }
        let total = t0.elapsed();
        rep.connect_ws.0.push(t_ws.as_secs_f64() * 1000.0);
        rep.connect_noise.0.push((t_noise - t_ws).as_secs_f64() * 1000.0);
        rep.connect_first_frame.0.push((total - t_noise).as_secs_f64() * 1000.0);
        rep.connect_total.0.push(total.as_secs_f64() * 1000.0);
        eprintln!("conexión {}/{}: {:.0} ms", k + 1, o.sessions, total.as_secs_f64() * 1000.0);
        let _ = tunnel.send_packet(&DataPacket::Control(ControlMessage::Terminate { reason: "bench".into() })).await;
        let _ = tunnel.close().await;
    }
    if o.seconds > 0 {
        latency_session(&format!("{relay}/s/{}", o.sessions), o, &mut rep).await?;
    }
    Ok(rep)
}

/// Brillo medio del cuadro de la sonda (la imagen decodificada viene en RGBA).
fn probe_state(rgba: &[u8], w: u32) -> Option<bool> {
    let (mut sum, mut n) = (0u64, 0u64);
    for y in 24..72u32 {
        for x in 24..72u32 {
            let i = ((y * w + x) * 4) as usize;
            sum += rgba.get(i + 1).copied()? as u64;
            n += 1;
        }
    }
    let avg = sum / n;
    if avg > 200 {
        Some(true)
    } else if avg < 55 {
        Some(false)
    } else {
        None
    }
}

async fn latency_session(url: &str, o: &Opts, rep: &mut Report) -> Result<()> {
    let mut tunnel = RelayTunnel::connect(url, true).await?;
    let mut canvas = ViewerFrameCanvas::new();
    let start = Instant::now();
    let mut probe_tick = tokio::time::interval(Duration::from_millis(300));
    let mut ping_tick = tokio::time::interval(Duration::from_millis(500));
    let (mut probe, mut sent_at, mut waiting) = (0u64, Instant::now(), false);
    let (mut frames, mut bytes, mut sent) = (0u64, 0u64, 0usize);
    let mut measure_from = None;
    while start.elapsed() < Duration::from_secs(o.seconds) {
        tokio::select! {
            _ = probe_tick.tick(), if measure_from.is_some() && !o.screen => {
                if waiting {
                    rep.probes_lost += 1;
                }
                probe += 1;
                sent += 1;
                sent_at = Instant::now();
                waiting = true;
                tunnel.send_packet(&DataPacket::Control(ControlMessage::Chat { sender: "bench".into(), text: format!("probe:{probe}") })).await?;
            }
            _ = ping_tick.tick() => {
                tunnel.send_packet(&DataPacket::Control(ControlMessage::Ping { ts_ms: now_ms() })).await?;
            }
            pkt = tunnel.recv_packet() => match pkt? {
                DataPacket::VideoFrame(vf) => {
                    let td = Instant::now();
                    let (enc, w, h, p) = (vf.encoding, vf.width, vf.height, vf.payload);
                    bytes += p.len() as u64;
                    let dec = tokio::task::block_in_place(|| canvas.apply_frame(enc, w, h, &p));
                    let Ok((dw, _dh, rgba)) = dec else { continue };
                    let dms = td.elapsed().as_secs_f64() * 1000.0;
                    if measure_from.is_none() {
                        measure_from = Some(Instant::now());
                        continue;
                    }
                    frames += 1;
                    rep.decode_ms.0.push(dms);
                    tunnel.send_packet(&DataPacket::Control(ControlMessage::FrameAck { seq: vf.seq, decode_ms: dms as u16 })).await?;
                    if waiting && probe_state(&rgba, dw) == Some(probe % 2 == 1) {
                        waiting = false;
                        rep.input_to_photon.0.push(sent_at.elapsed().as_secs_f64() * 1000.0);
                    }
                }
                DataPacket::Control(ControlMessage::Pong { ts_ms }) => rep.rtt_ms.0.push(now_ms().saturating_sub(ts_ms) as f64),
                DataPacket::Control(ControlMessage::VideoCodecActive { codec_name, .. }) => rep.codec = codec_name,
                _ => {}
            }
        }
    }
    if let Some(t) = measure_from {
        let secs = t.elapsed().as_secs_f64();
        rep.fps = frames as f64 / secs;
        rep.kbps = bytes as f64 / 1024.0 / secs;
    }
    eprintln!("latencia: {} sondas, {} sin respuesta", sent, rep.probes_lost);
    let _ = tunnel.send_packet(&DataPacket::Control(ControlMessage::Terminate { reason: "bench".into() })).await;
    let _ = tunnel.close().await;
    Ok(())
}

fn finish(rep: Report, o: &Opts) -> Result<()> {
    let row = |name: &str, s: &Samples, goal: &str| {
        println!(
            "{name:<28} n={:<4} p50 {:>7.1}  p95 {:>7.1}  p99 {:>7.1} ms   {goal}",
            s.0.len(),
            s.pct(50.0),
            s.pct(95.0),
            s.pct(99.0)
        );
    };
    println!();
    println!(
        "AgentDesk bench · {}x{} @ {} fps · {} · {} {}",
        o.width,
        o.height,
        o.fps,
        if o.screen { "pantalla real" } else { "imagen sintética" },
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    row("Conexión total", &rep.connect_total, "(PRD: p95 ≤ 2000 ms en LAN)");
    row("  · WebSocket al relay", &rep.connect_ws, "");
    row("  · Noise E2EE", &rep.connect_noise, "");
    row("  · primera imagen", &rep.connect_first_frame, "");
    row("Entrada → imagen", &rep.input_to_photon, "(PRD: ≤ 40 ms; sin refresco del monitor)");
    row("Decodificación", &rep.decode_ms, "");
    row("RTT (Ping/Pong)", &rep.rtt_ms, "");
    println!("fps decodificados {:.1} · {:.0} kB/s · sondas sin respuesta {}", rep.fps, rep.kbps, rep.probes_lost);
    if let Some(path) = &o.json {
        let v = serde_json::json!({
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "size": format!("{}x{}", o.width, o.height),
            "fps_target": o.fps,
            "source": if o.screen { "screen" } else { "synthetic" },
            "connect_total_ms": rep.connect_total.json(),
            "connect_ws_ms": rep.connect_ws.json(),
            "connect_noise_ms": rep.connect_noise.json(),
            "connect_first_frame_ms": rep.connect_first_frame.json(),
            "input_to_photon_ms": rep.input_to_photon.json(),
            "decode_ms": rep.decode_ms.json(),
            "rtt_ms": rep.rtt_ms.json(),
            "fps": rep.fps,
            "kbps": rep.kbps,
            "probes_lost": rep.probes_lost,
        });
        std::fs::write(path, serde_json::to_string_pretty(&v)?)?;
        println!("JSON: {path}");
    }
    Ok(())
}
