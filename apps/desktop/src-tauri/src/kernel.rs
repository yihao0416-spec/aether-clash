//! mihomo sidecar manager: process lifecycle, G1–G5 gates, staging mirror
//! verification and rollback.
//!
//! Flow of [`KernelManager::apply_candidate`] (architecture proposal §3.5 ①⑦⑧⑨):
//!
//! 1. **G1** — `mihomo -t -d <data_root> -f <candidate final.yaml>`.
//! 2. **Staging** — mirror local files into `runtime/staging-<id>/`, derive the
//!    staging config (whitelist diff), run `-t -d staging`, spawn, wait for
//!    `/version` (G2) and check nodes are loaded (G3); kill + delete staging dir.
//! 3. **Commit pointer** — `state.json = {active: new, last_good: old}`.
//! 4. **Main kernel** — reload (`PUT /configs?force=true`) or (re)start, then
//!    re-verify G2 + G3 + G4 (TCP connect to the mixed port).
//! 5. **G5** — `state.json = {active: new, last_good: new}`.
//! 6. Any failure → roll back to `last_good`, re-verify, and if that also fails
//!    stop the kernel and enter `Failed`.

use std::collections::BTreeMap;
use std::io::Write;
use std::net::{TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use aether_core::controller::{ControllerClient, ProxiesResponse};
use aether_core::hash::sha256_hex;
use aether_core::profile::render::{detect_kind, SourceKind};
use aether_core::profile::staging::{
    build_plan, derive_staging_config, validate_whitelist, StagingPorts,
};
use aether_core::profile::store::{StatePointer, VersionId, VersionStore};
use aether_core::state::{KernelMachine, KernelState};
use aether_core::CoreError;
use serde::Serialize;
use serde_yaml::Value as Yaml;

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Result of a gate, surfaced to the UI / diagnostics.
#[derive(Debug, Clone, Serialize)]
pub struct GateReport {
    pub gate: &'static str,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ApplyOutcome {
    pub ok: bool,
    pub version: Option<String>,
    pub gates: Vec<GateReport>,
    pub error: Option<String>,
    /// `true` when the rollback itself failed: the kernel was stopped,
    /// `last_good` cleared and the caller must restore the system proxy.
    #[serde(default)]
    pub rollback_failed: bool,
}

/// Outcome of the rollback path (see `rollback_after_failure`).
struct RollbackResult {
    /// `true` → restore the system proxy (ownership-checked) and report Failed.
    failed: bool,
    note: String,
}

/// Hooks that let the kernel manager drive the helper-owned TUN kernel without
/// depending on `aether-sys` / `AppState` (avoids a cyclic module dependency).
pub struct TunHooks {
    /// Start the helper with the TUN config derived from `final_yaml_path`
    /// (the candidate version's `final.yaml`, or the rollback version's);
    /// returns the controller `(port, secret)` plus the kernel PID reported by
    /// the helper at start time. The PID is cached here so `runtime_metrics`
    /// never has to do a blocking named-pipe round-trip on the UI thread.
    pub start: Arc<dyn Fn(&Path) -> Result<(u16, String, Option<u32>), String> + Send + Sync>,
    /// Stop the helper kernel.
    pub stop: Arc<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// RAII guard marking "a transition is in progress": the background monitor
/// skips its health check while any guard is alive, so an intentional stop or
/// restart is never mistaken for an unexpected kernel exit.
pub struct TransitionGuard<'a>(&'a AtomicUsize);

impl Drop for TransitionGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

fn free_port() -> Option<u16> {
    TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok().map(|a| a.port()))
}

/// Returns `true` when `port` can be bound on both TCP and UDP on loopback.
///
/// mihomo's `mixed-port` listens on both TCP (HTTP/SOCKS5) and UDP (SOCKS5
/// ASSOCIATE). On Windows with Hyper-V/WSL, ephemeral ports inside UDP
/// exclusion ranges can succeed on TCP bind while failing on UDP bind.
pub fn mixed_port_is_free(port: u16) -> bool {
    if port == 0 {
        return false;
    }
    let Ok(tcp) = TcpListener::bind(("127.0.0.1", port)) else {
        return false;
    };
    let udp_ok = UdpSocket::bind(("127.0.0.1", port)).is_ok();
    drop(tcp);
    udp_ok
}

/// Pick a free port suitable for mihomo's `mixed-port` (free on both TCP and UDP).
///
/// Prefers `17890..=17990` first so it stays outside Windows' dynamic ephemeral
/// range (`49152..65535`), where Hyper-V/WSL frequently reserve UDP exclusions.
pub fn free_mixed_port() -> Option<u16> {
    for port in 17890..=17990 {
        if mixed_port_is_free(port) {
            return Some(port);
        }
    }
    for _ in 0..64 {
        let Ok(tcp) = TcpListener::bind(("127.0.0.1", 0)) else {
            continue;
        };
        let Ok(addr) = tcp.local_addr() else {
            continue;
        };
        let port = addr.port();
        if UdpSocket::bind(("127.0.0.1", port)).is_ok() {
            return Some(port);
        }
    }
    None
}

/// Pick `preferred` when it is free on both TCP and UDP, otherwise a free
/// Clash-adjacent port (`7890..=7910`), otherwise [`free_mixed_port`].
///
/// The mixed port is sticky (the system-proxy snapshot points at it), so
/// callers pass the port the kernel used last; `7890` on a first start.
pub fn pick_mixed_port(preferred: u16) -> u16 {
    if mixed_port_is_free(preferred) {
        return preferred;
    }
    for port in 7890..=7910 {
        if port != preferred && mixed_port_is_free(port) {
            return port;
        }
    }
    free_mixed_port().unwrap_or(preferred)
}

/// Per-session controller secret from the OS CSPRNG (32 random bytes → 64 hex
/// characters). On Windows `BCryptGenRandom` is used. The clock/pid hash is
/// only a last-resort fallback on non-Windows targets.
fn random_secret() -> String {
    #[cfg(windows)]
    if let Some(bytes) = aether_sys::os_random_32() {
        return hex_of(&bytes);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let counter = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = format!("{now}-{}-{counter}", std::process::id());
    sha256_hex(seed.as_bytes())
}

fn hex_of(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Public wrapper so other modules (TUN config) can mint a controller secret.
pub fn new_secret() -> String {
    random_secret()
}

fn new_session_id() -> String {
    let n = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("s{}-{n}", std::process::id())
}

#[cfg(windows)]
fn no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
fn no_window(_cmd: &mut Command) {}

/// A spawned mihomo process with a helper to kill it.
struct KernelProcess {
    child: Child,
    controller_port: u16,
    secret: String,
    /// Wall-clock start of this kernel instance (for the dashboard uptime).
    started_at: Instant,
    /// Binary this process was actually spawned from. Recorded so a kernel
    /// update can verify that the *running* process is the new version, not
    /// just that `KernelManager::kernel_exe` was swapped.
    exe: PathBuf,
}

impl KernelProcess {
    fn is_alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for KernelProcess {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Which kernel instance is actually serving traffic right now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveKernel {
    /// No kernel is running.
    None,
    /// The desktop sidecar process (owned by this process).
    Sidecar,
    /// The helper-owned TUN kernel (owned by `aether-service`).
    Tun,
}

/// The kernel manager owned by the Tauri app state.
pub struct KernelManager {
    pub data_root: PathBuf,
    /// Path of the `mihomo` binary to spawn. Behind an `RwLock` so a kernel
    /// update can swap in the new version without rebuilding `AppState`; the
    /// readers are short (`Command::new(...)`), never held across a spawn.
    kernel_exe: RwLock<PathBuf>,
    machine: Mutex<KernelMachine>,
    process: Mutex<Option<KernelProcess>>,
    /// Last successfully applied profile id (drives TUN config selection).
    active_profile: Mutex<Option<String>>,
    /// Profile id the kernel is currently serving (used to decide "same content").
    running_profile: Mutex<Option<String>>,
    /// Version id the kernel is currently serving.
    running_version: Mutex<Option<VersionId>>,
    pub mixed_port: Mutex<u16>,
    /// Controller endpoint of the helper-owned TUN kernel (when TUN is active).
    external_controller: Mutex<Option<(u16, String)>>,
    /// When the helper-owned TUN kernel endpoint was registered (for uptime).
    external_started: Mutex<Option<Instant>>,
    /// PID of the helper-owned TUN kernel, captured when the helper reported
    /// the kernel running. Read by `runtime_metrics` without any IPC.
    external_pid: Mutex<Option<u32>>,
    /// `> 0` while an intentional transition is in progress (see `TransitionGuard`).
    transitions: AtomicUsize,
    tun_hooks: Mutex<Option<TunHooks>>,
    /// Remembered outbound mode (`rule` | `global` | `direct`) injected on every start.
    desired_rule_mode: RwLock<String>,
    /// Remembered manual node selections per profile (`profile_id` -> `group` -> `member`).
    desired_selections: Mutex<BTreeMap<String, BTreeMap<String, String>>>,
}

/// Canonical GeoIP / GeoSite database filenames used by mihomo.
const GEO_DB_NAMES: [&str; 5] = [
    "geoip.metadb",
    "geosite.dat",
    "geoip.dat",
    "Country.mmdb",
    "ASN.mmdb",
];

/// Ignore placeholder/truncated files when seeding GeoIP / GeoSite databases.
const MIN_GEO_DB_BYTES: u64 = 1024;

fn normalized_dir_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

fn default_geo_search_dirs(target_dir: &Path) -> Vec<PathBuf> {
    let target_key = normalized_dir_key(target_dir);
    let mut dirs = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut push = |p: PathBuf| {
        if !p.is_dir() {
            return;
        }
        let key = normalized_dir_key(&p);
        if key == target_key || !seen.insert(key) {
            return;
        }
        dirs.push(p);
    };

    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        push(exe_dir.join("data"));
        if let Some(parent) = exe_dir.parent() {
            push(parent.join("data"));
        }
    }

    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            let base = PathBuf::from(appdata);
            for rel in [
                "com.follow\\clash",
                "FlClash",
                "flclash",
                "io.github.clash-verge-rev.clash-verge-rev",
                "io.github.clash-verge-rev.clash-verge",
                "clash-verge",
                "Clash Verge",
                "mihomo-party",
                "Mihomo Party",
                "clash-nyanpasu",
                "Clash Nyanpasu",
                "sparkle",
                "Sparkle",
                "Clash for Windows",
            ] {
                push(base.join(rel));
            }
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
            push(PathBuf::from(local).join("AetherClash"));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            let cfg = PathBuf::from(profile).join(".config");
            push(cfg.join("mihomo"));
            push(cfg.join("clash"));
        }
    }

    #[cfg(not(windows))]
    {
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            let cfg = PathBuf::from(home).join(".config");
            for rel in [
                "mihomo",
                "clash",
                "clash-verge",
                "io.github.clash-verge-rev.clash-verge-rev",
                "com.follow/clash",
                "mihomo-party",
            ] {
                push(cfg.join(rel));
            }
        }
    }

    dirs
}

fn find_geo_source_in_dir(dir: &Path, target_name: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(dir).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.eq_ignore_ascii_case(target_name) {
            continue;
        }
        let path = entry.path();
        let meta = std::fs::metadata(&path).ok()?;
        if meta.is_file() && meta.len() >= MIN_GEO_DB_BYTES {
            return Some(path);
        }
    }
    None
}

/// Seed missing GeoIP / GeoSite databases into `target_dir` from `search_dirs`
/// (case-insensitive filename match, atomic copy). Returns the number of files
/// copied into `target_dir`.
pub fn ensure_geo_databases_from(target_dir: &Path, search_dirs: &[PathBuf]) -> usize {
    let _ = std::fs::create_dir_all(target_dir);
    let mut copied = 0usize;
    for name in GEO_DB_NAMES {
        let dst = target_dir.join(name);
        if let Ok(meta) = std::fs::metadata(&dst) {
            if meta.is_file() && meta.len() >= MIN_GEO_DB_BYTES {
                continue;
            }
        }
        let Some(src) = search_dirs
            .iter()
            .find_map(|d| find_geo_source_in_dir(d, name))
        else {
            continue;
        };
        let tmp = target_dir.join(format!("{name}.seed.tmp"));
        if std::fs::copy(&src, &tmp).is_ok() {
            if std::fs::rename(&tmp, &dst).is_ok() {
                copied += 1;
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
    }
    copied
}

/// Seed missing GeoIP / GeoSite databases into `target_dir` from known local
/// portable data roots and installed Clash-compatible VPN clients.
pub fn ensure_geo_databases(target_dir: &Path) -> usize {
    let dirs = default_geo_search_dirs(target_dir);
    ensure_geo_databases_from(target_dir, &dirs)
}

fn truncate_long_urls(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(idx) = rest.find("http://").or_else(|| rest.find("https://")) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | '>' | ']'))
            .unwrap_or(after.len());
        let url = &after[..end];
        if url.chars().count() > 64 {
            for ch in url.chars().take(63) {
                out.push(ch);
            }
            out.push('…');
        } else {
            out.push_str(url);
        }
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

/// Produce a concise, user-friendly error summary from `mihomo -t` output.
pub(crate) fn summarize_mihomo_error(raw: &str) -> String {
    let low = raw.to_ascii_lowercase();
    let geo_download_failed = low.contains("can't initial geoip")
        || low.contains("can't download mmdb")
        || low.contains("can't download geosite")
        || (low.contains("geoip.metadb")
            && (low.contains("timeout")
                || low.contains("eof")
                || low.contains("connection")
                || low.contains("no such host")));
    if geo_download_failed {
        return "缺少 GeoIP/GeoSite 数据库（geoip.metadb），直连 GitHub 下载超时。请将 geoip.metadb 放入数据目录，或在可直连 GitHub 的网络环境下重试。".to_string();
    }

    let cleaned_lines: Vec<String> = raw
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(truncate_long_urls)
        .collect();
    let picked: Vec<String> = cleaned_lines
        .iter()
        .rev()
        .filter(|l| {
            let ll = l.to_ascii_lowercase();
            ll.contains("level=error") || ll.contains("level=fatal") || ll.contains("failed")
        })
        .take(3)
        .cloned()
        .collect();
    let chosen: Vec<String> = if picked.is_empty() {
        cleaned_lines.into_iter().rev().take(3).collect()
    } else {
        picked
    };
    let joined = chosen.into_iter().rev().collect::<Vec<_>>().join(" | ");
    if joined.chars().count() > 280 {
        let mut s: String = joined.chars().take(279).collect();
        s.push('…');
        s
    } else {
        joined
    }
}

impl KernelManager {
    pub fn new(data_root: PathBuf, kernel_exe: PathBuf) -> Self {
        KernelManager {
            data_root,
            kernel_exe: RwLock::new(kernel_exe),
            machine: Mutex::new(KernelMachine::new()),
            process: Mutex::new(None),
            active_profile: Mutex::new(None),
            running_profile: Mutex::new(None),
            running_version: Mutex::new(None),
            mixed_port: Mutex::new(7890),
            external_controller: Mutex::new(None),
            external_started: Mutex::new(None),
            external_pid: Mutex::new(None),
            transitions: AtomicUsize::new(0),
            tun_hooks: Mutex::new(None),
            desired_rule_mode: RwLock::new("rule".to_string()),
            desired_selections: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn set_desired_rule_mode(&self, mode: &str) {
        let norm = crate::prefs::normalize_rule_mode(mode);
        *self
            .desired_rule_mode
            .write()
            .unwrap_or_else(|p| p.into_inner()) = norm.to_string();
    }

    pub fn desired_rule_mode(&self) -> String {
        self.desired_rule_mode
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn load_saved_selections(&self, map: BTreeMap<String, BTreeMap<String, String>>) {
        *self
            .desired_selections
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = map;
    }

    pub fn record_selection(&self, profile_id: &str, group: &str, member: &str) {
        let mut guard = self
            .desired_selections
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        guard
            .entry(profile_id.to_string())
            .or_default()
            .insert(group.to_string(), member.to_string());
    }

    /// Re-apply remembered outbound mode and manual `Selector` node choices
    /// for `profile_id` after the kernel starts/restarts. Non-fatal so a
    /// stale node name removed by an airport never blocks startup.
    pub fn restore_saved_selections(&self, profile_id: &str) {
        let desired_mode = self.desired_rule_mode();
        if let Ok(actual_mode) = self.rule_mode() {
            if actual_mode != desired_mode {
                let _ = self.patch_mode(&desired_mode);
            }
        }
        let saved = {
            let guard = self
                .desired_selections
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            guard.get(profile_id).cloned()
        };
        let Some(saved) = saved else {
            return;
        };
        if saved.is_empty() {
            return;
        }
        let Ok(proxies) = self.list_proxies() else {
            return;
        };
        // Restore sub-groups first, then `GLOBAL` last so root routing wins.
        let mut ordered: Vec<(String, String)> = saved.into_iter().collect();
        ordered.sort_by_key(|(g, _)| if g == "GLOBAL" { 1 } else { 0 });
        for (group, member) in ordered {
            let Some(entry) = proxies.get(&group) else {
                continue;
            };
            let is_selector = entry
                .get("type")
                .and_then(|v| v.as_str())
                .map(|t| t == "Selector")
                .unwrap_or(false);
            if !is_selector {
                continue;
            }
            let has_member = entry
                .get("all")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().any(|x| x.as_str() == Some(member.as_str())))
                .unwrap_or(false);
            if !has_member {
                continue;
            }
            let current = entry.get("now").and_then(|v| v.as_str());
            if current != Some(member.as_str()) {
                let _ = self.select_proxy(&group, &member);
            }
        }
    }

    /// Register the TUN helper hooks (called once at app start).
    pub fn set_tun_hooks(&self, hooks: TunHooks) {
        *self.tun_hooks.lock().unwrap_or_else(|p| p.into_inner()) = Some(hooks);
    }

    /// Begin an intentional transition; the health monitor ignores kernel
    /// changes until the returned guard is dropped.
    pub fn begin_transition(&self) -> TransitionGuard<'_> {
        self.transitions.fetch_add(1, Ordering::SeqCst);
        TransitionGuard(&self.transitions)
    }

    /// `true` while an intentional transition is in progress.
    pub fn in_transition(&self) -> bool {
        self.transitions.load(Ordering::SeqCst) > 0
    }

    /// The kernel instance currently serving traffic.
    pub fn active_kernel(&self) -> ActiveKernel {
        {
            let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(proc) = guard.as_mut() {
                if proc.is_alive() {
                    return ActiveKernel::Sidecar;
                }
            }
        }
        if self.external_controller().is_some() {
            return ActiveKernel::Tun;
        }
        ActiveKernel::None
    }

    /// Probe the active kernel's controller (`GET /version`, short timeout).
    /// Used by the health monitor to detect a dead helper-owned TUN kernel.
    pub fn probe_controller(&self) -> bool {
        let Some((port, secret)) = self.controller_info() else {
            return false;
        };
        match ControllerClient::new(port, &secret, Duration::from_millis(800)) {
            Ok(c) => c.version().is_ok(),
            Err(_) => false,
        }
    }

    /// Version string reported by the running kernel's controller
    /// (`GET /version`, e.g. `v1.19.35`). `None` when no kernel answers.
    ///
    /// Covers both the sidecar and the helper-owned TUN kernel, so the updater
    /// can verify *what is actually running* instead of trusting the path it
    /// just wrote.
    pub fn controller_version(&self) -> Option<String> {
        let (port, secret) = self.controller_info()?;
        let client = ControllerClient::new(port, &secret, Duration::from_millis(1500)).ok()?;
        client.version().ok().map(|v| v.version)
    }

    /// `(profile_id, version)` the running kernel is serving.
    pub fn running_target(&self) -> (Option<String>, Option<VersionId>) {
        (
            self.running_profile
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
            *self
                .running_version
                .lock()
                .unwrap_or_else(|p| p.into_inner()),
        )
    }

    pub fn machine(&self) -> std::sync::MutexGuard<'_, KernelMachine> {
        self.machine.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Path of the `mihomo` binary currently configured (may change after an
    /// in-place kernel update; see [`Self::set_kernel_exe`]).
    pub fn kernel_exe(&self) -> PathBuf {
        self.kernel_exe
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Swap the kernel binary path. Callers restart the kernel themselves when
    /// it is running; this only records the new path.
    pub fn set_kernel_exe(&self, exe: PathBuf) {
        *self.kernel_exe.write().unwrap_or_else(|p| p.into_inner()) = exe;
    }

    /// Profile id of the last successfully applied candidate.
    pub fn active_profile(&self) -> Option<String> {
        self.active_profile.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn mixed_port(&self) -> u16 {
        *self.mixed_port.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Controller `(port, secret)` of the running kernel, if any. Covers both
    /// the sidecar and the helper-owned TUN kernel.
    pub fn controller_info(&self) -> Option<(u16, String)> {
        {
            let guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(p) = guard.as_ref() {
                return Some((p.controller_port, p.secret.clone()));
            }
        }
        self.external_controller()
    }

    /// Walk the lifecycle machine to `Running`, recording `version` as
    /// `last_good` (if given) so `proxy_allowed()` reflects a verified kernel.
    fn force_running(&self, version: Option<&str>) {
        let mut m = self.machine();
        if let Some(v) = version {
            m.set_last_good(Some(v));
        }
        for _ in 0..8 {
            let next = match m.state() {
                KernelState::Running => break,
                KernelState::Stopped => KernelState::Starting,
                KernelState::Starting => KernelState::Verifying,
                KernelState::Verifying => KernelState::Running,
                KernelState::RollingBack => KernelState::Running,
                KernelState::Reloading => KernelState::Verifying,
                KernelState::Failed => KernelState::Starting,
            };
            if m.transition(next).is_err() {
                break;
            }
        }
    }

    /// Run `mihomo -t -d <data_root> -f <config>` (G1 for main, or the staging
    /// equivalent with `-d <staging_root>`).
    pub fn static_check(&self, data_dir: &Path, config_path: &Path) -> Result<(), String> {
        let _ = ensure_geo_databases(&self.data_root);
        if data_dir != self.data_root {
            let _ = ensure_geo_databases_from(data_dir, &[self.data_root.clone()]);
        }
        let mut cmd = Command::new(self.kernel_exe());
        cmd.arg("-t")
            .arg("-d")
            .arg(data_dir)
            .arg("-f")
            .arg(config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        no_window(&mut cmd);
        let out = cmd.output().map_err(|e| format!("spawn mihomo -t: {e}"))?;
        if out.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&out.stderr);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let combined = format!("{stderr}\n{stdout}");
            Err(format!(
                "mihomo -t failed: {}",
                summarize_mihomo_error(&combined)
            ))
        }
    }

    /// Spawn a kernel process with `-d <dir> -f <config>`.
    ///
    /// `_mixed_port` is carried for readability at call sites; the mixed port is
    /// owned by `KernelManager::mixed_port` (the config already encodes it).
    fn spawn(
        &self,
        data_dir: &Path,
        config_path: &Path,
        _mixed_port: u16,
        controller_port: u16,
        secret: &str,
    ) -> Result<KernelProcess, String> {
        let _ = ensure_geo_databases(&self.data_root);
        if data_dir != self.data_root {
            let _ = ensure_geo_databases_from(data_dir, &[self.data_root.clone()]);
        }
        let exe = self.kernel_exe();
        let mut cmd = Command::new(&exe);
        cmd.arg("-d")
            .arg(data_dir)
            .arg("-f")
            .arg(config_path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        no_window(&mut cmd);
        let child = cmd.spawn().map_err(|e| format!("spawn mihomo: {e}"))?;
        Ok(KernelProcess {
            child,
            controller_port,
            secret: secret.to_string(),
            started_at: Instant::now(),
            exe,
        })
    }

    /// PID + uptime of the running sidecar kernel (for `runtime_metrics`).
    /// Returns `(pid, uptime_secs)`; `None` when the sidecar is not running.
    pub fn sidecar_runtime(&self) -> Option<(u32, u64)> {
        let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
        let proc = guard.as_mut()?;
        if !proc.is_alive() {
            return None;
        }
        Some((
            proc.child.id(),
            proc.started_at.elapsed().as_secs(),
        ))
    }

    /// Binary the currently running sidecar was spawned from (`None` when no
    /// sidecar is alive). Used by the updater to confirm the new version is
    /// what is actually serving traffic.
    pub fn sidecar_exe(&self) -> Option<PathBuf> {
        let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
        let proc = guard.as_mut()?;
        if !proc.is_alive() {
            return None;
        }
        Some(proc.exe.clone())
    }

    /// Uptime of the helper-owned TUN kernel is tracked by the helper; this
    /// manager only knows when the endpoint was registered.
    pub fn tun_uptime_secs(&self) -> Option<u64> {
        let guard = self.external_started.lock().unwrap_or_else(|p| p.into_inner());
        guard.map(|t| t.elapsed().as_secs())
    }

    /// Cached PID of the helper-owned TUN kernel (from the helper's START
    /// reply). `None` when TUN is not active. No IPC: safe for polling.
    pub fn tun_pid(&self) -> Option<u32> {
        *self.external_pid.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn client_for(port: u16, secret: &str) -> Result<ControllerClient, String> {
        ControllerClient::new(port, secret, Duration::from_millis(1500))
            .map_err(|e| format!("controller client: {e}"))
    }

    /// Transport budget for a delay probe. mihomo holds the request open for up
    /// to `timeout_ms` while it measures, so the transport must outwait that
    /// budget by a margin — otherwise a slow-but-successful probe is reported
    /// as a local timeout (the 1.5 s default client would cut it off).
    fn delay_budget(timeout_ms: u32) -> Duration {
        Duration::from_millis(u64::from(timeout_ms)) + Duration::from_millis(1000)
    }

    /// G2: wait until `GET /version` succeeds (≤ 6 s).
    fn wait_version(&self, proc: &mut KernelProcess) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(6);
        let client = Self::client_for(proc.controller_port, &proc.secret)?;
        let mut last_err = String::new();
        while Instant::now() < deadline {
            if !proc.is_alive() {
                return Err("mihomo exited before answering /version".to_string());
            }
            match client.version() {
                Ok(_version) => return Ok(()),
                Err(e) => last_err = e.to_string(),
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        Err(format!("G2 timeout waiting for /version: {last_err}"))
    }

    /// G3: at least one real proxy is loaded.
    fn nodes_loaded(port: u16, secret: &str) -> Result<usize, String> {
        let client = Self::client_for(port, secret)?;
        let resp: ProxiesResponse = client.proxies().map_err(|e| format!("G3 /proxies: {e}"))?;
        let count = count_real_proxies(&resp);
        if count == 0 {
            Err("G3: no proxies loaded (provider may have failed to initialise)".to_string())
        } else {
            Ok(count)
        }
    }

    /// G4: TCP connect to the mixed port (with brief retry for startup latency).
    fn tcp_probe(port: u16) -> Result<(), String> {
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let deadline = Instant::now() + Duration::from_millis(2500);
        loop {
            match TcpStream::connect_timeout(&addr, Duration::from_millis(600)) {
                Ok(_) => return Ok(()),
                Err(e) if Instant::now() >= deadline => {
                    return Err(format!("G4 tcp connect 127.0.0.1:{port}: {e}"));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    /// Read a profile's `state.json` (if any) and version store.
    fn store_for(&self, profile_id: &str) -> VersionStore {
        VersionStore::new(self.data_root.join("profiles").join(profile_id))
    }

    /// Full candidate application with staging verification and rollback.
    pub fn apply_candidate(
        &self,
        profile_id: &str,
        candidate_version: VersionId,
        final_yaml: &[u8],
        local_files: &[String],
        staging_ports: StagingPorts,
    ) -> ApplyOutcome {
        let mut gates = Vec::new();
        let store = self.store_for(profile_id);

        // ---- G1: static check with the main data root ----
        let version_dir = store.version_dir(candidate_version);
        let final_path = version_dir.join("final.yaml");
        match self.static_check(&self.data_root, &final_path) {
            Ok(()) => gates.push(GateReport {
                gate: "G1",
                ok: true,
                detail: "mihomo -t ok".into(),
            }),
            Err(e) => {
                gates.push(GateReport {
                    gate: "G1",
                    ok: false,
                    detail: e.clone(),
                });
                return ApplyOutcome {
                    ok: false,
                    version: None,
                    gates,
                    error: Some(e),
                    rollback_failed: false,
                };
            }
        }

        // ---- staging mirror + derived config ----
        if let Err(e) = self.run_staging(
            profile_id,
            candidate_version,
            final_yaml,
            local_files,
            staging_ports,
            &mut gates,
        ) {
            return ApplyOutcome {
                ok: false,
                version: None,
                gates,
                error: Some(e),
                rollback_failed: false,
            };
        }

        // ---- resolve previous state (if any) ----
        let previous: Option<StatePointer> = match store.read_state() {
            Ok(s) => Some(s),
            Err(_) => match store.recover_on_startup() {
                Ok(out) => out.state,
                Err(e) => {
                    return ApplyOutcome {
                        ok: false,
                        version: None,
                        gates,
                        error: Some(format!("state recovery: {e}")),
                        rollback_failed: false,
                    }
                }
            },
        };
        let prev_seq = previous.as_ref().map(|p| p.seq).unwrap_or(0);
        let prev_last_good = previous.as_ref().map(|p| p.last_good);

        // With an existing history, persist the pending pointer BEFORE applying
        // (a kill during verification then falls back to last_good at startup).
        // Without history (first import) nothing is written until G5 passes.
        if let Some(prev) = &previous {
            let pending = StatePointer::new(candidate_version, prev.last_good, prev.seq);
            if let Err(e) = store.commit_state(&pending) {
                return ApplyOutcome {
                    ok: false,
                    version: None,
                    gates,
                    error: Some(format!("commit pending pointer: {e}")),
                    rollback_failed: false,
                };
            }
            // A pending switch means the kernel is not yet confirmed: put the
            // machine into Stopped so `start_or_reload_main` walks
            // Stopped → Starting → Verifying cleanly (any state may stop).
            {
                let mut m = self.machine();
                if m.state() != KernelState::Stopped {
                    let _ = m.transition(KernelState::Stopped);
                }
            }
        }

        // ---- remember what was running, for cross-profile rollback ----
        // `previous_running` is `Some((profile, version))` when a kernel was
        // serving traffic before this apply (possibly a *different* profile).
        let previous_running: Option<(String, Option<VersionId>)> = {
            let (p, v) = self.running_target();
            match p {
                Some(p) if self.active_kernel() != ActiveKernel::None => Some((p, v)),
                _ => None,
            }
        };
        let via_tun = self.active_kernel() == ActiveKernel::Tun;

        // ---- apply to the active kernel (sidecar or helper-owned TUN) ----
        if let Err(e) = self.start_main(&final_path, profile_id, via_tun) {
            gates.push(GateReport {
                gate: "G2",
                ok: false,
                detail: e.clone(),
            });
            let rb = self.rollback_after_failure(
                profile_id,
                prev_last_good,
                prev_seq,
                previous_running.as_ref(),
                via_tun,
                &mut gates,
            );
            return ApplyOutcome {
                ok: false,
                version: None,
                gates,
                error: Some(format!("{e}; {}", rb.note)),
                rollback_failed: rb.failed,
            };
        }
        gates.push(GateReport {
            gate: "G2",
            ok: true,
            detail: "main kernel /version ok".into(),
        });

        // ---- main G3 + G4 ----
        let main_check = (|| -> Result<(), String> {
            let (cport, secret) = self
                .controller_info()
                .ok_or_else(|| "main kernel is not running".to_string())?;
            let n = Self::nodes_loaded(cport, &secret)?;
            gates.push(GateReport {
                gate: "G3",
                ok: true,
                detail: format!("{n} proxies loaded"),
            });
            if !via_tun {
                Self::tcp_probe(self.mixed_port())?;
                gates.push(GateReport {
                    gate: "G4",
                    ok: true,
                    detail: format!("mixed port {} reachable", self.mixed_port()),
                });
            }
            Ok(())
        })();
        if let Err(e) = main_check {
            gates.push(GateReport {
                gate: "G3/G4",
                ok: false,
                detail: e.clone(),
            });
            let rb = self.rollback_after_failure(
                profile_id,
                prev_last_good,
                prev_seq,
                previous_running.as_ref(),
                via_tun,
                &mut gates,
            );
            return ApplyOutcome {
                ok: false,
                version: None,
                gates,
                error: Some(format!("main kernel re-verify failed: {e}; {}", rb.note)),
                rollback_failed: rb.failed,
            };
        }

        // ---- G5: confirm ----
        let confirmed = StatePointer::new(candidate_version, candidate_version, prev_seq);
        if let Err(e) = store.commit_state(&confirmed) {
            // G5 failed → do not count the switch as successful.
            let rb = self.rollback_after_failure(
                profile_id,
                prev_last_good,
                prev_seq,
                previous_running.as_ref(),
                via_tun,
                &mut gates,
            );
            return ApplyOutcome {
                ok: false,
                version: prev_last_good.map(|v| v.to_string()),
                gates,
                error: Some(format!("G5 write failed: {e}; {}", rb.note)),
                rollback_failed: rb.failed,
            };
        }
        gates.push(GateReport {
            gate: "G5",
            ok: true,
            detail: format!("state.json confirmed {candidate_version}"),
        });

        // Mark the kernel machine Running with the confirmed version.
        let confirmed_label = candidate_version.to_string();
        self.force_running(Some(confirmed_label.as_str()));
        *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) = Some(profile_id.to_string());
        *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) = Some(profile_id.to_string());
        *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = Some(candidate_version);
        self.restore_saved_selections(profile_id);
        ApplyOutcome {
            ok: true,
            version: Some(candidate_version.to_string()),
            gates,
            error: None,
            rollback_failed: false,
        }
    }

    /// Start the candidate on whichever kernel is active.
    ///
    /// * Sidecar: `start_or_reload_main` (restart-based, runtime ports/secret).
    /// * TUN: restart the helper-owned kernel with a TUN config derived from the
    ///   **candidate's** `final.yaml`; register its controller endpoint.
    fn start_main(&self, final_path: &Path, _profile_id: &str, via_tun: bool) -> Result<(), String> {
        if via_tun {
            let _ = self.tun_stop();
            let (port, secret, _pid) = self.tun_start(final_path)?;
            Self::wait_controller(port, &secret)?;
            Ok(())
        } else {
            self.start_or_reload_main(final_path)
        }
    }

    /// Switch the active kernel to the helper-owned TUN kernel for `profile_id`
    /// (stops the sidecar first, starts the helper from `last_good`, verifies
    /// G2 + G3).
    ///
    /// The caller is responsible for re-attaching the observability collectors
    /// afterwards (they follow `controller_info()`).
    pub fn activate_tun(&self, profile_id: &str) -> Result<(), String> {
        let store = self.store_for(profile_id);
        let state = store
            .read_state()
            .map_err(|e| format!("profile {profile_id} has no usable state: {e}"))?;
        if !store.version_is_usable(state.last_good) {
            return Err(format!(
                "profile {profile_id} last_good {} failed its integrity check",
                state.last_good
            ));
        }
        let final_path = store.version_dir(state.last_good).join("final.yaml");
        // Stop the sidecar first: both would bind the mixed port.
        self.stop_main();
        let (port, secret, _pid) = self.tun_start(&final_path)?;
        let verify = (|| -> Result<(), String> {
            Self::wait_controller(port, &secret)?;
            Self::nodes_loaded(port, &secret)?;
            Ok(())
        })();
        if let Err(e) = verify {
            let _ = self.tun_stop();
            return Err(format!("TUN kernel not ready: {e}"));
        }
        self.mark_external_running(Some(profile_id), Some(state.last_good));
        self.restore_saved_selections(profile_id);
        Ok(())
    }

    /// Stop the helper-owned TUN kernel and clear its controller endpoint.
    pub fn deactivate_tun(&self) -> Result<(), String> {
        self.tun_stop()
    }

    fn tun_start(&self, final_path: &Path) -> Result<(u16, String, Option<u32>), String> {
        let start = self
            .tun_hooks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|h| Arc::clone(&h.start));
        let Some(start) = start else {
            return Err("TUN helper hooks are not registered".to_string());
        };
        let (port, secret, pid) = start(final_path)?;
        self.set_external_controller(port, secret.clone());
        *self.external_pid.lock().unwrap_or_else(|p| p.into_inner()) = pid;
        Ok((port, secret, pid))
    }

    fn tun_stop(&self) -> Result<(), String> {
        let hooks = self
            .tun_hooks
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|h| Arc::clone(&h.stop));
        if let Some(stop) = hooks {
            // Only drop our controller/PID tracking once the helper actually
            // confirms the TUN kernel exited; otherwise keep tracking so the
            // UI does not falsely report stopped and the user can retry.
            stop()?;
        }
        self.clear_external_controller();
        *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }

    /// G2 for a controller endpoint (helper-owned TUN kernel).
    fn wait_controller(port: u16, secret: &str) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(6);
        let client = Self::client_for(port, secret)?;
        let mut last_err = String::new();
        while Instant::now() < deadline {
            match client.version() {
                Ok(_) => return Ok(()),
                Err(e) => last_err = e.to_string(),
            }
            std::thread::sleep(Duration::from_millis(150));
        }
        Err(format!("G2 timeout waiting for /version: {last_err}"))
    }

    /// After a failed switch: roll back to the previously running configuration.
    ///
    /// Two cases:
    /// * **Same profile** (`previous_running` is `None` or the same profile): the
    ///   candidate's own `last_good` version is restarted (pointer written back,
    ///   G2/G3/G4 re-run).
    /// * **Cross-profile** (`previous_running` is a *different* profile): that
    ///   profile's `last_good` is restarted — its port, controller and version
    ///   are what the user had; the candidate profile's pointer is written back
    ///   to its own `last_good`.
    ///
    /// The rollback is only successful when **all** of these hold:
    /// 1. the pointer write back to `last_good` succeeded;
    /// 2. the old kernel restarted (G2);
    /// 3. the old kernel re-verified G3 (nodes loaded) and G4 (mixed port, sidecar).
    ///
    /// On any failure the kernel is stopped, `last_good` is cleared and the
    /// machine enters `Failed`; `RollbackResult::failed` tells the caller to
    /// restore the system proxy (ownership-checked) as well.
    fn rollback_after_failure(
        &self,
        profile_id: &str,
        last_good: Option<VersionId>,
        seq: u64,
        previous_running: Option<&(String, Option<VersionId>)>,
        via_tun: bool,
        gates: &mut Vec<GateReport>,
    ) -> RollbackResult {
        let Some(last_good) = last_good else {
            gates.push(GateReport {
                gate: "rollback",
                ok: true,
                detail: "no last_good (first import): kernel stopped, state left unset".into(),
            });
            if via_tun {
                let _ = self.tun_stop();
            } else {
                self.stop_main();
            }
            return RollbackResult {
                failed: false,
                note: "no previous version; kernel stopped".to_string(),
            };
        };
        let store = self.store_for(profile_id);
        // Transition to RollingBack (ignore if not reachable from the current state).
        {
            let mut m = self.machine();
            let _ = m.transition(KernelState::RollingBack);
        }
        // 1) Pointer write — must succeed, otherwise disk and runtime diverge.
        if let Err(e) = store.commit_state(&StatePointer::new(last_good, last_good, seq)) {
            gates.push(GateReport {
                gate: "rollback",
                ok: false,
                detail: format!("pointer write failed: {e}"),
            });
            return self.fail_hard(gates, format!("rollback pointer write failed: {e}"), via_tun);
        }
        // 2) Restart the previous configuration. A cross-profile switch restores
        //    the *other* profile's last_good; otherwise restart ours.
        let (rollback_profile, rollback_version, restart_via_tun) = match previous_running {
            Some((p, Some(v))) => (p.clone(), *v, via_tun),
            _ => (profile_id.to_string(), last_good, via_tun),
        };
        let rb_store = self.store_for(&rollback_profile);
        let path = rb_store.version_dir(rollback_version).join("final.yaml");
        if let Err(e) = if restart_via_tun {
            let _ = self.tun_stop();
            self.tun_start(&path)
                .and_then(|(port, secret, _pid)| Self::wait_controller(port, &secret))
        } else {
            self.start_or_reload_main(&path)
        } {
            gates.push(GateReport {
                gate: "rollback",
                ok: false,
                detail: e.clone(),
            });
            return self.fail_hard(gates, format!("rollback restart failed: {e}"), via_tun);
        }
        // 3) Re-run G3 + G4 against the restarted old kernel.
        let verify = (|| -> Result<(), String> {
            let (cport, secret) = self
                .controller_info()
                .ok_or_else(|| "old kernel is not running after rollback".to_string())?;
            let n = Self::nodes_loaded(cport, &secret)?;
            gates.push(GateReport {
                gate: "rollback G3",
                ok: true,
                detail: format!("{n} proxies loaded"),
            });
            if !restart_via_tun {
                Self::tcp_probe(self.mixed_port())?;
                gates.push(GateReport {
                    gate: "rollback G4",
                    ok: true,
                    detail: format!("mixed port {} reachable", self.mixed_port()),
                });
            }
            Ok(())
        })();
        if let Err(e) = verify {
            gates.push(GateReport {
                gate: "rollback G3/G4",
                ok: false,
                detail: e.clone(),
            });
            return self.fail_hard(gates, format!("rollback re-verify failed: {e}"), via_tun);
        }
        gates.push(GateReport {
            gate: "rollback",
            ok: true,
            detail: format!("reverted to {rollback_profile} {rollback_version}"),
        });
        let lg = rollback_version.to_string();
        self.force_running(Some(lg.as_str()));
        *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) = Some(rollback_profile.clone());
        *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(rollback_profile.clone());
        *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = Some(rollback_version);
        self.restore_saved_selections(&rollback_profile);
        RollbackResult {
            failed: false,
            note: format!("rolled back to {rollback_profile} {rollback_version}"),
        }
    }

    /// Hard failure: stop the kernel, clear `last_good`, enter `Failed`.
    fn fail_hard(&self, gates: &mut Vec<GateReport>, reason: String, via_tun: bool) -> RollbackResult {
        if via_tun {
            let _ = self.tun_stop();
        }
        self.stop_main();
        {
            // `stop_main` leaves the machine in Stopped; `Stopped → Failed` is not
            // a legal transition, so use the explicit hard-failure entry.
            let mut m = self.machine();
            m.fail();
        }
        gates.push(GateReport {
            gate: "rollback",
            ok: false,
            detail: "rollback failed; kernel stopped, last_good cleared, state Failed".into(),
        });
        RollbackResult {
            failed: true,
            note: format!("rollback failed: {reason}"),
        }
    }

    /// Run the staging mirror + kernel verification, then clean up.
    fn run_staging(
        &self,
        profile_id: &str,
        _version: VersionId,
        final_yaml: &[u8],
        local_files: &[String],
        ports: StagingPorts,
        gates: &mut Vec<GateReport>,
    ) -> Result<(), String> {
        let staging_id = format!("{profile_id}-{}", new_session_id());
        let plan = build_plan(&staging_id, local_files, |rel| {
            let src = self.data_root.join(rel);
            let bytes = std::fs::read(&src).map_err(|e| {
                CoreError::InvalidInput(format!("staging source missing: {rel}: {e}"))
            })?;
            Ok(sha256_hex(&bytes))
        })
        .map_err(|e| e.to_string())?;

        let staging_root = self.data_root.join(&plan.staging_dir_rel);
        let cleanup = StagingCleanup(staging_root.clone());
        // The staging root must exist even when the candidate has no local file
        // references (a full Clash YAML with inline `proxies`): the derived
        // `config.yaml` is written there unconditionally.
        std::fs::create_dir_all(&staging_root).map_err(|e| format!("staging root mkdir: {e}"))?;

        // Seed missing GeoIP/GeoSite databases from local clients / portable dirs,
        // then link (or copy) them into the staging dir so `mihomo -t` / staging
        // never tries to re-download 10+ MB of GeoDBs from GitHub on cold start.
        let _ = ensure_geo_databases(&self.data_root);
        for geo in [
            "geoip.metadb",
            "GeoSite.dat",
            "geosite.dat",
            "geoip.dat",
            "Country.mmdb",
            "ASN.mmdb",
        ] {
            let src = self.data_root.join(geo);
            if src.is_file() {
                let dst = staging_root.join(geo);
                if std::fs::hard_link(&src, &dst).is_err() {
                    let _ = std::fs::copy(&src, &dst);
                }
            }
        }

        // Mirror files.
        for f in &plan.files {
            let src = self.data_root.join(f.rel_path.trim_start_matches("./"));
            let dst = staging_root.join(f.rel_path.trim_start_matches("./"));
            if let Some(parent) = dst.parent() {
                std::fs::create_dir_all(parent).map_err(|e| format!("staging mkdir: {e}"))?;
            }
            let bytes = std::fs::read(&src).map_err(|e| format!("staging read {}: {e}", f.rel_path))?;
            let actual = sha256_hex(&bytes);
            if actual != f.sha256 {
                return Err(format!("staging mirror hash mismatch for {}", f.rel_path));
            }
            std::fs::write(&dst, &bytes).map_err(|e| format!("staging write: {e}"))?;
        }

        // Derive staging config from candidate.
        let candidate_doc: Yaml =
            serde_yaml::from_slice(final_yaml).map_err(|e| format!("parse candidate yaml: {e}"))?;
        let secret = random_secret();
        let derived = derive_staging_config(&candidate_doc, ports, &secret)
            .map_err(|e| format!("derive staging config: {e}"))?;
        validate_whitelist(&candidate_doc, &derived).map_err(|e| e.to_string())?;
        let staging_config_path = staging_root.join("config.yaml");
        let derived_text = serde_yaml::to_string(&derived).map_err(|e| format!("serialize staging: {e}"))?;
        std::fs::write(&staging_config_path, derived_text).map_err(|e| format!("write staging config: {e}"))?;

        // staging -t
        self.static_check(&staging_root, &staging_config_path)
            .map_err(|e| format!("staging -t failed: {e}"))?;
        gates.push(GateReport {
            gate: "staging -t",
            ok: true,
            detail: "staging config static check ok".into(),
        });

        // spawn staging, run G2/G3, kill.
        let mut proc = self
            .spawn(&staging_root, &staging_config_path, ports.mixed_port, ports.controller_port, &secret)
            .map_err(|e| format!("spawn staging kernel: {e}"))?;
        let result = (|| -> Result<(), String> {
            self.wait_version(&mut proc)?;
            gates.push(GateReport {
                gate: "staging G2",
                ok: true,
                detail: "/version ok".into(),
            });
            let n = Self::nodes_loaded(proc.controller_port, &proc.secret)?;
            gates.push(GateReport {
                gate: "staging G3",
                ok: true,
                detail: format!("{n} proxies loaded"),
            });
            Ok(())
        })();
        proc.kill();
        drop(proc);
        drop(cleanup);
        result.map_err(|e| format!("staging verification failed: {e}"))
    }

    /// Start the main kernel with `final_path` (restarting any running instance).
    ///
    /// The running instance is stopped **before** the new one is spawned: both
    /// would bind the same mixed port, and the runtime-injected ports/secret only
    /// exist in the per-session runtime config (a `PUT /configs` reload pointing
    /// at `final.yaml` would lose them). Leaves the machine in `Verifying` on
    /// success; callers then run G3/G4 and confirm to `Running` or roll back.
    pub fn start_or_reload_main(&self, final_path: &Path) -> Result<(), String> {
        // Determine ports and secret.
        let mixed = self.mixed_port();
        let controller_port = free_port().ok_or("no free controller port")?;
        let secret = random_secret();
        let config_path = self.prepare_runtime_config(final_path, mixed, controller_port, &secret)?;

        // Stop the previous instance first (frees the mixed port).
        {
            let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(mut old) = guard.take() {
                old.kill();
            }
        }

        // Move the lifecycle machine to a state from which the kernel can start.
        {
            let mut m = self.machine();
            match m.state() {
                KernelState::Stopped | KernelState::Failed => {
                    let _ = m.transition(KernelState::Starting);
                }
                KernelState::Running => {
                    let _ = m.transition(KernelState::Stopped);
                    let _ = m.transition(KernelState::Starting);
                }
                _ => {
                    // Starting / Reloading / Verifying / RollingBack: continue.
                }
            }
        }
        let mut proc = match self.spawn(&self.data_root, &config_path, mixed, controller_port, &secret)
        {
            Ok(p) => p,
            Err(e) => {
                let mut m = self.machine();
                let _ = m.transition(KernelState::Failed);
                return Err(e);
            }
        };
        if let Err(e) = self.wait_version(&mut proc) {
            proc.kill();
            let mut m = self.machine();
            let _ = m.transition(KernelState::Failed);
            return Err(e);
        }
        {
            let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            *guard = Some(proc);
        }
        {
            let mut m = self.machine();
            if matches!(m.state(), KernelState::Starting | KernelState::Reloading) {
                let _ = m.transition(KernelState::Verifying);
            }
        }
        Ok(())
    }

    /// Sync the lifecycle machine with the on-disk `state.json` at startup:
    /// sets `last_good` (if the `last_good` version is usable) so the proxy
    /// invariant reflects reality after a restart.
    pub fn sync_machine_from_state(&self) -> Option<VersionId> {
        let profiles_root = self.data_root.join("profiles");
        let Ok(entries) = std::fs::read_dir(&profiles_root) else {
            return None;
        };
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let store = VersionStore::new(&dir);
            if let Ok(out) = store.recover_on_startup() {
                if let Some(state) = out.state {
                    if store.version_is_usable(state.last_good) {
                        let lg = state.last_good.to_string();
                        let mut m = self.machine();
                        m.set_last_good(Some(lg.as_str()));
                        return Some(state.last_good);
                    }
                }
            }
        }
        None
    }

    /// Copy the candidate final.yaml into the per-session runtime dir and write
    /// the runtime overrides (ports/secret) into the copy.
    fn prepare_runtime_config(
        &self,
        final_path: &Path,
        mixed: u16,
        controller_port: u16,
        secret: &str,
    ) -> Result<PathBuf, String> {
        let session = new_session_id();
        let runtime_dir = self.data_root.join("runtime").join(&session);
        std::fs::create_dir_all(&runtime_dir).map_err(|e| format!("runtime dir: {e}"))?;
        // The runtime config carries the per-session controller secret: restrict
        // the directory to the current user (no-op on non-Windows).
        let _ = aether_sys::restrict_dir_to_current_user(&runtime_dir);
        let text = std::fs::read_to_string(final_path).map_err(|e| format!("read final: {e}"))?;
        let mut doc: Yaml = serde_yaml::from_str(&text).map_err(|e| format!("parse final: {e}"))?;
        if let Yaml::Mapping(map) = &mut doc {
            map.insert("mixed-port".into(), Yaml::Number(u64::from(mixed).into()));
            map.insert(
                "mode".into(),
                Yaml::String(self.desired_rule_mode()),
            );
            map.insert(
                "external-controller".into(),
                Yaml::String(format!("127.0.0.1:{controller_port}")),
            );
            map.insert("secret".into(), Yaml::String(secret.to_string()));
            let mut profile = map
                .get(&Yaml::String("profile".into()))
                .and_then(|v| v.as_mapping())
                .cloned()
                .unwrap_or_default();
            profile
                .entry(Yaml::String("store-selected".into()))
                .or_insert(Yaml::Bool(true));
            map.insert(Yaml::String("profile".into()), Yaml::Mapping(profile));
        }
        let out = runtime_dir.join("config.yaml");
        let mut file = std::fs::File::create(&out).map_err(|e| format!("create runtime config: {e}"))?;
        file.write_all(serde_yaml::to_string(&doc).map_err(|e| e.to_string())?.as_bytes())
            .map_err(|e| format!("write runtime config: {e}"))?;
        Ok(out)
    }

    pub fn stop_main(&self) {
        {
            let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(mut proc) = guard.take() {
                proc.kill();
            }
        }
        *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let mut m = self.machine();
        if m.state() != KernelState::Stopped {
            let _ = m.transition(KernelState::Stopped);
        }
    }

    /// Stop whichever kernel is active (sidecar or helper-owned TUN).
    pub fn stop_active(&self) {
        if self.active_kernel() == ActiveKernel::Tun {
            let _ = self.tun_stop();
        }
        self.stop_main();
    }

    /// Mark the machine as running an externally-managed kernel (the TUN kernel
    /// started by the privileged helper). Records the version it actually runs
    /// as `last_good` (falling back to the machine's current one) so the proxy
    /// invariant holds again after a hard failure cleared it, and records the
    /// running profile/version for the health monitor + TUN refresh.
    pub fn mark_external_running(&self, profile_id: Option<&str>, version: Option<VersionId>) {
        let lg = version
            .map(|v| v.to_string())
            .or_else(|| self.machine().last_good().map(|s| s.to_string()));
        self.force_running(lg.as_deref());
        if let Some(p) = profile_id {
            *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) = Some(p.to_string());
            *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) = Some(p.to_string());
        }
        if let Some(v) = version {
            *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = Some(v);
        }
    }

    /// Controller client for the currently running main kernel.
    ///
    /// When TUN is active the sidecar is stopped and the kernel is owned by the
    /// privileged helper; its controller endpoint is registered via
    /// [`Self::set_external_controller`] so the same client works in both modes.
    fn main_client(&self) -> Result<ControllerClient, String> {
        self.main_client_with(None)
    }

    /// Controller client for the running kernel. `timeout` overrides the 1.5 s
    /// default transport budget (delay probes need it to outwait mihomo).
    fn main_client_with(&self, timeout: Option<Duration>) -> Result<ControllerClient, String> {
        let sidecar = {
            let guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .as_ref()
                .map(|proc| (proc.controller_port, proc.secret.clone()))
        };
        // `process` lock released before touching the external endpoint mutex.
        let (port, secret) = match sidecar {
            Some(pair) => pair,
            None => self
                .external_controller()
                .ok_or_else(|| "kernel is not running".to_string())?,
        };
        match timeout {
            Some(t) => ControllerClient::new(port, secret.as_str(), t)
                .map_err(|e| format!("controller client: {e}")),
            None => Self::client_for(port, secret.as_str()),
        }
    }

    /// Register the controller endpoint of the helper-owned TUN kernel.
    pub fn set_external_controller(&self, port: u16, secret: String) {
        *self
            .external_controller
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((port, secret));
        *self
            .external_started
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some(Instant::now());
    }

    /// Clear the helper-owned TUN kernel endpoint.
    pub fn clear_external_controller(&self) {
        *self
            .external_controller
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        *self
            .external_started
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = None;
        *self.external_pid.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    fn external_controller(&self) -> Option<(u16, String)> {
        self.external_controller
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    pub fn list_proxies(&self) -> Result<BTreeMap<String, serde_json::Value>, String> {
        let client = self.main_client()?;
        let resp = client.proxies().map_err(|e| e.to_string())?;
        Ok(resp.proxies)
    }

    pub fn select_proxy(&self, group: &str, name: &str) -> Result<(), String> {
        let client = self.main_client()?;
        client.select_proxy(group, name).map_err(|e| e.to_string())
    }

    pub fn proxy_delay(&self, name: &str, url: &str, timeout_ms: u32) -> Result<u64, String> {
        let client = self.main_client_with(Some(Self::delay_budget(timeout_ms)))?;
        client.proxy_delay(name, url, timeout_ms).map_err(|e| e.to_string())
    }

    pub fn group_delay(&self, group: &str, url: &str, timeout_ms: u32) -> Result<BTreeMap<String, u64>, String> {
        let client = self.main_client_with(Some(Self::delay_budget(timeout_ms)))?;
        client.group_delay(group, url, timeout_ms).map_err(|e| e.to_string())
    }

    pub fn connections(&self) -> Result<serde_json::Value, String> {
        let client = self.main_client()?;
        let resp = client.connections().map_err(|e| e.to_string())?;
        serde_json::to_value(resp).map_err(|e| e.to_string())
    }

    pub fn close_connections(&self) -> Result<(), String> {
        let client = self.main_client()?;
        client.close_connections().map_err(|e| e.to_string())
    }

    pub fn patch_mode(&self, mode: &str) -> Result<(), String> {
        let client = self.main_client()?;
        let patch = serde_json::json!({ "mode": mode });
        client.patch_configs(&patch).map_err(|e| e.to_string())
    }

    /// Read the active rule mode (`rule` / `global` / `direct`) directly from
    /// mihomo `GET /configs` so reopened tray windows and custom overrides stay
    /// in sync with the running kernel.
    pub fn rule_mode(&self) -> Result<String, String> {
        let client = self.main_client()?;
        let cfg = client.get_configs().map_err(|e| e.to_string())?;
        let raw = cfg
            .get("mode")
            .and_then(|v| v.as_str())
            .unwrap_or("rule")
            .to_ascii_lowercase();
        Ok(match raw.as_str() {
            "global" => "global".to_string(),
            "direct" => "direct".to_string(),
            _ => "rule".to_string(),
        })
    }
}

/// Removes the staging root on drop (success or failure).
struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Count proxies that are real nodes (not groups / DIRECT / REJECT).
fn count_real_proxies(resp: &ProxiesResponse) -> usize {
    const NON_NODE_TYPES: &[&str] = &[
        "Selector",
        "URLTest",
        "Fallback",
        "LoadBalance",
        "Relay",
        "Direct",
        "Reject",
        "RejectDrop",
        "Pass",
        "Compatible",
        "Dns",
    ];
    resp.proxies
        .values()
        .filter(|v| {
            let t = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
            !t.is_empty() && !NON_NODE_TYPES.contains(&t)
        })
        .count()
}

/// Clean stale `runtime/` and `runtime/staging-*` directories at startup.
pub fn cleanup_runtime(data_root: &Path) -> usize {
    let runtime = data_root.join("runtime");
    let mut removed = 0;
    if let Ok(entries) = std::fs::read_dir(&runtime) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("staging-") || name.starts_with('s') {
                    if std::fs::remove_dir_all(&path).is_ok() {
                        removed += 1;
                    }
                }
            }
        }
    }
    removed
}

/// Compute local file references for a rendered `final.yaml` (used by callers).
pub fn local_files_of(final_yaml: &[u8]) -> Vec<String> {
    serde_yaml::from_slice::<Yaml>(final_yaml)
        .map(|doc| aether_core::profile::render::local_file_paths(&doc))
        .unwrap_or_default()
}

/// Helper used by the profile module to know whether a payload is a node list.
pub fn payload_kind(source: &[u8]) -> SourceKind {
    detect_kind(source)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_real_proxies_ignores_groups_and_direct() {
        let json = serde_json::json!({
            "proxies": {
                "DIRECT": { "type": "Direct" },
                "REJECT": { "type": "Reject" },
                "GLOBAL": { "type": "Selector" },
                "Auto": { "type": "URLTest" },
                "HK-01": { "type": "Shadowsocks" },
                "US-01": { "type": "Vless" }
            }
        });
        let resp: ProxiesResponse = serde_json::from_value(json).unwrap();
        assert_eq!(count_real_proxies(&resp), 2);
    }

    #[test]
    fn count_real_proxies_zero_when_only_groups() {
        let json = serde_json::json!({
            "proxies": { "GLOBAL": { "type": "Selector" }, "DIRECT": { "type": "Direct" } }
        });
        let resp: ProxiesResponse = serde_json::from_value(json).unwrap();
        assert_eq!(count_real_proxies(&resp), 0);
    }

    #[test]
    fn pick_mixed_port_returns_free_port() {
        let p = pick_mixed_port(7890);
        assert!(p > 0);
        assert!(mixed_port_is_free(p));
    }

    #[test]
    fn mixed_port_is_free_rejects_udp_occupied_port() {
        let udp = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
        let port = udp.local_addr().unwrap().port();
        assert!(!mixed_port_is_free(port));
        let picked = pick_mixed_port(port);
        assert_ne!(picked, port);
        assert!(mixed_port_is_free(picked));
    }

    #[test]
    fn free_mixed_port_returns_tcp_and_udp_bindable_port() {
        let p = free_mixed_port().expect("should find a TCP+UDP free port");
        assert!(p > 0);
        assert!(mixed_port_is_free(p));
    }

    #[test]
    fn random_secret_is_hex_and_unique() {
        let s = random_secret();
        // 64 hex chars on Windows (32 CSPRNG bytes) or 32-hex fallback elsewhere.
        assert!(s.len() == 64 || s.len() == 32, "unexpected secret length {}", s.len());
        assert!(s.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(s, random_secret());
        assert_eq!(hex_of(&[0xde, 0xad, 0xbe, 0xef]), "deadbeef");
    }

    #[test]
    fn local_files_of_reads_providers() {
        let yaml = b"proxy-providers:\n  p1:\n    type: file\n    path: ./profiles/p1/versions/v0001/source.yaml\n";
        assert_eq!(
            local_files_of(yaml),
            vec!["./profiles/p1/versions/v0001/source.yaml".to_string()]
        );
    }

    #[test]
    fn payload_kind_detects_node_list() {
        assert_eq!(payload_kind(b"ss://abc"), SourceKind::NodeList);
    }

    #[test]
    fn ensure_geo_databases_copies_case_insensitively_and_skips_tiny_files() {
        let base = std::env::temp_dir().join(format!(
            "aether-geo-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();

        std::fs::write(src.join("GEOIP.metadb"), vec![1u8; 2048]).unwrap();
        std::fs::write(src.join("GEOSITE.dat"), vec![2u8; 2048]).unwrap();
        std::fs::write(src.join("ASN.mmdb"), vec![3u8; 10]).unwrap();
        let existing = vec![9u8; 2048];
        std::fs::write(dst.join("Country.mmdb"), &existing).unwrap();
        std::fs::write(src.join("Country.mmdb"), vec![4u8; 2048]).unwrap();

        let copied = ensure_geo_databases_from(&dst, &[src.clone()]);
        assert_eq!(copied, 2);
        assert!(dst.join("geoip.metadb").is_file());
        assert!(dst.join("geosite.dat").is_file());
        assert!(!dst.join("ASN.mmdb").exists());
        assert_eq!(std::fs::read(dst.join("Country.mmdb")).unwrap(), existing);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn summarize_mihomo_error_detects_geoip_download_timeout() {
        let raw = r#"time="2026-12-25T14:28:38+08:00" level=error msg="can't initial GeoIP: can't download MMDB: Get \"https://release-assets.githubusercontent.com/github-production-release-asset/610816783/7608dbdc?sp=r&sig=secret\": net/http: TLS handshake timeout""#;
        let msg = summarize_mihomo_error(raw);
        assert!(msg.contains("geoip.metadb"), "unexpected msg: {msg}");
        assert!(!msg.contains("githubusercontent.com"), "should not leak signed URL: {msg}");
    }
}
