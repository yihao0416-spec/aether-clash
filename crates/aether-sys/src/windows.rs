//! Windows platform bridges (M1.3).
//!
//! * [`WindowsProxyController`] — registry `HKCU\Software\Microsoft\Windows\
//!   CurrentVersion\Internet Settings` (`ProxyEnable`, `ProxyServer`,
//!   `ProxyOverride`) + WinINet `InternetSetOptionW(SETTINGS_CHANGED, REFRESH)`.
//!   Implements the staged `intent → written` snapshot protocol; the restore
//!   decision logic is the pure [`crate::proxy_policy::plan_restore`].
//! * [`WindowsTunController`] — Named Pipe client for the privileged helper
//!   service (`aether-service.exe`, pipe `\\.\pipe\aether-clash-tun`). The
//!   service runs the TUN kernel with `tun.enable: true` and answers `STATUS`,
//!   `START` and `STOP`; a `START` carries a client token that the helper
//!   echoes back, so a lost reply can be reconciled against the kernel that
//!   attempt actually started.

use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::proxy_policy::{
    build_intent_snapshot, managed_fields, plan_apply, plan_restore, FieldMap, RestoreOutcome,
    FIELD_PROXY_ENABLE, FIELD_PROXY_OVERRIDE, FIELD_PROXY_SERVER,
};
use crate::win_ffi as ffi;
use crate::{ProxyEndpoint, ProxySnapshot, SysError, SystemProxyController, TunController, TunStatus};

const INTERNET_SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
pub const TUN_PIPE_NAME: &str = r"\\.\pipe\aether-clash-tun";
pub const TUN_SERVICE_NAME: &str = "AetherClashTun";

/// Identifier for one `START` attempt, echoed by the helper so a lost reply can
/// be reconciled against the kernel that attempt actually started. Uniqueness
/// is all that matters — it is not a secret.
fn new_start_token() -> String {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    match crate::os_random_32() {
        Some(bytes) => {
            const HEX: &[u8; 16] = b"0123456789abcdef";
            let mut token = String::with_capacity(bytes.len() * 2);
            for b in bytes {
                token.push(HEX[(b >> 4) as usize] as char);
                token.push(HEX[(b & 0x0f) as usize] as char);
            }
            token
        }
        None => {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            format!("{}-{nanos}-{n}", std::process::id())
        }
    }
}

// ---------------------------------------------------------------------------
// Low-level registry helpers
// ---------------------------------------------------------------------------

fn last_error(context: &str) -> SysError {
    let code = unsafe { ffi::GetLastError() };
    SysError::Os(format!("{context} failed (win32 error {code})"))
}

/// Read a registry string value. `Ok(None)` when the value (or the key) is absent.
fn reg_get_string(sub_key: &str, value: &str) -> Result<Option<String>, SysError> {
    let sub = ffi::wide(sub_key);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe { ffi::RegOpenKeyExW(ffi::HKEY_CURRENT_USER, sub.as_ptr(), 0, ffi::KEY_READ, &mut key) };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegOpenKeyExW failed ({rc})")));
    }
    let name = ffi::wide(value);
    let mut value_type: ffi::DWORD = 0;
    let mut size: ffi::DWORD = 0;
    let rc = unsafe {
        ffi::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        unsafe { ffi::RegCloseKey(key) };
        return Ok(None);
    }
    if rc != ffi::ERROR_SUCCESS {
        unsafe { ffi::RegCloseKey(key) };
        return Err(SysError::Os(format!("RegQueryValueExW(size) failed ({rc})")));
    }
    let mut buf = vec![0u8; size as usize];
    let mut size2 = size;
    let rc = unsafe {
        ffi::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr(),
            &mut size2,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegQueryValueExW(data) failed ({rc})")));
    }
    if value_type != ffi::REG_SZ {
        return Ok(None);
    }
    // REG_SZ is UTF-16LE, possibly without a trailing NUL.
    let mut u16s: Vec<u16> = Vec::with_capacity(buf.len() / 2);
    for chunk in buf.chunks_exact(2) {
        u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Ok(Some(ffi::from_wide_until_nul(&u16s)))
}

fn reg_set_string(sub_key: &str, value: &str, data: &str) -> Result<(), SysError> {
    let sub = ffi::wide(sub_key);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe {
        ffi::RegCreateKeyExW(
            ffi::HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            ffi::KEY_WRITE | ffi::KEY_READ,
            std::ptr::null_mut(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegCreateKeyExW failed ({rc})")));
    }
    let name = ffi::wide(value);
    let wide_data = ffi::wide(data);
    let bytes: Vec<u8> = wide_data.iter().flat_map(|u| u.to_le_bytes()).collect();
    let rc = unsafe {
        ffi::RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            ffi::REG_SZ,
            bytes.as_ptr(),
            bytes.len() as ffi::DWORD,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegSetValueExW failed ({rc})")));
    }
    Ok(())
}

fn reg_delete_value(sub_key: &str, value: &str) -> Result<(), SysError> {
    let sub = ffi::wide(sub_key);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe { ffi::RegOpenKeyExW(ffi::HKEY_CURRENT_USER, sub.as_ptr(), 0, ffi::KEY_WRITE, &mut key) };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegOpenKeyExW(write) failed ({rc})")));
    }
    let name = ffi::wide(value);
    let rc = unsafe { ffi::RegDeleteValueW(key, name.as_ptr()) };
    unsafe { ffi::RegCloseKey(key) };
    // Deleting an absent value is a success for our purposes.
    if rc == ffi::ERROR_SUCCESS || rc == ffi::ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(SysError::Os(format!("RegDeleteValueW failed ({rc})")))
    }
}

fn reg_get_dword(sub_key: &str, value: &str) -> Result<Option<u32>, SysError> {
    let sub = ffi::wide(sub_key);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe { ffi::RegOpenKeyExW(ffi::HKEY_CURRENT_USER, sub.as_ptr(), 0, ffi::KEY_READ, &mut key) };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegOpenKeyExW failed ({rc})")));
    }
    let name = ffi::wide(value);
    let mut value_type: ffi::DWORD = 0;
    let mut data: u32 = 0;
    let mut size: ffi::DWORD = 4;
    let rc = unsafe {
        ffi::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            (&mut data as *mut u32).cast::<u8>(),
            &mut size,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS || value_type != ffi::REG_DWORD {
        return Ok(None);
    }
    Ok(Some(data))
}

fn reg_set_dword(sub_key: &str, value: &str, data: u32) -> Result<(), SysError> {
    let sub = ffi::wide(sub_key);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe {
        ffi::RegCreateKeyExW(
            ffi::HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            ffi::KEY_WRITE,
            std::ptr::null_mut(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegCreateKeyExW failed ({rc})")));
    }
    let name = ffi::wide(value);
    let bytes = data.to_le_bytes();
    let rc = unsafe {
        ffi::RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            ffi::REG_DWORD,
            bytes.as_ptr(),
            bytes.len() as ffi::DWORD,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegSetValueExW failed ({rc})")));
    }
    Ok(())
}

/// Notify WinINet that proxy settings changed (`SETTINGS_CHANGED` + `REFRESH`).
fn notify_wininet() {
    unsafe {
        ffi::InternetSetOptionW(
            std::ptr::null_mut(),
            ffi::INTERNET_OPTION_SETTINGS_CHANGED,
            std::ptr::null_mut(),
            0,
        );
        ffi::InternetSetOptionW(
            std::ptr::null_mut(),
            ffi::INTERNET_OPTION_REFRESH,
            std::ptr::null_mut(),
            0,
        );
    }
}

fn read_field_map() -> Result<FieldMap, SysError> {
    let mut map = FieldMap::new();
    for field in managed_fields() {
        let value = match field.as_str() {
            FIELD_PROXY_ENABLE => reg_get_dword(INTERNET_SETTINGS, FIELD_PROXY_ENABLE)?
                .map(|d| d.to_string()),
            FIELD_PROXY_SERVER => reg_get_string(INTERNET_SETTINGS, FIELD_PROXY_SERVER)?,
            FIELD_PROXY_OVERRIDE => reg_get_string(INTERNET_SETTINGS, FIELD_PROXY_OVERRIDE)?,
            _ => None,
        };
        map.insert(field, value);
    }
    Ok(map)
}

fn write_field(field: &str, value: Option<&str>) -> Result<(), SysError> {
    match value {
        None => reg_delete_value(INTERNET_SETTINGS, field),
        Some(v) => match field {
            FIELD_PROXY_ENABLE => {
                let parsed: u32 = v
                    .parse()
                    .map_err(|_| SysError::Os(format!("bad ProxyEnable value: {v:?}")))?;
                reg_set_dword(INTERNET_SETTINGS, field, parsed)
            }
            _ => reg_set_string(INTERNET_SETTINGS, field, v),
        },
    }
}

// ---------------------------------------------------------------------------
// WindowsProxyController
// ---------------------------------------------------------------------------

/// Registry + WinINet system proxy bridge.
pub struct WindowsProxyController {
    /// Where the staged snapshot is persisted (atomic `.tmp → rename`).
    snapshot_path: PathBuf,
}

impl Default for WindowsProxyController {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsProxyController {
    pub fn new() -> Self {
        WindowsProxyController {
            snapshot_path: default_snapshot_path(),
        }
    }

    pub fn with_snapshot_path(snapshot_path: impl Into<PathBuf>) -> Self {
        WindowsProxyController {
            snapshot_path: snapshot_path.into(),
        }
    }

    pub fn snapshot_path(&self) -> &std::path::Path {
        &self.snapshot_path
    }

    fn persist_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
        if let Some(parent) = self.snapshot_path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| SysError::Os(format!("create snapshot dir: {e}")))?;
        }
        let bytes = serde_json::to_vec_pretty(snap)
            .map_err(|e| SysError::Os(format!("serialize snapshot: {e}")))?;
        atomic_write(&self.snapshot_path, &bytes)
    }

    /// Load a persisted snapshot, if one exists and parses.
    pub fn load_persisted(&self) -> Result<Option<ProxySnapshot>, SysError> {
        match fs::read(&self.snapshot_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| SysError::Os(format!("corrupt proxy snapshot: {e}"))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(SysError::Os(format!("read proxy snapshot: {e}"))),
        }
    }

    fn clear_snapshot(&self) -> Result<(), SysError> {
        match fs::remove_file(&self.snapshot_path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(SysError::Os(format!("remove proxy snapshot: {e}"))),
        }
    }

    /// Crash recovery at startup: restore a leftover snapshot if present.
    /// Returns `Ok(None)` when there was nothing to recover.
    pub fn recover_leftover(&self) -> Result<Option<RestoreOutcome>, SysError> {
        let Some(snapshot) = self.load_persisted()? else {
            return Ok(None);
        };
        let outcome = self.restore(&snapshot)?;
        Ok(Some(outcome))
    }
}

fn default_snapshot_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir());
    base.join("AetherClash").join("proxy-snapshot.json")
}

fn atomic_write(path: &std::path::Path, bytes: &[u8]) -> Result<(), SysError> {
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes).map_err(|e| SysError::Os(format!("write tmp snapshot: {e}")))?;
    fs::rename(&tmp, path).map_err(|e| SysError::Os(format!("rename snapshot: {e}")))
}

impl SystemProxyController for WindowsProxyController {
    fn read_snapshot(&self) -> Result<ProxySnapshot, SysError> {
        let map = read_field_map()?;
        let mut snap = ProxySnapshot::default();
        snap.fields = managed_fields();
        snap.original = snap
            .fields
            .iter()
            .map(|f| (f.clone(), map.get(f).cloned().flatten()))
            .collect();
        snap.port = reg_get_string(INTERNET_SETTINGS, FIELD_PROXY_SERVER)?
            .and_then(|s| s.rsplit_once(':').and_then(|(_, p)| p.parse().ok()));
        Ok(snap)
    }

    fn apply(&self, endpoint: &ProxyEndpoint) -> Result<ProxySnapshot, SysError> {
        let current = read_field_map()?;
        let session = format!("s-{}", std::process::id());
        // 1) Persist the intent snapshot (phase = intent) BEFORE touching the registry.
        let snapshot = build_intent_snapshot(&current, endpoint.port, &session);
        self.persist_snapshot(&snapshot)?;

        // 2) Write only the fields that are not already at their target value.
        let pending = plan_apply(&current, &snapshot.written);
        for (field, value) in &pending {
            if let Err(err) = write_field(field, Some(value.as_str())) {
                // Roll back whatever we already wrote (per-field, using the snapshot).
                let now = read_field_map()?;
                let plan = plan_restore(&now, &snapshot);
                for (f, orig) in &plan.writes {
                    let _ = write_field(f, orig.as_deref());
                }
                notify_wininet();
                return Err(err);
            }
        }
        notify_wininet();

        // 3) Read back and confirm; only then promote to phase = written.
        let after = read_field_map()?;
        let mut all_ok = true;
        for (field, target) in &snapshot.written {
            let now = after.get(field).and_then(|v| v.as_deref());
            if now != Some(target.as_str()) {
                all_ok = false;
            }
        }
        if !all_ok {
            return Err(SysError::Os(
                "registry read-back did not match the written proxy values".to_string(),
            ));
        }
        let mut written = snapshot;
        written.phase = "written".to_string();
        self.persist_snapshot(&written)?;
        Ok(written)
    }

    fn restore(&self, snapshot: &ProxySnapshot) -> Result<RestoreOutcome, SysError> {
        let current = read_field_map()?;
        let plan = plan_restore(&current, snapshot);
        for (field, original) in &plan.writes {
            write_field(field, original.as_deref())?;
        }
        if !plan.writes.is_empty() {
            notify_wininet();
        }
        self.clear_snapshot()?;
        Ok(RestoreOutcome::from_plan(&plan, true))
    }

    fn load_snapshot(&self) -> Result<Option<ProxySnapshot>, SysError> {
        self.load_persisted()
    }
}

// ---------------------------------------------------------------------------
// WindowsTunController (Named Pipe client)
// ---------------------------------------------------------------------------

/// Client for the privileged TUN helper (`aether-service.exe`).
pub struct WindowsTunController {
    pipe_name: String,
    timeout: Duration,
}

impl Default for WindowsTunController {
    fn default() -> Self {
        Self::new()
    }
}

impl WindowsTunController {
    pub fn new() -> Self {
        WindowsTunController {
            pipe_name: TUN_PIPE_NAME.to_string(),
            timeout: Duration::from_secs(10),
        }
    }

    pub fn with_pipe(pipe_name: impl Into<String>, timeout: Duration) -> Self {
        WindowsTunController {
            pipe_name: pipe_name.into(),
            timeout,
        }
    }

    /// One request/response round-trip: writes a single line, reads a single line.
    fn round_trip(&self, request: &str) -> Result<String, SysError> {
        let name = ffi::wide(&self.pipe_name);
        // Wait for an instance (the service may be busy with another client).
        let wait_ms = self.timeout.as_millis().min(u32::MAX as u128) as u32;
        let ok = unsafe { ffi::WaitNamedPipeW(name.as_ptr(), wait_ms) };
        if ok == 0 {
            return Err(SysError::HelperUnavailable(format!(
                "pipe {} not available (service not installed or not running)",
                self.pipe_name
            )));
        }
        let handle = unsafe {
            ffi::CreateFileW(
                name.as_ptr(),
                ffi::GENERIC_READ | ffi::GENERIC_WRITE,
                0,
                std::ptr::null_mut(),
                ffi::OPEN_EXISTING,
                ffi::FILE_ATTRIBUTE_NORMAL,
                std::ptr::null_mut(),
            )
        };
        if handle == ffi::INVALID_HANDLE_VALUE {
            return Err(last_error("CreateFileW(pipe)"));
        }
        let req_bytes = format!("{request}\n");
        let mut written: ffi::DWORD = 0;
        let ok = unsafe {
            ffi::WriteFile(
                handle,
                req_bytes.as_ptr(),
                req_bytes.len() as ffi::DWORD,
                &mut written,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            unsafe { ffi::CloseHandle(handle) };
            return Err(last_error("WriteFile(pipe)"));
        }
        let mut buf = [0u8; 4096];
        let mut read: ffi::DWORD = 0;
        let ok = unsafe {
            ffi::ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as ffi::DWORD,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        unsafe { ffi::CloseHandle(handle) };
        if ok == 0 {
            return Err(last_error("ReadFile(pipe)"));
        }
        let text = String::from_utf8_lossy(&buf[..read as usize]).trim().to_string();
        Ok(text)
    }
}

impl TunController for WindowsTunController {
    fn is_installed(&self) -> Result<bool, SysError> {
        // A working pipe means the service is installed and running.
        match self.round_trip("STATUS") {
            Ok(_) => Ok(true),
            Err(SysError::HelperUnavailable(_)) => Ok(false),
            Err(e) => Err(e),
        }
    }

    fn start(&self, config_path: &str, data_root: &str) -> Result<TunStatus, SysError> {
        let token = new_start_token();
        let request = format!(
            "START\t{}\t{}\t{}",
            config_path.replace('\t', " ").replace('\n', " "),
            data_root.replace('\t', " ").replace('\n', " "),
            token
        );
        match self.round_trip(&request) {
            Ok(reply) => parse_tun_reply(&reply),
            Err(first) => {
                // The reply to START can be lost (the helper restarted, the pipe
                // broke after it had already started the kernel). The request
                // itself reached the helper, so the answer is not "did not
                // start" — ask what is running, and accept it **only** when it
                // is the kernel *this* attempt started. A kernel left by an
                // earlier start carries a different token and must not be
                // mistaken for ours: the caller would then keep its own sidecar
                // next to the helper's kernel.
                match self.round_trip("STATUS").and_then(|reply| parse_reply(&reply)) {
                    Ok((status, echoed)) if status.running && echoed == token => Ok(status),
                    _ => Err(first),
                }
            }
        }
    }

    fn stop(&self) -> Result<(), SysError> {
        let reply = self.round_trip("STOP")?;
        let status = parse_tun_reply(&reply)?;
        if status.running {
            return Err(SysError::Os(
                "helper reported TUN still running after STOP".to_string(),
            ));
        }
        Ok(())
    }

    fn status(&self) -> Result<TunStatus, SysError> {
        let reply = self.round_trip("STATUS")?;
        parse_tun_reply(&reply)
    }
}

/// Parse the helper's one-line reply: `OK\tRUNNING\t<pid>[\t<token>]` or
/// `OK\tSTOPPED[\t\t<token>]` or `ERR\t<message>`.
///
/// Returns the status **and** the echoed START token (empty when the helper
/// did not send one — an older helper, or a reply that carries none).
fn parse_reply(reply: &str) -> Result<(TunStatus, String), SysError> {
    let mut parts = reply.split('\t');
    let head = parts.next().unwrap_or("").trim();
    match head {
        "OK" => {
            let state = parts.next().unwrap_or("").trim();
            let pid = parts.next().and_then(|p| p.trim().parse::<u32>().ok());
            let token = parts.next().unwrap_or("").trim().to_string();
            let running = state.eq_ignore_ascii_case("RUNNING");
            Ok((
                TunStatus {
                    running,
                    pid: if running { pid } else { None },
                    last_error: None,
                },
                token,
            ))
        }
        "ERR" => Err(SysError::Os(
            parts.next().unwrap_or("unknown helper error").trim().to_string(),
        )),
        _ => Err(SysError::Os(format!("unexpected helper reply: {reply:?}"))),
    }
}

/// Parse the helper's one-line reply into a [`TunStatus`].
pub fn parse_tun_reply(reply: &str) -> Result<TunStatus, SysError> {
    parse_reply(reply).map(|(status, _token)| status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bypass_list_is_stable() {
        assert_eq!(
            crate::proxy_policy::bypass_list(),
            "<local>;127.0.0.1;::1;192.168.0.0/16;10.0.0.0/8;172.16.0.0/12"
        );
    }

    #[test]
    fn tun_reply_parsing() {
        let s = parse_tun_reply("OK\tRUNNING\t1234").unwrap();
        assert!(s.running);
        assert_eq!(s.pid, Some(1234));
        let s = parse_tun_reply("OK\tSTOPPED").unwrap();
        assert!(!s.running);
        assert_eq!(s.pid, None);
        let err = parse_tun_reply("ERR\tconfig invalid").unwrap_err();
        assert!(err.to_string().contains("config invalid"));
        assert!(parse_tun_reply("garbage").is_err());
    }

    #[test]
    fn a_status_reply_carries_the_token_of_the_last_start() {
        // The shape the helper sends: the token lets a client whose START reply
        // was lost recognise *its* kernel.
        let (status, token) = parse_reply("OK\tRUNNING\t1234\tabc123").unwrap();
        assert!(status.running);
        assert_eq!(status.pid, Some(1234));
        assert_eq!(token, "abc123");

        // Stopped still echoes the token (the empty pid field is skipped).
        let (status, token) = parse_reply("OK\tSTOPPED\t\txyz").unwrap();
        assert!(!status.running);
        assert_eq!(status.pid, None);
        assert_eq!(token, "xyz");
    }

    #[test]
    fn a_reply_without_a_token_never_matches_a_start() {
        // An older helper (or a truncated reply) echoes nothing: it must not be
        // mistaken for "my START took effect" — the client then reports the
        // original failure instead of adopting a foreign kernel.
        let (status, token) = parse_reply("OK\tRUNNING\t1234").unwrap();
        assert!(status.running);
        assert_eq!(token, "");
        let (status, token) = parse_reply("OK\tSTOPPED").unwrap();
        assert!(!status.running);
        assert_eq!(token, "");
    }

    #[test]
    fn start_tokens_are_unique() {
        let a = new_start_token();
        let b = new_start_token();
        assert!(!a.is_empty());
        assert_ne!(a, b, "two START attempts must never share a token");
        assert!(!a.contains(['\t', '\n', '\r']), "token must survive the line protocol: {a:?}");
    }
}
