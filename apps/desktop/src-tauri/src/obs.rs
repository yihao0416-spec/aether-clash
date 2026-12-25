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
//! * Log lines are **redacted before entering the ring buffer** (`redact_log_line`).
//! * A socket that times out / closes reconnects with backoff until `stop`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
            if s.port == port && s.secret == secret {
                return false; // same kernel session — keep the existing threads
            }
            // Different kernel: stop the previous session first.
            s.stop.store(true, Ordering::SeqCst);
        }
        let stop = Arc::new(AtomicBool::new(false));
        let hook = self
            .traffic_hook
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        // A new kernel session starts with fresh rings.
        rings.lock().unwrap_or_else(|p| p.into_inner()).clear();
        spawn_traffic(
            port,
            secret.clone(),
            Arc::clone(&rings),
            Arc::clone(&stop),
            hook,
        );
        spawn_logs(port, secret.clone(), Arc::clone(&rings), Arc::clone(&stop));
        *guard = Some(Session {
            port,
            secret,
            stop,
        });
        true
    }

    /// Stop the current session (if any).
    pub fn stop(&self) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.take() {
            s.stop.store(true, Ordering::SeqCst);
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
    hook: Option<TrafficHook>,
) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match WsClient::connect(port, &secret, "/traffic", Duration::from_secs(5)) {
                Ok(mut ws) => loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match ws.read_json::<TrafficSample>() {
                        Ok(Some(sample)) => {
                            let pt = TrafficPoint {
                                up: sample.up,
                                down: sample.down,
                            };
                            {
                                let mut guard = rings.lock().unwrap_or_else(|p| p.into_inner());
                                guard.push_traffic(pt.clone());
                            }
                            if let Some(ref hook) = hook {
                                hook(&pt);
                            }
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                },
                Err(_) => {}
            }
            // Reconnect with a short backoff unless stopped.
            for _ in 0..10 {
                if stop.load(Ordering::SeqCst) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
    });
}

fn spawn_logs(port: u16, secret: String, rings: SharedRings, stop: Arc<AtomicBool>) {
    std::thread::spawn(move || {
        while !stop.load(Ordering::SeqCst) {
            match WsClient::connect(port, &secret, "/logs?level=warning", Duration::from_secs(5)) {
                Ok(mut ws) => loop {
                    if stop.load(Ordering::SeqCst) {
                        return;
                    }
                    match ws.read_json::<LogEntry>() {
                        Ok(Some(entry)) => {
                            // Redact BEFORE entering the ring buffer: the buffer
                            // is what the UI and the diagnostic export read from.
                            let mut stats = redact::RedactStats::default();
                            let payload = redact::redact_log_line(&entry.payload, &mut stats);
                            let mut guard = rings.lock().unwrap_or_else(|p| p.into_inner());
                            guard.push_log(LogLine {
                                level: entry.r#type,
                                payload,
                            });
                        }
                        Ok(None) => break,
                        Err(_) => break,
                    }
                },
                Err(_) => {}
            }
            for _ in 0..10 {
                if stop.load(Ordering::SeqCst) {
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
}
