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
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::{Duration, Instant};

use aether_core::controller::{ControllerClient, ProxiesResponse, ProxyPayload};
use aether_core::hash::sha256_hex;
use aether_core::profile::render::{detect_kind, SourceKind};
use aether_core::profile::staging::{
    build_plan, derive_staging_config, diff_paths, is_whitelisted, StagingPorts,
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

#[derive(Debug, Clone, PartialEq, Eq)]
enum RollbackPlan {
    /// Nothing was running before the switch: stop the candidate and reset the
    /// candidate's pointer to candidate_last_good when it had one.
    StopClean { candidate_last_good: Option<VersionId> },
    /// Restart the profile that was actually serving before the switch.
    Restore {
        profile: String,
        version_hint: Option<VersionId>,
        candidate_last_good: Option<VersionId>,
    },
}

/// Pure decision for rollback target selection.
///
/// Invariant: rollback must restore the kernel that was *actually running*
/// (previous_running), not blindly restart profile_id's last_good.
fn plan_rollback(
    candidate_profile: &str,
    candidate_last_good: Option<VersionId>,
    previous_running: Option<&(String, Option<VersionId>)>,
) -> RollbackPlan {
    match previous_running {
        Some((prev_profile, prev_version)) => RollbackPlan::Restore {
            profile: prev_profile.clone(),
            version_hint: *prev_version,
            candidate_last_good,
        },
        None => {
            let _ = candidate_profile;
            RollbackPlan::StopClean {
                candidate_last_good,
            }
        }
    }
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

pub(crate) fn free_controller_port(mixed_port: u16) -> Option<u16> {
    (0..16).find_map(|_| {
        let listener = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = listener.local_addr().ok()?.port();
        (port != mixed_port).then_some(port)
    })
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
    // Probe UDP first: Hyper-V/WSL UDP reservations reject far more often and
    // binding UDP avoids holding a TCP port while the UDP probe runs.
    let Ok(udp) = UdpSocket::bind(("127.0.0.1", port)) else {
        return false;
    };
    let Ok(tcp) = TcpListener::bind(("127.0.0.1", port)) else {
        return false;
    };
    drop(tcp);
    drop(udp);
    true
}

/// Pick a free port suitable for mihomo's `mixed-port` (free on both TCP and UDP).
///
/// Prefers `17890..=17990` first so it stays outside Windows' dynamic ephemeral
/// range (`49152..65535`), where Hyper-V/WSL frequently reserve UDP exclusions.
pub fn free_mixed_port() -> Option<u16> {
    // A probe releases both sockets before the child can bind. Avoid offering
    // the same candidate to concurrent starts in this process.
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    const FIRST: u16 = 17890;
    const COUNT: usize = (17990 - FIRST + 1) as usize;
    for _ in 0..COUNT {
        let port = FIRST + (NEXT.fetch_add(1, Ordering::Relaxed) % COUNT) as u16;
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
    /// Windows Job Object with JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: when this
    /// process exits for ANY reason (including crash, taskkill or Windows
    /// shutdown where WM_ENDSESSION calls process::exit without unwinding),
    /// the OS closes the last job handle and terminates mihomo too, so no
    /// orphan sidecar keeps holding the mixed port / routes.
    #[cfg(windows)]
    job_handle: Option<usize>,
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
        #[cfg(windows)]
        if let Some(job) = self.job_handle.take() {
            unsafe {
                CloseHandle(job as *mut core::ffi::c_void);
            }
        }
    }
}

/// Best-effort liveness check for a kernel PID not owned via `Child` (TUN helper).
/// Returns `false` only when the OS positively reports the PID has exited.
fn process_alive(pid: u32) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::io::RawHandle;
        #[link(name = "kernel32")]
        extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> RawHandle;
            fn GetExitCodeProcess(handle: RawHandle, code: *mut u32) -> i32;
            fn CloseHandle(handle: RawHandle) -> i32;
            fn GetLastError() -> u32;
        }
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        const ERROR_INVALID_PARAMETER: u32 = 87;
        const STILL_ACTIVE: u32 = 259;
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if h.is_null() {
                return GetLastError() != ERROR_INVALID_PARAMETER;
            }
            let mut code: u32 = 0;
            let ok = GetExitCodeProcess(h, &mut code);
            CloseHandle(h);
            ok == 0 || code == STILL_ACTIVE
        }
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        true
    }
}

#[cfg(windows)]
#[repr(C)]
struct JobObjectBasicLimitInformation {
    per_process_user_time_limit: i64,
    per_job_user_time_limit: i64,
    limit_flags: u32,
    minimum_working_set_size: usize,
    maximum_working_set_size: usize,
    active_process_limit: u32,
    affinity: usize,
    priority_class: u32,
    scheduling_class: u32,
}

#[cfg(windows)]
#[repr(C)]
struct IoCounters {
    read_operation_count: u64,
    write_operation_count: u64,
    other_operation_count: u64,
    read_transfer_count: u64,
    write_transfer_count: u64,
    other_transfer_count: u64,
}

#[cfg(windows)]
#[repr(C)]
struct JobObjectExtendedLimitInformation {
    basic_limit_information: JobObjectBasicLimitInformation,
    io_info: IoCounters,
    process_memory_limit: usize,
    job_memory_limit: usize,
    peak_process_memory_used: usize,
    peak_job_memory_used: usize,
}

#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateJobObjectW(attrs: *mut core::ffi::c_void, name: *const u16) -> *mut core::ffi::c_void;
    fn SetInformationJobObject(
        job: *mut core::ffi::c_void,
        info_class: i32,
        info: *const core::ffi::c_void,
        info_len: u32,
    ) -> i32;
    fn AssignProcessToJobObject(job: *mut core::ffi::c_void, process: *mut core::ffi::c_void) -> i32;
    fn CloseHandle(handle: *mut core::ffi::c_void) -> i32;
}

/// Put a newly spawned sidecar into a kill-on-close Job Object (best effort:
/// failure never blocks a normal start, it only loses the OS-level backstop).
#[cfg(windows)]
fn attach_to_kill_job(child: &Child) -> Option<usize> {
    use std::os::windows::io::AsRawHandle;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: i32 = 9;
    unsafe {
        let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return None;
        }
        let mut info: JobObjectExtendedLimitInformation = std::mem::zeroed();
        info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = SetInformationJobObject(
            job,
            JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
        );
        if ok == 0 || AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
            CloseHandle(job);
            return None;
        }
        Some(job as usize)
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

/// Only simultaneous reads of the same controller can share a response.
/// The slot holds no data once the last reader leaves.
#[derive(Default)]
struct ReadSlot<T>(Mutex<Weak<PendingRead<T>>>);

struct PendingRead<T> {
    endpoint: (u16, String),
    result: OnceLock<Result<Arc<T>, String>>,
}

impl<T> ReadSlot<T> {
    fn join(&self, endpoint: (u16, String)) -> Arc<PendingRead<T>> {
        let mut slot = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(read) = slot.upgrade() {
            if read.endpoint == endpoint && read.result.get().is_none() {
                return read;
            }
        }
        let read = Arc::new(PendingRead {
            endpoint,
            result: OnceLock::new(),
        });
        *slot = Arc::downgrade(&read);
        read
    }

    fn invalidate(&self) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Weak::new();
    }
}

type ProxyMap = BTreeMap<String, serde_json::Value>;

/// Keep just the last wire payload for equality checks, shared by both windows.
/// A revision is never reused, including when a session ends.
#[derive(Default)]
struct ProxyRevision {
    number: u64,
    payload: Option<Arc<ProxyPayload>>,
}

/// Legacy callers get the original map. Windows polling for changes start at 0.
#[derive(Serialize)]
#[serde(untagged)]
pub enum ProxyList {
    Full(ProxyMap),
    Snapshot(u64, Option<ProxyMap>),
}

impl ProxyList {
    fn read(
        payload: Arc<ProxyPayload>,
        latest: &Mutex<ProxyRevision>,
        known: Option<u64>,
    ) -> Result<Self, String> {
        let decode = || payload.decode().map(|r| r.proxies).map_err(|e| e.to_string());
        let Some(known) = known else {
            return decode().map(Self::Full);
        };
        {
            let last = latest.lock().unwrap_or_else(|p| p.into_inner());
            if known == last.number && last.payload.as_ref() == Some(&payload) {
                return Ok(Self::Snapshot(known, None));
            }
        }
        // Only publish successfully decoded data. Another window may have
        // published the same response while we were parsing.
        let proxies = decode()?;
        let mut last = latest.lock().unwrap_or_else(|p| p.into_inner());
        if last.payload.as_ref() != Some(&payload) {
            last.number += 1;
            last.payload = Some(payload);
        }
        Ok(Self::Snapshot(last.number, Some(proxies)))
    }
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
    proxy_reads: ReadSlot<ProxyPayload>,
    proxy_revision: Mutex<ProxyRevision>,
    connection_reads: ReadSlot<Vec<serde_json::Value>>,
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

/// mihomo's default `geo-update-interval` (hours) when not explicitly disabled.
///
/// In mihomo 1.19.35 `GET /configs` reports `geo-update-interval: 0` while any
/// provider (rule-providers included) is still doing its initial load, and
/// resets it to this default once initial provider loading finishes — even
/// when a provider fails (503 / empty / timeout). We use that transition as a
/// purely local readiness signal, so derived runtime configs must not keep an
/// explicit `geo-update-interval: 0` (which pins `/configs` at `0` forever).
const DEFAULT_GEO_UPDATE_INTERVAL: u64 = 24;

/// Bounded readiness budget (after `/version` answers) for provider initial load.
const PROVIDER_READY_BUDGET_SECS: u64 = 60;

pub(crate) fn use_bundled_rules(doc: &mut Yaml, root: &Path) {
    let Some(providers) = doc.get_mut("rule-providers").and_then(Yaml::as_mapping_mut) else {
        return;
    };
    for (_, provider) in providers.iter_mut() {
        if provider.get("type").and_then(Yaml::as_str) != Some("http") {
            continue;
        }
        let Some(url) = provider.get("url").and_then(Yaml::as_str) else { continue };
        let Some(file) = url.split(['?', '#']).next().unwrap_or_default().rsplit('/').next() else {
            continue;
        };
        let Some(behavior) = provider.get("behavior").and_then(Yaml::as_str) else {
            continue;
        };
        let Some(rule) = bundled_geo_rule(file, behavior, root) else {
            continue;
        };
        if let Some(path) = provider.get("path").and_then(Yaml::as_str) {
            let path = Path::new(path);
            if path.components().all(|component| matches!(component, std::path::Component::CurDir | std::path::Component::Normal(_)))
                && root.join(path).metadata().is_ok_and(|meta| meta.is_file() && meta.len() > 0)
            {
                continue;
            }
        }
        *provider = serde_yaml::to_value(serde_json::json!({
            "type": "inline", "behavior": "classical", "payload": [rule]
        })).expect("string rule provider");
    }
}

fn bundled_geo_rule(file: &str, behavior: &str, root: &Path) -> Option<&'static str> {
    let name = file.to_ascii_lowercase();
    match behavior.trim().to_ascii_lowercase().as_str() {
        "ipcidr" if root.join("geoip.dat").is_file() && root.join("geoip.metadb").is_file() => {
            match name.as_str() {
                "geoip-private.txt" => Some("GEOIP,private,no-resolve"),
                "geoip-cn.txt" => Some("GEOIP,cn,no-resolve"),
                "geoip-telegram.txt" => Some("GEOIP,telegram,no-resolve"),
                _ => None,
            }
        }
        "domain" if root.join("geosite.dat").is_file() => match name.as_str() {
            "geosite-private.txt" => Some("GEOSITE,private"),
            "geosite-cn.txt" => Some("GEOSITE,cn"),
            "geosite-geolocation-not-cn.txt" | "geosite-geolocation-!cn.txt" => {
                Some("GEOSITE,geolocation-!cn")
            }
            "geosite-category-ads-all.txt"
            | "adrules.txt"
            | "adrules-domainset.txt"
            | "adrules_domainset.txt" => Some("GEOSITE,category-ads-all"),
            "geosite-category-games-at-cn.txt" | "geosite-category-games@cn.txt" => {
                Some("GEOSITE,category-games@cn")
            }
            "geosite-apple-cn.txt" => Some("GEOSITE,apple-cn"),
            "geosite-microsoft-at-cn.txt" | "geosite-microsoft@cn.txt" => {
                Some("GEOSITE,microsoft@cn")
            }
            "geosite-openai.txt" => Some("GEOSITE,openai"),
            "geosite-google-gemini.txt" => Some("GEOSITE,google-gemini"),
            "geosite-category-ai-not-cn.txt" | "geosite-category-ai-!cn.txt" => {
                Some("GEOSITE,category-ai-!cn")
            }
            "geosite-anthropic.txt" => Some("GEOSITE,anthropic"),
            "geosite-tiktok.txt" => Some("GEOSITE,tiktok"),
            "geosite-netflix.txt" => Some("GEOSITE,netflix"),
            "geosite-disney.txt" => Some("GEOSITE,disney"),
            "geosite-youtube.txt" => Some("GEOSITE,youtube"),
            "geosite-hbo.txt" => Some("GEOSITE,hbo"),
            "geosite-primevideo.txt" => Some("GEOSITE,primevideo"),
            "geosite-spotify.txt" => Some("GEOSITE,spotify"),
            "geosite-telegram.txt" => Some("GEOSITE,telegram"),
            _ => None,
        },
        _ => None,
    }
}

fn is_zero_geo_update_interval(doc: &Yaml) -> bool {
    doc.get("geo-update-interval")
        .and_then(Yaml::as_u64)
        == Some(0)
}

pub(crate) fn set_default_geo_update_interval(doc: &mut Yaml) {
    if is_zero_geo_update_interval(doc) {
        if let Yaml::Mapping(map) = doc {
            map.insert(
                Yaml::String("geo-update-interval".into()),
                Yaml::Number(DEFAULT_GEO_UPDATE_INTERVAL.into()),
            );
        }
    }
}

/// Validate a staging derivation. Everything stays under `STAGING_WHITELIST`
/// except the single readiness marker `geo-update-interval: 0 -> 24` (allowed
/// only when the candidate explicitly set `0`), which must never appear as an
/// arbitrary config override.
fn validate_staging_derivation(candidate: &Yaml, derived: &Yaml) -> Result<(), String> {
    let marker_ok = is_zero_geo_update_interval(candidate)
        && derived
            .get("geo-update-interval")
            .and_then(Yaml::as_u64)
            == Some(DEFAULT_GEO_UPDATE_INTERVAL);
    let offending: Vec<String> = diff_paths(candidate, derived)
        .into_iter()
        .filter(|p| !(marker_ok && p == "geo-update-interval") && !is_whitelisted(p))
        .collect();
    if offending.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "staging derivation changed non-whitelisted paths: {}",
            offending.join(", ")
        ))
    }
}

fn normalized_dir_key(p: &Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

fn default_geo_search_dirs(target_dir: &Path) -> Vec<PathBuf> {
    let target_key = normalized_dir_key(target_dir);
    let mut dirs = Vec::new();
    let mut seen = std::collections::HashSet::new();

    let mut push = |p: PathBuf| {
        let key = normalized_dir_key(&p);
        if key == target_key || !seen.insert(key) {
            return;
        }
        dirs.push(p);
    };

    // Self-heal ONLY from our own application directories (never another
    // VPN client's AppData / user profile). Release packages bundle the Geo
    // databases into the app's data directory.
    push(target_dir.join("data"));
    push(target_dir.to_path_buf());
    if let Some(exe_dir) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from))
    {
        push(exe_dir.clone());
        push(exe_dir.join("data"));
        if let Some(parent) = exe_dir.parent() {
            push(parent.join("data"));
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

/// Seed missing GeoIP / GeoSite databases into `target_dir` from this app's own
/// bundled data directories (portable/install data dir or executable dir).
/// Never scans other VPN clients' AppData or user profile folders.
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
            proxy_reads: ReadSlot::default(),
            proxy_revision: Mutex::default(),
            connection_reads: ReadSlot::default(),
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
            let _ = ensure_geo_databases_from(data_dir, std::slice::from_ref(&self.data_root));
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
            let _ = ensure_geo_databases_from(data_dir, std::slice::from_ref(&self.data_root));
        }
        self.spawn_process(data_dir, config_path, controller_port, secret)
    }

    fn spawn_process(
        &self,
        data_dir: &Path,
        config_path: &Path,
        controller_port: u16,
        secret: &str,
    ) -> Result<KernelProcess, String> {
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
        #[cfg(windows)]
        let job_handle = attach_to_kill_job(&child);
        Ok(KernelProcess {
            child,
            #[cfg(windows)]
            job_handle,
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
        let secret = proc.secret.clone();
        Self::await_controller(proc.controller_port, &secret, || proc.is_alive())
    }

    fn await_controller(port: u16, secret: &str, mut alive: impl FnMut() -> bool) -> Result<(), String> {
        let started = Instant::now();
        let mut last_err = String::new();
        while started.elapsed() < Duration::from_secs(6) {
            if !alive() {
                return Err("mihomo exited before answering /version".to_string());
            }
            let early = started.elapsed() < Duration::from_millis(600);
            let timeout = Duration::from_millis(if early { 40 } else { 800 });
            let client = ControllerClient::new(port, secret, timeout)
                .map_err(|error| format!("controller client: {error}"))?;
            match client.version() {
                Ok(_) => return Ok(()),
                Err(error) => last_err = error.to_string(),
            }
            std::thread::sleep(Duration::from_millis(if early { 15 } else { 100 }));
        }
        Err(format!("G2 timeout waiting for /version: {last_err}"))
    }

    /// Initialization gate after `/version`: mihomo 1.19.35 answers `/version`
    /// and `/proxies` (and accepts TCP on the mixed port) while rule-providers
    /// are still loading, yet drops forwarded connections until that initial
    /// load finishes. `GET /configs` reports `geo-update-interval: 0` during
    /// that window and switches to the configured/default value (24) once
    /// initial provider loading settles — including failed (503/timeout) or
    /// empty providers, after which forwarding already works.
    ///
    /// Strictly waits for a non-zero `geo-update-interval`: a sustained `0`
    /// is NEVER treated as ready (slow HTTP providers keep it at `0` until
    /// they return, so quiet-window heuristics would falsely pass at 3 s).
    /// Configs without rule-providers, and configs with an explicit non-zero
    /// `geo-update-interval`, already report non-zero and return immediately.
    /// Explicit `geo-update-interval: 0` is rewritten to `24` only in derived
    /// copies (runtime/staging/TUN), never in the user's `final.yaml`.
    ///
    /// `alive` lets callers fail fast on child exit (sidecar `try_wait`, TUN
    /// helper `STATUS`, or process lookup for helper-reported PIDs).
    fn wait_initialization(
        port: u16,
        secret: &str,
        budget: Duration,
        mut alive: impl FnMut() -> bool,
    ) -> Result<(), String> {
        const POLL_INTERVAL: Duration = Duration::from_millis(150);
        let deadline = Instant::now() + budget;
        let client = ControllerClient::new(port, secret, Duration::from_millis(800))
            .map_err(|e| format!("controller client: {e}"))?;
        let mut last_seen: Option<u64> = None;
        let mut last_err = String::new();

        while Instant::now() < deadline {
            if !alive() {
                return Err("mihomo exited while waiting for provider initialization".to_string());
            }
            match client.get_configs() {
                Ok(cfg) => {
                    last_err.clear();
                    match cfg.get("geo-update-interval").and_then(|v| v.as_u64()) {
                        Some(0) => {
                            last_seen = Some(0);
                        }
                        Some(_) => return Ok(()),
                        None => {
                            last_err = "geo-update-interval missing in /configs".to_string();
                        }
                    }
                }
                Err(e) => {
                    last_err = e.to_string();
                }
            }
            if !alive() {
                return Err("mihomo exited while waiting for provider initialization".to_string());
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            std::thread::sleep(POLL_INTERVAL.min(remaining));
        }
        let detail = if !last_err.is_empty() {
            format!("last /configs error: {last_err}")
        } else {
            format!("geo-update-interval still {last_seen:?}")
        };
        Err(format!(
            "G2 init timeout waiting for provider initialization after {}s: {detail}",
            budget.as_secs()
        ))
    }

    /// Initialization gate for a helper-owned TUN kernel. Uses helper STATUS
    /// (and the reported PID when available) to detect child exit while
    /// polling `/configs`, and always stops the TUN kernel on failure so a
    /// half-initialised helper kernel never keeps holding adapter/routes.
    fn wait_tun_ready(&self, port: u16, secret: &str, pid: Option<u32>) -> Result<(), String> {
        let result = (|| -> Result<(), String> {
            Self::wait_controller(port, secret)?;
            let mut last_probe = Instant::now() - Duration::from_secs(1);
            let mut helper_alive = true;
            Self::wait_initialization(
                port,
                secret,
                Duration::from_secs(PROVIDER_READY_BUDGET_SECS),
                || {
                    if last_probe.elapsed() >= Duration::from_millis(500) {
                        last_probe = Instant::now();
                        if let Some(expected) = pid {
                            helper_alive = process_alive(expected);
                        }
                        if helper_alive {
                            if let Ok(st) = aether_sys::default_tun_controller().status() {
                                helper_alive = st.running;
                            }
                        }
                    }
                    helper_alive
                },
            )
        })();
        if result.is_err() {
            let _ = self.tun_stop();
        }
        result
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
        staging_ports: Option<StagingPorts>,
        allow_hot_reload: bool,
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
        if let Err(e) = staging_ports.map_or(Ok(()), |ports| {
            self.run_staging(profile_id, candidate_version, final_yaml, local_files, ports, &mut gates)
        }) {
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

        // ---- remember what was running before touching state machine ----
        // `previous_running` is `Some((profile, version))` when a kernel was
        // serving traffic before this apply (possibly a *different* profile).
        let active_before = self.active_kernel();
        let via_tun = active_before == ActiveKernel::Tun;
        let can_hot_reload = allow_hot_reload && active_before != ActiveKernel::None;
        let previous_running: Option<(String, Option<VersionId>)> = {
            let (p, v) = self.running_target();
            match p {
                Some(p) if active_before != ActiveKernel::None => Some((p, v)),
                _ => None,
            }
        };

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
            // A pending switch means the kernel is not yet confirmed: enter
            // `Reloading` when hot-reloading a live kernel, or `Stopped` so
            // `start_or_reload_main` walks Stopped → Starting → Verifying.
            let mut m = self.machine();
            if can_hot_reload && m.state() == KernelState::Running {
                let _ = m.transition(KernelState::Reloading);
            } else if m.state() != KernelState::Stopped {
                let _ = m.transition(KernelState::Stopped);
            }
        } else if can_hot_reload {
            let mut m = self.machine();
            if m.state() == KernelState::Running {
                let _ = m.transition(KernelState::Reloading);
            }
        }

        let verify_main = |via_tun: bool, target_gates: &mut Vec<GateReport>| -> Result<(), String> {
            let (cport, secret) = self
                .controller_info()
                .ok_or_else(|| "main kernel is not running".to_string())?;
            let n = Self::nodes_loaded(cport, &secret)?;
            target_gates.push(GateReport {
                gate: "G3",
                ok: true,
                detail: format!("{n} proxies loaded"),
            });
            if !via_tun {
                Self::tcp_probe(self.mixed_port())?;
                target_gates.push(GateReport {
                    gate: "G4",
                    ok: true,
                    detail: format!("mixed port {} reachable", self.mixed_port()),
                });
            }
            Ok(())
        };

        // ---- apply to the active kernel (hot-reload first, restart fallback) ----
        let mut fallback_reason: Option<String> = None;
        let mut hot_reloaded = false;
        if can_hot_reload {
            let mut hr_gates = Vec::new();
            match self
                .try_hot_reload_main(&final_path, via_tun)
                .and_then(|()| verify_main(via_tun, &mut hr_gates))
            {
                Ok(()) => {
                    gates.push(GateReport {
                        gate: "G2",
                        ok: true,
                        detail: "main kernel hot-reloaded (/configs)".into(),
                    });
                    gates.extend(hr_gates);
                    hot_reloaded = true;
                }
                Err(err) => {
                    fallback_reason = Some(err);
                    let mut m = self.machine();
                    if m.state() != KernelState::Stopped {
                        let _ = m.transition(KernelState::Stopped);
                    }
                }
            }
        }

        if !hot_reloaded {
            if let Err(e) = self.start_main(&final_path, profile_id, via_tun) {
                let detail = match &fallback_reason {
                    Some(hr) => format!("{e} (after hot-reload error: {hr})"),
                    None => e.clone(),
                };
                gates.push(GateReport {
                    gate: "G2",
                    ok: false,
                    detail: detail.clone(),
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
                    error: Some(format!("{detail}; {}", rb.note)),
                    rollback_failed: rb.failed,
                };
            }
            gates.push(GateReport {
                gate: "G2",
                ok: true,
                detail: match &fallback_reason {
                    Some(hr) => {
                        format!("main kernel /version ok (restart fallback after hot-reload error: {hr})")
                    }
                    None => "main kernel /version ok".into(),
                },
            });

            // ---- main G3 + G4 ----
            if let Err(e) = verify_main(via_tun, &mut gates) {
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
    /// Try hot-reloading the live kernel (Sidecar or helper-owned TUN) via
    /// `PUT /configs?force=true` while preserving its PID, uptime, mixed-port,
    /// controller endpoint, and secret. Never kills or stops the running kernel;
    /// callers fall back to a full restart on error.
    fn try_hot_reload_main(&self, final_path: &Path, via_tun: bool) -> Result<(), String> {
        let (ctl_port, ctl_secret) = if !via_tun {
            let mut guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            let proc = guard
                .as_mut()
                .ok_or_else(|| "sidecar kernel is not running".to_string())?;
            if !proc.is_alive() {
                return Err("sidecar kernel has exited".to_string());
            }
            (proc.controller_port, proc.secret.clone())
        } else {
            self.external_controller()
                .ok_or_else(|| "TUN kernel controller is not registered".to_string())?
        };

        let probe_client = ControllerClient::new(ctl_port, &ctl_secret, Duration::from_secs(2))
            .map_err(|e| format!("hot-reload probe client: {e}"))?;
        let live_cfg = probe_client
            .get_configs()
            .map_err(|e| format!("hot-reload probe /configs failed: {e}"))?;
        let live_mixed_port = live_cfg
            .get("mixed-port")
            .and_then(|v| v.as_u64())
            .and_then(|v| u16::try_from(v).ok())
            .filter(|p| *p > 0)
            .unwrap_or_else(|| self.mixed_port());

        let _ = ensure_geo_databases(&self.data_root);
        let config_path = if via_tun {
            crate::tun_config::prepare_tun_reload_config(
                &self.data_root,
                final_path,
                Some(&self.desired_rule_mode()),
                live_mixed_port,
                ctl_port,
                &ctl_secret,
            )?
        } else {
            self.prepare_runtime_config(final_path, live_mixed_port, ctl_port, &ctl_secret)?
        };

        let reload_client = ControllerClient::new(ctl_port, &ctl_secret, Duration::from_secs(20))
            .map_err(|e| format!("hot-reload client: {e}"))?;
        reload_client
            .put_configs(&config_path.to_string_lossy())
            .map_err(|e| format!("PUT /configs failed: {e}"))?;

        if !via_tun {
            let mut alive = || {
                self.process
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .as_mut()
                    .is_some_and(|p| p.is_alive())
            };
            Self::await_controller(ctl_port, &ctl_secret, &mut alive)?;
            Self::wait_initialization(
                ctl_port,
                &ctl_secret,
                Duration::from_secs(PROVIDER_READY_BUDGET_SECS),
                &mut alive,
            )?;
        } else {
            let mut alive = || self.tun_pid().map(process_alive).unwrap_or(true);
            Self::await_controller(ctl_port, &ctl_secret, &mut alive)?;
            Self::wait_initialization(
                ctl_port,
                &ctl_secret,
                Duration::from_secs(PROVIDER_READY_BUDGET_SECS),
                &mut alive,
            )?;
        }

        let mut m = self.machine();
        if m.state() == KernelState::Reloading {
            let _ = m.transition(KernelState::Verifying);
        }
        Ok(())
    }

    /// * Sidecar: `start_or_reload_main` (restart-based, runtime ports/secret).
    /// * TUN: restart the helper-owned kernel with a TUN config derived from the
    ///   **candidate's** `final.yaml`; register its controller endpoint.
    fn start_main(&self, final_path: &Path, _profile_id: &str, via_tun: bool) -> Result<(), String> {
        if via_tun {
            let _ = self.tun_stop();
            let (port, secret, pid) = match self.tun_start(final_path) {
                Ok(v) => v,
                Err(e) => {
                    let _ = self.tun_stop();
                    return Err(e);
                }
            };
            self.wait_tun_ready(port, &secret, pid)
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
        let (port, secret, _pid) = match self.tun_start(&final_path) {
            Ok(v) => v,
            Err(e) => {
                // The helper may have started mihomo even though our pipe read
                // timed out or reconciliation failed: never leave an untracked
                // TUN kernel holding the adapter / routes behind.
                let _ = self.tun_stop();
                return Err(e);
            }
        };
        let verify = (|| -> Result<(), String> {
            self.wait_tun_ready(port, &secret, _pid)?;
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
        // The helper hook derives its TUN config from the path we pass. Hand it
        // a derived copy when `geo-update-interval: 0` is set so the readiness
        // marker can turn non-zero after provider init; never touch `final.yaml`.
        // Kept in runtime/tun (same `config-*.yaml` housekeeping + ACL) because
        // the child process reads `-f` asynchronously after CreateProcessW.
        // Stale init copies from older runs (>10 min old) are cleaned here.
        let text = std::fs::read_to_string(final_path)
            .map_err(|e| format!("read final for TUN: {e}"))?;
        let mut doc: Yaml =
            serde_yaml::from_str(&text).map_err(|e| format!("parse final for TUN: {e}"))?;
        let input = if is_zero_geo_update_interval(&doc) {
            set_default_geo_update_interval(&mut doc);
            let dir = self.data_root.join("runtime").join("tun");
            std::fs::create_dir_all(&dir).map_err(|e| format!("create tun runtime dir: {e}"))?;
            let _ = aether_sys::restrict_dir_to_current_user(&dir);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let p = entry.path();
                    let is_our_init = p
                        .file_name()
                        .and_then(|n| n.to_str())
                        .map(|n| n.starts_with("config-init-") && n.ends_with(".yaml"))
                        .unwrap_or(false);
                    let old_enough = entry
                        .metadata()
                        .and_then(|m| m.modified())
                        .ok()
                        .and_then(|t| t.elapsed().ok())
                        .map(|age| age > Duration::from_secs(600))
                        .unwrap_or(false);
                    if is_our_init && old_enough {
                        let _ = std::fs::remove_file(&p);
                    }
                }
            }
            let path = dir.join(format!("config-init-{}.yaml", new_session_id()));
            let yaml = serde_yaml::to_string(&doc).map_err(|e| e.to_string())?;
            std::fs::write(&path, yaml).map_err(|e| format!("write tun init config: {e}"))?;
            path
        } else {
            final_path.to_path_buf()
        };
        let (port, secret, pid) = start(&input)?;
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
        *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) = None;
        Ok(())
    }

    /// G2 for a controller endpoint (helper-owned TUN kernel).
    fn wait_controller(port: u16, secret: &str) -> Result<(), String> {
        Self::await_controller(port, secret, || true)
    }

    /// After a failed switch: restore the kernel that was actually serving
    /// before this attempt (which may be a different profile from the candidate).
    ///
    /// - Previously running A: restart A (using the actual running version, or
    ///   A's own last_good when its version was unknown), never the failed
    ///   candidate's config. Previous TUN mode is restored via via_tun too.
    /// - Nothing was running before: reset the candidate's pending pointer to
    ///   its previous last_good if one existed, then stop the kernel so we
    ///   do not start something the user did not have running.
    fn rollback_after_failure(
        &self,
        profile_id: &str,
        last_good: Option<VersionId>,
        seq: u64,
        previous_running: Option<&(String, Option<VersionId>)>,
        via_tun: bool,
        gates: &mut Vec<GateReport>,
    ) -> RollbackResult {
        let plan = plan_rollback(profile_id, last_good, previous_running);
        match plan {
            RollbackPlan::StopClean { candidate_last_good } => {
                if let Some(prev_lg) = candidate_last_good {
                    let store = self.store_for(profile_id);
                    if let Err(e) = store.commit_state(&StatePointer::new(prev_lg, prev_lg, seq)) {
                        gates.push(GateReport {
                            gate: "rollback",
                            ok: false,
                            detail: format!("pointer reset failed: {e}"),
                        });
                        return self.fail_hard(
                            gates,
                            format!("rollback pointer reset failed: {e}"),
                            via_tun,
                        );
                    }
                }
                if via_tun || self.external_controller().is_some() {
                    let _ = self.tun_stop();
                }
                self.stop_main();
                self.machine().set_last_good(None);
                gates.push(GateReport {
                    gate: "rollback",
                    ok: true,
                    detail: "nothing was running before apply: kernel stopped".into(),
                });
                return RollbackResult {
                    failed: false,
                    note: "kernel stopped; nothing was running before".to_string(),
                };
            }
            RollbackPlan::Restore {
                profile: rollback_profile,
                version_hint,
                candidate_last_good,
            } => {
                // 1) Reset candidate's pending pointer when it had a previous
                //    last_good. A first-import candidate has no state.json yet
                //    (nothing was committed before G5) so leave it unset.
                if let Some(prev_lg) = candidate_last_good {
                    let store = self.store_for(profile_id);
                    if let Err(e) = store.commit_state(&StatePointer::new(prev_lg, prev_lg, seq)) {
                        gates.push(GateReport {
                            gate: "rollback",
                            ok: false,
                            detail: format!("pointer write failed: {e}"),
                        });
                        return self.fail_hard(
                            gates,
                            format!("rollback pointer write failed: {e}"),
                            via_tun,
                        );
                    }
                }

                // 2) Resolve which version of the *previously running profile*
                //    to restore: prefer the version that was actually running,
                //    else that profile's own last_good from its state.json.
                let rb_store = self.store_for(&rollback_profile);
                let rollback_version = version_hint.or_else(|| {
                    rb_store
                        .read_state()
                        .ok()
                        .map(|s| s.last_good)
                        .filter(|v| rb_store.version_is_usable(*v))
                });
                let Some(rollback_version) = rollback_version else {
                    return self.fail_hard(
                        gates,
                        format!("no usable previous version for profile {rollback_profile}"),
                        via_tun,
                    );
                };
                if !rb_store.version_is_usable(rollback_version) {
                    return self.fail_hard(
                        gates,
                        format!(
                            "previous version {rollback_version} of {rollback_profile} failed integrity check"
                        ),
                        via_tun,
                    );
                }

                {
                    let mut m = self.machine();
                    match m.state() {
                        KernelState::RollingBack | KernelState::Running => {}
                        KernelState::Stopped | KernelState::Failed => {
                            let _ = m.transition(KernelState::Starting);
                            let _ = m.transition(KernelState::Verifying);
                            let _ = m.transition(KernelState::RollingBack);
                        }
                        _ => {
                            let _ = m.transition(KernelState::Stopped);
                            let _ = m.transition(KernelState::Starting);
                            let _ = m.transition(KernelState::Verifying);
                            let _ = m.transition(KernelState::RollingBack);
                        }
                    }
                }

                let path = rb_store.version_dir(rollback_version).join("final.yaml");
                let restart_via_tun = via_tun;
                if let Err(e) = self.start_main(&path, &rollback_profile, restart_via_tun) {
                    gates.push(GateReport {
                        gate: "rollback",
                        ok: false,
                        detail: e.clone(),
                    });
                    return self.fail_hard(gates, format!("rollback restart failed: {e}"), via_tun);
                }

                // 3) Re-run G3 + G4 against the restarted previous kernel.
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
                *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(rollback_profile.clone());
                *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(rollback_profile.clone());
                *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) =
                    Some(rollback_version);
                self.restore_saved_selections(&rollback_profile);
                RollbackResult {
                    failed: false,
                    note: format!("rolled back to {rollback_profile} {rollback_version}"),
                }
            }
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
                if !dst.exists() && std::fs::hard_link(&src, &dst).is_err() {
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
        let mut candidate_doc: Yaml =
            serde_yaml::from_slice(final_yaml).map_err(|e| format!("parse candidate yaml: {e}"))?;
        use_bundled_rules(&mut candidate_doc, &self.data_root);
        let secret = random_secret();
        let mut derived = derive_staging_config(&candidate_doc, ports, &secret)
            .map_err(|e| format!("derive staging config: {e}"))?;
        // Derived copy only: keep the 0 -> non-zero readiness marker usable even
        // when the user's config explicitly disabled geo auto-update (0). The
        // user's `final.yaml` is never modified.
        set_default_geo_update_interval(&mut derived);
        validate_staging_derivation(&candidate_doc, &derived)?;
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
            let (ctl_port, ctl_secret) = (proc.controller_port, proc.secret.clone());
            Self::wait_initialization(
                ctl_port,
                &ctl_secret,
                Duration::from_secs(PROVIDER_READY_BUDGET_SECS),
                || proc.is_alive(),
            )?;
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
        let controller_port = free_controller_port(mixed).ok_or("no free controller port")?;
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
        let init_result = self.wait_version(&mut proc).and_then(|_| {
            let (ctl_port, ctl_secret) = (proc.controller_port, proc.secret.clone());
            Self::wait_initialization(
                ctl_port,
                &ctl_secret,
                Duration::from_secs(PROVIDER_READY_BUDGET_SECS),
                || proc.is_alive(),
            )
        });
        if let Err(e) = init_result {
            proc.kill();
            let mut m = self.machine();
            if m.state() != KernelState::Failed && m.state() != KernelState::Stopped {
                let _ = m.transition(KernelState::Failed);
            }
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
        use_bundled_rules(&mut doc, &self.data_root);
        let geo_zero = is_zero_geo_update_interval(&doc);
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
            if geo_zero {
                map.insert(
                    "geo-update-interval".into(),
                    Yaml::Number(DEFAULT_GEO_UPDATE_INTERVAL.into()),
                );
            }
            let mut profile = map
                .get("profile")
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
        self.invalidate_reads();
        *self.running_profile.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.running_version.lock().unwrap_or_else(|p| p.into_inner()) = None;
        *self.active_profile.lock().unwrap_or_else(|p| p.into_inner()) = None;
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
        let (port, secret) = self.main_endpoint()?;
        match timeout {
            Some(t) => ControllerClient::new(port, secret, t)
                .map_err(|e| format!("controller client: {e}")),
            None => Self::client_for(port, &secret),
        }
    }

    fn main_endpoint(&self) -> Result<(u16, String), String> {
        let sidecar = {
            let guard = self.process.lock().unwrap_or_else(|p| p.into_inner());
            guard
                .as_ref()
                .map(|proc| (proc.controller_port, proc.secret.clone()))
        };
        // `process` lock released before touching the external endpoint mutex.
        sidecar
            .or_else(|| self.external_controller())
            .ok_or_else(|| "kernel is not running".to_string())
    }

    fn read_snapshot<T>(
        &self,
        slot: &ReadSlot<T>,
        fetch: impl FnOnce(&ControllerClient) -> Result<T, CoreError>,
    ) -> Result<Arc<T>, String> {
        let read = slot.join(self.main_endpoint()?);
        // All process and slot locks have been released before network I/O.
        read.result
            .get_or_init(|| {
                let (port, secret) = &read.endpoint;
                let client = Self::client_for(*port, secret)?;
                fetch(&client).map(Arc::new).map_err(|e| e.to_string())
            })
            .clone()
    }

    fn invalidate_reads(&self) {
        self.proxy_reads.invalidate();
        self.connection_reads.invalidate();
        self.proxy_revision.lock().unwrap_or_else(|p| p.into_inner()).payload = None;
    }

    /// Register the controller endpoint of the helper-owned TUN kernel.
    pub fn set_external_controller(&self, port: u16, secret: String) {
        *self
            .external_controller
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((port, secret));
        self.invalidate_reads();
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
        self.invalidate_reads();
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

    fn proxy_payload(&self) -> Result<Arc<ProxyPayload>, String> {
        self.read_snapshot(&self.proxy_reads, ControllerClient::proxy_payload)
    }

    pub(crate) fn proxy_list(&self, revision: Option<u64>) -> Result<ProxyList, String> {
        ProxyList::read(self.proxy_payload()?, &self.proxy_revision, revision)
    }

    pub fn list_proxies(&self) -> Result<ProxyMap, String> {
        self.proxy_payload()?.decode().map(|r| r.proxies).map_err(|e| e.to_string())
    }

    pub fn select_proxy(&self, group: &str, name: &str) -> Result<(), String> {
        let client = self.main_client()?;
        let result = client.select_proxy(group, name).map_err(|e| e.to_string());
        self.proxy_reads.invalidate();
        result
    }

    pub(crate) fn preview_delays(
        &self,
        source: &Yaml,
        names: &[String],
        url: &str,
    ) -> Result<BTreeMap<String, i64>, String> {
        let port = free_controller_port(0).ok_or("没有可用的本地测速端口")?;
        let secret = random_secret();
        let dir = self.data_root.join("runtime").join(format!("staging-probe-{}", new_session_id()));
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let _cleanup = StagingCleanup(dir.clone());
        aether_sys::restrict_dir_to_current_user(&dir)?;
        let config = probe_config(source, &self.data_root, &dir, port, &secret)?;
        let path = dir.join("config.yaml");
        std::fs::write(&path, serde_yaml::to_string(&config).map_err(|_| "无法生成测速配置")?)
            .map_err(|error| error.to_string())?;
        let mut probe = self.spawn_process(&dir, &path, port, &secret)?;
        self.wait_version(&mut probe).map_err(|_| "无法启动临时测速进程，请检查订阅和内核文件")?;
        Self::wait_initialization(port, &secret, Duration::from_secs(5), || probe.is_alive())?;
        let client = ControllerClient::new(port, &secret, Self::delay_budget(3000))
            .map_err(|error| error.to_string())?;
        let mut provider_for = BTreeMap::new();
        if let Some(providers) = config.get("proxy-providers") {
            let loaded = client.providers_proxies().map_err(|error| error.to_string())?;
            for (provider, entry) in loaded.providers {
                if providers.get(provider.as_str()).is_none() { continue; }
                for node in entry["proxies"].as_array().into_iter().flatten() {
                    if let Some(name) = node["name"].as_str() {
                        provider_for.entry(name.to_owned()).or_insert_with(|| provider.clone());
                    }
                }
            }
            for node in source.get("proxies").and_then(Yaml::as_sequence).into_iter().flatten() {
                if let Some(name) = node.get("name").and_then(Yaml::as_str) {
                    provider_for.remove(name);
                }
            }
        }
        let cursor = AtomicUsize::new(0);
        let results = Mutex::new(BTreeMap::new());
        std::thread::scope(|scope| {
            for _ in 0..names.len().min(8) {
                scope.spawn(|| {
                    while let Some(name) = names.get(cursor.fetch_add(1, Ordering::Relaxed)) {
                        if self.in_transition() || self.active_kernel() != ActiveKernel::None {
                            break;
                        }
                        let delay = match provider_for.get(name) {
                            Some(provider) => client.provider_proxy_delay(provider, name, url, 3000),
                            None => client.proxy_delay(name, url, 3000),
                        }.map(|ms| ms as i64).unwrap_or(-1);
                        results.lock().unwrap().insert(name.clone(), delay);
                    }
                });
            }
        });
        let results = results.into_inner().unwrap();
        if results.len() != names.len() {
            return Err("连接状态已变化，测速已停止".into());
        }
        Ok(results)
    }

    pub fn proxy_delay(&self, name: &str, url: &str, timeout_ms: u32) -> Result<u64, String> {
        let client = self.main_client_with(Some(Self::delay_budget(timeout_ms)))?;
        match client.proxy_delay(name, url, timeout_ms) {
            Ok(delay) => Ok(delay),
            Err(CoreError::InvalidInput(message)) if message.contains(" -> HTTP 404:") => {
                let providers = client.providers_proxies().map_err(|error| error.to_string())?;
                for (provider, entry) in providers.providers {
                    if entry["proxies"].as_array().is_some_and(|nodes| {
                        nodes.iter().any(|node| node["name"].as_str() == Some(name))
                    }) {
                        return client.provider_proxy_delay(&provider, name, url, timeout_ms)
                            .map_err(|error| error.to_string());
                    }
                }
                Err(message)
            }
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn group_delay(&self, group: &str, url: &str, timeout_ms: u32) -> Result<BTreeMap<String, u64>, String> {
        let client = self.main_client_with(Some(Self::delay_budget(timeout_ms)))?;
        client.group_delay(group, url, timeout_ms).map_err(|e| e.to_string())
    }

    pub(crate) fn connection_rows(&self) -> Result<Arc<Vec<serde_json::Value>>, String> {
        self.read_snapshot(&self.connection_reads, |client| {
            Ok(client.connections()?.connections)
        })
    }

    pub fn connections(&self) -> Result<serde_json::Value, String> {
        self.connections_limited(None)
    }

    pub(crate) fn connections_limited(
        &self,
        limit: Option<usize>,
    ) -> Result<serde_json::Value, String> {
        Ok(connection_view(self.connection_rows()?, limit))
    }

    pub fn close_connections(&self) -> Result<(), String> {
        let client = self.main_client()?;
        let result = client.close_connections().map_err(|e| e.to_string());
        self.connection_reads.invalidate();
        result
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
pub(crate) fn mirror_providers_into(
    source: &Yaml,
    root: &Path,
    dir: &Path,
) -> Result<serde_yaml::Mapping, String> {
    let root = root.canonicalize().ok();
    let mut providers = serde_yaml::Mapping::new();
    if let Some(entries) = source.get("proxy-providers").and_then(Yaml::as_mapping) {
        for (index, (key, provider)) in entries.iter().enumerate() {
            let mut local = serde_yaml::Mapping::new();
            if let Some(bytes) = crate::proxy_preview::provider_bytes(root.as_deref(), provider) {
                let cache = format!("provider-{index}.yaml");
                std::fs::write(dir.join(&cache), bytes).map_err(|error| error.to_string())?;
                local.insert("type".into(), "file".into());
                local.insert("path".into(), cache.into());
            } else if let Some(payload) = provider.get("payload").filter(|value| value.is_sequence())
            {
                local.insert("type".into(), "inline".into());
                local.insert("payload".into(), payload.clone());
            } else {
                continue;
            }
            providers.insert(key.clone(), Yaml::Mapping(local));
        }
    }
    Ok(providers)
}

fn probe_config(source: &Yaml, root: &Path, dir: &Path, port: u16, secret: &str) -> Result<Yaml, String> {
    let mut config = serde_yaml::to_value(serde_json::json!({
        "external-controller": format!("127.0.0.1:{port}"), "secret": secret,
        "allow-lan": false, "mixed-port": 0, "log-level": "silent",
        "tun": { "enable": false }, "dns": { "enable": false }, "geo-auto-update": false
    })).map_err(|error| error.to_string())?;
    for key in ["proxies", "hosts", "ipv6", "global-client-fingerprint"] {
        if let Some(value) = source.get(key) {
            config[key] = value.clone();
        }
    }
    let providers = mirror_providers_into(source, root, dir)?;
    if !providers.is_empty() {
        let mut group = serde_yaml::Mapping::new();
        group.insert("name".into(), format!("probe-{port}").into());
        group.insert("type".into(), "select".into());
        group.insert("use".into(), Yaml::Sequence(providers.keys().cloned().collect()));
        config["proxy-providers"] = Yaml::Mapping(providers);
        config["proxy-groups"] = Yaml::Sequence(vec![Yaml::Mapping(group)]);
    }
    Ok(config)
}

/// Self-cleaning isolated mihomo child used by independent-channel bandwidth
/// tests. Dropping it terminates the process (and Job Object) and removes its
/// temporary runtime directory.
pub(crate) struct EphemeralKernel {
    _process: KernelProcess,
    _cleanup: StagingCleanup,
    pub mixed_port: u16,
    pub controller_port: u16,
    pub secret: String,
}

impl EphemeralKernel {
    pub fn client(&self, timeout: Duration) -> Result<ControllerClient, String> {
        ControllerClient::new(self.controller_port, &self.secret, timeout)
            .map_err(|error| error.to_string())
    }
}

impl KernelManager {
    /// Allocate a fresh ACL-restricted temp dir under `runtime/speedtest-*`,
    /// start an isolated mihomo instance on `mixed_port` + `controller_port`,
    /// and wait until both controller and mixed port are ready.
    pub(crate) fn spawn_ephemeral_speedtest(
        &self,
        dir: &Path,
        config: &Yaml,
        mixed_port: u16,
        controller_port: u16,
        secret: &str,
    ) -> Result<EphemeralKernel, String> {
        std::fs::create_dir_all(dir).map_err(|error| error.to_string())?;
        let cleanup = StagingCleanup(dir.to_path_buf());
        aether_sys::restrict_dir_to_current_user(dir)?;
        let path = dir.join("config.yaml");
        let yaml = serde_yaml::to_string(config).map_err(|_| "无法生成独立测速配置")?;
        std::fs::write(&path, yaml).map_err(|error| error.to_string())?;
        let mut proc = self.spawn_process(dir, &path, controller_port, secret)?;
        self.wait_version(&mut proc)
            .map_err(|_| "无法启动独立测速通道，请检查节点配置和内核文件".to_string())?;
        Self::wait_initialization(
            controller_port,
            secret,
            Duration::from_secs(6),
            || proc.is_alive(),
        )?;
        let deadline = Instant::now() + Duration::from_secs(2);
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], mixed_port));
        let mut ready = false;
        while Instant::now() < deadline {
            if !proc.is_alive() {
                return Err("独立测速通道启动后意外退出".to_string());
            }
            if TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_ok() {
                ready = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if !ready {
            return Err("独立测速通道本地端口未就绪".to_string());
        }
        Ok(EphemeralKernel {
            _process: proc,
            _cleanup: cleanup,
            mixed_port,
            controller_port,
            secret: secret.to_string(),
        })
    }

    pub(crate) fn new_speedtest_dir(&self) -> PathBuf {
        self.data_root
            .join("runtime")
            .join(format!("speedtest-{}", new_session_id()))
    }
}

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

/// Keep the full snapshot for statistics and requests. Other windows only
/// transfer the rows they display, with counts from before truncation.
fn connection_view(rows: Arc<Vec<serde_json::Value>>, limit: Option<usize>) -> serde_json::Value {
    let mut snapshot = serde_json::json!({});
    let rows = if let Some(limit) = limit {
        let tcp = rows
            .iter()
            .filter(|row| {
                row["metadata"]["network"]
                    .as_str()
                    .is_some_and(|network| network.eq_ignore_ascii_case("tcp"))
            })
            .count();
        snapshot["total"] = rows.len().into();
        snapshot["tcp"] = tcp.into();
        match Arc::try_unwrap(rows) {
            Ok(mut owned) => {
                owned.truncate(limit);
                owned
            }
            Err(shared) => shared[..limit.min(shared.len())].to_vec(),
        }
    } else {
        Arc::unwrap_or_clone(rows)
    };
    snapshot["connections"] = serde_json::Value::Array(rows);
    snapshot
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
    fn proxy_catalog_only_omits_the_exact_revision_held_by_the_caller() {
        use serde_json::json;
        let latest = Mutex::default();
        let map = json!({"G":{"now":"A"}});
        let read = |known, node| {
            let raw = json!({"proxies":{"G":{"now":node}}}).to_string();
            let payload = Arc::new(ProxyPayload(raw.into_bytes()));
            serde_json::to_value(ProxyList::read(payload, &latest, known).unwrap()).unwrap()
        };
        assert_eq!(read(None, "A"), map);
        assert_eq!(read(Some(0), "A"), json!([1, map]));
        assert_eq!(read(Some(1), "A"), json!([1, null]));
        assert_eq!(read(Some(0), "A"), json!([1, map]));
        assert!(ProxyList::read(Arc::default(), &latest, Some(1)).is_err());
        assert_eq!(read(Some(1), "B"), json!([2, {"G":{"now":"B"}}]));
        latest.lock().unwrap().payload = None;
        assert_eq!(read(Some(2), "B"), json!([3, {"G":{"now":"B"}}]));
    }

    #[test]
    fn snapshot_reads_only_join_pending_requests_for_the_same_session() {
        let slot = ReadSlot::<usize>::default();
        let endpoint = (1234, String::from("first"));
        let first = slot.join(endpoint.clone());
        let second = slot.join(endpoint.clone());
        assert!(Arc::ptr_eq(&first, &second));
        first.result.set(Err("timeout".into())).unwrap();
        assert!(second.result.get().unwrap().is_err());
        let retry = slot.join(endpoint.clone());
        assert!(!Arc::ptr_eq(&first, &retry));
        slot.invalidate();
        let after_write = slot.join(endpoint);
        assert!(!Arc::ptr_eq(&retry, &after_write));
        let restarted = slot.join((1234, String::from("next")));
        assert!(!Arc::ptr_eq(&after_write, &restarted));
    }

    #[test]
    fn limited_connection_views_count_all_rows_without_changing_the_full_response() {
        use serde_json::json;
        let rows = Arc::new(vec![
            json!({"id": "one", "metadata": {"network": "udp"}}),
            json!({"id": "two", "metadata": {"network": "TCP"}}),
            json!({"id": "three", "metadata": {"network": "tcp"}}),
        ]);
        assert_eq!(
            connection_view(rows.clone(), None),
            json!({"connections": *rows})
        );
        assert_eq!(
            connection_view(rows.clone(), Some(1)),
            json!({"connections": [rows[0]], "total": 3, "tcp": 2})
        );
        assert_eq!(
            connection_view(rows, Some(0)),
            json!({"connections": [], "total": 3, "tcp": 2})
        );
    }

    #[test]
    fn preview_probe_is_isolated_and_measures_local_nodes() {
        use std::io::Read;
        let root = temp_test_dir("probe");
        std::fs::create_dir_all(&root).unwrap();
        let _cleanup = StagingCleanup(root.clone());
        let source: Yaml = serde_yaml::from_str(r#"
mixed-port: 7890
external-controller: 0.0.0.0:1234
listeners: [{type: http, port: 8080}]
tun: {enable: true}
dns: {enable: true, listen: ':1053'}
proxies: [{name: local, type: direct}]
proxy-providers:
  cache: {type: http, url: 'https://invalid.example', path: cached.yaml}
rule-providers: {bad: {type: http}}
"#).unwrap();
        std::fs::write(root.join("cached.yaml"), "proxies: [{name: cached, type: direct}]").unwrap();
        let config = probe_config(&source, &root, &root, 1234, "test").unwrap();
        assert_eq!(config["external-controller"], "127.0.0.1:1234");
        assert_eq!(config["mixed-port"], 0);
        assert_eq!(config["tun"]["enable"], false);
        assert_eq!(config["dns"]["enable"], false);
        assert!(config.get("listeners").is_none() && config.get("rule-providers").is_none());
        assert_eq!(config["proxy-providers"]["cache"]["type"], "file");
        assert!(config["proxy-providers"]["cache"].get("url").is_none());
        let Some(exe) = std::env::var_os("AETHER_TEST_MIHOMO") else { return };
        let manager = KernelManager::new(root.clone(), exe.into());
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/generate_204", server.local_addr().unwrap());
        server.set_nonblocking(true).unwrap();
        let worker = std::thread::spawn(move || {
            let start = Instant::now();
            let mut count = 0;
            while count < 2 && start.elapsed() < Duration::from_secs(6) {
                if let Ok((mut stream, _)) = server.accept() {
                    stream.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
                    let mut buffer = [0; 1024];
                    let _ = stream.read(&mut buffer);
                    std::thread::sleep(Duration::from_millis(15));
                    let _ = stream.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                    count += 1;
                } else {
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        });
        let delays = manager.preview_delays(&source, &["local".into(), "cached".into()], &url).unwrap();
        assert_eq!(manager.active_kernel(), ActiveKernel::None);
        assert!(manager.controller_info().is_none());
        assert_eq!(std::fs::read_dir(root.join("runtime")).unwrap().count(), 0);
        worker.join().unwrap();
        assert!(delays["local"] > 0 && delays["cached"] > 0, "{delays:?}");
    }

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
        // Bind outside 7890..=7910 (and outside Windows' ephemeral range) so
        // parallel tests probing mixed-port candidates never race on the
        // exact port we occupy for this assertion.
        let mut udp = None;
        for p in 17800..=18900 {
            if let Ok(u) = UdpSocket::bind(("127.0.0.1", p)) {
                udp = Some(u);
                break;
            }
        }
        let udp = udp.expect("bind a UDP port outside common candidate ranges");
        let port = udp.local_addr().unwrap().port();
        assert!(!mixed_port_is_free(port));
        let picked = pick_mixed_port(port);
        assert_ne!(picked, port);
        // Re-check that the returned port is genuinely bindable on TCP+UDP
        // right now; retry pick once if an unrelated concurrent test grabbed
        // it between pick_mixed_port and our check (TOCTOU window).
        let mut candidate = picked;
        for _ in 0..10 {
            if let (Ok(t), Ok(u)) = (
                TcpListener::bind(("127.0.0.1", candidate)),
                UdpSocket::bind(("127.0.0.1", candidate)),
            ) {
                drop((t, u));
                drop(udp);
                return;
            }
            candidate = pick_mixed_port(candidate);
            assert_ne!(candidate, port);
        }
        panic!("pick_mixed_port never produced a currently bindable port");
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

        let copied = ensure_geo_databases_from(&dst, std::slice::from_ref(&src));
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

    #[test]
    fn default_geo_search_dirs_only_use_this_apps_own_directories() {
        let base = std::env::temp_dir().join(format!(
            "aether-geo-own-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let target = base.join("app-data");
        let dirs = default_geo_search_dirs(&target);
        assert!(dirs.iter().all(|p| {
            let s = p.to_string_lossy().to_ascii_lowercase();
            !s.contains("clash-verge")
                && !s.contains("mihomo-party")
                && !s.contains("flclash")
                && !s.contains("com.follow")
                && !s.contains(".config\\")
        }));
        assert!(dirs
            .iter()
            .any(|p| normalized_dir_key(p) == normalized_dir_key(&target.join("data"))));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_rollback_restores_previous_profile_even_on_first_import_candidate() {
        let a_ver = VersionId(7);
        let plan = plan_rollback(
            "B",
            None,
            Some(&("A".to_string(), Some(a_ver))),
        );
        assert_eq!(
            plan,
            RollbackPlan::Restore {
                profile: "A".to_string(),
                version_hint: Some(a_ver),
                candidate_last_good: None,
            }
        );
    }

    #[test]
    fn plan_rollback_uses_running_profile_last_good_when_version_untracked() {
        let b_lg = VersionId(3);
        let plan = plan_rollback(
            "B",
            Some(b_lg),
            Some(&("A".to_string(), None)),
        );
        assert_eq!(
            plan,
            RollbackPlan::Restore {
                profile: "A".to_string(),
                version_hint: None,
                candidate_last_good: Some(b_lg),
            }
        );
        // When version_hint is None, the runtime falls back to A's own store,
        // never candidate B's last_good.
        let rb_store = VersionStore::new(
            std::env::temp_dir().join("unused-aether-plan-test").join("A"),
        );
        let _ = rb_store;
    }

    #[test]
    fn plan_rollback_stops_cleanly_when_nothing_was_running_before() {
        assert_eq!(
            plan_rollback("B", None, None),
            RollbackPlan::StopClean {
                candidate_last_good: None
            }
        );
        assert_eq!(
            plan_rollback("B", Some(VersionId(4)), None),
            RollbackPlan::StopClean {
                candidate_last_good: Some(VersionId(4))
            }
        );
    }

    #[test]
    fn stop_main_and_tun_stop_clear_stale_active_profile() {
        let root = std::env::temp_dir().join(format!(
            "aether-km-active-test-{}-{}",
            std::process::id(),
            new_session_id()
        ));
        let km = KernelManager::new(root.clone(), root.join("mihomo.exe"));
        *km.active_profile.lock().unwrap() = Some("stale".to_string());
        *km.running_profile.lock().unwrap() = Some("stale".to_string());
        km.stop_main();
        assert_eq!(km.active_profile(), None);
        assert_eq!(km.running_target().0, None);

        // tun_stop without registered helper hooks touches only in-memory state.
        *km.active_profile.lock().unwrap() = Some("stale-tun".to_string());
        *km.running_profile.lock().unwrap() = Some("stale-tun".to_string());
        km.tun_stop().expect("in-memory tun_stop");
        assert_eq!(km.active_profile(), None);
        assert_eq!(km.running_target().0, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aether-km-{tag}-{}-{}",
            std::process::id(),
            new_session_id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn missing_geo_lists_use_inline_rules_and_preserve_cached_and_custom_sources() {
        let root = temp_test_dir("geo-lists");
        for file in ["geoip.dat", "geoip.metadb", "geosite.dat", "cached.txt"] {
            std::fs::write(root.join(file), b"data").unwrap();
        }
        let mut doc: Yaml = serde_yaml::from_str(r#"
rule-providers:
  lan: {type: http, behavior: ipcidr, url: https://example.org/geoip-private.txt}
  cnip: {type: http, behavior: ipcidr, url: https://example.org/geoip-cn.txt}
  tgip: {type: http, behavior: ipcidr, url: https://example.org/geoip-telegram.txt}
  ai: {type: http, behavior: domain, url: https://example.org/geosite-openai.txt}
  cn: {type: http, behavior: domain, url: https://example.org/geosite-cn.txt}
  noncn: {type: http, behavior: domain, url: https://example.org/geosite-geolocation-not-cn.txt}
  ms: {type: http, behavior: domain, url: https://example.org/geosite-microsoft-at-cn.txt}
  gemini: {type: http, behavior: domain, url: https://example.org/geosite-google-gemini.txt}
  aiall: {type: http, behavior: domain, url: https://example.org/geosite-category-ai-not-cn.txt}
  adrules: {type: http, behavior: domain, url: https://example.org/adrules.txt}
  adrules_ds: {type: http, behavior: domain, url: https://example.org/adrules_domainset.txt}
  custom: {type: http, behavior: domain, url: https://example.org/my-custom-list.txt}
  saved: {type: http, behavior: domain, url: https://example.org/geosite-openai.txt, path: ./cached.txt}
"#).unwrap();
        use_bundled_rules(&mut doc, &root);
        let providers = &doc["rule-providers"];
        assert_eq!(providers["lan"]["payload"][0], "GEOIP,private,no-resolve");
        assert_eq!(providers["cnip"]["payload"][0], "GEOIP,cn,no-resolve");
        assert_eq!(providers["tgip"]["payload"][0], "GEOIP,telegram,no-resolve");
        assert_eq!(providers["ai"]["payload"][0], "GEOSITE,openai");
        assert_eq!(providers["cn"]["payload"][0], "GEOSITE,cn");
        assert_eq!(providers["noncn"]["payload"][0], "GEOSITE,geolocation-!cn");
        assert_eq!(providers["ms"]["payload"][0], "GEOSITE,microsoft@cn");
        assert_eq!(providers["gemini"]["payload"][0], "GEOSITE,google-gemini");
        assert_eq!(providers["aiall"]["payload"][0], "GEOSITE,category-ai-!cn");
        assert_eq!(providers["adrules"]["payload"][0], "GEOSITE,category-ads-all");
        assert_eq!(providers["adrules_ds"]["payload"][0], "GEOSITE,category-ads-all");
        assert_eq!(providers["custom"]["type"], "http");
        assert_eq!(providers["saved"]["type"], "http");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn geo_zero_marker_rewrites_derived_runtime_copy_only() {
        let root = temp_test_dir("geo-zero-runtime");
        let km = KernelManager::new(root.clone(), root.join("mihomo.exe"));
        let original = "mixed-port: 7890\ngeo-update-interval: 0\nproxies: []\n";
        let final_path = root.join("final.yaml");
        std::fs::write(&final_path, original).unwrap();

        let derived_path = km
            .prepare_runtime_config(&final_path, 17891, 19291, "secret")
            .unwrap();
        let derived: Yaml =
            serde_yaml::from_str(&std::fs::read_to_string(&derived_path).unwrap()).unwrap();
        assert_eq!(
            derived.get("geo-update-interval").and_then(Yaml::as_u64),
            Some(DEFAULT_GEO_UPDATE_INTERVAL)
        );
        // User's final.yaml must keep explicit 0 (auto-update disabled).
        assert_eq!(std::fs::read_to_string(&final_path).unwrap(), original);

        // Non-zero and absent geo-update-interval are left untouched.
        let explicit = root.join("explicit.yaml");
        std::fs::write(&explicit, "geo-update-interval: 12\n").unwrap();
        let p = km
            .prepare_runtime_config(&explicit, 17892, 19292, "secret")
            .unwrap();
        let doc: Yaml = serde_yaml::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        assert_eq!(doc.get("geo-update-interval").and_then(Yaml::as_u64), Some(12));

        let absent = root.join("absent.yaml");
        std::fs::write(&absent, "mixed-port: 7890\n").unwrap();
        let p = km
            .prepare_runtime_config(&absent, 17893, 19293, "secret")
            .unwrap();
        let doc: Yaml = serde_yaml::from_str(&std::fs::read_to_string(p).unwrap()).unwrap();
        assert!(doc.get("geo-update-interval").is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn staging_geo_marker_is_strictly_scoped_to_explicit_zero() {
        let ports = StagingPorts {
            mixed_port: 17901,
            controller_port: 19301,
        };
        let candidate: Yaml = serde_yaml::from_str(
            "mixed-port: 7890\ngeo-update-interval: 0\nmode: rule\ntun:\n  enable: false\n",
        )
        .unwrap();
        let mut derived = derive_staging_config(&candidate, ports, "s").unwrap();
        set_default_geo_update_interval(&mut derived);
        validate_staging_derivation(&candidate, &derived).unwrap();

        // Tampering with a non-whitelisted field is still rejected.
        if let Yaml::Mapping(map) = &mut derived {
            map.insert("mode".into(), Yaml::String("global".into()));
        }
        assert!(validate_staging_derivation(&candidate, &derived).is_err());

        // A candidate that did not request 0 cannot use geo-update-interval as a diff.
        let non_zero: Yaml =
            serde_yaml::from_str("geo-update-interval: 12\nmode: rule\n").unwrap();
        let mut d2 = derive_staging_config(&non_zero, ports, "s").unwrap();
        set_default_geo_update_interval(&mut d2);
        if let Yaml::Mapping(map) = &mut d2 {
            map.insert(
                "geo-update-interval".into(),
                Yaml::Number(DEFAULT_GEO_UPDATE_INTERVAL.into()),
            );
        }
        assert!(validate_staging_derivation(&non_zero, &d2).is_err());
    }

    fn configs_stub(interval_at: impl Fn(Duration) -> u64 + Send + 'static) -> crate::test_controller::TestController {
        let started = Instant::now();
        crate::test_controller::TestController::start(move |_, path| match path {
            "/version" => (200, r#"{"version":"v1.19.35","meta":true}"#.to_string()),
            "/configs" => {
                let interval = interval_at(started.elapsed());
                (200, format!(r#"{{"geo-update-interval":{interval},"mode":"rule"}}"#))
            }
            _ => (404, "{}".to_string()),
        })
    }

    #[test]
    fn init_wait_returns_immediately_when_no_provider_blocks() {
        let server = configs_stub(|_| 24);
        let t0 = Instant::now();
        let res = KernelManager::wait_initialization(
            server.port,
            "secret",
            Duration::from_secs(5),
            || true,
        );
        let elapsed = t0.elapsed();
        assert!(res.is_ok(), "unexpected error: {res:?}");
        assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
    }

    #[test]
    fn init_wait_does_not_treat_6s_slow_or_503_provider_zero_as_ready() {
        // Provider stays in initial load (geo-update-interval == 0) for 6.5 s
        // — longer than any quiet window or /version timeout — then finishes
        // (success or 503 both transition to the non-zero default 24).
        let server = configs_stub(|elapsed| {
            if elapsed < Duration::from_millis(6500) {
                0
            } else {
                24
            }
        });
        let t0 = Instant::now();
        let res = KernelManager::wait_initialization(
            server.port,
            "secret",
            Duration::from_secs(15),
            || true,
        );
        let elapsed = t0.elapsed();
        assert!(res.is_ok(), "expected ready after provider settled, got {res:?}");
        assert!(
            elapsed >= Duration::from_millis(6300),
            "declared ready too early after {elapsed:?}"
        );
    }

    #[test]
    fn init_wait_times_out_on_persistent_zero_and_on_child_exit() {
        let server = configs_stub(|_| 0);
        let t0 = Instant::now();
        let timeout_res = KernelManager::wait_initialization(
            server.port,
            "secret",
            Duration::from_millis(1200),
            || true,
        );
        let timeout_elapsed = t0.elapsed();
        assert!(timeout_res.is_err(), "persistent 0 must never be ready");
        assert!(timeout_res.unwrap_err().contains("timeout"));
        assert!(timeout_elapsed >= Duration::from_millis(1100));

        let t1 = Instant::now();
        let exit_res = KernelManager::wait_initialization(
            server.port,
            "secret",
            Duration::from_secs(30),
            || t1.elapsed() < Duration::from_millis(300),
        );
        let exit_elapsed = t1.elapsed();
        assert!(exit_res.is_err());
        assert!(exit_res.unwrap_err().contains("exited"));
        assert!(exit_elapsed < Duration::from_secs(3));
    }
}
