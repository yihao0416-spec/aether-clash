//! Independent-channel upload & download bandwidth speed test engine.
//!
//! Spawns a temporary, ACL-restricted, Job-Object-managed `mihomo` child on its
//! own free `mixed-port` + `external-controller` port so bandwidth probes:
//! - never switch or disturb the main kernel's active node or connections;
//! - never touch Windows system proxy / TUN;
//! - never pollute `TrafficStats` or the dashboard live chart;
//! - still bypass an active TUN adapter cleanly by binding `interface-name` to
//!   the real internet-facing physical NIC (with clean redir-host DoH DNS).

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use aether_core::controller::ControllerClient;
use aether_sys::WinHttpGet;
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Yaml;

use crate::kernel::{
    free_controller_port, free_mixed_port, mirror_providers_into, new_secret, ActiveKernel,
    EphemeralKernel,
};
use crate::proxy_preview;
use crate::workflow::Workflow;

const SELECTOR_GROUP: &str = "__aether_speedtest__";
const CF_PING_URL: &str = "https://speed.cloudflare.com/__down?bytes=0";
const CF_DOWN_URL: &str = "https://speed.cloudflare.com/__down?bytes=25000000";
const CF_UP_URL: &str = "https://speed.cloudflare.com/__up";

const MIN_UPLOAD_PAYLOAD: u32 = 256 * 1024;
const MAX_UPLOAD_PAYLOAD: u32 = 4 * 1024 * 1024;
const SAMPLE_TICK_MS: u64 = 200;
const SLIDING_WINDOW_MS: u64 = 1000;
const WARMUP_MS: u64 = 800;
const MAX_HISTORY_SAMPLES: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTestPreset {
    Light,
    Standard,
}

impl SpeedTestPreset {
    fn config(self) -> PresetLimits {
        match self {
            SpeedTestPreset::Light => PresetLimits {
                max_duration: Duration::from_secs(5),
                down_max_bytes: 30 * 1024 * 1024,
                up_max_bytes: 15 * 1024 * 1024,
                down_workers: 3,
                up_workers: 2,
                ping_rounds: 4,
            },
            SpeedTestPreset::Standard => PresetLimits {
                max_duration: Duration::from_secs(8),
                down_max_bytes: 100 * 1024 * 1024,
                up_max_bytes: 50 * 1024 * 1024,
                down_workers: 4,
                up_workers: 3,
                ping_rounds: 5,
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct PresetLimits {
    max_duration: Duration,
    down_max_bytes: u64,
    up_max_bytes: u64,
    down_workers: usize,
    up_workers: usize,
    ping_rounds: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTestThreads {
    Multi,
    Single,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpeedTestTarget {
    CurrentExit {
        #[serde(default)]
        resolved_node: Option<String>,
    },
    Node {
        name: String,
        #[serde(default)]
        profile_id: Option<String>,
    },
    Direct,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTestEndpointKind {
    Cloudflare,
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeedTestRequest {
    pub target: SpeedTestTarget,
    pub preset: SpeedTestPreset,
    pub threads: SpeedTestThreads,
    pub endpoint_kind: SpeedTestEndpointKind,
    #[serde(default)]
    pub custom_down_url: Option<String>,
    #[serde(default)]
    pub custom_up_url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpeedTestStatus {
    Idle,
    Preparing,
    Ping,
    Download,
    Upload,
    Done,
    Cancelled,
    Error,
}

impl SpeedTestStatus {
    pub fn is_running(self) -> bool {
        matches!(
            self,
            SpeedTestStatus::Preparing
                | SpeedTestStatus::Ping
                | SpeedTestStatus::Download
                | SpeedTestStatus::Upload
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedTestSample {
    pub elapsed_ms: u64,
    pub bytes_per_sec: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpeedTestSnapshot {
    pub run_id: u64,
    pub status: SpeedTestStatus,
    pub target_kind: String,
    pub target_name: String,
    pub preset: SpeedTestPreset,
    pub threads: SpeedTestThreads,
    pub endpoint_label: String,
    pub isolated_channel: bool,
    pub physical_interface: Option<String>,
    pub progress: u8,
    pub ping_ms: Option<f64>,
    pub jitter_ms: Option<f64>,
    pub ping_samples: Vec<u64>,
    pub down_current_bps: u64,
    pub down_avg_bps: u64,
    pub down_peak_bps: u64,
    pub down_bytes: u64,
    pub down_duration_ms: u64,
    pub down_samples: Vec<SpeedTestSample>,
    pub up_current_bps: u64,
    pub up_avg_bps: u64,
    pub up_peak_bps: u64,
    pub up_bytes: u64,
    pub up_duration_ms: u64,
    pub up_samples: Vec<SpeedTestSample>,
    pub upload_skipped_reason: Option<String>,
    pub total_bytes: u64,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub error: Option<String>,
}

impl Default for SpeedTestSnapshot {
    fn default() -> Self {
        Self {
            run_id: 0,
            status: SpeedTestStatus::Idle,
            target_kind: "current_exit".to_string(),
            target_name: String::new(),
            preset: SpeedTestPreset::Light,
            threads: SpeedTestThreads::Multi,
            endpoint_label: "Cloudflare".to_string(),
            isolated_channel: true,
            physical_interface: None,
            progress: 0,
            ping_ms: None,
            jitter_ms: None,
            ping_samples: Vec::new(),
            down_current_bps: 0,
            down_avg_bps: 0,
            down_peak_bps: 0,
            down_bytes: 0,
            down_duration_ms: 0,
            down_samples: Vec::new(),
            up_current_bps: 0,
            up_avg_bps: 0,
            up_peak_bps: 0,
            up_bytes: 0,
            up_duration_ms: 0,
            up_samples: Vec::new(),
            upload_skipped_reason: None,
            total_bytes: 0,
            started_at: None,
            finished_at: None,
            error: None,
        }
    }
}

#[derive(Debug, Clone)]
struct ResolvedEndpoints {
    label: String,
    ping_url: String,
    down_url: String,
    up_url: Option<String>,
}

fn resolve_endpoints(req: &SpeedTestRequest) -> Result<ResolvedEndpoints, String> {
    match req.endpoint_kind {
        SpeedTestEndpointKind::Cloudflare => Ok(ResolvedEndpoints {
            label: "Cloudflare".to_string(),
            ping_url: CF_PING_URL.to_string(),
            down_url: CF_DOWN_URL.to_string(),
            up_url: Some(CF_UP_URL.to_string()),
        }),
        SpeedTestEndpointKind::Custom => {
            let down = req
                .custom_down_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "请输入自定义下行测速地址".to_string())?;
            aether_sys::http_get::validate_http_url(down)
                .map_err(|e| format!("下行测速地址无效：{e}"))?;
            let up = match req
                .custom_up_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                Some(u) => {
                    aether_sys::http_get::validate_http_url(u)
                        .map_err(|e| format!("上行测速地址无效：{e}"))?;
                    Some(u.to_string())
                }
                None => None,
            };
            Ok(ResolvedEndpoints {
                label: "自定义测速源".to_string(),
                ping_url: down.to_string(),
                down_url: down.to_string(),
                up_url: up,
            })
        }
    }
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Median RTT and RFC 3550-style mean absolute jitter from millisecond samples.
pub fn compute_ping_stats(samples_ms: &[u64]) -> (Option<f64>, Option<f64>) {
    if samples_ms.is_empty() {
        return (None, None);
    }
    let mut sorted = samples_ms.to_vec();
    sorted.sort_unstable();
    let mid = sorted.len() / 2;
    let median = if sorted.len() % 2 == 1 {
        sorted[mid] as f64
    } else {
        (sorted[mid - 1] as f64 + sorted[mid] as f64) / 2.0
    };
    let jitter = if samples_ms.len() >= 2 {
        let mut diff_sum = 0.0;
        for w in samples_ms.windows(2) {
            diff_sum += (w[1] as f64 - w[0] as f64).abs();
        }
        Some((diff_sum / (samples_ms.len() - 1) as f64 * 10.0).round() / 10.0)
    } else {
        Some(0.0)
    };
    let ping = (median * 10.0).round() / 10.0;
    (Some(ping), jitter)
}

/// Tracks cumulative byte ticks for one phase (download or upload), producing
/// sliding-window current speed, warmup-excluded peak, and sustained average.
pub struct ThroughputTracker {
    points: Vec<(u64, u64)>,
    peak_bps: u64,
    last_current_bps: u64,
}

impl ThroughputTracker {
    pub fn new() -> Self {
        Self {
            points: vec![(0, 0)],
            peak_bps: 0,
            last_current_bps: 0,
        }
    }

    pub fn record(&mut self, elapsed_ms: u64, total_bytes: u64) -> SpeedTestSample {
        let elapsed_ms = elapsed_ms.max(self.points.last().map(|p| p.0).unwrap_or(0));
        let total_bytes = total_bytes.max(self.points.last().map(|p| p.1).unwrap_or(0));
        self.points.push((elapsed_ms, total_bytes));

        let cutoff = elapsed_ms.saturating_sub(SLIDING_WINDOW_MS);
        let anchor = self
            .points
            .iter()
            .rev()
            .find(|(t, _)| *t <= cutoff)
            .copied()
            .unwrap_or(self.points[0]);
        let dt = elapsed_ms.saturating_sub(anchor.0);
        let db = total_bytes.saturating_sub(anchor.1);
        let bps = if dt > 0 {
            (u128::from(db) * 1000 / u128::from(dt)).min(u128::from(u64::MAX)) as u64
        } else {
            0
        };
        self.last_current_bps = bps;
        if elapsed_ms >= WARMUP_MS || self.peak_bps == 0 {
            if bps > self.peak_bps {
                self.peak_bps = bps;
            }
        }
        SpeedTestSample {
            elapsed_ms,
            bytes_per_sec: bps,
        }
    }

    pub fn current_bps(&self) -> u64 {
        self.last_current_bps
    }

    pub fn peak_bps(&self) -> u64 {
        self.peak_bps
    }

    pub fn sustained_avg_bps(&self) -> u64 {
        let Some(&(end_t, end_b)) = self.points.last() else {
            return 0;
        };
        if end_t == 0 || end_b == 0 {
            return 0;
        }
        // Exclude initial TCP slow-start warmup when the phase ran long enough.
        if end_t >= WARMUP_MS + 1200 {
            if let Some(&(ws_t, ws_b)) = self.points.iter().find(|(t, _)| *t >= WARMUP_MS) {
                let dt = end_t.saturating_sub(ws_t);
                let db = end_b.saturating_sub(ws_b);
                if dt > 0 && db > 0 {
                    return (u128::from(db) * 1000 / u128::from(dt)).min(u128::from(u64::MAX))
                        as u64;
                }
            }
        }
        (u128::from(end_b) * 1000 / u128::from(end_t)).min(u128::from(u64::MAX)) as u64
    }
}

fn push_capped_sample(list: &mut Vec<SpeedTestSample>, sample: SpeedTestSample) {
    if list.len() >= MAX_HISTORY_SAMPLES {
        let keep = list
            .iter()
            .enumerate()
            .filter_map(|(i, s)| (i % 2 == 0).then_some(s.clone()))
            .collect::<Vec<_>>();
        *list = keep;
    }
    list.push(sample);
}

fn next_upload_chunk_size(observed_bps: u64, workers: usize, remaining: u64) -> u32 {
    let per_worker_bps = observed_bps / (workers.max(1) as u64);
    // Aim for ~0.5–1.0 s per POST so progress updates stay crisp and retries cheap.
    let target = if per_worker_bps == 0 {
        MIN_UPLOAD_PAYLOAD as u64
    } else {
        (per_worker_bps / 2).clamp(MIN_UPLOAD_PAYLOAD as u64, MAX_UPLOAD_PAYLOAD as u64)
    };
    target.min(remaining.max(1)).max(1).min(u32::MAX as u64) as u32
}

fn build_speedtest_config(
    source: Option<&Yaml>,
    data_root: &Path,
    dir: &Path,
    mixed_port: u16,
    controller_port: u16,
    secret: &str,
    target_node: Option<&str>,
    tun_active: bool,
    physical_interface: Option<&str>,
) -> Result<Yaml, String> {
    let mut root = serde_yaml::Mapping::new();
    root.insert(
        "mixed-port".into(),
        Yaml::Number(u64::from(mixed_port).into()),
    );
    root.insert(
        "external-controller".into(),
        Yaml::String(format!("127.0.0.1:{controller_port}")),
    );
    root.insert("secret".into(), Yaml::String(secret.to_string()));
    root.insert("allow-lan".into(), Yaml::Bool(false));
    root.insert("mode".into(), Yaml::String("rule".to_string()));
    root.insert("log-level".into(), Yaml::String("silent".to_string()));
    root.insert("geodata-mode".into(), Yaml::Bool(false));
    root.insert("geo-auto-update".into(), Yaml::Bool(false));
    root.insert("ipv6".into(), Yaml::Bool(false));

    let mut tun = serde_yaml::Mapping::new();
    tun.insert("enable".into(), Yaml::Bool(false));
    root.insert("tun".into(), Yaml::Mapping(tun));

    if tun_active {
        if let Some(iface) = physical_interface.map(str::trim).filter(|s| !s.is_empty()) {
            root.insert("interface-name".into(), Yaml::String(iface.to_string()));
        }
        let mut dns = serde_yaml::Mapping::new();
        dns.insert("enable".into(), Yaml::Bool(true));
        dns.insert("enhanced-mode".into(), Yaml::String("redir-host".into()));
        dns.insert("ipv6".into(), Yaml::Bool(false));
        dns.insert(
            "default-nameserver".into(),
            Yaml::Sequence(vec![
                Yaml::String("223.5.5.5".into()),
                Yaml::String("119.29.29.29".into()),
                Yaml::String("8.8.8.8".into()),
            ]),
        );
        dns.insert(
            "nameserver".into(),
            Yaml::Sequence(vec![
                Yaml::String("https://223.5.5.5/dns-query".into()),
                Yaml::String("https://doh.pub/dns-query".into()),
                Yaml::String("223.5.5.5".into()),
                Yaml::String("119.29.29.29".into()),
            ]),
        );
        root.insert("dns".into(), Yaml::Mapping(dns));
    }

    match target_node {
        None => {
            root.insert(
                "rules".into(),
                Yaml::Sequence(vec![Yaml::String("MATCH,DIRECT".into())]),
            );
        }
        Some(_node_name) => {
            let src = source.ok_or_else(|| "缺少可用的订阅配置，无法创建独立测速通道".to_string())?;
            for key in ["proxies", "hosts", "global-client-fingerprint"] {
                if let Some(val) = src.get(key) {
                    root.insert(Yaml::String(key.into()), val.clone());
                }
            }
            let mut candidate_names: Vec<String> = Vec::new();
            if let Some(proxies) = src.get("proxies").and_then(Yaml::as_sequence) {
                for node in proxies {
                    if let Some(name) = node.get("name").and_then(Yaml::as_str) {
                        if !candidate_names.iter().any(|x| x == name) {
                            candidate_names.push(name.to_string());
                        }
                    }
                }
            }
            let mut groups: Vec<Yaml> = Vec::new();
            if let Some(src_groups) = src.get("proxy-groups").and_then(Yaml::as_sequence) {
                for g in src_groups {
                    if let Some(name) = g.get("name").and_then(Yaml::as_str) {
                        if name == SELECTOR_GROUP {
                            continue;
                        }
                        if !candidate_names.iter().any(|x| x == name) {
                            candidate_names.push(name.to_string());
                        }
                    }
                    groups.push(g.clone());
                }
            }
            let providers = mirror_providers_into(src, data_root, dir)?;
            let mut selector = serde_yaml::Mapping::new();
            selector.insert("name".into(), Yaml::String(SELECTOR_GROUP.into()));
            selector.insert("type".into(), Yaml::String("select".into()));
            if candidate_names.is_empty() && providers.is_empty() {
                candidate_names.push("DIRECT".to_string());
            }
            if !candidate_names.is_empty() {
                selector.insert(
                    "proxies".into(),
                    Yaml::Sequence(candidate_names.into_iter().map(Yaml::String).collect()),
                );
            }
            if !providers.is_empty() {
                let uses: Vec<Yaml> = providers.keys().cloned().collect();
                selector.insert("use".into(), Yaml::Sequence(uses));
                root.insert("proxy-providers".into(), Yaml::Mapping(providers));
            }
            groups.push(Yaml::Mapping(selector));
            root.insert("proxy-groups".into(), Yaml::Sequence(groups));
            root.insert(
                "rules".into(),
                Yaml::Sequence(vec![Yaml::String(format!("MATCH,{SELECTOR_GROUP}"))]),
            );
        }
    }

    Ok(Yaml::Mapping(root))
}

fn select_and_verify_node(client: &ControllerClient, node_name: &str) -> Result<(), String> {
    if let Err(e) = client.select_proxy(SELECTOR_GROUP, node_name) {
        return Err(format!(
            "无法在独立通道中选中节点「{node_name}」（可能属于尚未缓存的远程提供者）：{e}"
        ));
    }
    let proxies = client
        .proxies()
        .map_err(|e| format!("读取独立通道节点列表失败：{e}"))?;
    let selected = proxies
        .proxies
        .get(SELECTOR_GROUP)
        .and_then(|v| v.get("now"))
        .and_then(|v| v.as_str());
    if selected != Some(node_name) {
        return Err(format!(
            "未在独立通道中找到目标节点「{node_name}」（当前回退为 {}）",
            selected.unwrap_or("空")
        ));
    }
    Ok(())
}

fn spawn_and_verify_channel(
    workflow: &Workflow,
    source: Option<&Yaml>,
    target_node: Option<&str>,
    tun_active: bool,
) -> Result<(EphemeralKernel, Option<String>), String> {
    let mut chosen_iface = if tun_active {
        aether_sys::physical_interface_name()
    } else {
        None
    };

    let attempt = |iface: Option<&str>| -> Result<EphemeralKernel, String> {
        let mixed_port = free_mixed_port().ok_or("没有可用的本地测速端口")?;
        let ctl_port = free_controller_port(mixed_port).ok_or("没有可用的控制器端口")?;
        let secret = new_secret();
        let dir = workflow.kernel.new_speedtest_dir();
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let config = match build_speedtest_config(
            source,
            &workflow.data_root,
            &dir,
            mixed_port,
            ctl_port,
            &secret,
            target_node,
            tun_active,
            iface,
        ) {
            Ok(cfg) => cfg,
            Err(e) => {
                let _ = std::fs::remove_dir_all(&dir);
                return Err(e);
            }
        };
        workflow
            .kernel
            .spawn_ephemeral_speedtest(&dir, &config, mixed_port, ctl_port, &secret)
    };

    let kernel = match attempt(chosen_iface.as_deref()) {
        Ok(k) => k,
        Err(first_err) if chosen_iface.is_some() => {
            chosen_iface = None;
            attempt(None).map_err(|_| first_err)?
        }
        Err(e) => return Err(e),
    };

    if let Some(node_name) = target_node {
        let client = kernel.client(Duration::from_secs(4))?;
        select_and_verify_node(&client, node_name)?;
    }

    Ok((kernel, chosen_iface))
}

fn resolve_profile_source(
    workflow: &Workflow,
    preferred_profile: Option<&str>,
) -> Result<(String, Yaml), String> {
    let profile_id = preferred_profile
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or_else(|| workflow.kernel.running_target().0)
        .or_else(|| {
            workflow
                .list_profiles()
                .ok()
                .and_then(|list| list.into_iter().find(|p| p.active).map(|p| p.id))
        })
        .ok_or_else(|| "当前没有可用的订阅配置".to_string())?;
    let (ver, doc) = proxy_preview::load_config(workflow, &profile_id)?;
    if ver.is_empty() || doc.is_null() {
        return Err("订阅配置尚未就绪，请先刷新订阅".to_string());
    }
    Ok((profile_id, doc))
}

fn resolve_live_exit_node(workflow: &Workflow) -> Option<String> {
    let proxies = workflow.kernel.list_proxies().ok()?;
    let mode = workflow.kernel.rule_mode().unwrap_or_else(|_| "rule".into());
    if mode == "direct" {
        return Some("DIRECT".to_string());
    }
    let start = if mode == "global" {
        "GLOBAL".to_string()
    } else {
        let mut best: Option<(usize, String)> = None;
        for (name, val) in &proxies {
            if name == "GLOBAL" {
                continue;
            }
            let kind = val.get("type").and_then(|v| v.as_str()).unwrap_or("");
            if kind != "Selector" {
                continue;
            }
            let count = val
                .get("all")
                .and_then(|v| v.as_array())
                .map(|a| a.len())
                .unwrap_or(0);
            if best.as_ref().map(|(c, _)| count > *c).unwrap_or(true) {
                best = Some((count, name.clone()));
            }
        }
        best.map(|(_, name)| name)?
    };
    let mut cur = start;
    for _ in 0..16 {
        let Some(entry) = proxies.get(&cur) else {
            break;
        };
        let Some(next) = entry.get("now").and_then(|v| v.as_str()) else {
            return Some(cur);
        };
        if next.is_empty() || next == cur {
            return Some(cur);
        }
        if proxies
            .get(next)
            .and_then(|v| v.get("all"))
            .and_then(|v| v.as_array())
            .is_none()
        {
            return Some(next.to_string());
        }
        cur = next.to_string();
    }
    Some(cur)
}

pub struct SpeedTestManager {
    state: Mutex<SpeedTestSnapshot>,
    cancel: Arc<AtomicBool>,
    seq: AtomicU64,
}

impl Default for SpeedTestManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SpeedTestManager {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(SpeedTestSnapshot::default()),
            cancel: Arc::new(AtomicBool::new(false)),
            seq: AtomicU64::new(0),
        }
    }

    pub fn snapshot(&self) -> SpeedTestSnapshot {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    fn update_and_emit<F>(
        &self,
        emit: &(dyn Fn(SpeedTestSnapshot) + Send + Sync),
        run_id: u64,
        mutate: F,
    ) where
        F: FnOnce(&mut SpeedTestSnapshot),
    {
        let snap = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.run_id != run_id {
                return;
            }
            mutate(&mut guard);
            guard.total_bytes = guard.down_bytes.saturating_add(guard.up_bytes);
            guard.clone()
        };
        emit(snap);
    }

    pub fn start(
        self: &Arc<Self>,
        workflow: Arc<Workflow>,
        req: SpeedTestRequest,
        emit: Arc<dyn Fn(SpeedTestSnapshot) + Send + Sync>,
    ) -> Result<SpeedTestSnapshot, String> {
        let endpoints = resolve_endpoints(&req)?;
        let (target_kind, initial_name) = match &req.target {
            SpeedTestTarget::CurrentExit { resolved_node } => (
                "current_exit".to_string(),
                resolved_node.clone().unwrap_or_else(|| "当前出口".to_string()),
            ),
            SpeedTestTarget::Node { name, .. } => {
                let trimmed = name.trim();
                if trimmed.is_empty() {
                    return Err("请选择要测速的节点".to_string());
                }
                ("node".to_string(), trimmed.to_string())
            }
            SpeedTestTarget::Direct => ("direct".to_string(), "本地直连".to_string()),
        };

        let initial_snap = {
            let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if guard.status.is_running() {
                return Err("已有测速正在进行，请先停止".to_string());
            }
            let run_id = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
            self.cancel.store(false, Ordering::SeqCst);
            *guard = SpeedTestSnapshot {
                run_id,
                status: SpeedTestStatus::Preparing,
                target_kind,
                target_name: initial_name,
                preset: req.preset,
                threads: req.threads,
                endpoint_label: endpoints.label.clone(),
                isolated_channel: true,
                progress: 4,
                started_at: Some(now_unix_secs()),
                ..SpeedTestSnapshot::default()
            };
            guard.clone()
        };

        emit(initial_snap.clone());

        let manager = Arc::clone(self);
        let cancel = Arc::clone(&self.cancel);
        let run_id = initial_snap.run_id;
        let emit_worker = Arc::clone(&emit);
        std::thread::Builder::new()
            .name("aether-speedtest".to_string())
            .spawn(move || {
                manager.run_worker(run_id, workflow, req, endpoints, cancel, emit_worker);
            })
            .map_err(|e| {
                let msg = format!("无法启动测速线程：{e}");
                self.update_and_emit(emit.as_ref(), run_id, |s| {
                    s.status = SpeedTestStatus::Error;
                    s.error = Some(msg.clone());
                    s.finished_at = Some(now_unix_secs());
                });
                msg
            })?;

        Ok(initial_snap)
    }

    fn run_worker(
        &self,
        run_id: u64,
        workflow: Arc<Workflow>,
        req: SpeedTestRequest,
        endpoints: ResolvedEndpoints,
        cancel: Arc<AtomicBool>,
        emit: Arc<dyn Fn(SpeedTestSnapshot) + Send + Sync>,
    ) {
        let limits = req.preset.config();
        let tun_active = workflow.kernel.active_kernel() == ActiveKernel::Tun;

        let outcome = self.execute_phases(run_id, &workflow, &req, &endpoints, limits, tun_active, &cancel, &emit);
        match outcome {
            Ok(()) => {
                if cancel.load(Ordering::Relaxed) {
                    self.update_and_emit(emit.as_ref(), run_id, |s| {
                        s.status = SpeedTestStatus::Cancelled;
                        s.progress = 100;
                        s.down_current_bps = 0;
                        s.up_current_bps = 0;
                        s.finished_at = Some(now_unix_secs());
                    });
                } else {
                    self.update_and_emit(emit.as_ref(), run_id, |s| {
                        s.status = SpeedTestStatus::Done;
                        s.progress = 100;
                        s.down_current_bps = 0;
                        s.up_current_bps = 0;
                        s.finished_at = Some(now_unix_secs());
                    });
                }
            }
            Err(err) => {
                if cancel.load(Ordering::Relaxed) {
                    self.update_and_emit(emit.as_ref(), run_id, |s| {
                        s.status = SpeedTestStatus::Cancelled;
                        s.progress = 100;
                        s.down_current_bps = 0;
                        s.up_current_bps = 0;
                        s.finished_at = Some(now_unix_secs());
                    });
                } else {
                    self.update_and_emit(emit.as_ref(), run_id, |s| {
                        s.status = SpeedTestStatus::Error;
                        s.down_current_bps = 0;
                        s.up_current_bps = 0;
                        s.error = Some(err);
                        s.finished_at = Some(now_unix_secs());
                    });
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_phases(
        &self,
        run_id: u64,
        workflow: &Workflow,
        req: &SpeedTestRequest,
        endpoints: &ResolvedEndpoints,
        limits: PresetLimits,
        tun_active: bool,
        cancel: &AtomicBool,
        emit: &Arc<dyn Fn(SpeedTestSnapshot) + Send + Sync>,
    ) -> Result<(), String> {
        let (source_opt, target_node_opt, display_name) = match &req.target {
            SpeedTestTarget::Direct => (None, None, "本地直连".to_string()),
            SpeedTestTarget::Node { name, profile_id } => {
                let target_name = name.trim().to_string();
                let (_pid, doc) = resolve_profile_source(workflow, profile_id.as_deref())?;
                (Some(doc), Some(target_name.clone()), target_name)
            }
            SpeedTestTarget::CurrentExit { resolved_node } => {
                let live_node = resolved_node
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| resolve_live_exit_node(workflow))
                    .ok_or_else(|| "当前没有正在运行的出口节点，请先连接或改选「指定节点」".to_string())?;
                if live_node.eq_ignore_ascii_case("DIRECT") {
                    (None, None, "当前出口（直连）".to_string())
                } else {
                    let (_pid, doc) = resolve_profile_source(workflow, None)?;
                    (Some(doc), Some(live_node.clone()), live_node)
                }
            }
        };

        self.update_and_emit(emit.as_ref(), run_id, |s| {
            s.target_name = display_name.clone();
            s.progress = 8;
        });

        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        // Direct baseline when TUN is off does not need a mihomo child at all.
        let need_ephemeral = target_node_opt.is_some() || tun_active;
        let (_ephemeral_guard, proxy_addr, physical_iface) = if need_ephemeral {
            let (ephemeral, iface) = spawn_and_verify_channel(
                workflow,
                source_opt.as_ref(),
                target_node_opt.as_deref(),
                tun_active,
            )?;
            let proxy = format!("127.0.0.1:{}", ephemeral.mixed_port);
            (Some(ephemeral), Some(proxy), iface)
        } else {
            (None, None, None)
        };

        self.update_and_emit(emit.as_ref(), run_id, |s| {
            s.status = SpeedTestStatus::Ping;
            s.physical_interface = physical_iface.clone();
            s.isolated_channel = need_ephemeral;
            s.progress = 12;
        });

        // 1) Ping & jitter phase (1 warmup + N measured probes).
        let getter = WinHttpGet;
        let proxy_ref = proxy_addr.as_deref();
        let _ = getter.stream_download_discard(
            &endpoints.ping_url,
            &[],
            5_000,
            64 * 1024,
            proxy_ref,
            cancel,
            &mut |_| false,
        );
        let mut ping_samples = Vec::with_capacity(limits.ping_rounds);
        for round in 0..limits.ping_rounds {
            if cancel.load(Ordering::Relaxed) {
                return Ok(());
            }
            let t0 = Instant::now();
            let res = getter.stream_download_discard(
                &endpoints.ping_url,
                &[],
                5_000,
                16 * 1024,
                proxy_ref,
                cancel,
                &mut |_| false,
            );
            if let Ok((status, _)) = res {
                if (200..400).contains(&status) {
                    ping_samples.push(t0.elapsed().as_millis().min(u64::MAX as u128) as u64);
                }
            }
            let (ping_ms, jitter_ms) = compute_ping_stats(&ping_samples);
            let prog = 12 + (((round + 1) * 13) / limits.ping_rounds) as u8;
            self.update_and_emit(emit.as_ref(), run_id, |s| {
                s.ping_samples = ping_samples.clone();
                s.ping_ms = ping_ms;
                s.jitter_ms = jitter_ms;
                s.progress = prog;
            });
        }

        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }

        // 2) Download phase (multi-stream or single-stream).
        self.update_and_emit(emit.as_ref(), run_id, |s| {
            s.status = SpeedTestStatus::Download;
            s.progress = 26;
        });

        let down_workers = match req.threads {
            SpeedTestThreads::Single => 1,
            SpeedTestThreads::Multi => limits.down_workers,
        };
        let down_bytes = self.run_download_phase(
            run_id,
            &endpoints.down_url,
            proxy_ref,
            down_workers,
            limits.max_duration,
            limits.down_max_bytes,
            cancel,
            emit,
        )?;
        if cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if down_bytes == 0 {
            return Err("下行测速未收到任何数据，请检查节点连通性或更换测速源".to_string());
        }

        // 3) Upload phase (optional for custom download-only endpoints).
        let Some(up_url) = endpoints.up_url.as_deref() else {
            self.update_and_emit(emit.as_ref(), run_id, |s| {
                s.upload_skipped_reason =
                    Some("当前自定义测速源未配置上行地址，已跳过上行测速".to_string());
                s.progress = 98;
            });
            return Ok(());
        };

        self.update_and_emit(emit.as_ref(), run_id, |s| {
            s.status = SpeedTestStatus::Upload;
            s.down_current_bps = 0;
            s.progress = 64;
        });

        let up_workers = match req.threads {
            SpeedTestThreads::Single => 1,
            SpeedTestThreads::Multi => limits.up_workers,
        };
        let up_bytes = self.run_upload_phase(
            run_id,
            up_url,
            proxy_ref,
            up_workers,
            limits.max_duration,
            limits.up_max_bytes,
            cancel,
            emit,
        )?;
        if !cancel.load(Ordering::Relaxed) && up_bytes == 0 {
            self.update_and_emit(emit.as_ref(), run_id, |s| {
                s.upload_skipped_reason =
                    Some("上行测速未能成功发送数据（可能受测速源限制）".to_string());
            });
        }
        // `_ephemeral_guard` drops here, killing the isolated mihomo child and
        // deleting its temp directory before `Done` is emitted.
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_download_phase(
        &self,
        run_id: u64,
        url: &str,
        proxy: Option<&str>,
        workers: usize,
        max_duration: Duration,
        max_bytes: u64,
        cancel: &AtomicBool,
        emit: &Arc<dyn Fn(SpeedTestSnapshot) + Send + Sync>,
    ) -> Result<u64, String> {
        let phase_stop = AtomicBool::new(false);
        let total = AtomicU64::new(0);
        let first_err: Mutex<Option<String>> = Mutex::new(None);
        let started = Instant::now();
        let deadline = started + max_duration;

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let getter = WinHttpGet;
                    while !phase_stop.load(Ordering::Relaxed)
                        && !cancel.load(Ordering::Relaxed)
                        && Instant::now() < deadline
                    {
                        let cur = total.load(Ordering::Relaxed);
                        if cur >= max_bytes {
                            phase_stop.store(true, Ordering::Relaxed);
                            break;
                        }
                        let budget = max_bytes - cur;
                        let res = getter.stream_download_discard(
                            url,
                            &[],
                            6_000,
                            budget,
                            proxy,
                            cancel,
                            &mut |chunk| {
                                let new_total = total.fetch_add(chunk, Ordering::Relaxed) + chunk;
                                if new_total >= max_bytes {
                                    phase_stop.store(true, Ordering::Relaxed);
                                    return false;
                                }
                                !phase_stop.load(Ordering::Relaxed)
                                    && !cancel.load(Ordering::Relaxed)
                                    && Instant::now() < deadline
                            },
                        );
                        match res {
                            Ok((status, _)) if (200..400).contains(&status) || status == 0 => {}
                            Ok((status, _)) => {
                                let mut slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(format!("测速源返回 HTTP {status}"));
                                }
                                break;
                            }
                            Err(e) => {
                                let mut slot = first_err.lock().unwrap_or_else(|e| e.into_inner());
                                if slot.is_none() {
                                    *slot = Some(e);
                                }
                                break;
                            }
                        }
                    }
                });
            }

            let mut tracker = ThroughputTracker::new();
            let max_ms = max_duration.as_millis().max(1) as u64;
            while !phase_stop.load(Ordering::Relaxed)
                && !cancel.load(Ordering::Relaxed)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(SAMPLE_TICK_MS));
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let bytes = total.load(Ordering::Relaxed);
                let sample = tracker.record(elapsed_ms, bytes);
                let time_frac = (elapsed_ms as f64 / max_ms as f64).min(1.0);
                let byte_frac = (bytes as f64 / max_bytes.max(1) as f64).min(1.0);
                let prog = 26 + (time_frac.max(byte_frac) * 36.0) as u8;
                self.update_and_emit(emit.as_ref(), run_id, |s| {
                    s.down_bytes = bytes;
                    s.down_duration_ms = elapsed_ms;
                    s.down_current_bps = tracker.current_bps();
                    s.down_peak_bps = tracker.peak_bps();
                    s.down_avg_bps = tracker.sustained_avg_bps();
                    s.progress = prog;
                    push_capped_sample(&mut s.down_samples, sample);
                });
                if bytes >= max_bytes {
                    break;
                }
            }
            phase_stop.store(true, Ordering::Relaxed);
        });

        let final_elapsed = started.elapsed().as_millis() as u64;
        let final_bytes = total.load(Ordering::Relaxed);
        self.update_and_emit(emit.as_ref(), run_id, |s| {
            if final_elapsed > 0 && final_bytes > 0 {
                let fallback_avg = (u128::from(final_bytes) * 1000 / u128::from(final_elapsed))
                    .min(u128::from(u64::MAX)) as u64;
                let avg = if s.down_avg_bps > 0 {
                    s.down_avg_bps
                } else {
                    fallback_avg
                };
                s.down_bytes = final_bytes;
                s.down_duration_ms = final_elapsed;
                s.down_avg_bps = avg;
                s.down_peak_bps = s.down_peak_bps.max(avg);
                s.down_current_bps = 0;
            }
        });
        if final_bytes == 0 && !cancel.load(Ordering::Relaxed) {
            if let Some(err) = first_err.into_inner().unwrap_or(None) {
                return Err(format!("下行测速失败：{err}"));
            }
        }
        Ok(final_bytes)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_upload_phase(
        &self,
        run_id: u64,
        url: &str,
        proxy: Option<&str>,
        workers: usize,
        max_duration: Duration,
        max_bytes: u64,
        cancel: &AtomicBool,
        emit: &Arc<dyn Fn(SpeedTestSnapshot) + Send + Sync>,
    ) -> Result<u64, String> {
        let phase_stop = AtomicBool::new(false);
        let total = AtomicU64::new(0);
        let observed_bps = AtomicU64::new(0);
        let started = Instant::now();
        let deadline = started + max_duration;

        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| {
                    let getter = WinHttpGet;
                    while !phase_stop.load(Ordering::Relaxed)
                        && !cancel.load(Ordering::Relaxed)
                        && Instant::now() < deadline
                    {
                        let cur = total.load(Ordering::Relaxed);
                        if cur >= max_bytes {
                            phase_stop.store(true, Ordering::Relaxed);
                            break;
                        }
                        let payload_bytes = next_upload_chunk_size(
                            observed_bps.load(Ordering::Relaxed),
                            workers,
                            max_bytes - cur,
                        );
                        let res = getter.stream_upload_random(
                            url,
                            &[],
                            6_000,
                            payload_bytes,
                            proxy,
                            cancel,
                            &mut |written| {
                                let new_total = total.fetch_add(written, Ordering::Relaxed) + written;
                                if new_total >= max_bytes {
                                    phase_stop.store(true, Ordering::Relaxed);
                                    return false;
                                }
                                !phase_stop.load(Ordering::Relaxed)
                                    && !cancel.load(Ordering::Relaxed)
                                    && Instant::now() < deadline
                            },
                        );
                        match res {
                            Ok((status, _)) if (200..400).contains(&status) || status == 0 => {}
                            Ok(_) | Err(_) => break,
                        }
                    }
                });
            }

            let mut tracker = ThroughputTracker::new();
            let max_ms = max_duration.as_millis().max(1) as u64;
            while !phase_stop.load(Ordering::Relaxed)
                && !cancel.load(Ordering::Relaxed)
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(SAMPLE_TICK_MS));
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let bytes = total.load(Ordering::Relaxed);
                let sample = tracker.record(elapsed_ms, bytes);
                observed_bps.store(tracker.current_bps(), Ordering::Relaxed);
                let time_frac = (elapsed_ms as f64 / max_ms as f64).min(1.0);
                let byte_frac = (bytes as f64 / max_bytes.max(1) as f64).min(1.0);
                let prog = 64 + (time_frac.max(byte_frac) * 34.0) as u8;
                self.update_and_emit(emit.as_ref(), run_id, |s| {
                    s.up_bytes = bytes;
                    s.up_duration_ms = elapsed_ms;
                    s.up_current_bps = tracker.current_bps();
                    s.up_peak_bps = tracker.peak_bps();
                    s.up_avg_bps = tracker.sustained_avg_bps();
                    s.progress = prog;
                    push_capped_sample(&mut s.up_samples, sample);
                });
                if bytes >= max_bytes {
                    break;
                }
            }
            phase_stop.store(true, Ordering::Relaxed);
        });

        let final_elapsed = started.elapsed().as_millis() as u64;
        let final_bytes = total.load(Ordering::Relaxed);
        self.update_and_emit(emit.as_ref(), run_id, |s| {
            if final_elapsed > 0 && final_bytes > 0 {
                let fallback_avg = (u128::from(final_bytes) * 1000 / u128::from(final_elapsed))
                    .min(u128::from(u64::MAX)) as u64;
                let avg = if s.up_avg_bps > 0 {
                    s.up_avg_bps
                } else {
                    fallback_avg
                };
                s.up_bytes = final_bytes;
                s.up_duration_ms = final_elapsed;
                s.up_avg_bps = avg;
                s.up_peak_bps = s.up_peak_bps.max(avg);
                s.up_current_bps = 0;
            }
        });
        Ok(final_bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_speedtest_config_isolates_target_node_and_disables_tun() {
        let source: Yaml = serde_yaml::from_str(
            r#"
proxies:
  - {name: node-hk, type: ss, server: 1.2.3.4, port: 443}
  - {name: node-jp, type: ss, server: 5.6.7.8, port: 443}
proxy-groups:
  - {name: Main, type: select, proxies: [node-hk, node-jp]}
"#,
        )
        .unwrap();
        let dir = std::env::temp_dir().join(format!("aether-st-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = build_speedtest_config(
            Some(&source),
            &dir,
            &dir,
            18891,
            18892,
            "secret-hex",
            Some("node-jp"),
            false,
            None,
        )
        .unwrap();
        assert_eq!(cfg["mixed-port"].as_u64(), Some(18891));
        assert_eq!(cfg["tun"]["enable"].as_bool(), Some(false));
        assert_eq!(cfg["geodata-mode"].as_bool(), Some(false));
        assert!(cfg.get("interface-name").is_none());
        assert_eq!(
            cfg["rules"].as_sequence().unwrap()[0].as_str(),
            Some("MATCH,__aether_speedtest__")
        );
        let groups = cfg["proxy-groups"].as_sequence().unwrap();
        let selector = groups
            .iter()
            .find(|g| g["name"].as_str() == Some(SELECTOR_GROUP))
            .unwrap();
        let members: Vec<&str> = selector["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(members.contains(&"node-hk"));
        assert!(members.contains(&"node-jp"));
        assert!(members.contains(&"Main"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_speedtest_config_injects_physical_interface_and_dns_when_tun_active() {
        let dir = std::env::temp_dir().join(format!("aether-st-tun-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = build_speedtest_config(
            None,
            &dir,
            &dir,
            18901,
            18902,
            "secret-hex",
            None,
            true,
            Some("WLAN"),
        )
        .unwrap();
        assert_eq!(cfg["interface-name"].as_str(), Some("WLAN"));
        assert_eq!(cfg["dns"]["enable"].as_bool(), Some(true));
        assert_eq!(cfg["dns"]["enhanced-mode"].as_str(), Some("redir-host"));
        assert_eq!(
            cfg["rules"].as_sequence().unwrap()[0].as_str(),
            Some("MATCH,DIRECT")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compute_ping_stats_handles_empty_single_and_multi() {
        assert_eq!(compute_ping_stats(&[]), (None, None));
        assert_eq!(compute_ping_stats(&[42]), (Some(42.0), Some(0.0)));
        assert_eq!(compute_ping_stats(&[40, 60, 50, 70]), (Some(55.0), Some(16.7)));
    }

    #[test]
    fn throughput_tracker_excludes_warmup_and_computes_sliding_peak() {
        let mut t = ThroughputTracker::new();
        // Warmup slow-start (0..800ms): 400 KB/s
        t.record(200, 80_000);
        t.record(400, 160_000);
        t.record(800, 320_000);
        // Sustained 10 MB/s from 800ms to 2800ms
        t.record(1000, 2_320_000);
        t.record(1400, 6_320_000);
        t.record(1800, 10_320_000);
        t.record(2800, 20_320_000);
        let avg = t.sustained_avg_bps();
        assert!(
            (9_500_000..=10_500_000).contains(&avg),
            "expected sustained avg ~10 MB/s, got {avg}"
        );
        assert!(t.peak_bps() >= 9_500_000);
    }

    #[test]
    fn validate_custom_endpoints_rejects_bad_scheme_and_allows_download_only() {
        let bad = SpeedTestRequest {
            target: SpeedTestTarget::Direct,
            preset: SpeedTestPreset::Light,
            threads: SpeedTestThreads::Multi,
            endpoint_kind: SpeedTestEndpointKind::Custom,
            custom_down_url: Some("ftp://example.com/file".into()),
            custom_up_url: None,
        };
        assert!(resolve_endpoints(&bad).is_err());

        let dl_only = SpeedTestRequest {
            target: SpeedTestTarget::Direct,
            preset: SpeedTestPreset::Light,
            threads: SpeedTestThreads::Multi,
            endpoint_kind: SpeedTestEndpointKind::Custom,
            custom_down_url: Some("https://example.com/test.bin".into()),
            custom_up_url: Some("   ".into()),
        };
        let ep = resolve_endpoints(&dl_only).unwrap();
        assert_eq!(ep.down_url, "https://example.com/test.bin");
        assert!(ep.up_url.is_none());
    }
}
