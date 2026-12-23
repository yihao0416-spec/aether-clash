//! Persistent traffic statistics for the 流量统计 page.
//!
//! Two feeds, both already available in the app:
//!
//! * **Totals** — every `/traffic` sample the observability collector receives
//!   (bytes/s) is accumulated into *session*, *today* and *lifetime* counters
//!   (see [`TrafficStats::add_sample`], called from `obs::Rings::push_traffic`).
//! * **Rankings** — the kernel's `/connections` snapshot is sampled every few
//!   seconds; each connection's cumulative `upload`/`download` is diffed
//!   against the previous sample and the delta is attributed to its proxy node
//!   (`chains[last]`), destination host and matched rule
//!   (see [`TrafficStats::observe_connections`]).
//!
//! Persistence is `<data_root>/traffic_stats.json`, written atomically and at
//! most once per [`FLUSH_INTERVAL`] to keep disk IO negligible.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aether_core::profile::store::atomic_write;
use aether_core::profile::manager::now_epoch_secs;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const STATS_FILE: &str = "traffic_stats.json";
/// Minimum interval between two automatic flushes.
pub const FLUSH_INTERVAL: Duration = Duration::from_secs(60);
/// How many day buckets to keep (today + previous days).
const KEEP_DAYS: usize = 7;
/// Cap on ranking entries kept per dimension.
const MAX_RANKS: usize = 200;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Totals {
    #[serde(default)]
    pub up: u64,
    #[serde(default)]
    pub down: u64,
}

impl Totals {
    fn add(&mut self, up: u64, down: u64) {
        self.up = self.up.saturating_add(up);
        self.down = self.down.saturating_add(down);
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DayBucket {
    pub date: String,
    #[serde(default)]
    pub up: u64,
    #[serde(default)]
    pub down: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct RankEntry {
    pub name: String,
    #[serde(default)]
    pub up: u64,
    #[serde(default)]
    pub down: u64,
    #[serde(default)]
    pub count: u64,
}

/// On-disk shape (session totals are in-memory only). `days` holds **finished**
/// days only — the still-running day lives in `today`/`today_date` and is moved
/// into `days` when the local date rolls over.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    total: Totals,
    #[serde(default)]
    today_date: String,
    #[serde(default)]
    today: Totals,
    #[serde(default)]
    days: Vec<DayBucket>,
    #[serde(default)]
    nodes: Vec<RankEntry>,
    #[serde(default)]
    domains: Vec<RankEntry>,
    #[serde(default)]
    rules: Vec<RankEntry>,
    #[serde(default)]
    updated_at: u64,
}

/// Snapshot returned to the UI (`traffic_stats` command).
#[derive(Debug, Clone, Serialize)]
pub struct TrafficStatsView {
    /// Since this app session started.
    pub session: Totals,
    /// Since local midnight.
    pub today: Totals,
    pub today_date: String,
    /// Last 7 days (oldest first), today included as the newest entry.
    pub days: Vec<DayBucket>,
    /// Lifetime totals (persisted).
    pub total: Totals,
    pub nodes: Vec<RankEntry>,
    pub domains: Vec<RankEntry>,
    pub rules: Vec<RankEntry>,
    pub updated_at: u64,
}

struct Inner {
    total: Totals,
    session: Totals,
    today_date: String,
    today: Totals,
    days: BTreeMap<String, Totals>,
    nodes: HashMap<String, RankEntry>,
    domains: HashMap<String, RankEntry>,
    rules: HashMap<String, RankEntry>,
    /// Connection id → last seen `(upload, download)` cumulative values.
    seen: HashMap<String, (u64, u64)>,
    dirty: bool,
    last_flush: Instant,
    updated_at: u64,
}

pub struct TrafficStats {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl TrafficStats {
    /// Open (or create) the statistics store at `<data_root>/traffic_stats.json`.
    pub fn open(data_root: &Path) -> Self {
        let path = data_root.join(STATS_FILE);
        let persisted = std::fs::read(&path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<Persisted>(&raw).ok())
            .unwrap_or_default();
        let mut days = BTreeMap::new();
        for d in persisted.days {
            if !d.date.is_empty() {
                days.insert(
                    d.date.clone(),
                    Totals {
                        up: d.up,
                        down: d.down,
                    },
                );
            }
        }
        let today_date = if persisted.today_date.is_empty() {
            aether_sys::local_date_string()
        } else {
            persisted.today_date.clone()
        };
        let to_map = |v: Vec<RankEntry>| -> HashMap<String, RankEntry> {
            v.into_iter()
                .filter(|e| !e.name.is_empty())
                .map(|e| (e.name.clone(), e))
                .collect()
        };
        TrafficStats {
            path,
            inner: Mutex::new(Inner {
                total: persisted.total,
                session: Totals::default(),
                today_date,
                today: persisted.today,
                days,
                nodes: to_map(persisted.nodes),
                domains: to_map(persisted.domains),
                rules: to_map(persisted.rules),
                seen: HashMap::new(),
                dirty: false,
                last_flush: Instant::now(),
                updated_at: persisted.updated_at,
            }),
        }
    }

    /// One `/traffic` sample (bytes/s) — folds into session / today / lifetime.
    pub fn add_sample(&self, up: u64, down: u64) {
        if up == 0 && down == 0 {
            return;
        }
        let today = aether_sys::local_date_string();
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        roll_day(&mut g, &today);
        g.session.add(up, down);
        g.today.add(up, down);
        g.total.add(up, down);
        g.updated_at = now_epoch_secs();
        g.dirty = true;
    }

    /// Fold a `/connections` snapshot into the rankings.
    ///
    /// mihomo reports **cumulative** `upload`/`download` per connection, so only
    /// the delta since the previous snapshot is attributed; connections that
    /// disappeared are finalized (their last delta was already counted).
    ///
    /// `count` is "number of connections": a connection is counted **once**, on
    /// its first appearance. Later samples of the same connection id only add
    /// the byte delta — never another count.
    pub fn observe_connections(&self, connections: &[Value]) {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let mut alive: Vec<String> = Vec::with_capacity(connections.len());
        for conn in connections {
            let Some(id) = conn.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let up = conn.get("upload").and_then(|v| v.as_u64()).unwrap_or(0);
            let down = conn.get("download").and_then(|v| v.as_u64()).unwrap_or(0);
            let prev = g.seen.get(id).copied();
            let is_new = prev.is_none();
            let (dup, ddown) = match prev {
                Some((pu, pd)) => (up.saturating_sub(pu), down.saturating_sub(pd)),
                None => (up, down),
            };
            alive.push(id.to_string());
            g.seen.insert(id.to_string(), (up, down));
            // Nothing changed for an already-counted connection: skip.
            if !is_new && dup == 0 && ddown == 0 {
                continue;
            }
            let add_count: u64 = if is_new { 1 } else { 0 };

            // Proxy node: the last hop in `chains` (chains[0] is the top-level
            // group, the last entry is the actual outbound).
            if let Some(node) = conn
                .get("chains")
                .and_then(|v| v.as_array())
                .and_then(|a| a.last())
                .and_then(|v| v.as_str())
            {
                if !node.is_empty() {
                    let entry = g.nodes.entry(node.to_string()).or_insert_with(|| RankEntry {
                        name: node.to_string(),
                        ..Default::default()
                    });
                    entry.up = entry.up.saturating_add(dup);
                    entry.down = entry.down.saturating_add(ddown);
                    entry.count = entry.count.saturating_add(add_count);
                }
            }
            if let Some(meta) = conn.get("metadata") {
                let host = meta
                    .get("host")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        meta.get("destinationIP")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                    });
                if let Some(host) = host {
                    let entry = g.domains.entry(host.to_string()).or_insert_with(|| RankEntry {
                        name: host.to_string(),
                        ..Default::default()
                    });
                    entry.up = entry.up.saturating_add(dup);
                    entry.down = entry.down.saturating_add(ddown);
                    entry.count = entry.count.saturating_add(add_count);
                }
            }
            if let Some(rule) = conn.get("rule").and_then(|v| v.as_str()) {
                let payload = conn.get("rulePayload").and_then(|v| v.as_str()).unwrap_or("");
                let label = if payload.is_empty() {
                    rule.to_string()
                } else {
                    format!("{rule} {payload}")
                };
                if !label.is_empty() {
                    let entry = g.rules.entry(label.clone()).or_insert_with(|| RankEntry {
                        name: label,
                        ..Default::default()
                    });
                    entry.up = entry.up.saturating_add(dup);
                    entry.down = entry.down.saturating_add(ddown);
                    entry.count = entry.count.saturating_add(add_count);
                }
            }
            g.updated_at = now_epoch_secs();
            g.dirty = true;
        }
        // Prune closed connections so `seen` cannot grow without bound.
        if g.seen.len() > alive.len() {
            let keep: std::collections::HashSet<&str> = alive.iter().map(|s| s.as_str()).collect();
            g.seen.retain(|k, _| keep.contains(k.as_str()));
        }
    }

    /// Current snapshot for the UI.
    ///
    /// `days` is always **exactly `KEEP_DAYS` consecutive local calendar days**
    /// ending today (oldest→newest), with days that have no data filled in as
    /// zeros — so a gap of several months can never appear as "the last 7 days".
    pub fn view(&self) -> TrafficStatsView {
        let today = aether_sys::local_date_string();
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        roll_day(&mut g, &today);
        let days = day_window(&today, &g.days, g.today);
        TrafficStatsView {
            session: g.session,
            today: g.today,
            today_date: today,
            days,
            total: g.total,
            nodes: ranked(&g.nodes),
            domains: ranked(&g.domains),
            rules: ranked(&g.rules),
            updated_at: g.updated_at,
        }
    }

    /// Wipe every counter (rankings + totals + session) and persist immediately.
    ///
    /// `seen` (the per-connection cumulative baselines) is **kept**: connections
    /// that are still open will report their cumulative totals again on the next
    /// sample, and clearing the baselines would attribute the pre-reset bytes to
    /// the fresh rankings.
    pub fn reset(&self) -> Result<(), String> {
        {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            g.total = Totals::default();
            g.session = Totals::default();
            g.today = Totals::default();
            g.today_date = aether_sys::local_date_string();
            g.days.clear();
            g.nodes.clear();
            g.domains.clear();
            g.rules.clear();
            g.updated_at = now_epoch_secs();
            g.dirty = true;
        }
        self.flush_if_due(true)
    }

    /// Persist when dirty and the flush interval elapsed (or `force` is set).
    pub fn flush_if_due(&self, force: bool) -> Result<(), String> {
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Roll the day over first so a flush that crosses midnight writes the
        // finished day into history instead of merging it into the new day.
        let today = aether_sys::local_date_string();
        roll_day(&mut g, &today);
        if !force && (!g.dirty || g.last_flush.elapsed() < FLUSH_INTERVAL) {
            return Ok(());
        }
        if !g.dirty {
            return Ok(());
        }
        let snapshot = Persisted {
            total: g.total,
            today_date: g.today_date.clone(),
            today: g.today,
            days: keep_days(&g.days, &g.today_date),
            nodes: ranked(&g.nodes),
            domains: ranked(&g.domains),
            rules: ranked(&g.rules),
            updated_at: g.updated_at,
        };
        let bytes = serde_json::to_vec_pretty(&snapshot)
            .map_err(|e| format!("encode traffic stats: {e}"))?;
        atomic_write(&self.path, &bytes).map_err(|e| format!("write traffic stats: {e}"))?;
        g.dirty = false;
        g.last_flush = Instant::now();
        Ok(())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// Roll the "today" bucket over when the local date changed.
fn roll_day(g: &mut Inner, today: &str) {
    if g.today_date == today {
        return;
    }
    let prev_date = std::mem::replace(&mut g.today_date, today.to_string());
    let prev = std::mem::take(&mut g.today);
    if !prev_date.is_empty() && (prev.up > 0 || prev.down > 0) {
        let entry = g.days.entry(prev_date).or_default();
        entry.add(prev.up, prev.down);
    }
    g.dirty = true;
}

/// Build the fixed 7-day window ending at `today` (oldest first): finished days
/// come from `days`, today from `today_totals`, and any day without data is
/// zero-filled — the chart therefore always shows 7 consecutive local days.
fn day_window(today: &str, days: &BTreeMap<String, Totals>, today_totals: Totals) -> Vec<DayBucket> {
    aether_sys::date_window(today, KEEP_DAYS)
        .into_iter()
        .map(|date| {
            let t = if date == today {
                Some(today_totals)
            } else {
                days.get(&date).copied()
            }
            .unwrap_or_default();
            DayBucket {
                date,
                up: t.up,
                down: t.down,
            }
        })
        .collect()
}

fn ranked(map: &HashMap<String, RankEntry>) -> Vec<RankEntry> {
    let mut v: Vec<RankEntry> = map.values().cloned().collect();
    v.sort_by(|a, b| {
        (b.up.saturating_add(b.down))
            .cmp(&a.up.saturating_add(a.down))
            .then_with(|| a.name.cmp(&b.name))
    });
    v.truncate(MAX_RANKS);
    v
}

/// Finished days to persist: only the ones still inside the rolling window
/// ending at `today`, so the file cannot accumulate months of stale buckets.
fn keep_days(days: &BTreeMap<String, Totals>, today: &str) -> Vec<DayBucket> {
    aether_sys::date_window(today, KEEP_DAYS)
        .into_iter()
        .filter_map(|date| {
            days.get(&date).map(|t| DayBucket {
                date,
                up: t.up,
                down: t.down,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-stats-test-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn conn_json(id: &str, up: u64, down: u64, node: &str, host: &str, rule: &str) -> Value {
        serde_json::json!({
            "id": id,
            "upload": up,
            "download": down,
            "chains": ["🚀 节点选择", node],
            "metadata": { "host": host },
            "rule": rule,
            "rulePayload": "example.com",
        })
    }

    #[test]
    fn samples_accumulate_session_today_and_total() {
        let dir = TempDir::new("samples");
        let stats = TrafficStats::open(dir.path());
        stats.add_sample(100, 400);
        stats.add_sample(50, 250);
        let v = stats.view();
        assert_eq!(v.session, Totals { up: 150, down: 650 });
        assert_eq!(v.total, Totals { up: 150, down: 650 });
        assert_eq!(v.today, Totals { up: 150, down: 650 });
        assert_eq!(v.days.last().unwrap().up, 150);
    }

    #[test]
    fn zero_samples_do_not_dirty_the_store() {
        let dir = TempDir::new("zero");
        let stats = TrafficStats::open(dir.path());
        stats.add_sample(0, 0);
        assert!(stats.flush_if_due(true).is_ok());
        assert!(!stats.path().exists(), "no file should be written for zero samples");
    }

    #[test]
    fn connections_are_diffed_not_double_counted() {
        let dir = TempDir::new("diff");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[conn_json("c1", 100, 200, "香港 01", "a.example", "DomainSuffix")]);
        stats.observe_connections(&[conn_json("c1", 250, 600, "香港 01", "a.example", "DomainSuffix")]);
        let v = stats.view();
        let node = v.nodes.iter().find(|n| n.name == "香港 01").expect("node");
        assert_eq!(node.up, 250, "only the delta (250) should be attributed");
        assert_eq!(node.down, 600);
        let host = v.domains.iter().find(|h| h.name == "a.example").expect("host");
        assert_eq!(host.up, 250);
        assert_eq!(host.down, 600);
        let rule = v.rules.iter().find(|r| r.name.starts_with("DomainSuffix")).expect("rule");
        assert_eq!(rule.up, 250);
    }

    #[test]
    fn a_long_lived_connection_is_counted_once() {
        // Regression: a connection that keeps transferring used to bump the
        // counter on every 5 s sample.
        let dir = TempDir::new("longlived");
        let stats = TrafficStats::open(dir.path());
        for step in 1..=10u64 {
            stats.observe_connections(&[conn_json("c1", step * 10, step * 20, "nodeX", "h", "r")]);
        }
        let v = stats.view();
        let node = v.nodes.iter().find(|n| n.name == "nodeX").expect("node");
        assert_eq!(node.count, 1, "one connection must count once, not once per sample");
        assert_eq!(node.up, 100);
        assert_eq!(node.down, 200);
        let host = v.domains.iter().find(|h| h.name == "h").expect("host");
        assert_eq!(host.count, 1);
        // The rule label is `"<rule> <rulePayload>"`; `conn_json` pins the
        // payload to "example.com".
        let rule = v.rules
            .iter()
            .find(|r| r.name == "r example.com")
            .expect("rule");
        assert_eq!(rule.count, 1);

        // A second, distinct connection on the same node adds one count.
        stats.observe_connections(&[
            conn_json("c1", 100, 200, "nodeX", "h", "r"),
            conn_json("c2", 5, 5, "nodeX", "h", "r"),
        ]);
        let v = stats.view();
        let node = v.nodes.iter().find(|n| n.name == "nodeX").expect("node");
        assert_eq!(node.count, 2);
        assert_eq!(node.up, 105);
    }

    #[test]
    fn reset_keeps_connection_baselines_so_old_bytes_do_not_return() {
        let dir = TempDir::new("reset-baseline");
        let stats = TrafficStats::open(dir.path());
        // A connection that has already transferred 1000/2000 bytes.
        stats.observe_connections(&[conn_json("c1", 1000, 2000, "nodeX", "h", "r")]);
        stats.reset().expect("reset");
        let v = stats.view();
        assert!(v.nodes.is_empty(), "rankings must be empty after reset");

        // The same (still open) connection reports its cumulative total again:
        // no bytes may be re-attributed.
        stats.observe_connections(&[conn_json("c1", 1000, 2000, "nodeX", "h", "r")]);
        let v = stats.view();
        assert!(
            v.nodes.is_empty(),
            "a still-open connection must not re-add its pre-reset bytes"
        );

        // Once it transfers more, only the new delta is attributed.
        stats.observe_connections(&[conn_json("c1", 1100, 2300, "nodeX", "h", "r")]);
        let v = stats.view();
        let node = v.nodes.iter().find(|n| n.name == "nodeX").expect("node");
        assert_eq!(node.up, 100);
        assert_eq!(node.down, 300);
        assert_eq!(node.count, 0, "the connection itself predates the reset");
    }

    #[test]
    fn closed_connections_are_pruned_from_seen() {
        let dir = TempDir::new("prune");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[conn_json("c1", 10, 20, "n", "h", "r")]);
        stats.observe_connections(&[conn_json("c2", 5, 6, "n", "h", "r")]);
        let g = stats.inner.lock().unwrap();
        assert_eq!(g.seen.len(), 1);
        assert!(g.seen.contains_key("c2"));
    }

    #[test]
    fn seven_day_window_is_consecutive_and_zero_filled() {
        let dir = TempDir::new("days");
        let stats = TrafficStats::open(dir.path());
        let today = aether_sys::local_date_string();
        let expected = aether_sys::date_window(&today, KEEP_DAYS);
        // Seed one day inside the window and one far outside it.
        {
            let mut g = stats.inner.lock().unwrap();
            g.days.insert(expected[1].clone(), Totals { up: 7, down: 8 });
            g.days.insert("2020-01-05".to_string(), Totals { up: 99, down: 99 });
        }
        let v = stats.view();
        assert_eq!(v.days.len(), KEEP_DAYS);
        let dates: Vec<&str> = v.days.iter().map(|d| d.date.as_str()).collect();
        assert_eq!(dates, expected.iter().map(|s| s.as_str()).collect::<Vec<_>>());
        // Exactly 7 consecutive days ending today.
        assert_eq!(v.days[KEEP_DAYS - 1].date, today);
        assert!(v.days.windows(2).all(|w| w[0].date < w[1].date));
        // The day inside the window keeps its numbers; the empty ones are zeros.
        assert_eq!(v.days[1].up, 7);
        assert_eq!(v.days[1].down, 8);
        assert_eq!(v.days[0].up, 0);
        assert_eq!(v.days[0].down, 0);
        // A date months ago must NOT appear in the 7-day window.
        assert!(v.days.iter().all(|d| d.date != "2020-01-05"));
    }

    #[test]
    fn day_rollover_moves_today_into_history() {
        let dir = TempDir::new("rollover");
        let stats = TrafficStats::open(dir.path());
        // Yesterday (relative to the real local date) still has the previous
        // day's totals stored as "today"; the first sample of the new day must
        // roll them into the day history.
        let today = aether_sys::local_date_string();
        let window = aether_sys::date_window(&today, KEEP_DAYS);
        let yesterday = window[KEEP_DAYS - 2].clone();
        {
            let mut g = stats.inner.lock().unwrap();
            g.today_date = yesterday.clone();
            g.today = Totals { up: 11, down: 22 };
        }
        stats.add_sample(1, 2);
        let v = stats.view();
        let old = v
            .days
            .iter()
            .find(|d| d.date == yesterday)
            .expect("previous day should be kept in history");
        assert_eq!(old.up, 11);
        assert_eq!(old.down, 22);
        assert_eq!(v.today.up, 1);
        assert_eq!(v.today.down, 2);
    }

    #[test]
    fn flush_persists_and_reloads_totals() {
        let dir = TempDir::new("persist");
        {
            let stats = TrafficStats::open(dir.path());
            stats.add_sample(1000, 2000);
            stats.observe_connections(&[conn_json("c1", 7, 9, "nodeA", "hostA", "RuleA")]);
            stats.flush_if_due(true).expect("flush");
        }
        let stats = TrafficStats::open(dir.path());
        let v = stats.view();
        assert_eq!(v.total, Totals { up: 1000, down: 2000 });
        assert!(v.nodes.iter().any(|n| n.name == "nodeA" && n.up == 7));
        // Session counters are in-memory only.
        assert_eq!(v.session, Totals::default());
    }

    #[test]
    fn reset_clears_everything_and_persists() {
        let dir = TempDir::new("reset");
        let stats = TrafficStats::open(dir.path());
        stats.add_sample(100, 100);
        stats.flush_if_due(true).unwrap();
        stats.reset().unwrap();
        let v = stats.view();
        assert_eq!(v.total, Totals::default());
        assert_eq!(v.session, Totals::default());
        assert!(v.nodes.is_empty());
        let stats2 = TrafficStats::open(dir.path());
        assert_eq!(stats2.view().total, Totals::default());
    }

    #[test]
    fn rankings_are_sorted_by_total_bytes_descending() {
        let dir = TempDir::new("rank");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[
            conn_json("a", 1, 1, "small", "h1", "r"),
            conn_json("b", 500, 500, "big", "h2", "r"),
            conn_json("c", 10, 0, "mid", "h3", "r"),
        ]);
        let v = stats.view();
        let names: Vec<&str> = v.nodes.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(names, vec!["big", "mid", "small"]);
    }

    #[test]
    fn malformed_connection_entries_are_ignored() {
        let dir = TempDir::new("malformed");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[
            serde_json::json!({"id": "no-fields"}),
            serde_json::json!({"upload": 5}),
            serde_json::json!("not an object"),
        ]);
        let v = stats.view();
        assert!(v.nodes.is_empty());
        assert!(v.domains.is_empty());
    }
}
