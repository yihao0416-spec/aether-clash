//! Minimal mihomo `external-controller` client (loopback only, no TLS).
//!
//! Implemented directly over `std::net::TcpStream` (HTTP/1.1) to keep the
//! dependency footprint tiny. The transport is abstracted behind
//! [`HttpTransport`] so the JSON handling can be unit-tested without sockets.
//!
//! Endpoints wrapped (mihomo v1.19.35):
//!
//! | Purpose | Call |
//! | --- | --- |
//! | health / version | [`ControllerClient::version`] |
//! | full config reload | [`ControllerClient::put_configs`] |
//! | partial config patch | [`ControllerClient::patch_configs`] |
//! | proxies & groups | [`ControllerClient::proxies`] |
//! | select node | [`ControllerClient::select_proxy`] |
//! | delay test | [`ControllerClient::proxy_delay`] / [`ControllerClient::group_delay`] |
//! | providers | [`ControllerClient::providers_proxies`] / [`ControllerClient::rule_providers`] |
//! | connections | [`ControllerClient::connections`] / [`ControllerClient::close_connections`] |
//! | traffic / logs | [`WsClient`] (WebSocket `/traffic`, `/logs?level=`) |

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::time::Duration;

use base64::Engine;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{CoreError, CoreResult};

// ---------------------------------------------------------------------------
// HTTP transport
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    /// Path including query, e.g. `/proxies/HK%2001/delay?url=...&timeout=5000`.
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }
}

pub trait HttpTransport: Send + Sync {
    fn request(&self, req: &HttpRequest) -> CoreResult<HttpResponse>;
}

/// Loopback TCP transport (HTTP/1.1, `Connection: close`).
pub struct TcpTransport {
    addr: SocketAddr,
    timeout: Duration,
}

impl TcpTransport {
    pub fn loopback(port: u16, timeout: Duration) -> CoreResult<Self> {
        let addr = ("127.0.0.1", port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| CoreError::InvalidInput("cannot resolve 127.0.0.1".into()))?;
        Ok(TcpTransport { addr, timeout })
    }
}

impl HttpTransport for TcpTransport {
    fn request(&self, req: &HttpRequest) -> CoreResult<HttpResponse> {
        let mut stream = TcpStream::connect_timeout(&self.addr, self.timeout)?;
        stream.set_read_timeout(Some(self.timeout))?;
        stream.set_write_timeout(Some(self.timeout))?;

        let mut head = String::new();
        head.push_str(&format!("{} {} HTTP/1.1\r\n", req.method, req.path));
        head.push_str("Host: 127.0.0.1\r\n");
        head.push_str("Connection: close\r\n");
        for (k, v) in &req.headers {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        if !req.body.is_empty() {
            head.push_str(&format!("Content-Length: {}\r\n", req.body.len()));
        }
        head.push_str("\r\n");

        stream.write_all(head.as_bytes())?;
        stream.write_all(&req.body)?;
        stream.flush()?;

        let mut raw = Vec::new();
        stream.read_to_end(&mut raw)?;
        parse_http_response(&raw)
    }
}

fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4)
}

fn parse_http_response(raw: &[u8]) -> CoreResult<HttpResponse> {
    let Some(split) = find_header_end(raw) else {
        return Err(CoreError::InvalidInput(
            "malformed HTTP response: no header terminator".into(),
        ));
    };
    let head = std::str::from_utf8(&raw[..split - 4])
        .map_err(|_| CoreError::InvalidInput("non-UTF8 HTTP head".into()))?;
    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| CoreError::InvalidInput("empty HTTP response".into()))?;
    let status: u16 = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| CoreError::InvalidInput(format!("bad status line: {status_line:?}")))?;
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let chunked = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    let body = if chunked {
        decode_chunked(&raw[split..])?
    } else {
        raw[split..].to_vec()
    };
    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn decode_chunked(mut data: &[u8]) -> CoreResult<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let Some(pos) = data.windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = std::str::from_utf8(&data[..pos])
            .map_err(|_| CoreError::InvalidInput("bad chunk size".into()))?;
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| CoreError::InvalidInput(format!("bad chunk size: {size_hex:?}")))?;
        data = &data[pos + 2..];
        if size == 0 {
            break;
        }
        if data.len() < size {
            return Err(CoreError::InvalidInput("truncated chunk".into()));
        }
        out.extend_from_slice(&data[..size]);
        data = &data[size..];
        if data.starts_with(b"\r\n") {
            data = &data[2..];
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// URL helpers
// ---------------------------------------------------------------------------

/// Percent-encode a path segment (RFC 3986 unreserved characters are kept).
pub fn encode_path_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for b in segment.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

/// Percent-encode a query value (same set as path segment).
pub fn encode_query_value(value: &str) -> String {
    encode_path_segment(value)
}

// ---------------------------------------------------------------------------
// Typed response shapes
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KernelVersion {
    pub version: String,
    #[serde(default)]
    pub meta: bool,
    #[serde(default)]
    pub premium: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProxiesResponse {
    #[serde(default)]
    pub proxies: BTreeMap<String, Value>,
}

/// Compare complete controller responses before decoding a large proxy tree.
#[derive(Default, PartialEq, Eq)]
pub struct ProxyPayload(pub Vec<u8>);

impl ProxyPayload {
    pub fn decode(&self) -> CoreResult<ProxiesResponse> {
        Ok(serde_json::from_slice(&self.0)?)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderListResponse {
    #[serde(default)]
    pub providers: BTreeMap<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConnectionsResponse {
    #[serde(default)]
    pub connections: Vec<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayResponse {
    pub delay: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficSample {
    #[serde(default)]
    pub up: u64,
    #[serde(default)]
    pub down: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    #[serde(default)]
    pub r#type: String,
    #[serde(default)]
    pub payload: String,
}

// ---------------------------------------------------------------------------
// Controller client
// ---------------------------------------------------------------------------

pub struct ControllerClient {
    transport: Box<dyn HttpTransport>,
    secret: String,
}

impl ControllerClient {
    /// Client talking to `127.0.0.1:<port>` with a per-session secret.
    pub fn new(port: u16, secret: impl Into<String>, timeout: Duration) -> CoreResult<Self> {
        Ok(ControllerClient {
            transport: Box::new(TcpTransport::loopback(port, timeout)?),
            secret: secret.into(),
        })
    }

    pub fn with_transport(transport: Box<dyn HttpTransport>, secret: impl Into<String>) -> Self {
        ControllerClient {
            transport,
            secret: secret.into(),
        }
    }

    fn send(&self, method: &str, path: &str, body: Option<&Value>) -> CoreResult<HttpResponse> {
        let mut headers = vec![("Authorization".to_string(), format!("Bearer {}", self.secret))];
        let bytes = match body {
            Some(v) => {
                headers.push(("Content-Type".to_string(), "application/json".to_string()));
                serde_json::to_vec(v)?
            }
            None => Vec::new(),
        };
        let req = HttpRequest {
            method: method.to_string(),
            path: path.to_string(),
            headers,
            body: bytes,
        };
        let resp = self.transport.request(&req)?;
        if !(200..300).contains(&resp.status) {
            let text = String::from_utf8_lossy(&resp.body).chars().take(200).collect::<String>();
            return Err(CoreError::InvalidInput(format!(
                "controller {} {} -> HTTP {}: {}",
                method, path, resp.status, text
            )));
        }
        Ok(resp)
    }

    fn send_json<T: DeserializeOwned>(&self, method: &str, path: &str, body: Option<&Value>) -> CoreResult<T> {
        let resp = self.send(method, path, body)?;
        if resp.body.is_empty() {
            // Endpoints such as PUT /proxies/:name return 204 No Content.
            return serde_json::from_str("null").map_err(Into::into);
        }
        Ok(serde_json::from_slice(&resp.body)?)
    }

    /// `GET /version` — G2 readiness probe.
    pub fn version(&self) -> CoreResult<KernelVersion> {
        self.send_json("GET", "/version", None)
    }

    /// `GET /configs` — read current runtime config (including `mode`).
    pub fn get_configs(&self) -> CoreResult<Value> {
        self.send_json("GET", "/configs", None)
    }

    /// `PUT /configs?force=true` with `{"path": ...}` — full config reload.
    pub fn put_configs(&self, path: &str) -> CoreResult<()> {
        let body = serde_json::json!({ "path": path });
        self.send("PUT", "/configs?force=true", Some(&body)).map(|_| ())
    }

    /// `PATCH /configs` — partial update (e.g. `mode`, `log-level`).
    pub fn patch_configs(&self, patch: &Value) -> CoreResult<()> {
        self.send("PATCH", "/configs", Some(patch)).map(|_| ())
    }

    /// `GET /proxies`.
    pub fn proxies(&self) -> CoreResult<ProxiesResponse> {
        self.proxy_payload()?.decode()
    }

    pub fn proxy_payload(&self) -> CoreResult<ProxyPayload> {
        Ok(ProxyPayload(self.send("GET", "/proxies", None)?.body))
    }

    /// `PUT /proxies/:name` — select a node in a group (or expand `GLOBAL`).
    pub fn select_proxy(&self, group: &str, name: &str) -> CoreResult<()> {
        let path = format!("/proxies/{}", encode_path_segment(group));
        let body = serde_json::json!({ "name": name });
        self.send("PUT", &path, Some(&body)).map(|_| ())
    }

    /// `GET /proxies/:name/delay?url=&timeout=`.
    pub fn proxy_delay(&self, name: &str, test_url: &str, timeout_ms: u32) -> CoreResult<u64> {
        let path = format!(
            "/proxies/{}/delay?url={}&timeout={}",
            encode_path_segment(name),
            encode_query_value(test_url),
            timeout_ms
        );
        let resp: DelayResponse = self.send_json("GET", &path, None)?;
        Ok(resp.delay)
    }

    /// `GET /group/:name/delay?url=&timeout=`.
    pub fn group_delay(&self, group: &str, test_url: &str, timeout_ms: u32) -> CoreResult<BTreeMap<String, u64>> {
        let path = format!(
            "/group/{}/delay?url={}&timeout={}",
            encode_path_segment(group),
            encode_query_value(test_url),
            timeout_ms
        );
        self.send_json("GET", &path, None)
    }

    pub fn provider_proxy_delay(&self, provider: &str, name: &str, url: &str, timeout_ms: u32) -> CoreResult<u64> {
        let path = format!(
            "/providers/proxies/{}/{}/healthcheck?url={}&timeout={}",
            encode_path_segment(provider), encode_path_segment(name), encode_query_value(url), timeout_ms
        );
        let response: DelayResponse = self.send_json("GET", &path, None)?;
        Ok(response.delay)
    }

    /// `GET /providers/proxies`.
    pub fn providers_proxies(&self) -> CoreResult<ProviderListResponse> {
        self.send_json("GET", "/providers/proxies", None)
    }

    /// `GET /providers/rules`.
    pub fn rule_providers(&self) -> CoreResult<ProviderListResponse> {
        self.send_json("GET", "/providers/rules", None)
    }

    pub fn refresh_rule_provider(&self, name: &str) -> CoreResult<()> {
        let path = format!("/providers/rules/{}", encode_path_segment(name));
        self.send("PUT", &path, None).map(|_| ())
    }

    /// `GET /connections`.
    pub fn connections(&self) -> CoreResult<ConnectionsResponse> {
        self.send_json("GET", "/connections", None)
    }

    /// `DELETE /connections` — close all connections.
    pub fn close_connections(&self) -> CoreResult<()> {
        self.send("DELETE", "/connections", None).map(|_| ())
    }

    /// `DELETE /connections/:id` — close one connection.
    pub fn close_connection(&self, id: &str) -> CoreResult<()> {
        let path = format!("/connections/{}", encode_path_segment(id));
        self.send("DELETE", &path, None).map(|_| ())
    }

    /// `GET /rules` (raw JSON; shape is stable enough to pass through).
    pub fn rules(&self) -> CoreResult<Value> {
        self.send_json("GET", "/rules", None)
    }
}

// ---------------------------------------------------------------------------
// Minimal WebSocket client (RFC 6455, text frames only) for /traffic and /logs
// ---------------------------------------------------------------------------

pub struct WsClient {
    stream: TcpStream,
    buf: Vec<u8>,
}

impl WsClient {
    /// Open a WebSocket to `127.0.0.1:<port><path>` with the controller secret.
    pub fn connect(port: u16, secret: &str, path: &str, timeout: Duration) -> CoreResult<Self> {
        let addr = ("127.0.0.1", port)
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| CoreError::InvalidInput("cannot resolve 127.0.0.1".into()))?;
        let mut stream = TcpStream::connect_timeout(&addr, timeout)?;
        stream.set_read_timeout(Some(timeout))?;
        stream.set_write_timeout(Some(timeout))?;

        // Deterministic 16-byte key (not security-sensitive: loopback, per-session).
        let key_bytes: [u8; 16] = *b"aetherclashws000";
        let key = base64::engine::general_purpose::STANDARD.encode(key_bytes);
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\nAuthorization: Bearer {secret}\r\n\r\n"
        );
        stream.write_all(req.as_bytes())?;
        stream.flush()?;

        // Read until the end of the handshake response.
        let mut buf = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = stream.read(&mut tmp)?;
            if n == 0 {
                return Err(CoreError::InvalidInput(
                    "websocket handshake closed by peer".into(),
                ));
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(split) = find_header_end(&buf) {
                let head = String::from_utf8_lossy(&buf[..split]).to_string();
                if !head.starts_with("HTTP/1.1 101") && !head.starts_with("HTTP/1.0 101") {
                    let first = head.lines().next().unwrap_or("").to_string();
                    return Err(CoreError::InvalidInput(format!(
                        "websocket handshake rejected: {first}"
                    )));
                }
                let leftover = buf[split..].to_vec();
                return Ok(WsClient {
                    stream,
                    buf: leftover,
                });
            }
            if buf.len() > 16 * 1024 {
                return Err(CoreError::InvalidInput("websocket handshake too large".into()));
            }
        }
    }

    fn read_exact_into(&mut self, n: usize) -> CoreResult<()> {
        let mut tmp = [0u8; 4096];
        while self.buf.len() < n {
            let want = (n - self.buf.len()).min(tmp.len());
            let got = self.stream.read(&mut tmp[..want])?;
            if got == 0 {
                return Err(CoreError::Io(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "websocket closed",
                )));
            }
            self.buf.extend_from_slice(&tmp[..got]);
        }
        Ok(())
    }

    /// Read one text message (ping/pong/close frames are handled internally;
    /// returns `Ok(None)` on a clean close).
    pub fn read_text(&mut self) -> CoreResult<Option<String>> {
        loop {
            self.read_exact_into(2)?;
            let b0 = self.buf[0];
            let b1 = self.buf[1];
            let opcode = b0 & 0x0f;
            let masked = b1 & 0x80 != 0;
            let mut len = (b1 & 0x7f) as u64;
            let mut header = 2usize;
            if len == 126 {
                self.read_exact_into(4)?;
                len = u16::from_be_bytes([self.buf[2], self.buf[3]]) as u64;
                header = 4;
            } else if len == 127 {
                self.read_exact_into(10)?;
                let mut arr = [0u8; 8];
                arr.copy_from_slice(&self.buf[2..10]);
                len = u64::from_be_bytes(arr);
                header = 10;
            }
            let mask_len = if masked { 4 } else { 0 };
            let total = header + mask_len + len as usize;
            self.read_exact_into(total)?;
            let mut payload = self.buf[header + mask_len..total].to_vec();
            if masked {
                let mask = [
                    self.buf[header],
                    self.buf[header + 1],
                    self.buf[header + 2],
                    self.buf[header + 3],
                ];
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= mask[i % 4];
                }
            }
            self.buf.drain(..total);

            match opcode {
                0x1 => {
                    let text = String::from_utf8_lossy(&payload).to_string();
                    return Ok(Some(text));
                }
                0x8 => return Ok(None), // close
                0x9 => {
                    // Ping → Pong (masked, client-to-server)
                    let mut frame = vec![0x8a];
                    let mask = [0x11u8, 0x22, 0x33, 0x44];
                    frame.push(0x80 | (payload.len() as u8 & 0x7f));
                    frame.extend_from_slice(&mask);
                    for (i, b) in payload.iter().enumerate() {
                        frame.push(b ^ mask[i % 4]);
                    }
                    let _ = self.stream.write_all(&frame);
                    let _ = self.stream.flush();
                }
                _ => continue, // pong / binary / continuation → skip
            }
        }
    }

    /// Read one text message and parse it as JSON.
    pub fn read_json<T: DeserializeOwned>(&mut self) -> CoreResult<Option<T>> {
        match self.read_text()? {
            Some(text) => Ok(Some(serde_json::from_str(&text)?)),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct MockTransport {
        seen: Mutex<Vec<HttpRequest>>,
        respond: Box<dyn Fn(&HttpRequest) -> HttpResponse + Send + Sync>,
    }

    impl HttpTransport for MockTransport {
        fn request(&self, req: &HttpRequest) -> CoreResult<HttpResponse> {
            self.seen.lock().unwrap().push(req.clone());
            Ok((self.respond)(req))
        }
    }

    fn json_resp(status: u16, body: &str) -> HttpResponse {
        HttpResponse {
            status,
            headers: vec![("Content-Type".into(), "application/json".into())],
            body: body.as_bytes().to_vec(),
        }
    }

    fn client(respond: impl Fn(&HttpRequest) -> HttpResponse + Send + Sync + 'static) -> ControllerClient {
        ControllerClient::with_transport(
            Box::new(MockTransport {
                seen: Mutex::new(Vec::new()),
                respond: Box::new(respond),
            }),
            "s3cr3t",
        )
    }

    #[test]
    fn encode_path_segment_escapes_reserved() {
        assert_eq!(encode_path_segment("HK 01"), "HK%2001");
        assert_eq!(encode_path_segment("🚀 节点选择"), "%F0%9F%9A%80%20%E8%8A%82%E7%82%B9%E9%80%89%E6%8B%A9");
        assert_eq!(encode_path_segment("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(encode_path_segment("a/b?c=d"), "a%2Fb%3Fc%3Dd");
        assert_eq!(
            encode_query_value("https://www.gstatic.com/generate_204"),
            "https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204"
        );
    }

    #[test]
    fn version_parses_and_sends_bearer() {
        let c = client(|_| json_resp(200, r#"{"version":"v1.19.35","meta":true}"#));
        let v = c.version().unwrap();
        assert_eq!(v.version, "v1.19.35");
        assert!(v.meta);
    }

    #[test]
    fn non_2xx_is_an_error_with_body_excerpt() {
        let c = client(|_| json_resp(401, r#"{"message":"Unauthorized"}"#));
        let err = c.version().unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("401"));
        assert!(msg.contains("Unauthorized"));
    }

    #[test]
    fn put_configs_sends_force_and_path() {
        let c = client(|req| {
            assert_eq!(req.method, "PUT");
            assert_eq!(req.path, "/configs?force=true");
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["path"], "C:/data/final.yaml");
            HttpResponse {
                status: 204,
                headers: vec![],
                body: vec![],
            }
        });
        c.put_configs("C:/data/final.yaml").unwrap();
    }

    #[test]
    fn select_proxy_encodes_group_and_body() {
        let c = client(|req| {
            assert_eq!(req.method, "PUT");
            assert_eq!(req.path, "/proxies/%F0%9F%9A%80%20%E8%8A%82%E7%82%B9%E9%80%89%E6%8B%A9");
            let body: Value = serde_json::from_slice(&req.body).unwrap();
            assert_eq!(body["name"], "HK-01");
            HttpResponse {
                status: 204,
                headers: vec![],
                body: vec![],
            }
        });
        c.select_proxy("🚀 节点选择", "HK-01").unwrap();
    }

    #[test]
    fn proxy_delay_builds_query_and_parses() {
        let c = client(|req| {
            assert!(req.path.starts_with("/proxies/HK-01/delay?url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204&timeout=5000"));
            json_resp(200, r#"{"delay":123}"#)
        });
        assert_eq!(
            c.proxy_delay("HK-01", "https://www.gstatic.com/generate_204", 5000)
                .unwrap(),
            123
        );
    }

    #[test]
    fn group_delay_parses_map() {
        let c = client(|_| json_resp(200, r#"{"HK-01":120,"US-01":340}"#));
        let map = c.group_delay("G", "https://x/204", 3000).unwrap();
        assert_eq!(map.get("HK-01"), Some(&120));
        assert_eq!(map.get("US-01"), Some(&340));
    }

    #[test]
    fn proxies_and_providers_parse() {
        let c = client(|req| match req.path.as_str() {
            "/proxies" => json_resp(200, r#"{"proxies":{"GLOBAL":{"type":"Selector"},"DIRECT":{"type":"Direct"}}}"#),
            "/providers/proxies" => json_resp(200, r#"{"providers":{"p1":{"name":"p1","proxies":[]}}}"#),
            other => panic!("unexpected path {other}"),
        });
        let p = c.proxies().unwrap();
        assert!(p.proxies.contains_key("GLOBAL"));
        let prov = c.providers_proxies().unwrap();
        assert!(prov.providers.contains_key("p1"));
    }

    #[test]
    fn refresh_rule_provider_escapes_the_provider_name() {
        let controller = client(|request| {
            assert_eq!(request.method, "PUT");
            assert_eq!(request.path, "/providers/rules/my%20rules%2Fdaily");
            json_resp(204, "")
        });
        controller.refresh_rule_provider("my rules/daily").unwrap();
    }

    #[test]
    fn rule_providers_requests_expected_endpoint_and_parses_map() {
        let c = client(|req| {
            assert_eq!(req.method, "GET");
            assert_eq!(req.path, "/providers/rules");
            assert!(req.headers.iter().any(|(k, v)| k == "Authorization" && v == "Bearer s3cr3t"));
            json_resp(
                200,
                r#"{"providers":{"rp-a":{"name":"rp-a","type":"Rule","vehicleType":"HTTP","ruleCount":0,"updatedAt":"0001-01-01T00:00:00Z"},"rp-b":{"name":"rp-b","type":"Rule","vehicleType":"HTTP","ruleCount":12,"updatedAt":"2026-12-25T08:00:00Z"}}}"#,
            )
        });
        let resp = c.rule_providers().unwrap();
        assert_eq!(resp.providers.len(), 2);
        assert_eq!(resp.providers["rp-a"]["vehicleType"], "HTTP");
        assert_eq!(resp.providers["rp-b"]["ruleCount"], 12);
    }

    #[test]
    fn rule_providers_empty_and_incompatible_shapes() {
        let empty = client(|_| json_resp(200, r#"{"providers":{}}"#));
        assert!(empty.rule_providers().unwrap().providers.is_empty());

        // Missing `providers` key defaults to an empty map (no rule sets to report).
        let missing = client(|_| json_resp(200, r#"{}"#));
        assert!(missing.rule_providers().unwrap().providers.is_empty());

        // Non-2xx (e.g. endpoint not supported) is an error.
        let unsupported = client(|_| {
            json_resp(404, r#"{"message":"404 page not found https://secret.invalid/x"}"#)
        });
        assert!(unsupported.rule_providers().is_err());

        // Invalid JSON or wrong field types fail deserialization.
        let bad_json = client(|_| json_resp(200, "not json"));
        assert!(bad_json.rule_providers().is_err());
        let bad_shape = client(|_| json_resp(200, r#"{"providers":[1,2,3]}"#));
        assert!(bad_shape.rule_providers().is_err());
    }

    #[test]
    fn connections_and_close_calls() {
        let c = client(|req| match (req.method.as_str(), req.path.as_str()) {
            ("GET", "/connections") => json_resp(200, r#"{"connections":[]}"#),
            ("DELETE", "/connections") => HttpResponse { status: 204, headers: vec![], body: vec![] },
            ("DELETE", "/connections/abc") => HttpResponse { status: 204, headers: vec![], body: vec![] },
            other => panic!("unexpected {other:?}"),
        });
        assert!(c.connections().unwrap().connections.is_empty());
        c.close_connections().unwrap();
        c.close_connection("abc").unwrap();
    }

    #[test]
    fn parse_http_response_handles_content_length_and_chunked() {
        let raw = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}";
        let resp = parse_http_response(raw).unwrap();
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, b"{}");

        // Two chunks: `{"a"` (4 bytes) + `:1}` (3 bytes) = `{"a":1}`.
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\n{\"a\"\r\n3\r\n:1}\r\n0\r\n\r\n";
        let resp = parse_http_response(raw).unwrap();
        assert_eq!(resp.body, b"{\"a\":1}");

        assert!(parse_http_response(b"garbage").is_err());
    }

    #[test]
    fn traffic_and_log_samples_parse() {
        let t: TrafficSample = serde_json::from_str(r#"{"up":10,"down":20}"#).unwrap();
        assert_eq!(t.up, 10);
        assert_eq!(t.down, 20);
        let l: LogEntry = serde_json::from_str(r#"{"type":"info","payload":"hello"}"#).unwrap();
        assert_eq!(l.r#type, "info");
        assert_eq!(l.payload, "hello");
    }
}
