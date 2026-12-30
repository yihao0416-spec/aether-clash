//! `aether-sys` — platform bridge traits and implementations.
//!
//! * [`proxy_policy`] — pure, platform-independent system-proxy snapshot policy
//!   (staged `intent`/`written` snapshots + per-field ownership restoration).
//! * `windows` (Windows only) — registry + WinINet system proxy, Named Pipe
//!   client for the TUN helper service, HKCU Run autostart. All FFI is confined
//!   to the private `win_ffi` module.
//!
//! macOS/Linux implementations land in Phase 2; Android/iOS in Phase 3/4.
//! Every `unsafe` block lives in `win_ffi`; all other modules are safe code.

#![deny(unsafe_op_in_unsafe_fn)]

use serde::{Deserialize, Serialize};

pub mod http_get;
pub mod proxy_policy;
#[cfg(windows)]
pub mod single_instance;

pub use http_get::WinHttpGet;

/// 32 cryptographically random bytes from the OS CSPRNG (Windows:
/// `BCryptGenRandom`). `None` when unavailable — callers must not fall back to
/// weak entropy silently.
pub fn os_random_32() -> Option<[u8; 32]> {
    #[cfg(windows)]
    {
        win_ffi::random_bytes_32()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Current user SID (`S-1-5-21-...`), used to restrict helper pipes and
/// runtime directories to the owning user.
pub fn current_user_sid() -> Option<String> {
    #[cfg(windows)]
    {
        win_ffi::current_user_sid_string()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Restrict a directory's DACL to SYSTEM + Administrators + the current user
/// (inheritance disabled). No-op success on non-Windows.
pub fn restrict_dir_to_current_user(path: &std::path::Path) -> Result<(), String> {
    #[cfg(windows)]
    {
        let sid = win_ffi::current_user_sid_string()
            .ok_or_else(|| "cannot determine current user SID".to_string())?;
        win_ffi::restrict_dir_dacl(path, &sid)
    }
    #[cfg(not(windows))]
    {
        let _ = path;
        Ok(())
    }
}

/// Outcome of an elevated launch (see `win_ffi::run_elevated_and_wait`).
#[cfg(windows)]
pub use win_ffi::ElevatedRun;

/// Run an executable elevated via UAC and wait for it.
///
/// `Ok(ElevatedRun::Declined)` means the user dismissed the prompt and nothing
/// ran — callers must keep the current state instead of reporting a failure.
#[cfg(windows)]
pub fn run_elevated(file: &str, args: &str) -> Result<ElevatedRun, String> {
    win_ffi::run_elevated_and_wait(file, args)
}

/// Working-set (RSS) of a process in bytes. `pid = None` → the current process.
/// Non-Windows returns `None`.
pub fn process_working_set_bytes(pid: Option<u32>) -> Option<u64> {
    #[cfg(windows)]
    {
        win_ffi::process_working_set_bytes(pid)
    }
    #[cfg(not(windows))]
    {
        let _ = pid;
        None
    }
}

/// RFC 1918 private ranges — the only addresses a "LAN IP" card may show.
pub fn is_private_lan_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = v4.octets();
    a == 10 || (a == 172 && (16..32).contains(&b)) || (a == 192 && b == 168)
}

/// Virtual / benchmark ranges a proxy client must never present as "the LAN
/// address": `198.18.0.0/15` is the Clash/mihomo TUN fake-ip pool (RFC 2544),
/// `100.64.0.0/10` is CGNAT / Tailscale, `169.254.0.0/16` is APIPA.
pub fn is_virtual_ipv4(v4: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = v4.octets();
    (a == 198 && (b == 18 || b == 19)) || (a == 100 && (64..128).contains(&b)) || a == 169 && b == 254
}

/// Best-effort local LAN IPv4 address of this machine. No packets are sent: a
/// UDP socket `connect` only selects the routing table entry.
///
/// With TUN active the default route points at the virtual adapter, so the
/// socket reports the fake-ip pool (`198.18.x.x`) instead of the real network.
/// When that happens the adapter table is scanned for a real adapter address
/// (Ethernet / Wi-Fi and private ranges first); a virtual address is **never**
/// returned — `None` (the card shows `—`) is the correct answer when the
/// machine has no real adapter at all.
pub fn local_lan_ipv4() -> Option<String> {
    if let Some(v4) = route_probe_ipv4() {
        if !is_virtual_ipv4(v4) {
            return Some(v4.to_string());
        }
    }
    physical_lan_ipv4().map(|v4| v4.to_string())
}

fn route_probe_ipv4() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() && !v4.is_unspecified() => Some(v4),
        _ => None,
    }
}

/// Adapter candidate used to pick the real internet-facing physical NIC so an
/// isolated speedtest kernel can bypass an active TUN adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdapterCandidate {
    index: u32,
    adapter_type: u32,
    ipv4: std::net::Ipv4Addr,
    has_real_gateway: bool,
}

#[cfg(any(windows, test))]
const ETHERNET_TYPE: u32 = 6;
#[cfg(any(windows, test))]
const WIFI_TYPE: u32 = 71;

/// Choose the most plausible real internet-facing adapter index:
/// 1) wired/Wi-Fi + real gateway + private IPv4
/// 2) wired/Wi-Fi + real gateway
/// 3) any non-virtual adapter + real gateway
/// 4) wired/Wi-Fi + private IPv4 (fallback when gateway info is absent)
#[cfg(any(windows, test))]
fn select_physical_adapter_index(rows: &[AdapterCandidate]) -> Option<u32> {
    let real = |r: &&AdapterCandidate| {
        !r.ipv4.is_loopback() && !r.ipv4.is_unspecified() && !is_virtual_ipv4(r.ipv4)
    };
    let wired = |r: &&AdapterCandidate| r.adapter_type == ETHERNET_TYPE || r.adapter_type == WIFI_TYPE;
    rows.iter()
        .find(|r| r.has_real_gateway && wired(r) && real(r) && is_private_lan_ipv4(r.ipv4))
        .or_else(|| rows.iter().find(|r| r.has_real_gateway && wired(r) && real(r)))
        .or_else(|| rows.iter().find(|r| r.has_real_gateway && real(r)))
        .or_else(|| rows.iter().find(|r| wired(r) && real(r) && is_private_lan_ipv4(r.ipv4)))
        .map(|r| r.index)
}

/// Alias of the real physical network interface (e.g. `WLAN`, `以太网`) for
/// binding an ephemeral speedtest kernel outside an active TUN route.
pub fn physical_interface_name() -> Option<String> {
    #[cfg(windows)]
    {
        let candidates: Vec<AdapterCandidate> = win_ffi::adapter_ipv4_rows()
            .into_iter()
            .map(|r| AdapterCandidate {
                index: r.index,
                adapter_type: r.adapter_type,
                ipv4: r.ipv4,
                has_real_gateway: r.has_real_gateway,
            })
            .collect();
        let idx = select_physical_adapter_index(&candidates)?;
        win_ffi::interface_alias_by_index(idx)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// IPv4 of a real (non-virtual) adapter, preferring Ethernet / Wi-Fi and a
/// private address. The virtual ranges above are never returned.
fn physical_lan_ipv4() -> Option<std::net::Ipv4Addr> {
    #[cfg(windows)]
    {
        let adapters = win_ffi::adapter_ipv4_addresses();
        let real = |ip: &std::net::Ipv4Addr| {
            !ip.is_loopback() && !ip.is_unspecified() && !is_virtual_ipv4(*ip)
        };
        let wired = |kind: &u32| {
            *kind == win_ffi::IF_TYPE_ETHERNET_CSMACD || *kind == win_ffi::IF_TYPE_IEEE80211
        };
        // 1) physical + private, 2) any + private, 3) physical, 4) any.
        adapters
            .iter()
            .find(|(k, ip)| wired(k) && real(ip) && is_private_lan_ipv4(*ip))
            .or_else(|| adapters.iter().find(|(_, ip)| real(ip) && is_private_lan_ipv4(*ip)))
            .or_else(|| adapters.iter().find(|(k, ip)| wired(k) && real(ip)))
            .or_else(|| adapters.iter().find(|(_, ip)| real(ip)))
            .map(|(_, ip)| *ip)
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Local calendar date as `YYYY-MM-DD`, used as the traffic-statistics "today"
/// key. Rolls over at **local** midnight (Windows `GetLocalTime`); on other
/// platforms falls back to the UTC date derived from `SystemTime`.
pub fn local_date_string() -> String {
    #[cfg(windows)]
    {
        win_ffi::local_date_string()
    }
    #[cfg(not(windows))]
    {
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        utc_date_from_unix(secs)
    }
}

/// Civil date (`YYYY-MM-DD`) of a UNIX timestamp in UTC (Howard Hinnant's
/// days-from-civil inverse, no chrono dependency).
#[allow(dead_code)]
fn utc_date_from_unix(secs: u64) -> String {
    date_from_days((secs / 86_400) as i64)
}

/// Civil date (`YYYY-MM-DD`) from a day count since 1970-01-01 (Howard
/// Hinnant's `civil_from_days`). Pure arithmetic, no chrono dependency.
fn date_from_days(days: i64) -> String {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = doy - (153 * mp + 2) / 5 + 1; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 }; // [1, 12]
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 of a civil date (Hinnant's `days_from_civil`).
/// Returns `None` for anything that is not a valid `YYYY-MM-DD`.
fn days_from_date(date: &str) -> Option<i64> {
    let mut parts = date.split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64; // [0, 399]
    let mp: u64 = if m > 2 { (m - 3) as u64 } else { (m + 9) as u64 }; // [0, 11]
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy; // [0, 146096]
    Some(era * 146_097 + doe as i64 - 719_468)
}

/// The `count` consecutive local calendar days ending at `today`
/// (oldest first). Days that are not in `today` simply come back as the
/// caller's zeros; this helper only produces the date keys.
pub fn date_window(today: &str, count: usize) -> Vec<String> {
    let Some(today_days) = days_from_date(today) else {
        return vec![today.to_string()];
    };
    let count = count.max(1) as i64;
    (0..count)
        .map(|i| date_from_days(today_days - (count - 1 - i)))
        .collect()
}

/// Compile-time platform identifier (runtime dispatch happens in later phases).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Windows,
    MacOs,
    Linux,
    Android,
    Ios,
    Unknown,
}

impl Platform {
    pub fn as_str(self) -> &'static str {
        match self {
            Platform::Windows => "windows",
            Platform::MacOs => "macos",
            Platform::Linux => "linux",
            Platform::Android => "android",
            Platform::Ios => "ios",
            Platform::Unknown => "unknown",
        }
    }
}

/// Platform this binary was compiled for.
pub fn current_platform() -> Platform {
    if cfg!(target_os = "windows") {
        Platform::Windows
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(target_os = "android") {
        Platform::Android
    } else if cfg!(target_os = "ios") {
        Platform::Ios
    } else {
        Platform::Unknown
    }
}

/// Local proxy endpoint the kernel listens on (loopback only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyEndpoint {
    pub host: String,
    pub port: u16,
}

impl ProxyEndpoint {
    pub fn loopback(port: u16) -> Self {
        ProxyEndpoint {
            host: "127.0.0.1".to_string(),
            port,
        }
    }
}

/// Staged snapshot of the fields *this application actually modifies*.
///
/// Mirrors the v1.1 design: `phase` is `intent` or `written`; `fields` records
/// the field names the app will change; `original` records each field's value
/// before the write (`None` = the value was absent); `written` records the value
/// the app wrote. Restoration compares the **current** value against
/// `original`/`written` per field (never overwrites values that a user changed
/// afterwards).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProxySnapshot {
    /// `"intent"` or `"written"`.
    pub phase: String,
    /// Fields the app is allowed to touch (e.g. `ProxyEnable`, `ProxyServer`).
    pub fields: Vec<String>,
    /// Original values per field (`None` = the value was absent before).
    pub original: Vec<(String, Option<String>)>,
    /// Values written by the app per field.
    pub written: Vec<(String, String)>,
    /// Values written by an *earlier* un-restored snapshot from this app that
    /// this snapshot carried forward (e.g. port changed 7890 to 7891 after an
    /// interrupted apply). They still belong to us, not an external owner.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub previous_written: Vec<(String, String)>,
    /// Actual port written (for diagnostics / ownership comparison).
    pub port: Option<u16>,
    /// Session identifier of the writing session.
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SysError {
    /// Platform implementation not shipped in this milestone.
    Unsupported(&'static str),
    /// The privileged helper/service is not installed or not running.
    HelperUnavailable(String),
    /// Operation failed at the OS level.
    Os(String),
}

impl std::fmt::Display for SysError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SysError::Unsupported(what) => write!(f, "not supported in this build: {what}"),
            SysError::HelperUnavailable(msg) => write!(f, "privileged helper unavailable: {msg}"),
            SysError::Os(msg) => write!(f, "os error: {msg}"),
        }
    }
}

impl std::error::Error for SysError {}

/// System-proxy bridge (desktop only; Android/iOS have no system-proxy layer).
pub trait SystemProxyController: Send + Sync {
    /// Read the current values of the fields this app would modify.
    fn read_snapshot(&self) -> Result<ProxySnapshot, SysError>;
    /// Apply `endpoint`; must persist `phase=intent` before writing and update to
    /// `phase=written` only after read-back confirmation.
    fn apply(&self, endpoint: &ProxyEndpoint) -> Result<ProxySnapshot, SysError>;
    /// Restore with per-field ownership rules (only fields whose current value
    /// equals the recorded `written` value are restored).
    fn restore(&self, snapshot: &ProxySnapshot) -> Result<proxy_policy::RestoreOutcome, SysError>;
    /// Load the persisted snapshot left by a previous session (crash recovery).
    fn load_snapshot(&self) -> Result<Option<ProxySnapshot>, SysError>;
}

/// TUN bridge (desktop: privileged helper; mobile: VpnService / NE).
pub trait TunController: Send + Sync {
    /// Whether the privileged helper / VPN permission is installed.
    fn is_installed(&self) -> Result<bool, SysError>;
    /// Start the TUN kernel using the given config path and data root.
    fn start(&self, config_path: &str, data_root: &str) -> Result<TunStatus, SysError>;
    fn stop(&self) -> Result<(), SysError>;
    fn status(&self) -> Result<TunStatus, SysError>;
}

/// Snapshot of the privileged TUN helper state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TunStatus {
    /// `true` when the helper reports a running TUN kernel.
    pub running: bool,
    /// PID of the TUN kernel process when running.
    pub pid: Option<u32>,
    /// Last error reported by the helper (cleared on success).
    pub last_error: Option<String>,
}

/// Where the built-in TUN helper service stands, without touching the pipe.
///
/// These answers are independent and must not be collapsed:
/// * **registered** — the SCM knows the service (the settings page can offer
///   "uninstall" even while the service is stopped);
/// * **running** — the SCM reports the service process as up;
/// * **pending** — the SCM reports a start/stop/pause in progress;
/// * the pipe probe can still fail transiently while any of them hold — that is
///   neither "not installed" nor a reason to re-run the installer (which would
///   ask for UAC again).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct TunServiceState {
    /// The service is registered with the SCM.
    pub registered: bool,
    /// The SCM reports the service as running.
    pub running: bool,
    /// The SCM reports a transition in progress (start / stop / pause pending).
    pub pending: bool,
}

/// Query the SCM for the helper service (`sc query`, no elevation needed).
///
/// Returns `None` when the state cannot be determined (non-Windows, `sc.exe`
/// missing, unexpected output) — callers then fall back to the pipe probe
/// instead of assuming "not installed".
#[cfg(windows)]
pub fn tun_service_state(service: &str) -> Option<TunServiceState> {
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut cmd = std::process::Command::new("sc.exe");
    cmd.args(["query", service]);
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let text = stdout.as_ref();
    // A missing service fails with 1060 (`ERROR_SERVICE_DOES_NOT_EXIST`); which
    // stream carries it depends on the Windows build, so both are checked — but
    // only when the output is not a real query result (a running service may
    // legitimately report 1060 as its exit code).
    let looks_like_query = text.contains("SERVICE_NAME") || text.contains("STATE");
    let missing = stderr.contains("1060")
        || (text.contains("1060") && !looks_like_query)
        || (text.trim().is_empty() && !out.status.success());
    if missing {
        return Some(TunServiceState {
            registered: false,
            running: false,
            pending: false,
        });
    }
    // `sc query` prints the state as a **number** before its (localized) word:
    //   1 STOPPED · 2 START_PENDING · 3 STOP_PENDING · 4 RUNNING
    //   5 CONTINUE_PENDING · 6 PAUSE_PENDING · 7 PAUSED
    // Reading the number keeps this independent of the UI language. The other
    // numeric fields cannot be mistaken for it: TYPE is 10 / 20, exit codes are
    // 0, checkpoint / wait hint are hex, and the PID line comes after STATE.
    let mut code: Option<u32> = None;
    for line in text.lines() {
        let Some((_, rest)) = line.split_once(':') else {
            continue;
        };
        let Some(token) = rest.split_whitespace().next() else {
            continue;
        };
        if let Ok(n) = token.parse::<u32>() {
            if (1..=7).contains(&n) {
                code = Some(n);
                break;
            }
        }
    }
    match code {
        Some(4) => Some(TunServiceState {
            registered: true,
            running: true,
            pending: false,
        }),
        Some(2) | Some(3) | Some(5) | Some(6) => Some(TunServiceState {
            registered: true,
            running: false,
            pending: true,
        }),
        Some(_) => Some(TunServiceState {
            registered: true,
            running: false,
            pending: false,
        }),
        None if text.contains("SERVICE_NAME") || text.contains("STATE") => {
            // Recognisable output, unparseable state line: fall back to the word.
            Some(TunServiceState {
                registered: true,
                running: text.contains("RUNNING"),
                pending: false,
            })
        }
        None => None,
    }
}

#[cfg(not(windows))]
pub fn tun_service_state(_service: &str) -> Option<TunServiceState> {
    None
}

/// Put `text` on the system clipboard (Windows: `CF_UNICODETEXT`).
///
/// Used by the tray's "复制代理地址" — the desktop shell has no clipboard
/// dependency of its own, and this keeps every `unsafe` in `win_ffi`.
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_ffi::set_clipboard_text(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Err("clipboard is only supported on Windows".to_string())
    }
}

/// Always-unsupported fallback used on platforms without an implementation.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedProxy;

impl SystemProxyController for UnsupportedProxy {
    fn read_snapshot(&self) -> Result<ProxySnapshot, SysError> {
        Err(SysError::Unsupported("system proxy bridge"))
    }
    fn apply(&self, _endpoint: &ProxyEndpoint) -> Result<ProxySnapshot, SysError> {
        Err(SysError::Unsupported("system proxy bridge"))
    }
    fn restore(&self, _snapshot: &ProxySnapshot) -> Result<proxy_policy::RestoreOutcome, SysError> {
        Err(SysError::Unsupported("system proxy bridge"))
    }
    fn load_snapshot(&self) -> Result<Option<ProxySnapshot>, SysError> {
        Err(SysError::Unsupported("system proxy bridge"))
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedTun;

impl TunController for UnsupportedTun {
    fn is_installed(&self) -> Result<bool, SysError> {
        Err(SysError::Unsupported("tun bridge"))
    }

    fn start(&self, _config_path: &str, _data_root: &str) -> Result<TunStatus, SysError> {
        Err(SysError::Unsupported("tun bridge"))
    }
    fn stop(&self) -> Result<(), SysError> {
        Err(SysError::Unsupported("tun bridge"))
    }
    fn status(&self) -> Result<TunStatus, SysError> {
        Err(SysError::Unsupported("tun bridge"))
    }
}

#[cfg(windows)]
pub mod autostart;
#[cfg(windows)]
mod win_ffi;
#[cfg(windows)]
pub mod windows;

#[derive(Debug, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemConnection {
    pub local_ip: std::net::IpAddr,
    pub local_port: u16,
    pub remote_ip: std::net::IpAddr,
    pub remote_port: u16,
    pub process_id: u32,
    pub process_name: Option<String>,
    pub protocol: String,
    pub source: String,
}

#[derive(Debug, Clone)]
pub struct VpnProfileMetadata {
    pub id: String,
    pub name: String,
    pub url: Option<String>,
    pub updated_at: Option<u64>,
    pub userinfo: Option<aether_core::profile::SubscriptionUserinfo>,
}

pub fn flclash_profile_metadata(path: &std::path::Path) -> Result<Vec<VpnProfileMetadata>, String> {
    #[cfg(windows)]
    { win_ffi::flclash_profile_metadata(path) }
    #[cfg(not(windows))]
    { let _ = path; Ok(Vec::new()) }
}

pub fn system_connections() -> Result<Vec<SystemConnection>, String> {
    #[cfg(windows)]
    {
        win_ffi::system_connections()
    }
    #[cfg(not(windows))]
    {
        Err("系统连接视图目前支持 Windows".into())
    }
}

/// WinHTTP-backed getter implementing `aether-core`'s `HttpGetter`.
pub struct SysHttpGetter;

impl aether_core::profile::HttpGetter for SysHttpGetter {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
    ) -> Result<aether_core::profile::HttpGetResponse, String> {
        let (status, resp_headers, body) = WinHttpGet.get_raw(url, headers, timeout_ms)?;
        Ok(aether_core::profile::HttpGetResponse {
            status,
            headers: resp_headers,
            body,
        })
    }
}

type RawHttpReply = Result<(u16, Vec<(String, String)>, Vec<u8>), String>;

fn should_retry_transport(res: &RawHttpReply) -> bool {
    match res {
        Err(_) => true,
        Ok((502 | 503 | 504, _, _)) => true,
        Ok(_) => false,
    }
}

fn fetch_with_fallback_order(
    mut step1: impl FnMut() -> RawHttpReply,
    mut step2: impl FnMut() -> RawHttpReply,
    step3: Option<&mut dyn FnMut() -> RawHttpReply>,
) -> RawHttpReply {
    let first = step1();
    if !should_retry_transport(&first) {
        return first;
    }
    let second = step2();
    if !should_retry_transport(&second) {
        return second;
    }
    let (mut best_http, first_err) = match (first, second) {
        (_, Ok(resp)) => (Some(resp), None),
        (Ok(resp), Err(_)) => (Some(resp), None),
        (Err(e1), Err(_)) => (None, Some(e1)),
    };
    if let Some(s3) = step3 {
        let third = s3();
        if !should_retry_transport(&third) {
            return third;
        }
        if let Ok(resp) = third {
            best_http = Some(resp);
        }
    }
    if let Some(http) = best_http {
        return Ok(http);
    }
    Err(first_err.unwrap_or_else(|| "request failed".to_string()))
}

/// Smart HTTP getter for subscriptions: tries automatic system proxy first
/// (capped at 8 s), bypasses a dead system proxy via direct `NO_PROXY` (6 s),
/// and finally falls back to the running kernel's local proxy (6 s) when set.
pub struct FallbackHttpGetter {
    pub local_proxy: Option<String>,
}

impl aether_core::profile::HttpGetter for FallbackHttpGetter {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
    ) -> Result<aether_core::profile::HttpGetResponse, String> {
        let getter = WinHttpGet;
        let t1 = timeout_ms.min(8_000);
        let t2 = timeout_ms.min(6_000);
        let max_body = http_get::MAX_SUBSCRIPTION_BODY;
        let via_local = |p: &str| {
            getter.get_raw_capped_via(url, headers, t2, max_body, Some(p))
        };
        let (status, resp_headers, body) = match self.local_proxy.as_deref() {
            Some(p) => {
                let mut s3 = || via_local(p);
                fetch_with_fallback_order(
                    || getter.get_raw_capped(url, headers, t1, max_body),
                    || getter.get_raw_direct_capped(url, headers, t2, max_body),
                    Some(&mut s3),
                )?
            }
            None => fetch_with_fallback_order(
                || getter.get_raw_capped(url, headers, t1, max_body),
                || getter.get_raw_direct_capped(url, headers, t2, max_body),
                None,
            )?,
        };
        Ok(aether_core::profile::HttpGetResponse {
            status,
            headers: resp_headers,
            body,
        })
    }
}

/// Returns the system-proxy controller for the compiled platform.
pub fn default_proxy_controller() -> Box<dyn SystemProxyController> {
    #[cfg(windows)]
    {
        return Box::new(windows::WindowsProxyController::new());
    }
    #[cfg(not(windows))]
    {
        Box::new(UnsupportedProxy)
    }
}

/// Returns the TUN controller for the compiled platform.
pub fn default_tun_controller() -> Box<dyn TunController> {
    #[cfg(windows)]
    {
        return Box::new(windows::WindowsTunController::new());
    }
    #[cfg(not(windows))]
    {
        Box::new(UnsupportedTun)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_matches_target_os() {
        let p = current_platform();
        if cfg!(target_os = "windows") {
            assert_eq!(p, Platform::Windows);
            assert_eq!(p.as_str(), "windows");
        } else if cfg!(target_os = "macos") {
            assert_eq!(p, Platform::MacOs);
        } else if cfg!(target_os = "linux") && !cfg!(target_os = "android") {
            assert_eq!(p, Platform::Linux);
        }
    }

    #[test]
    fn unsupported_stubs_return_unsupported_errors() {
        assert!(matches!(
            UnsupportedProxy.read_snapshot(),
            Err(SysError::Unsupported(_))
        ));
        assert!(matches!(
            UnsupportedTun.start("/x", "/d"),
            Err(SysError::Unsupported(_))
        ));
    }

    #[test]
    fn loopback_endpoint_is_127_0_0_1() {
        let e = ProxyEndpoint::loopback(7890);
        assert_eq!(e.host, "127.0.0.1");
        assert_eq!(e.port, 7890);
    }

    #[test]
    fn snapshot_serialises_for_ui() {
        let snap = ProxySnapshot {
            phase: "intent".to_string(),
            fields: vec!["ProxyEnable".into(), "ProxyServer".into()],
            original: vec![("ProxyEnable".into(), Some("0".into())), ("ProxyServer".into(), None)],
            written: vec![
                ("ProxyEnable".into(), "1".into()),
                ("ProxyServer".into(), "127.0.0.1:7890".into()),
            ],
            previous_written: Vec::new(),
            port: Some(7890),
            session_id: Some("s-1".into()),
        };
        let json = serde_json::to_string(&snap).unwrap();
        let back: ProxySnapshot = serde_json::from_str(&json).unwrap();
        assert_eq!(snap, back);
    }

    #[test]
    fn current_process_working_set_is_plausible() {
        // On Windows this must report a non-zero RSS for our own process; on
        // other targets it returns None by design.
        match process_working_set_bytes(None) {
            Some(bytes) => assert!(bytes > 0, "current process RSS should be > 0"),
            None => assert!(!cfg!(windows), "Windows should always report a working set"),
        }
    }

    #[test]
    fn missing_pid_working_set_is_none() {
        // PID 0xFFFF_FFFE is not a real process → must not panic, returns None.
        let r = process_working_set_bytes(Some(u32::MAX - 1));
        assert!(r.is_none() || r == Some(0));
    }

    #[test]
    fn local_lan_ipv4_is_well_formed_or_none() {
        if let Some(ip) = local_lan_ipv4() {
            let parsed: std::net::Ipv4Addr = ip.parse().expect("must be a dotted IPv4");
            assert!(!parsed.is_loopback(), "loopback is not a LAN address");
            assert!(!parsed.is_unspecified());
        }
        // `None` is acceptable (no route / offline) and must not panic.
    }

    #[test]
    fn fake_ip_and_cgnat_ranges_are_never_lan_addresses() {
        use std::net::Ipv4Addr;
        // The TUN fake-ip pool (RFC 2544) and CGNAT / APIPA must be rejected.
        for ip in [
            "198.18.0.1",
            "198.19.255.254",
            "100.64.0.1",
            "100.127.255.255",
            "169.254.10.1",
        ] {
            assert!(is_virtual_ipv4(ip.parse::<Ipv4Addr>().unwrap()), "{ip}");
            assert!(!is_private_lan_ipv4(ip.parse::<Ipv4Addr>().unwrap()), "{ip}");
        }
        // Real LAN ranges stay usable.
        for ip in ["192.168.1.20", "10.0.0.5", "172.16.4.9", "172.31.255.1"] {
            let v4 = ip.parse::<Ipv4Addr>().unwrap();
            assert!(is_private_lan_ipv4(v4), "{ip}");
            assert!(!is_virtual_ipv4(v4), "{ip}");
        }
        // 172.15 / 172.32 are outside RFC 1918; public addresses too.
        for ip in ["172.15.0.1", "172.32.0.1", "8.8.8.8", "1.1.1.1"] {
            assert!(!is_private_lan_ipv4(ip.parse::<Ipv4Addr>().unwrap()), "{ip}");
        }
    }

    #[test]
    fn the_reported_lan_ip_is_never_a_tun_fake_ip() {
        // Regression: with TUN active the route probe used to report the
        // mihomo fake-ip pool (`198.18.0.1`) as "the LAN address".
        if let Some(ip) = local_lan_ipv4() {
            let v4: std::net::Ipv4Addr = ip.parse().expect("must be a dotted IPv4");
            assert!(
                !is_virtual_ipv4(v4),
                "a virtual/fake-ip address must never be reported as the LAN IP: {ip}"
            );
        }
    }

    #[test]
    fn select_physical_adapter_prefers_gateway_physical_over_wsl_and_tun() {
        use std::net::Ipv4Addr;
        let rows = [
            // vEthernet (WSL): private IP, wired type, no gateway.
            AdapterCandidate {
                index: 57,
                adapter_type: ETHERNET_TYPE,
                ipv4: Ipv4Addr::new(172, 29, 112, 1),
                has_real_gateway: false,
            },
            // vEthernet (Default Switch): private IP, wired type, no gateway.
            AdapterCandidate {
                index: 8,
                adapter_type: ETHERNET_TYPE,
                ipv4: Ipv4Addr::new(172, 19, 160, 1),
                has_real_gateway: false,
            },
            // Meta TUN adapter: fake-ip pool.
            AdapterCandidate {
                index: 67,
                adapter_type: 53,
                ipv4: Ipv4Addr::new(198, 18, 0, 1),
                has_real_gateway: false,
            },
            // Real WLAN adapter with gateway.
            AdapterCandidate {
                index: 28,
                adapter_type: WIFI_TYPE,
                ipv4: Ipv4Addr::new(192, 168, 9, 129),
                has_real_gateway: true,
            },
            // Unplugged Ethernet with APIPA.
            AdapterCandidate {
                index: 30,
                adapter_type: ETHERNET_TYPE,
                ipv4: Ipv4Addr::new(169, 254, 200, 242),
                has_real_gateway: false,
            },
        ];
        assert_eq!(select_physical_adapter_index(&rows), Some(28));
        // When only a gateway-less wired private adapter exists, fall back cleanly.
        assert_eq!(select_physical_adapter_index(&rows[..2]), Some(57));
        // Virtual-only adapters never get selected.
        assert_eq!(select_physical_adapter_index(&rows[2..3]), None);
    }

    #[test]
    fn physical_interface_name_is_valid_or_none() {
        if let Some(name) = physical_interface_name() {
            assert!(!name.trim().is_empty());
        }
    }

    #[test]
    fn utc_date_matches_known_timestamps() {
        // 1970-01-01, 2000-02-29 (leap), 2026-12-18, and a 23:59:59 boundary.
        assert_eq!(utc_date_from_unix(0), "1970-01-01");
        assert_eq!(utc_date_from_unix(951_782_400), "2000-02-29");
        assert_eq!(utc_date_from_unix(1_797_552_000), "2026-12-18");
        assert_eq!(utc_date_from_unix(1_797_638_399), "2026-12-18");
        assert_eq!(utc_date_from_unix(1_797_638_400), "2026-12-19");
    }

    #[test]
    fn date_round_trips_through_days() {
        for date in ["1970-01-01", "1999-12-31", "2000-02-29", "2024-03-01", "2026-12-18"] {
            let days = days_from_date(date).expect("parse");
            assert_eq!(date_from_days(days), date);
        }
        assert_eq!(days_from_date("not-a-date"), None);
        assert_eq!(days_from_date("2026-13-01"), None);
        assert_eq!(days_from_date("2026-01-32"), None);
        assert_eq!(days_from_date("2026-01"), None);
    }

    #[test]
    fn date_window_is_consecutive_and_ends_at_today() {
        let w = date_window("2026-01-03", 7);
        assert_eq!(
            w,
            vec![
                "2025-12-28",
                "2025-12-29",
                "2025-12-30",
                "2025-12-31",
                "2026-01-01",
                "2026-01-02",
                "2026-01-03",
            ]
        );
        // Leap year February.
        let feb = date_window("2024-03-02", 4);
        assert_eq!(feb, vec!["2024-02-28", "2024-02-29", "2024-03-01", "2024-03-02"]);
        // Single day and invalid input degrade gracefully.
        assert_eq!(date_window("2026-01-03", 1), vec!["2026-01-03"]);
        assert_eq!(date_window("garbage", 7), vec!["garbage"]);
    }

    #[test]
    fn local_date_string_is_iso_formatted() {
        let d = local_date_string();
        assert_eq!(d.len(), 10, "expected YYYY-MM-DD, got {d:?}");
        let bytes = d.as_bytes();
        assert_eq!(bytes[4], b'-');
        assert_eq!(bytes[7], b'-');
        let year: u32 = d[0..4].parse().expect("year");
        assert!(year >= 2020 && year < 2200, "implausible year: {year}");
    }

    #[test]
    fn fallback_getter_returns_immediately_on_success() {
        let mut s2_called = false;
        let mut s3_called = false;
        let mut s3 = || {
            s3_called = true;
            Ok((200, vec![], b"s3".to_vec()))
        };
        let res = fetch_with_fallback_order(
            || Ok((200, vec![], b"s1".to_vec())),
            || {
                s2_called = true;
                Ok((200, vec![], b"s2".to_vec()))
            },
            Some(&mut s3),
        )
        .expect("ok");
        assert_eq!(res.2, b"s1");
        assert!(!s2_called);
        assert!(!s3_called);
    }

    #[test]
    fn fallback_getter_retries_direct_on_502_or_err() {
        let mut s3_called = false;
        let mut s3 = || {
            s3_called = true;
            Ok((200, vec![], b"s3".to_vec()))
        };
        let res = fetch_with_fallback_order(
            || Ok((502, vec![], b"bad gw".to_vec())),
            || Ok((200, vec![], b"direct".to_vec())),
            Some(&mut s3),
        )
        .expect("ok");
        assert_eq!(res.2, b"direct");
        assert!(!s3_called);

        let res2 = fetch_with_fallback_order(
            || Err("timeout".to_string()),
            || Ok((200, vec![], b"direct2".to_vec())),
            None,
        )
        .expect("ok");
        assert_eq!(res2.2, b"direct2");
    }

    #[test]
    fn fallback_getter_falls_back_to_local_proxy_when_direct_fails() {
        let mut s3 = || Ok((200, vec![], b"tunnel".to_vec()));
        let res = fetch_with_fallback_order(
            || Err("sys timeout".to_string()),
            || Err("direct reset".to_string()),
            Some(&mut s3),
        )
        .expect("ok");
        assert_eq!(res.2, b"tunnel");
    }

    #[test]
    fn fallback_getter_does_not_retry_on_404() {
        let mut s2_called = false;
        let res = fetch_with_fallback_order(
            || Ok((404, vec![], b"missing".to_vec())),
            || {
                s2_called = true;
                Ok((200, vec![], b"s2".to_vec()))
            },
            None,
        )
        .expect("ok");
        assert_eq!(res.0, 404);
        assert!(!s2_called);
    }
}
