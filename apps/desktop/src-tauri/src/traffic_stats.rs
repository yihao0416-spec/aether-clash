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
//!   (`chains[0]` — mihomo orders `chains` leaf-outbound first), destination host
//!   and matched rule
//!   (see [`TrafficStats::observe_connections`]).
//!
//! Persistence is `<data_root>/traffic_stats.json`, written atomically and at
//! most once per [`FLUSH_INTERVAL`] to keep disk IO negligible. File writes are
//! serialised by a dedicated write lock (never holding the in-memory state lock
//! during disk IO), so concurrent `flush_if_due` / `reset` calls cannot write a
//! stale snapshot back over a newer reset.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use aether_core::profile::manager::now_epoch_secs;
use aether_core::profile::store::atomic_write;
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

struct Baseline {
    up: u64,
    down: u64,
    observed: bool,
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
    seen: HashMap<String, Baseline>,
    dirty: bool,
    /// Bumped on every in-memory mutation; a flush only clears `dirty` when no
    /// newer mutation happened while its bytes were being written.
    revision: u64,
    last_flush: Instant,
    updated_at: u64,
}

pub struct TrafficStats {
    path: PathBuf,
    inner: Mutex<Inner>,
    /// Serialises disk flushes with `reset` so an older snapshot can never be
    /// written after (over) a newer reset. Never acquired while holding `inner`.
    write_lock: Mutex<()>,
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
            if is_valid_day_key(&d.date) {
                days.insert(
                    d.date,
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
            persisted.today_date
        };
        prune_days_map(&mut days, &today_date);
        let to_map = |v: Vec<RankEntry>| -> HashMap<String, RankEntry> {
            let mut map: HashMap<String, RankEntry> = v
                .into_iter()
                .filter(|e| !e.name.is_empty())
                .map(|e| (e.name.clone(), e))
                .collect();
            prune_ranks(&mut map);
            map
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
                revision: 0,
                last_flush: Instant::now(),
                updated_at: persisted.updated_at,
            }),
            write_lock: Mutex::new(()),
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
        g.revision = g.revision.wrapping_add(1);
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
        let mut changed = false;
        for conn in connections {
            let Some(id) = conn.get("id").and_then(|v| v.as_str()) else {
                continue;
            };
            let up = conn.get("upload").and_then(Value::as_u64);
            let down = conn.get("download").and_then(Value::as_u64);
            let (dup, ddown, add_count) = if let Some(prev) = g.seen.get_mut(id) {
                prev.observed = true;
                // A missing counter in a partial sample must not reset its baseline.
                let up = up.unwrap_or(prev.up);
                let down = down.unwrap_or(prev.down);
                let delta = (
                    up.saturating_sub(prev.up),
                    down.saturating_sub(prev.down),
                    0,
                );
                prev.up = up;
                prev.down = down;
                delta
            } else {
                let (up, down) = (up.unwrap_or_default(), down.unwrap_or_default());
                g.seen.insert(
                    id.to_owned(),
                    Baseline {
                        up,
                        down,
                        observed: true,
                    },
                );
                (up, down, 1)
            };
            if (dup, ddown, add_count) == (0, 0, 0) {
                continue;
            }
            changed = true;

            // Proxy node: the leaf outbound in `chains`. mihomo returns chains
            // from the final outbound back to the top-level group, e.g.
            // `["qa-outbound", "qa-group"]` — so `chains[0]` is the real exit
            // node and `chains[last]` is just the selector/group name.
            if let Some(node) = conn
                .get("chains")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
            {
                add_rank(&mut g.nodes, node, dup, ddown, add_count);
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
                    add_rank(&mut g.domains, host, dup, ddown, add_count);
                }
            }
            if let Some(rule) = conn.get("rule").and_then(|v| v.as_str()) {
                let payload = conn
                    .get("rulePayload")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if payload.is_empty() {
                    add_rank(&mut g.rules, rule, dup, ddown, add_count);
                } else {
                    add_rank(
                        &mut g.rules,
                        &format!("{rule} {payload}"),
                        dup,
                        ddown,
                        add_count,
                    );
                }
            }
        }
        g.seen
            .retain(|_, entry| std::mem::take(&mut entry.observed));
        if changed {
            // Aggregate the whole snapshot before eviction: several small
            // transfers to the same host can add up to a top-ranked entry.
            prune_ranks(&mut g.nodes);
            prune_ranks(&mut g.domains);
            prune_ranks(&mut g.rules);
            g.updated_at = now_epoch_secs();
            g.dirty = true;
            g.revision = g.revision.wrapping_add(1);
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
        // Hold `write_lock` across BOTH the state reset and the file write: a
        // concurrent flush that snapshotted pre-reset counters either finishes
        // writing before we acquire `_io` (and we then overwrite it with zeros),
        // or runs after us and snapshots the post-reset counters. It can never
        // write pre-reset bytes after our reset.
        let _io = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        let (snapshot, revision) = {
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
            g.revision = g.revision.wrapping_add(1);
            let snapshot = Persisted {
                today_date: g.today_date.clone(),
                updated_at: g.updated_at,
                ..Persisted::default()
            };
            (snapshot, g.revision)
        };
        self.write_snapshot(&snapshot, revision)
    }

    /// Persist when dirty and the flush interval elapsed (or `force` is set).
    pub fn flush_if_due(&self, force: bool) -> Result<(), String> {
        // Serialise with other flushes and `reset`, but release `inner` while
        // writing to disk so live traffic samples never block on fsync.
        let _io = self.write_lock.lock().unwrap_or_else(|p| p.into_inner());
        let (snapshot, revision) = {
            let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            // Roll the day over first so a flush that crosses midnight writes the
            // finished day into history instead of merging it into the new day.
            let today = aether_sys::local_date_string();
            roll_day(&mut g, &today);
            if !g.dirty || (!force && g.last_flush.elapsed() < FLUSH_INTERVAL) {
                return Ok(());
            }
            prune_days_map(&mut g.days, &today);
            (
                Persisted {
                    total: g.total,
                    today_date: g.today_date.clone(),
                    today: g.today,
                    days: g
                        .days
                        .iter()
                        .map(|(date, totals)| DayBucket {
                            date: date.clone(),
                            up: totals.up,
                            down: totals.down,
                        })
                        .collect(),
                    nodes: ranked(&g.nodes),
                    domains: ranked(&g.domains),
                    rules: ranked(&g.rules),
                    updated_at: g.updated_at,
                },
                g.revision,
            )
        };
        self.write_snapshot(&snapshot, revision)
    }

    /// Write `snapshot` atomically to `self.path`. Caller must hold `write_lock`.
    /// Leaves `dirty` set on failure so a later flush retries.
    fn write_snapshot(&self, snapshot: &Persisted, revision: u64) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(snapshot)
            .map_err(|e| format!("encode traffic stats: {e}"))?;
        atomic_write(&self.path, &bytes).map_err(|e| format!("write traffic stats: {e}"))?;
        let mut g = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        // Samples arriving while the file was written still need a flush.
        if g.revision == revision {
            g.dirty = false;
        }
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
    if is_valid_day_key(&prev_date) && (prev.up > 0 || prev.down > 0) {
        let entry = g.days.entry(prev_date).or_default();
        entry.add(prev.up, prev.down);
    }
    prune_days_map(&mut g.days, today);
    g.dirty = true;
    g.revision = g.revision.wrapping_add(1);
}

fn add_rank(map: &mut HashMap<String, RankEntry>, name: &str, up: u64, down: u64, count: u64) {
    if name.is_empty() {
        return;
    }
    if let Some(entry) = map.get_mut(name) {
        entry.up = entry.up.saturating_add(up);
        entry.down = entry.down.saturating_add(down);
        entry.count = entry.count.saturating_add(count);
        return;
    }
    map.insert(
        name.to_string(),
        RankEntry {
            name: name.to_string(),
            up,
            down,
            count,
        },
    );
}

fn rank_order(a: &RankEntry, b: &RankEntry) -> std::cmp::Ordering {
    b.up.saturating_add(b.down)
        .cmp(&a.up.saturating_add(a.down))
        .then_with(|| a.name.cmp(&b.name))
}

fn prune_ranks(map: &mut HashMap<String, RankEntry>) {
    if map.len() <= MAX_RANKS {
        return;
    }
    let mut entries: Vec<_> = std::mem::take(map).into_iter().collect();
    entries.select_nth_unstable_by(MAX_RANKS, |a, b| rank_order(&a.1, &b.1));
    *map = entries.into_iter().take(MAX_RANKS).collect();
}

/// `YYYY-MM-DD` date strings only (rejects arbitrary strings in a corrupt file).
fn is_valid_day_key(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter().enumerate().all(|(i, c)| {
            if i == 4 || i == 7 {
                true
            } else {
                c.is_ascii_digit()
            }
        })
}

/// Keep `days` limited to the rolling `KEEP_DAYS` window ending `today` so a
/// corrupt or long-lived store cannot accumulate unbounded day buckets.
fn prune_days_map(days: &mut BTreeMap<String, Totals>, today: &str) {
    let allowed: std::collections::HashSet<String> = aether_sys::date_window(today, KEEP_DAYS)
        .into_iter()
        .collect();
    days.retain(|k, _| allowed.contains(k));
}

/// Build the fixed 7-day window ending at `today` (oldest first): finished days
/// come from `days`, today from `today_totals`, and any day without data is
/// zero-filled — the chart therefore always shows 7 consecutive local days.
fn day_window(
    today: &str,
    days: &BTreeMap<String, Totals>,
    today_totals: Totals,
) -> Vec<DayBucket> {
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
    v.sort_unstable_by(rank_order);
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp_dir::TempDir;

    fn conn_json(id: &str, up: u64, down: u64, node: &str, host: &str, rule: &str) -> Value {
        serde_json::json!({
            "id": id,
            "upload": up,
            "download": down,
            // mihomo reports chains leaf-first: [exit_outbound, selector_group].
            "chains": [node, "🚀 节点选择"],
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
        assert!(
            !stats.path().exists(),
            "no file should be written for zero samples"
        );
    }

    #[test]
    fn connections_are_diffed_not_double_counted() {
        let dir = TempDir::new("diff");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[conn_json(
            "c1",
            100,
            200,
            "香港 01",
            "a.example",
            "DomainSuffix",
        )]);
        stats.observe_connections(&[conn_json(
            "c1",
            250,
            600,
            "香港 01",
            "a.example",
            "DomainSuffix",
        )]);
        let v = stats.view();
        let node = v.nodes.iter().find(|n| n.name == "香港 01").expect("node");
        assert_eq!(node.up, 250, "only the delta (250) should be attributed");
        assert_eq!(node.down, 600);
        let host = v
            .domains
            .iter()
            .find(|h| h.name == "a.example")
            .expect("host");
        assert_eq!(host.up, 250);
        assert_eq!(host.down, 600);
        let rule = v
            .rules
            .iter()
            .find(|r| r.name.starts_with("DomainSuffix"))
            .expect("rule");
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
        assert_eq!(
            node.count, 1,
            "one connection must count once, not once per sample"
        );
        assert_eq!(node.up, 100);
        assert_eq!(node.down, 200);
        let host = v.domains.iter().find(|h| h.name == "h").expect("host");
        assert_eq!(host.count, 1);
        // The rule label is `"<rule> <rulePayload>"`; `conn_json` pins the
        // payload to "example.com".
        let rule = v
            .rules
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
            g.days
                .insert(expected[1].clone(), Totals { up: 7, down: 8 });
            g.days
                .insert("2020-01-05".to_string(), Totals { up: 99, down: 99 });
        }
        let v = stats.view();
        assert_eq!(v.days.len(), KEEP_DAYS);
        let dates: Vec<&str> = v.days.iter().map(|d| d.date.as_str()).collect();
        assert_eq!(
            dates,
            expected.iter().map(|s| s.as_str()).collect::<Vec<_>>()
        );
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
        assert_eq!(
            v.total,
            Totals {
                up: 1000,
                down: 2000
            }
        );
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
    fn ranks_include_all_deltas_for_a_name_before_trimming_the_snapshot() {
        let dir = TempDir::new("rank-aggregate");
        let stats = TrafficStats::open(dir.path());
        let mut batch: Vec<_> = (0..MAX_RANKS)
            .map(|i| conn_json(&i.to_string(), 10, 0, "node", &format!("h{i:03}"), "rule"))
            .collect();
        batch.push(conn_json("a", 6, 0, "node", "shared", "rule"));
        batch.push(conn_json("b", 6, 0, "node", "shared", "rule"));
        stats.observe_connections(&batch);
        let ranks = stats.view().domains;
        assert_eq!(ranks.len(), MAX_RANKS);
        assert_eq!(ranks[0].name, "shared");
        assert_eq!((ranks[0].up, ranks[0].count), (12, 2));
        assert_eq!(ranks.last().unwrap().name, "h198");
    }

    #[test]
    fn partial_counters_and_duplicate_ids_do_not_replay_bytes_or_hide_closed_connections() {
        let dir = TempDir::new("partial");
        let stats = TrafficStats::open(dir.path());
        let open = conn_json("a", 100, 50, "node", "host", "rule");
        let closed = conn_json("b", 10, 5, "node", "host", "rule");
        stats.observe_connections(&[open.clone(), closed]);
        let mut partial = open;
        partial.as_object_mut().unwrap().remove("upload");
        partial["download"] = 60.into();
        stats.observe_connections(&[partial.clone(), partial]);
        stats.observe_connections(&[
            conn_json("a", 110, 70, "node", "host", "rule"),
            conn_json("b", 3, 1, "node", "host", "rule"),
        ]);
        let node = &stats.view().nodes[0];
        assert_eq!((node.up, node.down, node.count), (123, 76, 3));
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

    #[test]
    fn chains_first_entry_is_the_exit_node_not_the_group() {
        // Real mihomo /connections shape verified on a live kernel:
        // chains = ["qa-outbound", "qa-group"] (leaf outbound first).
        let dir = TempDir::new("chains-order");
        let stats = TrafficStats::open(dir.path());
        stats.observe_connections(&[
            serde_json::json!({
                "id": "c1",
                "upload": 120,
                "download": 3400,
                "chains": ["qa-outbound", "qa-group"],
                "metadata": { "host": "example.org" },
                "rule": "Match",
            }),
            // Direct connection: mihomo reports chains = ["DIRECT"].
            serde_json::json!({
                "id": "c2",
                "upload": 10,
                "download": 20,
                "chains": ["DIRECT"],
            }),
            // Empty chains must not create an entry.
            serde_json::json!({
                "id": "c3",
                "upload": 5,
                "download": 5,
                "chains": [],
            }),
        ]);
        let v = stats.view();
        let names: Vec<&str> = v.nodes.iter().map(|n| n.name.as_str()).collect();
        assert!(
            names.contains(&"qa-outbound"),
            "leaf node must be ranked, got {names:?}"
        );
        assert!(names.contains(&"DIRECT"));
        assert!(
            !names.contains(&"qa-group"),
            "selector group must not be recorded as node: {names:?}"
        );
        let node = v.nodes.iter().find(|n| n.name == "qa-outbound").unwrap();
        assert_eq!(node.up, 120);
        assert_eq!(node.down, 3400);
        assert_eq!(node.count, 1);
    }

    #[test]
    fn domains_rules_nodes_and_days_stay_bounded_in_memory() {
        let dir = TempDir::new("bounded");
        let stats = TrafficStats::open(dir.path());
        let mut conns = Vec::new();
        for i in 0..(MAX_RANKS * 4) {
            conns.push(serde_json::json!({
                "id": format!("c{i}"),
                "upload": i as u64 + 1,
                "download": i as u64 * 3 + 1,
                "chains": [format!("node-{i}")],
                "metadata": { "host": format!("host-{i}.example") },
                "rule": "DomainSuffix",
                "rulePayload": format!("rule-{i}"),
            }));
        }
        stats.observe_connections(&conns);
        {
            let g = stats.inner.lock().unwrap();
            assert!(
                g.nodes.len() <= MAX_RANKS,
                "nodes grew to {}",
                g.nodes.len()
            );
            assert!(
                g.domains.len() <= MAX_RANKS,
                "domains grew to {}",
                g.domains.len()
            );
            assert!(
                g.rules.len() <= MAX_RANKS,
                "rules grew to {}",
                g.rules.len()
            );
            assert_eq!(g.nodes.len(), MAX_RANKS);
            assert_eq!(g.domains.len(), MAX_RANKS);
        }
        let v = stats.view();
        assert_eq!(v.nodes.len(), MAX_RANKS);
        assert_eq!(v.domains.len(), MAX_RANKS);
        assert_eq!(v.rules.len(), MAX_RANKS);
        // Highest-traffic entries must be the ones kept.
        assert!(v
            .domains
            .iter()
            .any(|e| e.name == format!("host-{}.example", MAX_RANKS * 4 - 1)));

        // Arbitrary / stale day keys from a corrupt or long-lived file are dropped.
        {
            let mut g = stats.inner.lock().unwrap();
            g.days
                .insert("not-a-date".to_string(), Totals { up: 1, down: 1 });
            g.days
                .insert("2020-01-01".to_string(), Totals { up: 5, down: 5 });
        }
        stats.flush_if_due(true).unwrap();
        let raw = std::fs::read_to_string(stats.path()).unwrap();
        assert!(!raw.contains("not-a-date"));
        assert!(!raw.contains("2020-01-01"));
        {
            let g = stats.inner.lock().unwrap();
            assert!(g.days.len() <= KEEP_DAYS);
        }
    }

    #[test]
    fn concurrent_flush_and_reset_never_write_pre_reset_snapshot_after_reset() {
        use std::sync::Arc;
        let dir = TempDir::new("flush-reset-race");
        let stats = Arc::new(TrafficStats::open(dir.path()));
        stats.add_sample(500, 900);
        stats.flush_if_due(true).unwrap();

        // Hammer concurrent flushes from several threads while resetting.
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handles = Vec::new();
        for _ in 0..3 {
            let st = Arc::clone(&stats);
            let stop = Arc::clone(&stop);
            handles.push(std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let _ = st.flush_if_due(true);
                }
            }));
        }
        for _ in 0..20 {
            stats.add_sample(100, 200);
            stats.reset().unwrap();
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for h in handles {
            h.join().unwrap();
        }
        // After the last reset + flush, both memory and disk must read zero.
        stats.flush_if_due(true).unwrap();
        let disk = TrafficStats::open(dir.path()).view();
        assert_eq!(disk.total, Totals::default());
        assert_eq!(disk.today, Totals::default());
        assert_eq!(disk.session, Totals::default());
        assert!(disk.nodes.is_empty() && disk.domains.is_empty() && disk.rules.is_empty());
    }

    #[test]
    fn failed_flush_keeps_dirty_flag_for_retry() {
        let dir = TempDir::new("flush-fail");
        // Point `path` at a directory so atomic_write's rename over it fails.
        let bad_path = dir.path().join("stats_dir");
        std::fs::create_dir_all(&bad_path).unwrap();
        let mut stats = TrafficStats::open(dir.path());
        stats.path = bad_path;
        stats.add_sample(10, 20);
        assert!(stats.flush_if_due(true).is_err());
        assert!(
            stats.inner.lock().unwrap().dirty,
            "failed flush must stay dirty for retry"
        );
    }
}
