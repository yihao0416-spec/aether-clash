//! Lightweight observability: bounded ring buffers for traffic samples and
//! kernel log lines, fed by the controller's WebSocket endpoints
//! (`/traffic`, `/logs?level=`).
//!
//! One **session** = one pair of collector threads per running kernel. The
//! session is owned by a [`CollectorHandle`] stored in `AppState`:
//!
//! * [`attach`] is idempotent per `(port, secret)`: calling it again for the same
//!   kernel does nothing; calling it for a new kernel stops the previous session
//!   first (its threads exit on their own when the socket closes and the
//!   `stop` flag is set).
//! * [`stop`] terminates the current session (called when the kernel stops).
//! * **Stale session isolation**: every session owns a unique per-session identity
//!   token. A collector thread that was blocked inside `read_json` when its
//!   session was stopped or replaced may still return a frame afterwards — it
//!   checks the token **under the ring lock** before touching the ring, the
//!   lifetime traffic statistics, or the UI event hook, so late frames from an
//!   old kernel can never land in the new session's rings.
//! * Log lines are **redacted before entering the ring buffer** (`redact_log_line`).
//! * A socket that closes or errors reconnects with backoff until `stop`.
//!   `/logs` read-idle timeouts are normal during quiet periods and keep the
//!   current WebSocket open (`WsClient` preserves any partial frame bytes).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use aether_core::controller::{LogEntry, TrafficSample, WsClient};
use aether_core::redact;
use serde::Serialize;

pub const RING_CAP: usize = 200;

#[derive(Debug, Clone, Serialize)]
pub struct TrafficPoint {
    pub up: u64,
    pub down: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct LogLine {
    pub level: String,
    pub payload: String,
}

#[derive(Default)]
pub struct Rings {
    pub traffic: VecDeque<TrafficPoint>,
    pub logs: VecDeque<LogLine>,
    /// Optional statistics sink: every traffic sample is also folded into the
    /// long-lived counters shown on the 流量统计 page.
    pub stats: Option<Arc<crate::traffic_stats::TrafficStats>>,
    /// Identity of the collector session currently allowed to write into
    /// these rings (`None` when no session is active).
    active_token: Option<Arc<SessionToken>>,
}

/// Per-session identity + cancellation flag, shared by both collector threads
/// of one session and referenced by `Rings::active_token`.
pub(crate) struct SessionToken {
    cancelled: AtomicBool,
}

impl SessionToken {
    fn new() -> Arc<Self> {
        Arc::new(SessionToken {
            cancelled: AtomicBool::new(false),
        })
    }

    pub(crate) fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

impl Rings {
    pub fn push_traffic(&mut self, p: TrafficPoint) {
        // Fold into the statistics BEFORE moving `p` into the ring: the sample
        // is a plain value type and the ring takes ownership of it.
        if let Some(stats) = &self.stats {
            stats.add_sample(p.up, p.down);
        }
        if self.traffic.len() >= RING_CAP {
            self.traffic.pop_front();
        }
        self.traffic.push_back(p);
    }

    pub fn push_log(&mut self, l: LogLine) {
        if self.logs.len() >= RING_CAP {
            self.logs.pop_front();
        }
        self.logs.push_back(l);
    }

    pub fn clear(&mut self) {
        self.traffic.clear();
        self.logs.clear();
    }

    /// Push a traffic sample **only** if `token` still belongs to the active
    /// session and has not been cancelled. Returns `true` iff the sample was
    /// accepted (caller may then fire UI hooks).
    ///
    /// Must be called with `self` locked via `SharedRings` — the check and the
    /// write happen atomically under one lock acquisition, so `stop()` /
    /// `attach()` cannot interleave between the check and the push.
    pub(crate) fn push_traffic_for(&mut self, token: &Arc<SessionToken>, p: TrafficPoint) -> bool {
        if token.is_cancelled()
            || !self
                .active_token
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, token))
        {
            return false;
        }
        self.push_traffic(p);
        true
    }

    /// Same session guard as [`Self::push_traffic_for`] for log lines.
    pub(crate) fn push_log_for(&mut self, token: &Arc<SessionToken>, l: LogLine) -> bool {
        if token.is_cancelled()
            || !self
                .active_token
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, token))
        {
            return false;
        }
        self.push_log(l);
        true
    }

    /// Deactivate `token` if it is still the active session.
    fn deactivate_token(&mut self, token: &Arc<SessionToken>) {
        if self
            .active_token
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, token))
        {
            self.active_token = None;
        }
    }
}

pub type SharedRings = Arc<Mutex<Rings>>;
type TrafficHook = Arc<dyn Fn(&TrafficPoint) + Send + Sync>;

/// Active collector session (at most one per app).
#[derive(Default)]
pub struct CollectorHandle {
    inner: Mutex<Option<Session>>,
    traffic_hook: Mutex<Option<TrafficHook>>,
}

struct Session {
    port: u16,
    secret: String,
    stop: Arc<AtomicBool>,
    token: Arc<SessionToken>,
    rings: Weak<Mutex<Rings>>,
}

impl Session {
    fn cancel(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.token.cancel();
        if let Some(rings) = self.rings.upgrade() {
            rings
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .deactivate_token(&self.token);
        }
    }
}

impl CollectorHandle {
    pub fn new() -> Self {
        CollectorHandle::default()
    }

    /// Register a callback invoked after every incoming `/traffic` sample is
    /// written into the ring buffer (called with the ring lock released).
    pub fn set_traffic_hook<F>(&self, hook: F)
    where
        F: Fn(&TrafficPoint) + Send + Sync + 'static,
    {
        *self.traffic_hook.lock().unwrap_or_else(|p| p.into_inner()) = Some(Arc::new(hook));
    }

    /// Start (or keep) the collector session for the kernel on `port`.
    /// Returns `true` when a new session was started.
    pub fn attach(&self, port: u16, secret: String, rings: SharedRings) -> bool {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.as_ref() {
            if s.port == port && s.secret == secret && !s.token.is_cancelled() {
                return false; // same kernel session — keep the existing threads
            }
            // Different kernel: stop the previous session first (deactivates
            // its token under the ring lock before we install the new one).
            s.cancel();
        }
        let stop = Arc::new(AtomicBool::new(false));
        let token = SessionToken::new();
        let hook = self
            .traffic_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        // A new kernel session starts with fresh rings, and its token becomes
        // the sole writer of these rings — all atomically under one lock.
        {
            let mut r = rings.lock().unwrap_or_else(|p| p.into_inner());
            r.clear();
            r.active_token = Some(Arc::clone(&token));
        }
        let session = Session {
            port,
            secret: secret.clone(),
            stop: Arc::clone(&stop),
            token: Arc::clone(&token),
            rings: Arc::downgrade(&rings),
        };
        *guard = Some(session);
        drop(guard);

        spawn_traffic(
            port,
            secret.clone(),
            Arc::clone(&rings),
            Arc::clone(&stop),
            Arc::clone(&token),
            hook,
        );
        spawn_logs(port, secret, Arc::clone(&rings), stop, token);
        true
    }

    /// Stop the current session (if any).
    pub fn stop(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.take() {
            s.cancel();
        }
    }

    /// `true` when a session is registered.
    pub fn is_active(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }
}

fn spawn_traffic(
    port: u16,
    secret: String,
    rings: SharedRings,
    stop: Arc<AtomicBool>,
    token: Arc<SessionToken>,
    hook: Option<TrafficHook>,
) {
    std::thread::spawn(move || {
        let should_stop = || stop.load(Ordering::SeqCst) || token.is_cancelled();
        while !should_stop() {
            match WsClient::connect(port, &secret, "/traffic", Duration::from_secs(5)) {
                Ok(mut ws) => loop {
                    if should_stop() {
                        return;
                    }
                    match ws.read_json::<TrafficSample>() {
                        Ok(Some(sample)) => {
                            // The session may have been stopped or replaced
                            // while `read_json` was blocked — `push_traffic_for`
                            // re-checks under the ring lock and drops it then.
                            if should_stop() {
                                return;
                            }
                            let pt = TrafficPoint {
                                up: sample.up,
                                down: sample.down,
                            };
                            let accepted = {
                                let mut guard = rings.lock().unwrap_or_else(|p| p.into_inner());
                                guard.push_traffic_for(&token, pt.clone())
                            };
                            if accepted {
                                // Re-check before emitting so a stop that raced
                                // between ring push and hook doesn't emit stale UI events.
                                if !should_stop() {
                                    if let Some(ref hook) = hook {
                                        hook(&pt);
                                    }
                                }
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                },
                Err(_) => {}
            }
            if should_stop() {
                return;
            }
            // Reconnect with a short backoff unless stopped.
            for _ in 0..10 {
                if should_stop() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

fn spawn_logs(
    port: u16,
    secret: String,
    rings: SharedRings,
    stop: Arc<AtomicBool>,
    token: Arc<SessionToken>,
) {
    std::thread::spawn(move || {
        let should_stop = || stop.load(Ordering::SeqCst) || token.is_cancelled();
        while !should_stop() {
            match WsClient::connect(port, &secret, "/logs?level=warning", Duration::from_secs(5)) {
                Ok(mut ws) => loop {
                    if should_stop() {
                        return;
                    }
                    match ws.read_json::<LogEntry>() {
                        Ok(Some(entry)) => {
                            if should_stop() {
                                return;
                            }
                            // Redact BEFORE entering the ring buffer: the buffer
                            // is what the UI and the diagnostic export read from.
                            let mut stats = redact::RedactStats::default();
                            let payload = redact::redact_log_line(&entry.payload, &mut stats);
                            let mut guard = rings.lock().unwrap_or_else(|p| p.into_inner());
                            guard.push_log_for(
                                &token,
                                LogLine {
                                    level: entry.r#type,
                                    payload,
                                },
                            );
                        }
                        Ok(None) => break,
                        // Quiet periods produce NO logs: a 5 s read timeout is
                        // expected, not a disconnect. Keep the same WebSocket
                        // (partial frame bytes stay buffered in `WsClient`) and
                        // re-check `should_stop()` at the top of this loop.
                        Err(aether_core::CoreError::Io(ref e))
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                            ) =>
                        {
                            continue;
                        }
                        Err(_) => break,
                    }
                },
                Err(_) => {}
            }
            if should_stop() {
                return;
            }
            for _ in 0..10 {
                if should_stop() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

/// Snapshot the last `limit` traffic points.
pub fn traffic_snapshot(rings: &SharedRings, limit: usize) -> Vec<TrafficPoint> {
    let guard = rings.lock().unwrap_or_else(|p| p.into_inner());
    let len = guard.traffic.len();
    guard
        .traffic
        .iter()
        .skip(len.saturating_sub(limit))
        .cloned()
        .collect()
}

/// Snapshot the last `limit` log lines.
pub fn logs_snapshot(rings: &SharedRings, limit: usize) -> Vec<LogLine> {
    let guard = rings.lock().unwrap_or_else(|p| p.into_inner());
    let len = guard.logs.len();
    guard
        .logs
        .iter()
        .skip(len.saturating_sub(limit))
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_is_bounded() {
        let mut rings = Rings::default();
        for i in 0..(RING_CAP + 25) {
            rings.push_traffic(TrafficPoint {
                up: i as u64,
                down: i as u64,
            });
            rings.push_log(LogLine {
                level: "warning".into(),
                payload: format!("line {i}"),
            });
        }
        assert_eq!(rings.traffic.len(), RING_CAP);
        assert_eq!(rings.logs.len(), RING_CAP);
        assert_eq!(rings.traffic.front().unwrap().up, 25);
        assert_eq!(rings.logs.front().unwrap().payload, "line 25");
        assert_eq!(rings.traffic.back().unwrap().up, (RING_CAP + 24) as u64);
    }

    #[test]
    fn snapshots_return_tail() {
        let shared: SharedRings = Arc::new(Mutex::new(Rings::default()));
        {
            let mut guard = shared.lock().unwrap();
            for i in 0..10u64 {
                guard.push_traffic(TrafficPoint { up: i, down: i });
                guard.push_log(LogLine {
                    level: "info".into(),
                    payload: format!("l{i}"),
                });
            }
        }
        let t = traffic_snapshot(&shared, 3);
        assert_eq!(t.len(), 3);
        assert_eq!(t[0].up, 7);
        assert_eq!(t[2].up, 9);

        let l = logs_snapshot(&shared, 2);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].payload, "l8");
        assert_eq!(l[1].payload, "l9");
        assert_eq!(traffic_snapshot(&shared, 100).len(), 10);
    }

    #[test]
    fn log_payload_is_redacted_before_buffering() {
        // Mirrors the transformation applied in `spawn_logs`.
        let mut stats = redact::RedactStats::default();
        let out = redact::redact_log_line("password=hunter2 uuid=abc-123", &mut stats);
        assert!(!out.contains("hunter2"));
        assert!(!out.contains("abc-123"));
        assert!(out.contains("password=\"<redacted len=7>\""));

        // An unparseable line becomes the terminal whole-line placeholder.
        let mut stats2 = redact::RedactStats::default();
        let out2 = redact::redact_log_line("something odd password=x", &mut stats2);
        assert!(redact::is_log_line_placeholder(&out2));
        // Already-sanitised input is unchanged (idempotent).
        let mut stats3 = redact::RedactStats::default();
        assert_eq!(redact::redact_log_line(&out2, &mut stats3), out2);
    }

    #[test]
    fn handle_is_idempotent_and_stops() {
        let handle = CollectorHandle::new();
        let rings: SharedRings = Arc::new(Mutex::new(Rings::default()));
        assert!(!handle.is_active());
        // Attach to a port that is not listening: threads retry in the background
        // but the session is registered and a second attach for the same kernel
        // is a no-op (no new threads spawned).
        assert!(handle.attach(1, "s".into(), Arc::clone(&rings)));
        assert!(handle.is_active());
        assert!(!handle.attach(1, "s".into(), Arc::clone(&rings)));
        // A different kernel replaces the session.
        assert!(handle.attach(2, "s2".into(), Arc::clone(&rings)));
        handle.stop();
        assert!(!handle.is_active());
        // Stopping again is harmless.
        handle.stop();
    }

    #[test]
    fn late_frames_from_stopped_session_are_dropped_after_new_attach() {
        let handle = CollectorHandle::new();
        let rings: SharedRings = Arc::new(Mutex::new(Rings::default()));
        // Port 1 is not listening: threads simply retry in the background.
        assert!(handle.attach(1, "s1".into(), Arc::clone(&rings)));
        let old_token = {
            let g = rings.lock().unwrap();
            g.active_token.clone().expect("active token after attach")
        };
        {
            let mut g = rings.lock().unwrap();
            assert!(g.push_traffic_for(&old_token, TrafficPoint { up: 1, down: 2 }));
            assert!(g.push_log_for(
                &old_token,
                LogLine {
                    level: "info".into(),
                    payload: "old".into()
                }
            ));
        }

        // Replace with a NEW kernel session: old session's token is cancelled
        // and cleared from `active_token`.
        assert!(handle.attach(2, "s2".into(), Arc::clone(&rings)));
        assert!(old_token.is_cancelled());
        {
            let mut g = rings.lock().unwrap();
            assert!(
                g.traffic.is_empty() && g.logs.is_empty(),
                "new session starts with fresh rings"
            );
            // Simulate an old thread that was blocked in read_json and finally
            // returns a frame AFTER the new session started.
            assert!(!g.push_traffic_for(&old_token, TrafficPoint { up: 999, down: 999 }));
            assert!(!g.push_log_for(
                &old_token,
                LogLine {
                    level: "warning".into(),
                    payload: "stale".into()
                }
            ));
            assert!(
                g.traffic.is_empty(),
                "late traffic from old session must not enter ring"
            );
            assert!(
                g.logs.is_empty(),
                "late log from old session must not enter ring"
            );
        }

        // `stop()` must also cancel the current session's token so a blocked
        // read returning after stop cannot push into rings.
        let current_token = {
            let g = rings.lock().unwrap();
            g.active_token.clone().unwrap()
        };
        handle.stop();
        assert!(current_token.is_cancelled());
        {
            let mut g = rings.lock().unwrap();
            assert!(!g.push_traffic_for(&current_token, TrafficPoint { up: 5, down: 6 }));
            assert!(g.traffic.is_empty());
        }
        // Idempotent re-attach for the same port after stop starts a fresh session.
        assert!(handle.attach(2, "s2".into(), Arc::clone(&rings)));
        handle.stop();
    }

    #[test]
    fn stale_stats_samples_are_not_folded_into_long_lived_totals() {
        let dir =
            std::env::temp_dir().join(format!("aether-obs-stats-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stats = Arc::new(crate::traffic_stats::TrafficStats::open(&dir));
        let mut r = Rings::default();
        r.stats = Some(Arc::clone(&stats));

        let old = SessionToken::new();
        r.active_token = Some(Arc::clone(&old));
        assert!(r.push_traffic_for(&old, TrafficPoint { up: 10, down: 20 }));

        let new = SessionToken::new();
        old.cancel();
        r.clear();
        r.active_token = Some(Arc::clone(&new));
        assert!(!r.push_traffic_for(
            &old,
            TrafficPoint {
                up: 1000,
                down: 1000
            }
        ));
        assert_eq!(
            stats.view().total.up,
            10,
            "stale old-session sample must not reach lifetime stats"
        );
        assert_eq!(stats.view().total.down, 20);

        assert!(r.push_traffic_for(&new, TrafficPoint { up: 3, down: 4 }));
        assert_eq!(stats.view().total.up, 13);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn write_ws_text(stream: &mut std::net::TcpStream, json: &str) {
        use std::io::Write;
        let bytes = json.as_bytes();
        assert!(bytes.len() < 126, "test frames are short");
        let header = [0x81u8, bytes.len() as u8];
        stream.write_all(&header).unwrap();
        stream.write_all(bytes).unwrap();
        stream.flush().unwrap();
    }

    /// End-to-end regression for the exact race in `obs.rs`: a thread blocked
    /// inside `ws.read_json()` when `stop()` / re-`attach()` happens wakes up
    /// afterwards with a late frame. That frame must not reach the ring, the
    /// lifetime traffic statistics, or the UI traffic hook.
    #[test]
    fn frame_arriving_while_read_json_is_blocked_is_dropped_after_stop_and_reattach() {
        use std::io::{Read, Write};
        use std::sync::atomic::AtomicUsize;

        // Old kernel's fake controller: handshakes /traffic and /logs, signals
        // once both threads are blocked in read_json, then holds the sockets.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let old_busy = Arc::new(AtomicUsize::new(0));
        let old_busy_server = Arc::clone(&old_busy);
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let old_server = std::thread::spawn(move || {
            let mut sockets = Vec::new();
            let mut is_traffic = Vec::new();
            while sockets.len() < 2 {
                let (mut s, _) = listener.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                s.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut req = Vec::new();
                let mut tmp = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut tmp).unwrap();
                    if n == 0 {
                        break;
                    }
                    req.extend_from_slice(&tmp[..n]);
                }
                s.write_all(
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
                )
                .unwrap();
                s.flush().unwrap();
                let head = String::from_utf8_lossy(&req);
                is_traffic.push(head.starts_with("GET /traffic "));
                sockets.push(s);
            }
            old_busy_server.store(2, Ordering::SeqCst);
            // Keep both sockets open and silent until told to send late frames.
            let _ = release_rx.recv_timeout(Duration::from_secs(10));
            for (s, traffic) in sockets.iter_mut().zip(is_traffic) {
                if traffic {
                    write_ws_text(s, r#"{"up":777,"down":888}"#);
                } else {
                    write_ws_text(s, r#"{"type":"warning","payload":"late old kernel log"}"#);
                }
            }
            // Keep sockets open a bit so threads read the frames before EOF.
            std::thread::sleep(Duration::from_millis(200));
        });

        let hook_hits = Arc::new(AtomicUsize::new(0));
        let hook_hits_cb = Arc::clone(&hook_hits);
        let handle = CollectorHandle::new();
        handle.set_traffic_hook(move |_| {
            hook_hits_cb.fetch_add(1, Ordering::SeqCst);
        });

        let dir = std::env::temp_dir().join(format!("aether-obs-race-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let stats = Arc::new(crate::traffic_stats::TrafficStats::open(&dir));
        let rings: SharedRings = Arc::new(Mutex::new(Rings::default()));
        rings.lock().unwrap().stats = Some(Arc::clone(&stats));

        assert!(handle.attach(port, "old-secret".into(), Arc::clone(&rings)));
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while old_busy.load(Ordering::SeqCst) < 2 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(
            old_busy.load(Ordering::SeqCst),
            2,
            "both old collectors connected"
        );

        // Give the threads a moment to enter the blocking `read_json`.
        std::thread::sleep(Duration::from_millis(100));

        // Stop the old session and immediately re-attach to a NEW kernel.
        handle.stop();
        // Fresh fake server for the new session (accepts handshakes and stays
        // silent for a moment so leaked old-session frames would stand out).
        let new_listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let new_port = new_listener.local_addr().unwrap().port();
        let new_server = std::thread::spawn(move || {
            let (tx, rx) = std::sync::mpsc::channel();
            let listener = std::sync::Arc::new(new_listener);
            let listener2 = std::sync::Arc::clone(&listener);
            std::thread::spawn(move || {
                while let Ok((s, _)) = listener2.accept() {
                    if tx.send(s).is_err() {
                        break;
                    }
                }
            });
            let mut held = Vec::new();
            let deadline = std::time::Instant::now() + Duration::from_millis(600);
            while std::time::Instant::now() < deadline {
                while let Ok(mut s) = rx.try_recv() {
                    let mut buf = [0u8; 1024];
                    let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
                    let _ = s.read(&mut buf);
                    let _ = s.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = s.write_all(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n");
                    held.push(s);
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(held);
        });
        assert!(handle.attach(new_port, "new-secret".into(), Arc::clone(&rings)));

        // Tell the OLD server to write late frames on BOTH of its still-open
        // sockets *before* closing them. The old collector threads wake up from
        // `read_json` with valid data AFTER stop + re-attach.
        release_tx.send(()).unwrap();
        old_server.join().unwrap();

        std::thread::sleep(Duration::from_millis(400));

        assert_eq!(
            hook_hits.load(Ordering::SeqCst),
            0,
            "stale traffic hook must not fire after stop/reattach"
        );
        {
            let g = rings.lock().unwrap();
            assert!(g.traffic.is_empty(), "late old traffic must not enter ring");
            assert!(g.logs.is_empty(), "late old logs must not enter ring");
        }
        assert_eq!(stats.view().total, crate::traffic_stats::Totals::default());

        handle.stop();
        new_server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression: a quiet `/logs?level=warning` stream (5 s read idle timeout)
    /// must stay on the SAME WebSocket instead of disconnecting + backing off,
    /// so a warning arriving after >5 s of silence is received without a new
    /// connection.
    #[test]
    fn quiet_logs_timeout_keeps_same_websocket_for_later_warning() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<()>();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut req = Vec::new();
            let mut tmp = [0u8; 512];
            while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                let n = s.read(&mut tmp).unwrap();
                assert!(n > 0, "client closed before log handshake completed");
                req.extend_from_slice(&tmp[..n]);
            }
            assert!(req.starts_with(b"GET /logs?level=warning "));
            s.write_all(
                b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\r\n",
            )
            .unwrap();
            s.flush().unwrap();

            // Real 5 s client read timeout expires while the log stream is quiet.
            std::thread::sleep(Duration::from_millis(5500));
            write_ws_text(&mut s, r#"{"type":"warning","payload":"msg=quiet-after-timeout"}"#);
            let _ = sent_tx.send(());

            // Keep the original socket open long enough to catch a client-side
            // disconnect/reconnect, then hold for client `stop()` cleanup.
            std::thread::sleep(Duration::from_millis(700));
            // A second TCP connection on the same listener means the old code
            // closed this socket on idle timeout and reconnected.
            listener.set_nonblocking(true).unwrap();
            let extra_conn = listener.accept().is_ok();
            (extra_conn, s)
        });

        let token = SessionToken::new();
        let mut r = Rings::default();
        r.active_token = Some(Arc::clone(&token));
        let rings: SharedRings = Arc::new(Mutex::new(r));
        let stop = Arc::new(AtomicBool::new(false));
        spawn_logs(
            port,
            "quiet-secret".into(),
            Arc::clone(&rings),
            Arc::clone(&stop),
            token,
        );

        sent_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("server should have sent warning after 5.5 s silence");
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            let found = logs_snapshot(&rings, 10)
                .iter()
                .any(|l| l.payload.contains("quiet-after-timeout"));
            if found {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "warning sent after 5.5 s silence was not collected: {:?}",
                logs_snapshot(&rings, 10)
            );
            std::thread::sleep(Duration::from_millis(30));
        }

        let (extra_conn, _socket) = server.join().unwrap();
        assert!(
            !extra_conn,
            "logs collector must not disconnect/reconnect on a 5 s quiet timeout"
        );
        stop.store(true, Ordering::SeqCst);
    }
}
