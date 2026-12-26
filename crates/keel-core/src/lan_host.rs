use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket as StdUdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::{watch, Mutex, RwLock};

use crate::runtime::RuntimeManager;

/// Keel Desktop's model runtime, read on every request so the console always
/// reaches whatever model Desktop is running now.
type LiveRuntime = Option<(Arc<Mutex<RuntimeManager>>, Option<std::path::PathBuf>)>;
use tokio::task::JoinHandle;

pub const DEFAULT_LAN_HTTP_PORT: u16 = 18181;
pub const DEFAULT_LAN_DISCOVERY_PORT: u16 = 18182;
pub const DISCOVERY_MAGIC: &str = "KEEL_DISCOVER_V1";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanBeacon {
    pub service: String,
    pub version: String,
    pub host_name: String,
    pub lan_url: String,
    pub http_port: u16,
    pub runtime_state: String,
    pub active_model: Option<String>,
    pub pairing_required: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanHostStatus {
    pub running: bool,
    pub http_port: u16,
    pub discovery_port: u16,
    pub lan_url: String,
    pub host_name: String,
    pub pairing_required: bool,
    pub pairing_pin: Option<String>,
    pub runtime_state: String,
    pub active_model: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct LanUpstream {
    pub base_url: String,
    pub runtime_state: String,
    pub active_model: Option<String>,
    pub api_key: Option<String>,
}

#[derive(Debug, Clone)]
struct SharedLanState {
    upstream: LanUpstream,
    pairing_pin: Option<String>,
    host_name: String,
    lan_url: String,
    http_port: u16,
}

/// Different wrong PINs one device may try before it has to wait.
const MAX_WRONG_PINS: u32 = 10;
const WRONG_PIN_WAIT: Duration = Duration::from_secs(10 * 60);
const MAX_HEAD_BYTES: u64 = 32 * 1024;
const MAX_REQUEST_TIME: Duration = Duration::from_secs(30);

/// Counts wrong PINs per device, so that a six-digit PIN cannot be guessed.
#[derive(Default)]
struct PinGuard {
    devices: HashMap<IpAddr, WrongPins>,
}

struct WrongPins {
    count: u32,
    last: String,
    at: Instant,
}

enum PinCheck {
    Right,
    Wrong,
    Wait,
}

impl PinGuard {
    fn check(
        &mut self,
        device: IpAddr,
        provided: Option<&str>,
        expected: &str,
        now: Instant,
    ) -> PinCheck {
        self.devices
            .retain(|_, wrong| now.duration_since(wrong.at) < WRONG_PIN_WAIT);
        if self
            .devices
            .get(&device)
            .is_some_and(|wrong| wrong.count >= MAX_WRONG_PINS)
        {
            return PinCheck::Wait;
        }
        let Some(provided) = provided else {
            return PinCheck::Wrong;
        };
        if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
            self.devices.remove(&device);
            return PinCheck::Right;
        }
        let wrong = self.devices.entry(device).or_insert(WrongPins {
            count: 0,
            last: String::new(),
            at: now,
        });
        // A console that keeps sending its old PIN is not guessing.
        if wrong.count == 0 || wrong.last != provided {
            wrong.count += 1;
            wrong.last = provided.to_string();
            wrong.at = now;
        }
        PinCheck::Wrong
    }
}

pub struct LanHostManager {
    shared: Arc<RwLock<SharedLanState>>,
    shutdown_tx: Option<watch::Sender<bool>>,
    tasks: Vec<JoinHandle<()>>,
    http_port: u16,
    discovery_port: u16,
    last_error: Option<String>,
    live: LiveRuntime,
}

impl Default for LanHostManager {
    fn default() -> Self {
        Self::new(DEFAULT_LAN_HTTP_PORT, DEFAULT_LAN_DISCOVERY_PORT)
    }
}

impl LanHostManager {
    pub fn new(http_port: u16, discovery_port: u16) -> Self {
        let host_name = detect_host_name();
        let lan_ip = detect_lan_ipv4().unwrap_or(Ipv4Addr::LOCALHOST);
        let lan_url = format!("http://{lan_ip}:{http_port}");
        Self {
            shared: Arc::new(RwLock::new(SharedLanState {
                upstream: LanUpstream {
                    base_url: "http://127.0.0.1:18180/v1".to_string(),
                    runtime_state: "stopped".to_string(),
                    active_model: None,
                    api_key: None,
                },
                pairing_pin: None,
                host_name,
                lan_url,
                http_port,
            })),
            shutdown_tx: None,
            tasks: Vec::new(),
            http_port,
            discovery_port,
            last_error: None,
            live: None,
        }
    }

    pub async fn set_upstream(
        &self,
        base_url: String,
        runtime_state: String,
        active_model: Option<String>,
    ) {
        let mut guard = self.shared.write().await;
        guard.upstream = LanUpstream {
            base_url: base_url.trim_end_matches('/').to_string(),
            runtime_state,
            active_model,
            api_key: None,
        };
    }

    /// Sets the Bearer API key forwarded to the upstream model server (never exposed in discovery or status).
    pub async fn set_upstream_api_key(&self, api_key: Option<String>) {
        let mut guard = self.shared.write().await;
        guard.upstream.api_key = api_key.filter(|k| !k.trim().is_empty());
    }

    /// Follow Desktop's runtime: the beacon and relay use its current model.
    pub fn follow_runtime(&mut self, runtime: Arc<Mutex<RuntimeManager>>) {
        self.live = Some((runtime, None));
    }

    /// Follow Desktop's runtime and load the saved API key for external endpoints from `data_dir`.
    pub fn follow_runtime_with_data_dir(
        &mut self,
        runtime: Arc<Mutex<RuntimeManager>>,
        data_dir: std::path::PathBuf,
    ) {
        self.live = Some((runtime, Some(data_dir)));
    }

    pub async fn set_pairing_pin(&self, pin: Option<String>) {
        let mut guard = self.shared.write().await;
        guard.pairing_pin = pin.filter(|s| !s.trim().is_empty());
    }

    pub async fn start(&mut self, pairing_pin: Option<String>) -> Result<LanHostStatus> {
        self.stop().await;
        self.last_error = None;

        let tcp_addr = SocketAddr::from(([0, 0, 0, 0], self.http_port));
        let listener = TcpListener::bind(tcp_addr)
            .await
            .with_context(|| format!("Failed to bind LAN HTTP relay on {tcp_addr}"))?;
        let actual_http_port = listener.local_addr()?.port();
        self.http_port = actual_http_port;

        let udp_addr = SocketAddr::from(([0, 0, 0, 0], self.discovery_port));
        let udp_socket = UdpSocket::bind(udp_addr)
            .await
            .with_context(|| format!("Failed to bind LAN discovery socket on {udp_addr}"))?;
        let _ = udp_socket.set_broadcast(true);
        self.discovery_port = udp_socket.local_addr()?.port();

        let lan_ip = detect_lan_ipv4().unwrap_or(Ipv4Addr::LOCALHOST);
        {
            let mut guard = self.shared.write().await;
            guard.http_port = actual_http_port;
            guard.lan_url = format!("http://{lan_ip}:{actual_http_port}");
            guard.pairing_pin = pairing_pin.filter(|s| !s.trim().is_empty());
        }

        let (tx, rx) = watch::channel(false);
        self.shutdown_tx = Some(tx);

        let shared_http = Arc::clone(&self.shared);
        let live_http = self.live.clone();
        let mut rx_http = rx.clone();
        let http_task = tokio::spawn(async move {
            let client = reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(180))
                .build()
                .unwrap_or_default();
            let pins = Arc::new(std::sync::Mutex::new(PinGuard::default()));
            loop {
                tokio::select! {
                    _ = rx_http.changed() => {
                        if *rx_http.borrow() { break; }
                    }
                    accepted = listener.accept() => {
                        let Ok((stream, peer)) = accepted else { break; };
                        let st = Arc::clone(&shared_http);
                        let cl = client.clone();
                        let live = live_http.clone();
                        let pins = Arc::clone(&pins);
                        tokio::spawn(async move {
                            refresh_upstream(&st, &live).await;
                            let _ = handle_http_connection(stream, peer.ip(), &pins, st, cl).await;
                        });
                    }
                }
            }
        });

        let shared_udp = Arc::clone(&self.shared);
        let live_udp = self.live.clone();
        let mut rx_udp = rx;
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                tokio::select! {
                    _ = rx_udp.changed() => {
                        if *rx_udp.borrow() { break; }
                    }
                    recv = udp_socket.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break; };
                        let msg = std::str::from_utf8(&buf[..len]).unwrap_or("").trim();
                        if !msg.starts_with(DISCOVERY_MAGIC) {
                            continue;
                        }
                        refresh_upstream(&shared_udp, &live_udp).await;
                        let beacon = build_beacon(&shared_udp).await;
                        if let Ok(json) = serde_json::to_vec(&beacon) {
                            let _ = udp_socket.send_to(&json, peer).await;
                        }
                    }
                }
            }
        });

        self.tasks = vec![http_task, udp_task];
        Ok(self.status().await)
    }

    pub async fn stop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        for handle in self.tasks.drain(..) {
            handle.abort();
        }
    }

    pub fn stop_sync(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(true);
        }
        for handle in self.tasks.drain(..) {
            handle.abort();
        }
    }

    pub async fn status(&self) -> LanHostStatus {
        refresh_upstream(&self.shared, &self.live).await;
        let guard = self.shared.read().await;
        LanHostStatus {
            running: self.shutdown_tx.is_some(),
            http_port: guard.http_port,
            discovery_port: self.discovery_port,
            lan_url: guard.lan_url.clone(),
            host_name: guard.host_name.clone(),
            pairing_required: guard.pairing_pin.is_some(),
            pairing_pin: guard.pairing_pin.clone(),
            runtime_state: guard.upstream.runtime_state.clone(),
            active_model: guard.upstream.active_model.clone(),
            error: self.last_error.clone(),
        }
    }
}

impl Drop for LanHostManager {
    fn drop(&mut self) {
        self.stop_sync();
    }
}

pub fn generate_pairing_pin() -> String {
    let raw = uuid::Uuid::new_v4().as_u128();
    let code = (raw % 900_000) + 100_000;
    code.to_string()
}

pub fn detect_host_name() -> String {
    sysinfo::System::host_name()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "Keel Desktop".to_string())
}

pub fn detect_lan_ipv4() -> Option<Ipv4Addr> {
    let sock = StdUdpSocket::bind("0.0.0.0:0").ok()?;
    // UDP connect selects the default outbound interface without sending packets.
    if sock.connect("192.168.1.1:80").is_err() && sock.connect("8.8.8.8:80").is_err() {
        return None;
    }
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

async fn refresh_upstream(shared: &Arc<RwLock<SharedLanState>>, live: &LiveRuntime) {
    let Some((runtime, data_dir)) = live else {
        return;
    };
    let status = runtime.lock().await.status();
    let api_key = if status.state == "external" {
        data_dir
            .as_deref()
            .and_then(|dir| crate::remote::load_external_api_key(dir, &status.base_url))
    } else {
        None
    };
    shared.write().await.upstream = LanUpstream {
        base_url: status.base_url.trim_end_matches('/').to_string(),
        runtime_state: status.state,
        active_model: status.active_model_id,
        api_key,
    };
}

async fn build_beacon(shared: &Arc<RwLock<SharedLanState>>) -> LanBeacon {
    let guard = shared.read().await;
    LanBeacon {
        service: "keel-desktop".to_string(),
        version: crate::version().to_string(),
        host_name: guard.host_name.clone(),
        lan_url: guard.lan_url.clone(),
        http_port: guard.http_port,
        runtime_state: guard.upstream.runtime_state.clone(),
        active_model: guard.upstream.active_model.clone(),
        pairing_required: guard.pairing_pin.is_some(),
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

struct LanRequest {
    request_line: String,
    pairing_header: Option<String>,
    auth_bearer: Option<String>,
    body: Vec<u8>,
}

/// Reads one request, or `None` when it is empty or its headers are too long.
async fn read_lan_request<R: AsyncRead + Unpin>(stream: R) -> Result<Option<LanRequest>> {
    let mut reader = BufReader::new(stream.take(MAX_HEAD_BYTES));

    let mut request_line = String::new();
    if reader.read_line(&mut request_line).await? == 0 {
        return Ok(None);
    }

    let mut content_length: usize = 0;
    let mut pairing_header: Option<String> = None;
    let mut auth_bearer: Option<String> = None;

    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).await?;
        if !line.ends_with('\n') && reader.get_ref().limit() == 0 {
            return Ok(None);
        }
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        if let Some((name, val)) = line.split_once(':') {
            let key = name.trim().to_ascii_lowercase();
            let value = val.trim();
            if key == "content-length" {
                content_length = value.parse().unwrap_or(0).min(2 * 1024 * 1024);
            } else if key == "x-keel-pairing-code" {
                pairing_header = Some(value.to_string());
            } else if key == "authorization" {
                if let Some(tok) = value
                    .strip_prefix("Bearer ")
                    .or_else(|| value.strip_prefix("bearer "))
                {
                    auth_bearer = Some(tok.trim().to_string());
                }
            }
        }
    }

    let mut body = vec![0u8; content_length];
    if content_length > 0 {
        // What is already in the buffer was counted as headers.
        reader.get_mut().set_limit(content_length as u64);
        reader.read_exact(&mut body).await?;
    }
    Ok(Some(LanRequest {
        request_line,
        pairing_header,
        auth_bearer,
        body,
    }))
}

async fn handle_http_connection(
    stream: TcpStream,
    device: IpAddr,
    pins: &std::sync::Mutex<PinGuard>,
    shared: Arc<RwLock<SharedLanState>>,
    client: reqwest::Client,
) -> Result<()> {
    let (reader_half, mut writer) = stream.into_split();
    let request = tokio::time::timeout(MAX_REQUEST_TIME, read_lan_request(reader_half))
        .await
        .context("The request took too long")??;
    let Some(LanRequest {
        request_line,
        pairing_header,
        auth_bearer,
        body,
    }) = request
    else {
        return Ok(());
    };
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");

    if method.eq_ignore_ascii_case("OPTIONS") {
        write_cors_empty(&mut writer).await?;
        return Ok(());
    }

    if method.eq_ignore_ascii_case("GET") && (path == "/keel/discover" || path == "/keel/info") {
        let beacon = build_beacon(&shared).await;
        let json = serde_json::to_vec(&beacon)?;
        write_json_response(&mut writer, 200, "OK", &json).await?;
        return Ok(());
    }

    let snapshot = shared.read().await.clone();
    if let Some(ref expected_pin) = snapshot.pairing_pin {
        let provided = pairing_header.as_deref().or(auth_bearer.as_deref());
        let check = pins
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .check(device, provided, expected_pin, Instant::now());
        match check {
            PinCheck::Right => {}
            PinCheck::Wrong => {
                let err = br#"{"error":"Keel Desktop pairing PIN is missing or invalid."}"#;
                write_json_response(&mut writer, 401, "Unauthorized", err).await?;
                return Ok(());
            }
            PinCheck::Wait => {
                let err = br#"{"error":"Too many wrong PINs from this device. Wait 10 minutes, then try again."}"#;
                write_json_response(&mut writer, 429, "Too Many Requests", err).await?;
                return Ok(());
            }
        }
    }

    if path == "/health" {
        let payload = serde_json::to_vec(&serde_json::json!({
            "ok": true,
            "runtimeState": snapshot.upstream.runtime_state,
            "activeModel": snapshot.upstream.active_model,
        }))?;
        write_json_response(&mut writer, 200, "OK", &payload).await?;
        return Ok(());
    }

    if snapshot.upstream.runtime_state == "stopped" {
        let err = br#"{"error":"No model is running in Keel Desktop yet. Start a model in Keel Desktop first."}"#;
        write_json_response(&mut writer, 503, "Service Unavailable", err).await?;
        return Ok(());
    }

    let base = snapshot.upstream.base_url.trim_end_matches('/');
    let upstream_url = match (method.to_ascii_uppercase().as_str(), path) {
        ("GET", "/v1/models") => format!("{base}/models"),
        ("POST", "/v1/chat/completions") => format!("{base}/chat/completions"),
        _ => {
            let err = br#"{"error":"Unsupported LAN console route."}"#;
            write_json_response(&mut writer, 404, "Not Found", err).await?;
            return Ok(());
        }
    };

    let mut req_builder = if method.eq_ignore_ascii_case("GET") {
        client.get(&upstream_url)
    } else {
        client
            .post(&upstream_url)
            .header("Content-Type", "application/json")
            .body(body)
    };
    if let Some(auth) = crate::remote::bearer_authorization(snapshot.upstream.api_key.as_deref()) {
        req_builder = req_builder.header("Authorization", auth);
    }

    let mut upstream_res = match req_builder.send().await {
        Ok(r) => r,
        Err(err) => {
            let msg = serde_json::to_vec(&serde_json::json!({
                "error": format!("Upstream model server unreachable: {err}")
            }))?;
            write_json_response(&mut writer, 502, "Bad Gateway", &msg).await?;
            return Ok(());
        }
    };

    let status = upstream_res.status();
    let content_type = upstream_res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();

    let head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nCache-Control: no-cache\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Keel-Pairing-Code\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("OK"),
        content_type
    );
    writer.write_all(head.as_bytes()).await?;

    while let Some(chunk) = upstream_res.chunk().await? {
        if chunk.is_empty() {
            continue;
        }
        let size_line = format!("{:X}\r\n", chunk.len());
        writer.write_all(size_line.as_bytes()).await?;
        writer.write_all(&chunk).await?;
        writer.write_all(b"\r\n").await?;
        writer.flush().await?;
    }
    writer.write_all(b"0\r\n\r\n").await?;
    writer.flush().await?;
    Ok(())
}

async fn write_cors_empty(writer: &mut tokio::net::tcp::OwnedWriteHalf) -> Result<()> {
    let res = "HTTP/1.1 204 No Content\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Keel-Pairing-Code\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    writer.write_all(res.as_bytes()).await?;
    writer.flush().await?;
    Ok(())
}

async fn write_json_response(
    writer: &mut tokio::net::tcp::OwnedWriteHalf,
    code: u16,
    reason: &str,
    body: &[u8],
) -> Result<()> {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: Content-Type, Authorization, X-Keel-Pairing-Code\r\nConnection: close\r\n\r\n",
        body.len()
    );
    writer.write_all(head.as_bytes()).await?;
    writer.write_all(body).await?;
    writer.flush().await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn follows_the_model_desktop_runs_now() {
        let runtime = Arc::new(Mutex::new(RuntimeManager::new(0)));
        runtime
            .lock()
            .await
            .set_external_url("http://127.0.0.1:9101/v1/", Some("bonsai-2-9b".into()));
        let mut mgr = LanHostManager::new(0, 0);
        mgr.follow_runtime(Arc::clone(&runtime));
        let first = mgr.status().await;
        assert_eq!(first.active_model.as_deref(), Some("bonsai-2-9b"));

        // Desktop switches model elsewhere (Settings, a schedule, the phone host):
        // nobody tells the console host, and it must still follow.
        runtime
            .lock()
            .await
            .set_external_url("http://127.0.0.1:9102/v1", Some("bonsai-2-27b".into()));
        let second = mgr.status().await;
        assert_eq!(second.active_model.as_deref(), Some("bonsai-2-27b"));
        assert_eq!(
            mgr.shared.read().await.upstream.base_url,
            "http://127.0.0.1:9102/v1"
        );
    }

    #[test]
    fn guessing_the_pin_stops_after_ten_tries() {
        let mut pins = PinGuard::default();
        let start = Instant::now();
        let guesser = IpAddr::from([192, 168, 1, 20]);
        let console = IpAddr::from([192, 168, 1, 30]);
        // The console sends an old PIN again and again, then the right one.
        for _ in 0..50 {
            let old = pins.check(console, Some("111111"), "424242", start);
            assert!(matches!(old, PinCheck::Wrong));
            assert!(matches!(
                pins.check(console, None, "424242", start),
                PinCheck::Wrong
            ));
        }
        for n in 0..MAX_WRONG_PINS {
            let guess = (500_000 + n).to_string();
            let wrong = pins.check(guesser, Some(&guess), "424242", start);
            assert!(matches!(wrong, PinCheck::Wrong));
        }
        let mut right = |device, now| pins.check(device, Some("424242"), "424242", now);
        assert!(matches!(right(guesser, start), PinCheck::Wait));
        assert!(matches!(right(console, start), PinCheck::Right));
        assert!(matches!(
            right(guesser, start + WRONG_PIN_WAIT),
            PinCheck::Right
        ));
    }

    #[tokio::test]
    async fn long_headers_are_dropped_but_a_long_message_is_read() {
        let body = vec![b'a'; 300_000];
        let head = "POST /v1/chat/completions HTTP/1.1\r\nX-Keel-Pairing-Code: 424242\r\n";
        let mut whole = format!("{head}Content-Length: {}\r\n\r\n", body.len()).into_bytes();
        whole.extend_from_slice(&body);
        let read = read_lan_request(&whole[..]).await.unwrap().unwrap();
        assert_eq!(read.pairing_header.as_deref(), Some("424242"));
        assert_eq!(read.body, body);

        let long = "a".repeat(MAX_HEAD_BYTES as usize);
        for request in [long.clone(), format!("{head}X-Long: {long}\r\n\r\n")] {
            assert!(read_lan_request(request.as_bytes())
                .await
                .unwrap()
                .is_none());
        }
    }

    #[tokio::test]
    async fn udp_discovery_pin_auth_and_sse_streaming_relay() {
        // Start a mock upstream OpenAI-compatible server on loopback.
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_task = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = mock_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    if req.starts_with("GET /v1/models") {
                        let body = br#"{"data":[{"id":"bonsai-2-9b"}]}"#;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.write_all(body).await;
                    } else {
                        let sse = concat!(
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Hello \"}}]}\n\n",
                            "data: {\"choices\":[{\"delta\":{\"content\":\"Xbox\"}}]}\n\n",
                            "data: [DONE]\n\n"
                        );
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            sse.len(),
                            sse
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let mut mgr = LanHostManager::new(0, 0);
        mgr.set_upstream(
            format!("http://127.0.0.1:{mock_port}/v1"),
            "running".to_string(),
            Some("bonsai-2-9b".to_string()),
        )
        .await;
        let status = mgr.start(Some("424242".to_string())).await.unwrap();
        assert!(status.running);
        assert!(status.pairing_required);

        // 1. UDP discovery probe receives beacon without PIN.
        let probe = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        probe
            .send_to(
                DISCOVERY_MAGIC.as_bytes(),
                SocketAddr::from(([127, 0, 0, 1], status.discovery_port)),
            )
            .await
            .unwrap();
        let mut rbuf = [0u8; 2048];
        let (rlen, _) = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            probe.recv_from(&mut rbuf),
        )
        .await
        .unwrap()
        .unwrap();
        let beacon: LanBeacon = serde_json::from_slice(&rbuf[..rlen]).unwrap();
        assert_eq!(beacon.service, "keel-desktop");
        assert_eq!(beacon.active_model.as_deref(), Some("bonsai-2-9b"));
        assert!(beacon.pairing_required);

        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", status.http_port);

        // 2. /keel/discover works without PIN, /v1/models requires PIN.
        let disc = client
            .get(format!("{base}/keel/discover"))
            .send()
            .await
            .unwrap();
        assert_eq!(disc.status(), 200);

        let unauth = client
            .get(format!("{base}/v1/models"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), 401);

        let models = client
            .get(format!("{base}/v1/models"))
            .header("X-Keel-Pairing-Code", "424242")
            .send()
            .await
            .unwrap();
        assert_eq!(models.status(), 200);
        let models_txt = models.text().await.unwrap();
        assert!(models_txt.contains("bonsai-2-9b"));

        // 3. Streaming SSE chat passes through cleanly.
        let chat = client
            .post(format!("{base}/v1/chat/completions"))
            .header("X-Keel-Pairing-Code", "424242")
            .json(&serde_json::json!({"model": "bonsai-2-9b", "stream": true}))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status(), 200);
        let body = chat.text().await.unwrap();
        assert!(body.contains("Hello "));
        assert!(body.contains("Xbox"));

        mgr.stop().await;
        mock_task.abort();
    }

    #[tokio::test]
    async fn forwards_external_api_key_without_exposing_it() {
        let mock_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = mock_listener.local_addr().unwrap().port();
        let mock_task = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut stream, _)) = mock_listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let has_auth = req.lines().any(|line| {
                        line.eq_ignore_ascii_case("authorization: Bearer upstream-secret")
                    });
                    let (code, body) = if has_auth {
                        ("200 OK", r#"{"ok":true,"data":[{"id":"remote-m"}]}"#)
                    } else {
                        ("401 Unauthorized", r#"{"error":"missing bearer"}"#)
                    };
                    let resp = format!(
                        "HTTP/1.1 {code}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });

        let mut mgr = LanHostManager::new(0, 0);
        mgr.set_upstream(
            format!("http://127.0.0.1:{mock_port}/v1"),
            "external".to_string(),
            Some("remote-m".to_string()),
        )
        .await;
        mgr.set_upstream_api_key(Some("upstream-secret".to_string()))
            .await;
        let status = mgr.start(Some("654321".to_string())).await.unwrap();
        let status_json = serde_json::to_string(&status).unwrap();
        assert!(!status_json.contains("upstream-secret"));

        let client = reqwest::Client::new();
        let base = format!("http://127.0.0.1:{}", status.http_port);

        let disc = client
            .get(format!("{base}/keel/discover"))
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!disc.contains("upstream-secret"));

        let health = client
            .get(format!("{base}/health"))
            .header("X-Keel-Pairing-Code", "654321")
            .send()
            .await
            .unwrap()
            .text()
            .await
            .unwrap();
        assert!(!health.contains("upstream-secret"));

        let models = client
            .get(format!("{base}/v1/models"))
            .header("X-Keel-Pairing-Code", "654321")
            .send()
            .await
            .unwrap();
        assert_eq!(models.status(), 200);
        assert!(models.text().await.unwrap().contains("remote-m"));

        let chat = client
            .post(format!("{base}/v1/chat/completions"))
            .header("X-Keel-Pairing-Code", "654321")
            .json(&serde_json::json!({"model": "remote-m"}))
            .send()
            .await
            .unwrap();
        assert_eq!(chat.status(), 200);

        mgr.stop().await;
        mock_task.abort();
    }
}
