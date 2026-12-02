//! TÃºnel TCP multiplexado y cifrado E2EE (`Noise_XX`) sobre el relay WebSocket.
//!
//! Una sola conexiÃ³n WebSocket + sesiÃ³n Noise transporta mÃºltiples sockets TCP
//! simultÃ¡neos (`stream_id: u32`), pensado para aplicaciones web como Frigate,
//! Portainer, Proxmox o cÃ¡maras IP que abren varias peticiones HTTP/WebSocket
//! y streams en paralelo.

use crate::{RelayTunnel, TransportError};
use agentdesk_identity::NoiseChannel;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::WebSocketStream;

const CHUNK_BYTES: usize = 32 * 1024;
const STREAM_QUEUE_CAP: usize = 256;
const UP_QUEUE_CAP: usize = 512;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const SLOW_STREAM_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
enum ProxyFrame {
    StreamOpen { id: u32 },
    StreamOk { id: u32 },
    StreamErr { id: u32, message: String },
    StreamData { id: u32, data: Vec<u8> },
    StreamEof { id: u32 },
    StreamClose { id: u32 },
    Keepalive,
}

#[derive(Debug)]
enum StreamDown {
    Data(Vec<u8>),
    Eof,
    Close,
}

#[derive(Debug)]
enum UpMsg {
    Frame(ProxyFrame),
    LocalDone { id: u32, abnormal: bool },
}

/// Valida el destino del tÃºnel en el agente y en el servidor:
/// solo `localhost`/`127.0.0.1`, `::1` o direcciones privadas RFC1918
/// (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`), con puerto `1..=65535`.
/// Devuelve el host normalizado.
pub fn is_allowed_proxy_target(host: &str, port: u16) -> Result<String, String> {
    if port == 0 {
        return Err("puerto invÃ¡lido (1â€“65535)".into());
    }
    let raw = host.trim();
    if raw.is_empty() {
        return Err("host vacÃ­o".into());
    }
    if raw.chars().any(char::is_whitespace) || raw.contains('/') || raw.contains('?') || raw.contains('#') {
        return Err("host invÃ¡lido".into());
    }
    if raw.eq_ignore_ascii_case("localhost") {
        return Ok("127.0.0.1".into());
    }
    let stripped = raw
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(raw);
    let ip: IpAddr = stripped
        .parse()
        .map_err(|_| "solo se permite localhost, 127.0.0.1, ::1 o IP privada LAN (10.x / 172.16-31.x / 192.168.x)".to_string())?;
    match ip {
        IpAddr::V4(v4) if v4.is_loopback() || v4.is_private() => Ok(v4.to_string()),
        IpAddr::V6(v6) if v6.is_loopback() => Ok(v6.to_string()),
        _ => Err("solo se permiten IPs locales o privadas de la LAN del cliente".into()),
    }
}

async fn send_encrypted<S>(
    ws_tx: &mut futures_util::stream::SplitSink<WebSocketStream<S>, Message>,
    noise: &mut NoiseChannel,
    frame: &ProxyFrame,
) -> Result<(), TransportError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
{
    let raw = bincode::serialize(frame).map_err(|e| TransportError::Protocol(e.into()))?;
    let cipher = noise.encrypt(&raw)?;
    ws_tx.send(Message::Binary(cipher.into())).await?;
    Ok(())
}

fn decode_encrypted(noise: &mut NoiseChannel, cipher: &[u8]) -> Result<ProxyFrame, TransportError> {
    let plain = noise.decrypt(cipher)?;
    let frame: ProxyFrame = bincode::deserialize(&plain).map_err(|e| TransportError::Protocol(e.into()))?;
    Ok(frame)
}

async fn push_stream_down(
    streams: &mut HashMap<u32, mpsc::Sender<StreamDown>>,
    id: u32,
    msg: StreamDown,
) -> bool {
    let Some(tx) = streams.get(&id).cloned() else {
        return true;
    };
    match tx.try_send(msg) {
        Ok(()) => true,
        Err(mpsc::error::TrySendError::Full(msg)) => {
            if tokio::time::timeout(SLOW_STREAM_TIMEOUT, tx.send(msg))
                .await
                .is_ok_and(|r| r.is_ok())
            {
                true
            } else {
                streams.remove(&id);
                false
            }
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {
            streams.remove(&id);
            false
        }
    }
}

async fn pump_tcp_stream(
    id: u32,
    tcp: TcpStream,
    mut down_rx: mpsc::Receiver<StreamDown>,
    up_tx: mpsc::Sender<UpMsg>,
) {
    let _ = tcp.set_nodelay(true);
    let (mut tr, mut tw) = tcp.into_split();

    let up_tx_r = up_tx.clone();
    let reader = tokio::spawn(async move {
        let mut buf = vec![0u8; CHUNK_BYTES];
        let mut abnormal = false;
        loop {
            match tr.read(&mut buf).await {
                Ok(0) => {
                    let _ = up_tx_r.send(UpMsg::Frame(ProxyFrame::StreamEof { id })).await;
                    break;
                }
                Ok(n) => {
                    if up_tx_r
                        .send(UpMsg::Frame(ProxyFrame::StreamData {
                            id,
                            data: buf[..n].to_vec(),
                        }))
                        .await
                        .is_err()
                    {
                        abnormal = true;
                        break;
                    }
                }
                Err(_) => {
                    abnormal = true;
                    break;
                }
            }
        }
        abnormal
    });

    let writer = tokio::spawn(async move {
        let mut abnormal = false;
        while let Some(ev) = down_rx.recv().await {
            match ev {
                StreamDown::Data(data) => {
                    if tw.write_all(&data).await.is_err() {
                        abnormal = true;
                        break;
                    }
                }
                StreamDown::Eof => {
                    let _ = tw.shutdown().await;
                    break;
                }
                StreamDown::Close => {
                    abnormal = true;
                    break;
                }
            }
        }
        abnormal
    });

    let (r_res, w_res) = tokio::join!(reader, writer);
    let abnormal = r_res.unwrap_or(true) || w_res.unwrap_or(true);
    let _ = up_tx.send(UpMsg::LocalDone { id, abnormal }).await;
}

/// Lado agente: acepta streams multiplexados cifrados con Noise_XX y los conecta
/// hacia `target_host:target_port`.
pub async fn run_proxy_host(
    ws_url: &str,
    target_host: String,
    target_port: u16,
    stop_rx: watch::Receiver<bool>,
) -> Result<(), TransportError> {
    let normalized_host = is_allowed_proxy_target(&target_host, target_port)
        .map_err(|_| TransportError::Closed)?;
    let tunnel = RelayTunnel::connect(ws_url, false).await?;
    run_proxy_host_over_tunnel(tunnel, normalized_host, target_port, stop_rx).await
}

pub async fn run_proxy_host_over_tunnel<S>(
    tunnel: RelayTunnel<S>,
    target_host: String,
    target_port: u16,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<(), TransportError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let RelayTunnel { ws, mut noise, .. } = tunnel;
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (up_tx, mut up_rx) = mpsc::channel::<UpMsg>(UP_QUEUE_CAP);
    let mut streams: HashMap<u32, mpsc::Sender<StreamDown>> = HashMap::new();
    let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
    keepalive.tick().await;

    loop {
        if *stop_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            _ = keepalive.tick() => {
                if send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::Keepalive).await.is_err() {
                    break;
                }
            }
            Some(up) = up_rx.recv() => {
                match up {
                    UpMsg::Frame(frame) => {
                        if send_encrypted(&mut ws_tx, &mut noise, &frame).await.is_err() {
                            break;
                        }
                    }
                    UpMsg::LocalDone { id, abnormal } => {
                        streams.remove(&id);
                        if abnormal {
                            let _ = send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::StreamClose { id }).await;
                        }
                    }
                }
            }
            incoming = ws_rx.next() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    Message::Binary(cipher) => {
                        let Ok(frame) = decode_encrypted(&mut noise, &cipher) else { break };
                        match frame {
                            ProxyFrame::StreamOpen { id } => {
                                let (down_tx, down_rx) = mpsc::channel::<StreamDown>(STREAM_QUEUE_CAP);
                                streams.insert(id, down_tx);
                                let host = target_host.clone();
                                let up_tx = up_tx.clone();
                                tokio::spawn(async move {
                                    let addr: Result<SocketAddr, _> = format!("{host}:{target_port}").parse();
                                    let conn = match addr {
                                        Ok(sa) => tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(sa)).await,
                                        Err(_) => tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host.as_str(), target_port))).await,
                                    };
                                    match conn {
                                        Ok(Ok(tcp)) => {
                                            if up_tx.send(UpMsg::Frame(ProxyFrame::StreamOk { id })).await.is_err() {
                                                return;
                                            }
                                            pump_tcp_stream(id, tcp, down_rx, up_tx).await;
                                        }
                                        Ok(Err(e)) => {
                                            let _ = up_tx
                                                .send(UpMsg::Frame(ProxyFrame::StreamErr {
                                                    id,
                                                    message: e.to_string(),
                                                }))
                                                .await;
                                            let _ = up_tx.send(UpMsg::LocalDone { id, abnormal: false }).await;
                                        }
                                        Err(_) => {
                                            let _ = up_tx
                                                .send(UpMsg::Frame(ProxyFrame::StreamErr {
                                                    id,
                                                    message: "tiempo de espera agotado al conectar con el servicio".into(),
                                                }))
                                                .await;
                                            let _ = up_tx.send(UpMsg::LocalDone { id, abnormal: false }).await;
                                        }
                                    }
                                });
                            }
                            ProxyFrame::StreamData { id, data } => {
                                if !push_stream_down(&mut streams, id, StreamDown::Data(data)).await {
                                    let _ = send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::StreamClose { id }).await;
                                }
                            }
                            ProxyFrame::StreamEof { id } => {
                                let _ = push_stream_down(&mut streams, id, StreamDown::Eof).await;
                            }
                            ProxyFrame::StreamClose { id } => {
                                if let Some(tx) = streams.remove(&id) {
                                    let _ = tx.try_send(StreamDown::Close);
                                }
                            }
                            ProxyFrame::Keepalive | ProxyFrame::StreamOk { .. } | ProxyFrame::StreamErr { .. } => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    for (_, tx) in streams.drain() {
        let _ = tx.try_send(StreamDown::Close);
    }
    let _ = ws_tx.send(Message::Close(None)).await;
    Ok(())
}

/// Lado tÃ©cnico (visor): escucha en `listener` (`127.0.0.1:<puerto>`) y multiplexa
/// cada socket local sobre el tÃºnel E2EE hacia el agente.
pub async fn run_proxy_viewer(
    ws_url: &str,
    listener: TcpListener,
    stop_rx: watch::Receiver<bool>,
) -> Result<(), TransportError> {
    let tunnel = RelayTunnel::connect(ws_url, true).await?;
    run_proxy_viewer_over_tunnel(tunnel, listener, stop_rx).await
}

pub async fn run_proxy_viewer_over_tunnel<S>(
    tunnel: RelayTunnel<S>,
    listener: TcpListener,
    mut stop_rx: watch::Receiver<bool>,
) -> Result<(), TransportError>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let RelayTunnel { ws, mut noise, .. } = tunnel;
    let (mut ws_tx, mut ws_rx) = ws.split();
    let (up_tx, mut up_rx) = mpsc::channel::<UpMsg>(UP_QUEUE_CAP);
    let mut streams: HashMap<u32, mpsc::Sender<StreamDown>> = HashMap::new();
    let mut pending_open: HashMap<u32, oneshot::Sender<Result<(), String>>> = HashMap::new();
    let mut next_id: u32 = 1;
    let mut keepalive = tokio::time::interval(KEEPALIVE_INTERVAL);
    keepalive.tick().await;

    loop {
        if *stop_rx.borrow() {
            break;
        }
        tokio::select! {
            _ = stop_rx.changed() => {
                if *stop_rx.borrow() {
                    break;
                }
            }
            _ = keepalive.tick() => {
                if send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::Keepalive).await.is_err() {
                    break;
                }
            }
            accepted = listener.accept() => {
                let Ok((tcp, _)) = accepted else { break };
                let id = next_id;
                next_id = next_id.wrapping_add(1);
                if next_id == 0 {
                    next_id = 1;
                }
                let (down_tx, down_rx) = mpsc::channel::<StreamDown>(STREAM_QUEUE_CAP);
                let (ready_tx, ready_rx) = oneshot::channel::<Result<(), String>>();
                streams.insert(id, down_tx);
                pending_open.insert(id, ready_tx);
                if send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::StreamOpen { id }).await.is_err() {
                    streams.remove(&id);
                    pending_open.remove(&id);
                    break;
                }
                let up_tx = up_tx.clone();
                tokio::spawn(async move {
                    match tokio::time::timeout(Duration::from_secs(15), ready_rx).await {
                        Ok(Ok(Ok(()))) => {
                            pump_tcp_stream(id, tcp, down_rx, up_tx).await;
                        }
                        _ => {
                            drop(tcp);
                            let _ = up_tx.send(UpMsg::LocalDone { id, abnormal: true }).await;
                        }
                    }
                });
            }
            Some(up) = up_rx.recv() => {
                match up {
                    UpMsg::Frame(frame) => {
                        if send_encrypted(&mut ws_tx, &mut noise, &frame).await.is_err() {
                            break;
                        }
                    }
                    UpMsg::LocalDone { id, abnormal } => {
                        streams.remove(&id);
                        pending_open.remove(&id);
                        if abnormal {
                            let _ = send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::StreamClose { id }).await;
                        }
                    }
                }
            }
            incoming = ws_rx.next() => {
                let Some(Ok(msg)) = incoming else { break };
                match msg {
                    Message::Binary(cipher) => {
                        let Ok(frame) = decode_encrypted(&mut noise, &cipher) else { break };
                        match frame {
                            ProxyFrame::StreamOk { id } => {
                                if let Some(tx) = pending_open.remove(&id) {
                                    let _ = tx.send(Ok(()));
                                }
                            }
                            ProxyFrame::StreamErr { id, message } => {
                                streams.remove(&id);
                                if let Some(tx) = pending_open.remove(&id) {
                                    let _ = tx.send(Err(message));
                                }
                            }
                            ProxyFrame::StreamData { id, data } => {
                                if !push_stream_down(&mut streams, id, StreamDown::Data(data)).await {
                                    let _ = send_encrypted(&mut ws_tx, &mut noise, &ProxyFrame::StreamClose { id }).await;
                                }
                            }
                            ProxyFrame::StreamEof { id } => {
                                let _ = push_stream_down(&mut streams, id, StreamDown::Eof).await;
                            }
                            ProxyFrame::StreamClose { id } => {
                                pending_open.remove(&id);
                                if let Some(tx) = streams.remove(&id) {
                                    let _ = tx.try_send(StreamDown::Close);
                                }
                            }
                            ProxyFrame::Keepalive | ProxyFrame::StreamOpen { .. } => {}
                        }
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    }

    for (_, tx) in pending_open.drain() {
        let _ = tx.send(Err("tÃºnel cerrado".into()));
    }
    for (_, tx) in streams.drain() {
        let _ = tx.try_send(StreamDown::Close);
    }
    let _ = ws_tx.send(Message::Close(None)).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn proxy_target_validation() {
        assert_eq!(is_allowed_proxy_target("localhost", 5000).unwrap(), "127.0.0.1");
        assert_eq!(is_allowed_proxy_target("127.0.0.1", 5000).unwrap(), "127.0.0.1");
        assert_eq!(is_allowed_proxy_target("[::1]", 8006).unwrap(), "::1");
        assert_eq!(is_allowed_proxy_target("192.168.1.50", 80).unwrap(), "192.168.1.50");
        assert_eq!(is_allowed_proxy_target("10.0.0.5", 9443).unwrap(), "10.0.0.5");
        assert_eq!(is_allowed_proxy_target("172.16.10.20", 8123).unwrap(), "172.16.10.20");
        assert!(is_allowed_proxy_target("127.0.0.1", 0).is_err());
        assert!(is_allowed_proxy_target("8.8.8.8", 80).is_err());
        assert!(is_allowed_proxy_target("example.com", 443).is_err());
        assert!(is_allowed_proxy_target("127.0.0.1/foo", 80).is_err());
    }

    #[tokio::test]
    async fn multiplexed_e2ee_proxy_handles_concurrent_requests_and_shutdown() {
        // 1) Mock HTTP server simulating Frigate / web service on localhost.
        let svc_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let svc_port = svc_listener.local_addr().unwrap().port();
        let svc_task = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = svc_listener.accept().await else { break };
                tokio::spawn(async move {
                    let (r, mut w) = sock.split();
                    let mut br = BufReader::new(r);
                    let mut req_line = String::new();
                    if br.read_line(&mut req_line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    loop {
                        let mut line = String::new();
                        if br.read_line(&mut line).await.unwrap_or(0) == 0 || line == "\r\n" || line == "\n" {
                            break;
                        }
                    }
                    let path = req_line.split_whitespace().nth(1).unwrap_or("/");
                    let body = format!("ok:{path}:{}", "x".repeat(48 * 1024));
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = w.write_all(resp.as_bytes()).await;
                    let _ = w.shutdown().await;
                });
            }
        });

        // 2) In-memory WebSocket relay pair over localhost.
        let relay_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay_port = relay_listener.local_addr().unwrap().port();
        let relay_task = tokio::spawn(async move {
            let (s1, _) = relay_listener.accept().await.unwrap();
            let (s2, _) = relay_listener.accept().await.unwrap();
            let ws1 = tokio_tungstenite::accept_async(s1).await.unwrap();
            let ws2 = tokio_tungstenite::accept_async(s2).await.unwrap();
            let (mut tx1, mut rx1) = ws1.split();
            let (mut tx2, mut rx2) = ws2.split();
            let f1 = async {
                while let Some(Ok(m)) = rx1.next().await {
                    if tx2.send(m).await.is_err() {
                        break;
                    }
                }
            };
            let f2 = async {
                while let Some(Ok(m)) = rx2.next().await {
                    if tx1.send(m).await.is_err() {
                        break;
                    }
                }
            };
            tokio::select! { _ = f1 => {}, _ = f2 => {} }
        });

        let relay_url = format!("ws://127.0.0.1:{relay_port}");
        let (stop_tx, stop_rx) = watch::channel(false);

        let host_url = relay_url.clone();
        let host_stop = stop_rx.clone();
        let host_task = tokio::spawn(async move {
            run_proxy_host(&host_url, "127.0.0.1".into(), svc_port, host_stop).await
        });

        let local_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_port = local_listener.local_addr().unwrap().port();
        let viewer_stop = stop_rx.clone();
        let viewer_task = tokio::spawn(async move {
            run_proxy_viewer(&relay_url, local_listener, viewer_stop).await
        });

        // 3) 8 concurrent HTTP requests through the multiplexed Noise_XX tunnel.
        let mut joins = Vec::new();
        for i in 0..8 {
            joins.push(tokio::spawn(async move {
                let mut stream = TcpStream::connect(("127.0.0.1", local_port)).await.unwrap();
                let req = format!("GET /api/item/{i} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n");
                stream.write_all(req.as_bytes()).await.unwrap();
                let mut resp = Vec::new();
                stream.read_to_end(&mut resp).await.unwrap();
                let text = String::from_utf8(resp).unwrap();
                assert!(text.starts_with("HTTP/1.1 200 OK"), "unexpected response: {}", &text[..text.len().min(80)]);
                assert!(text.contains(&format!("ok:/api/item/{i}:")), "missing body tag for {i}");
                assert!(text.len() > 48 * 1024);
            }));
        }
        for j in joins {
            j.await.unwrap();
        }

        // 4) Clean shutdown via watch channel.
        let _ = stop_tx.send(true);
        let _ = tokio::time::timeout(Duration::from_secs(5), viewer_task).await.unwrap();
        let _ = tokio::time::timeout(Duration::from_secs(5), host_task).await.unwrap();
        relay_task.abort();
        svc_task.abort();
    }
}
