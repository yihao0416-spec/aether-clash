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

/// Storage/registry side effects behind `WindowsProxyController`'s snapshot
/// protocol. Kept as a small seam so the failure/rollback state machine can be
/// exercised against an in-memory registry (never the real HKCU) in tests.
trait ProxyIo {
    fn read_fields(&self) -> Result<FieldMap, SysError>;
    fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError>;
    fn notify(&self);
    fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError>;
    fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError>;
    fn clear_saved(&self) -> Result<(), SysError>;
}

struct RegistryProxyIo<'a> {
    owner: &'a WindowsProxyController,
}

impl ProxyIo for RegistryProxyIo<'_> {
    fn read_fields(&self) -> Result<FieldMap, SysError> {
        read_field_map()
    }

    fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError> {
        write_field(field, value)
    }

    fn notify(&self) {
        notify_wininet();
    }

    fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError> {
        self.owner.load_persisted()
    }

    fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
        self.owner.persist_snapshot(snap)
    }

    fn clear_saved(&self) -> Result<(), SysError> {
        self.owner.clear_snapshot()
    }
}

fn field_value<'a>(map: &'a FieldMap, field: &str) -> Option<&'a str> {
    map.get(field).and_then(|v| v.as_deref())
}

/// Preserve the original pre-app values when a snapshot from an earlier apply
/// was never restored (e.g. the process crashed or a previous apply failed to
/// roll back completely and left proxy values in the registry).
///
/// For each field, an existing snapshot's `original` is carried forward only
/// while the live value is still either that original or what the earlier apply
/// wrote. A value changed by the user / another program in the meantime is
/// respected and becomes the new baseline.
fn carry_forward_originals(snapshot: &mut ProxySnapshot, current: &FieldMap, previous: &ProxySnapshot) {
    for (field, orig) in &mut snapshot.original {
        let cur = field_value(current, field);
        let prev_orig = previous.original_of(field).flatten();
        let prev_written = previous.written_of(field);
        let still_ours = cur == prev_orig || (prev_written.is_some() && cur == prev_written);
        if still_ours {
            *orig = prev_orig.map(|s| s.to_string());
        }
        // Remember values an earlier un-restored snapshot of ours wrote for
        // this field so plan_restore knows they are ours, not a 3rd-party
        // takeover (e.g. 127.0.0.1:7890 when moving to 7891).
        let target_now = snapshot
            .written
            .iter()
            .find(|(f, _)| f == field)
            .map(|(_, v)| v.as_str());
        let mut candidates: Vec<&str> = Vec::new();
        if let Some(prev_w) = prev_written {
            candidates.push(prev_w);
        }
        for (f, prev_w) in &previous.previous_written {
            if f == field {
                candidates.push(prev_w.as_str());
            }
        }
        for prev_w in candidates {
            if target_now != Some(prev_w)
                && prev_orig != Some(prev_w)
                && !snapshot
                    .previous_written
                    .iter()
                    .any(|(f, v)| f == field && v == prev_w)
            {
                snapshot.previous_written.push((field.clone(), prev_w.to_string()));
            }
        }
    }
}

fn original_value(snapshot: &ProxySnapshot, field: &str) -> Option<String> {
    snapshot.original_of(field).flatten().map(|s| s.to_string())
}

/// Best-effort rollback after `apply` failed part-way (write error, read-back
/// mismatch/error, or failing to persist `phase=written`).
///
/// Never leaves the registry half-written silently:
/// * restores every field we own (fields taken over externally in the meantime
///   are left alone when a current read is available);
/// * retries individual field writes and **always** notifies WinINet;
/// * verifies by reading the fields back;
/// * on success removes the snapshot; on failure **keeps** the persisted
///   `intent` snapshot so startup recovery / `--reset-proxy` / `reset_proxy`
///   can still finish the job, and says so in the returned error.
fn rollback_apply(io: &dyn ProxyIo, snapshot: &ProxySnapshot, reason: &str) -> SysError {
    let writes: Vec<(String, Option<String>)> = match io.read_fields() {
        Ok(now) => plan_restore(&now, snapshot).writes,
        // Could not read current values: write every recorded original back so
        // no field is left pointing at a proxy we failed to bring up.
        Err(_) => snapshot
            .fields
            .iter()
            .map(|f| (f.clone(), original_value(snapshot, f)))
            .collect(),
    };

    let mut write_errors: Vec<String> = Vec::new();
    for (field, target) in &writes {
        let mut last_err = None;
        for attempt in 0..3 {
            match io.write_field(field, target.as_deref()) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }
        if let Some(e) = last_err {
            write_errors.push(format!("{field}: {e}"));
        }
    }
    // Always refresh WinINet, even when some writes failed: fields that did
    // revert must not keep serving the broken proxy from WinINet's cache.
    io.notify();

    let mut remaining: Vec<String> = Vec::new();
    match io.read_fields() {
        Ok(after) => {
            for (field, _) in plan_restore(&after, snapshot).writes {
                remaining.push(format!("{field} did not revert to its original value"));
            }
        }
        Err(e) => remaining.push(format!("could not verify rollback: {e}")),
    }
    remaining.extend(write_errors);

    if remaining.is_empty() {
        // Registry is back at its original values; a stale snapshot left on
        // disk would be a harmless no-op on next restore, but clear it cleanly.
        if let Err(e) = io.clear_saved() {
            return SysError::Os(format!(
                "{reason}; registry rolled back, but clearing the proxy snapshot failed ({e}); the leftover snapshot is a no-op on recovery"
            ));
        }
        return SysError::Os(format!(
            "{reason}; system proxy was rolled back to its previous values"
        ));
    }

    SysError::Os(format!(
        "{reason}; system proxy rollback was incomplete ({}) — the original proxy snapshot was kept on disk for startup recovery or reset-proxy",
        remaining.join("; ")
    ))
}

fn apply_with(io: &dyn ProxyIo, endpoint: &ProxyEndpoint, session: &str) -> Result<ProxySnapshot, SysError> {
    let current = io.read_fields()?;
    // Refuse to overwrite an unreadable/corrupt snapshot: it may be the only
    // remaining record of the user's pre-app proxy settings.
    let existing = io.load_saved().map_err(|e| {
        SysError::Os(format!(
            "refusing to overwrite an unreadable existing proxy snapshot ({e}); run reset-proxy or remove the snapshot after checking system proxy settings"
        ))
    })?;

    let mut snapshot = build_intent_snapshot(&current, endpoint.port, session);
    if let Some(previous) = existing.as_ref() {
        carry_forward_originals(&mut snapshot, &current, previous);
    }

    // 1) Persist intent BEFORE touching the registry (keeps prior snapshot
    //    intact if this write itself fails, thanks to atomic_write).
    io.save_snapshot(&snapshot)?;

    // 2) Write pending fields; any write error rolls back everything we touched.
    let pending = plan_apply(&current, &snapshot.written);
    for (field, value) in &pending {
        if let Err(err) = io.write_field(field, Some(value.as_str())) {
            return Err(rollback_apply(
                io,
                &snapshot,
                &format!("writing {field} failed: {err}"),
            ));
        }
    }
    io.notify();

    // 3) Read back and verify; failure here also rolls back instead of leaving
    //    an unmanaged proxy behind while the caller falls back to Direct.
    match io.read_fields() {
        Ok(after) => {
            let mismatched: Vec<&str> = snapshot
                .written
                .iter()
                .filter(|(field, target)| field_value(&after, field) != Some(target.as_str()))
                .map(|(field, _)| field.as_str())
                .collect();
            if !mismatched.is_empty() {
                return Err(rollback_apply(
                    io,
                    &snapshot,
                    &format!(
                        "registry read-back did not match the written proxy values ({})",
                        mismatched.join(", ")
                    ),
                ));
            }
        }
        Err(e) => {
            return Err(rollback_apply(
                io,
                &snapshot,
                &format!("reading system proxy settings back failed: {e}"),
            ));
        }
    }

    // 4) Only promote to phase=written after confirmation. If this final write
    //    fails, roll the registry back too — never report failure while leaving
    //    the system proxy pointing at our port with a stale snapshot.
    let mut written = snapshot.clone();
    written.phase = "written".to_string();
    if let Err(e) = io.save_snapshot(&written) {
        return Err(rollback_apply(
            io,
            &snapshot,
            &format!("persisting the confirmed proxy snapshot failed: {e}"),
        ));
    }
    Ok(written)
}

fn restore_with(io: &dyn ProxyIo, snapshot: &ProxySnapshot) -> Result<RestoreOutcome, SysError> {
    let current = io.read_fields()?;
    let plan = plan_restore(&current, snapshot);

    // Try EVERY field, never abort on the first error; always notify WinINet
    // afterwards so partially restored fields take effect immediately.
    let mut failed: Vec<String> = Vec::new();
    for (field, original) in &plan.writes {
        let mut last_err = None;
        for attempt in 0..3 {
            match io.write_field(field, original.as_deref()) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    last_err = Some(e.to_string());
                    if attempt < 2 {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
            }
        }
        if let Some(e) = last_err {
            failed.push(format!("{field}: {e}"));
        }
    }
    if !plan.writes.is_empty() {
        io.notify();
    }
    if !failed.is_empty() {
        // Keep the snapshot so a later restore / reset-proxy can finish.
        return Err(SysError::Os(format!(
            "some proxy fields could not be restored ({}) — snapshot kept for retry",
            failed.join("; ")
        )));
    }

    // Confirm restoration before clearing the snapshot file. Taken-over fields
    // are external property and count as settled (left untouched by policy).
    let after = io.read_fields().map_err(|e| {
        SysError::Os(format!(
            "restored fields could not be verified ({e}) — snapshot kept for retry"
        ))
    })?;
    let remaining = plan_restore(&after, snapshot).writes;
    if !remaining.is_empty() {
        let names: Vec<&str> = remaining.iter().map(|(f, _)| f.as_str()).collect();
        return Err(SysError::Os(format!(
            "proxy fields still differ after restore ({}) — snapshot kept for retry",
            names.join(", ")
        )));
    }

    // Registry is verified clean; failing to delete the file is non-fatal (the
    // leftover snapshot now restores as a no-op).
    let cleared = io.clear_saved().is_ok();
    Ok(RestoreOutcome::from_plan(&plan, cleared))
}

fn default_snapshot_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir());
    base.join("AetherClash").join("proxy-snapshot.json")
}

fn atomic_write(path: &std::path::Path, bytes: &[u8]) -> Result<(), SysError> {
    let tmp = path.with_extension(format!("json.{}.tmp", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| SysError::Os(format!("write tmp snapshot: {e}")))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        SysError::Os(format!("rename snapshot: {e}"))
    })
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
        let session = format!("s-{}", std::process::id());
        apply_with(&RegistryProxyIo { owner: self }, endpoint, &session)
    }

    fn restore(&self, snapshot: &ProxySnapshot) -> Result<RestoreOutcome, SysError> {
        restore_with(&RegistryProxyIo { owner: self }, snapshot)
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

    // -----------------------------------------------------------------------
    // In-memory system proxy backend: tests the real apply/restore state
    // machine above without ever touching the machine's HKCU registry.
    // -----------------------------------------------------------------------
    mod proxy_io_tests {
        use super::*;
        use std::cell::{Cell, RefCell};
        use std::collections::HashSet;

        struct MockIo {
            fields: RefCell<FieldMap>,
            saved: RefCell<Option<ProxySnapshot>>,
            fail_load: Cell<bool>,
            /// Call indices (1-based) on which read_fields fails.
            fail_read_at: RefCell<Vec<usize>>,
            read_calls: Cell<usize>,
            /// Permanently failing field writes.
            fail_write_fields: RefCell<HashSet<String>>,
            /// Transient write failures remaining per field.
            transient_write_failures: RefCell<Vec<(String, usize)>>,
            save_calls: Cell<usize>,
            fail_save_at: RefCell<Vec<usize>>,
            fail_clear: Cell<bool>,
            notify_count: Cell<usize>,
            /// Simulate an external program overwriting a field on the Nth write.
            external_override: RefCell<Option<(usize, String, Option<String>)>>,
            write_calls: Cell<usize>,
        }

        impl MockIo {
            fn clean() -> Self {
                Self {
                    fields: RefCell::new(
                        [
                            (FIELD_PROXY_ENABLE.to_string(), Some("0".to_string())),
                            (FIELD_PROXY_SERVER.to_string(), Some("10.0.0.1:8080".to_string())),
                            (FIELD_PROXY_OVERRIDE.to_string(), None),
                            ("AutoConfigURL".to_string(), Some("http://pac/x".to_string())),
                        ]
                        .into_iter()
                        .collect(),
                    ),
                    saved: RefCell::new(None),
                    fail_load: Cell::new(false),
                    fail_read_at: RefCell::new(Vec::new()),
                    read_calls: Cell::new(0),
                    fail_write_fields: RefCell::new(HashSet::new()),
                    transient_write_failures: RefCell::new(Vec::new()),
                    save_calls: Cell::new(0),
                    fail_save_at: RefCell::new(Vec::new()),
                    fail_clear: Cell::new(false),
                    notify_count: Cell::new(0),
                    external_override: RefCell::new(None),
                    write_calls: Cell::new(0),
                }
            }

            fn val(&self, field: &str) -> Option<String> {
                self.fields.borrow().get(field).cloned().flatten()
            }

            fn assert_restored(&self) {
                assert_eq!(self.val(FIELD_PROXY_ENABLE).as_deref(), Some("0"));
                assert_eq!(self.val(FIELD_PROXY_SERVER).as_deref(), Some("10.0.0.1:8080"));
                assert_eq!(self.val(FIELD_PROXY_OVERRIDE), None);
                assert_eq!(self.val("AutoConfigURL").as_deref(), Some("http://pac/x"));
            }
        }

        impl ProxyIo for MockIo {
            fn read_fields(&self) -> Result<FieldMap, SysError> {
                let n = self.read_calls.get() + 1;
                self.read_calls.set(n);
                if self.fail_read_at.borrow().contains(&n) {
                    return Err(SysError::Os(format!("injected read failure #{n}")));
                }
                Ok(self.fields.borrow().clone())
            }

            fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError> {
                if self.fail_write_fields.borrow().contains(field) {
                    return Err(SysError::Os(format!("injected permanent write failure on {field}")));
                }
                let mut trans = self.transient_write_failures.borrow_mut();
                if let Some(pos) = trans.iter().position(|(f, left)| f == field && *left > 0) {
                    trans[pos].1 -= 1;
                    return Err(SysError::Os(format!("injected transient write failure on {field}")));
                }
                drop(trans);
                let w = self.write_calls.get() + 1;
                self.write_calls.set(w);
                self.fields
                    .borrow_mut()
                    .insert(field.to_string(), value.map(|s| s.to_string()));
                if let Some((at, ref f, ref v)) = *self.external_override.borrow() {
                    if w == at {
                        self.fields.borrow_mut().insert(f.clone(), v.clone());
                    }
                }
                Ok(())
            }

            fn notify(&self) {
                self.notify_count.set(self.notify_count.get() + 1);
            }

            fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError> {
                if self.fail_load.get() {
                    return Err(SysError::Os("injected corrupt snapshot read".to_string()));
                }
                Ok(self.saved.borrow().clone())
            }

            fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
                let n = self.save_calls.get() + 1;
                self.save_calls.set(n);
                if self.fail_save_at.borrow().contains(&n) {
                    return Err(SysError::Os(format!("injected save failure #{n}")));
                }
                *self.saved.borrow_mut() = Some(snap.clone());
                Ok(())
            }

            fn clear_saved(&self) -> Result<(), SysError> {
                if self.fail_clear.get() {
                    return Err(SysError::Os("injected clear failure".to_string()));
                }
                *self.saved.borrow_mut() = None;
                Ok(())
            }
        }

        fn ep(port: u16) -> ProxyEndpoint {
            ProxyEndpoint::loopback(port)
        }

        #[test]
        fn apply_persists_intent_then_written_and_restores_cleanly() {
            let io = MockIo::clean();
            let written = apply_with(&io, &ep(7890), "s1").expect("apply");
            assert_eq!(written.phase, "written");
            assert_eq!(io.val(FIELD_PROXY_ENABLE).as_deref(), Some("1"));
            assert_eq!(io.val(FIELD_PROXY_SERVER).as_deref(), Some("127.0.0.1:7890"));
            assert_eq!(
                written.original_of(FIELD_PROXY_SERVER),
                Some(Some("10.0.0.1:8080"))
            );
            let outcome = restore_with(&io, &written).expect("restore");
            assert!(outcome.snapshot_cleared);
            assert!(!outcome.has_external_owner());
            assert!(io.saved.borrow().is_none());
            io.assert_restored();
        }

        #[test]
        fn write_failure_midway_rolls_back_registry_and_clears_snapshot() {
            let io = MockIo::clean();
            // ProxyEnable writes first, ProxyServer fails -> ProxyEnable must revert.
            io.fail_write_fields.borrow_mut().insert(FIELD_PROXY_SERVER.to_string());
            let err = apply_with(&io, &ep(7890), "s1").expect_err("apply must fail");
            assert!(err.to_string().contains("rolled back"), "unexpected error: {err}");
            io.assert_restored();
            assert!(io.saved.borrow().is_none(), "clean rollback must clear snapshot");
            assert_eq!(io.notify_count.get(), 1, "WinINet notified after rollback (notify after failed apply never ran)");
        }

        #[test]
        fn readback_mismatch_rolls_back_instead_of_leaving_unmanaged_proxy() {
            let io = MockIo::clean();
            // Read #2 is the post-write verification read: return a wrong
            // ProxyServer there while the registry itself holds what we wrote.
            let io = TamperReadOnce { inner: io };
            let err = apply_with(&io, &ep(7890), "s1").expect_err("read-back mismatch must fail");
            assert!(err.to_string().contains("read-back"), "unexpected error: {err}");
            assert_eq!(io.inner.val(FIELD_PROXY_ENABLE).as_deref(), Some("0"));
            assert_eq!(io.inner.val(FIELD_PROXY_SERVER).as_deref(), Some("10.0.0.1:8080"));
            assert_eq!(io.inner.val(FIELD_PROXY_OVERRIDE), None);
            assert!(io.inner.saved.borrow().is_none(), "rolled-back snapshot cleared");
        }

        /// Wrapper that returns a wrong ProxyServer on read #2 (verification)
        /// while keeping the underlying registry clean for rollback.
        struct TamperReadOnce {
            inner: MockIo,
        }
        impl ProxyIo for TamperReadOnce {
            fn read_fields(&self) -> Result<FieldMap, SysError> {
                let mut m = self.inner.read_fields()?;
                if self.inner.read_calls.get() == 2 {
                    m.insert(FIELD_PROXY_SERVER.to_string(), Some("127.0.0.1:1".to_string()));
                }
                Ok(m)
            }
            fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError> {
                self.inner.write_field(field, value)
            }
            fn notify(&self) {
                self.inner.notify()
            }
            fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError> {
                self.inner.load_saved()
            }
            fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
                self.inner.save_snapshot(snap)
            }
            fn clear_saved(&self) -> Result<(), SysError> {
                self.inner.clear_saved()
            }
        }

        #[test]
        fn readback_read_error_rolls_back_and_restores_proxy() {
            let io = MockIo::clean();
            // Read #1 = pre-apply snapshot, read #2 = post-write verification read.
            io.fail_read_at.borrow_mut().push(2);
            let err = apply_with(&io, &ep(7890), "s1").expect_err("read error must fail apply");
            assert!(err.to_string().contains("rolled back"), "unexpected error: {err}");
            io.assert_restored();
            assert!(io.saved.borrow().is_none());
        }

        #[test]
        fn final_written_phase_save_failure_rolls_back_registry() {
            let io = MockIo::clean();
            // Save #1 = intent (succeeds), save #2 = written (fails).
            io.fail_save_at.borrow_mut().push(2);
            let err = apply_with(&io, &ep(7890), "s1").expect_err("final persist failure must fail");
            assert!(err.to_string().contains("rolled back"), "unexpected error: {err}");
            io.assert_restored();
            assert!(io.saved.borrow().is_none());
        }

        #[test]
        fn incomplete_rollback_keeps_intent_snapshot_for_startup_recovery() {
            let io = MockIo::clean();
            io.fail_save_at.borrow_mut().push(2); // final written save fails
            // ProxyEnable can be written once (apply), then permanently fails
            // during rollback -> ProxyEnable stays 1, snapshot must be kept.
            struct FailEnableOnRollback(MockIo);
            impl ProxyIo for FailEnableOnRollback {
                fn read_fields(&self) -> Result<FieldMap, SysError> {
                    self.0.read_fields()
                }
                fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError> {
                    if field == FIELD_PROXY_ENABLE && value == Some("0") {
                        return Err(SysError::Os("policy locks ProxyEnable".to_string()));
                    }
                    self.0.write_field(field, value)
                }
                fn notify(&self) {
                    self.0.notify()
                }
                fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError> {
                    self.0.load_saved()
                }
                fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
                    self.0.save_snapshot(snap)
                }
                fn clear_saved(&self) -> Result<(), SysError> {
                    self.0.clear_saved()
                }
            }
            let wrapped = FailEnableOnRollback(io);
            let err = apply_with(&wrapped, &ep(7890), "s1").expect_err("must fail");
            assert!(err.to_string().contains("snapshot was kept"), "unexpected error: {err}");
            // ProxyEnable is still ours (1), other fields reverted; intent snapshot survives.
            assert_eq!(wrapped.0.val(FIELD_PROXY_ENABLE).as_deref(), Some("1"));
            assert_eq!(wrapped.0.val(FIELD_PROXY_SERVER).as_deref(), Some("10.0.0.1:8080"));
            let kept = wrapped.0.saved.borrow().clone().expect("snapshot must be kept");
            assert_eq!(kept.phase, "intent");
            assert_eq!(kept.original_of(FIELD_PROXY_ENABLE), Some(Some("0")));

            // Recovery path (restore from kept snapshot) can still clean up once
            // the policy block is gone: verify it restores ProxyEnable to 0.
            let outcome = restore_with(&wrapped.0, &kept).expect("recovery restore");
            assert!(outcome.restored.contains(&FIELD_PROXY_ENABLE.to_string()));
            assert_eq!(wrapped.0.val(FIELD_PROXY_ENABLE).as_deref(), Some("0"));
        }

        #[test]
        fn reapplying_while_snapshot_exists_preserves_true_original_not_proxy_values() {
            let io = MockIo::clean();
            // First apply "crashed" (never restored): registry is on port 7890,
            // snapshot original is 10.0.0.1:8080.
            apply_with(&io, &ep(7890), "s1").expect("first apply");
            // Second apply (e.g. port changed after restart or re-enable):
            apply_with(&io, &ep(7891), "s2").expect("second apply");
            let saved = io.saved.borrow().clone().unwrap();
            assert_eq!(saved.original_of(FIELD_PROXY_SERVER), Some(Some("10.0.0.1:8080")));
            assert_eq!(saved.original_of(FIELD_PROXY_ENABLE), Some(Some("0")));
            assert_eq!(saved.original_of(FIELD_PROXY_OVERRIDE), Some(None));
            assert_eq!(io.val(FIELD_PROXY_SERVER).as_deref(), Some("127.0.0.1:7891"));
            // Restoring after re-apply must go back to 10.0.0.1:8080, NOT 127.0.0.1:7890!
            restore_with(&io, &saved).expect("restore");
            io.assert_restored();
        }

        #[test]
        fn corrupt_existing_snapshot_is_not_overwritten() {
            let io = MockIo::clean();
            io.fail_load.set(true);
            let err = apply_with(&io, &ep(7890), "s1").expect_err("must refuse to overwrite");
            assert!(err.to_string().contains("refusing to overwrite"));
            io.assert_restored();
            assert_eq!(io.save_calls.get(), 0);
        }

        #[test]
        fn failed_rollback_leaves_intent_snapshot_with_true_original_and_recovery_restores_it() {
            let io = MockIo::clean();
            // First apply succeeded on 7890, then user changed port to 7891 via a
            // failing apply that also fails rollback.
            apply_with(&io, &ep(7890), "s1").expect("first apply");
            // Next apply: intent saved (save #2); ProxyServer write fails and
            // ProxyEnable restore also fails so rollback is incomplete.
            struct LockEnable<'a>(&'a MockIo);
            impl ProxyIo for LockEnable<'_> {
                fn read_fields(&self) -> Result<FieldMap, SysError> {
                    self.0.read_fields()
                }
                fn write_field(&self, field: &str, value: Option<&str>) -> Result<(), SysError> {
                    if field == FIELD_PROXY_SERVER || (field == FIELD_PROXY_ENABLE && value == Some("0")) {
                        return Err(SysError::Os("injected locked field".to_string()));
                    }
                    self.0.write_field(field, value)
                }
                fn notify(&self) {
                    self.0.notify()
                }
                fn load_saved(&self) -> Result<Option<ProxySnapshot>, SysError> {
                    self.0.load_saved()
                }
                fn save_snapshot(&self, snap: &ProxySnapshot) -> Result<(), SysError> {
                    self.0.save_snapshot(snap)
                }
                fn clear_saved(&self) -> Result<(), SysError> {
                    self.0.clear_saved()
                }
            }
            let wrapped = LockEnable(&io);
            apply_with(&wrapped, &ep(7891), "s2").expect_err("second apply must fail");
            let kept = io.saved.borrow().clone().expect("intent snapshot kept");
            // Original is still 10.0.0.1:8080 from the FIRST session, not 127.0.0.1:7890.
            assert_eq!(kept.original_of(FIELD_PROXY_SERVER), Some(Some("10.0.0.1:8080")));
            assert_eq!(kept.original_of(FIELD_PROXY_ENABLE), Some(Some("0")));

            // After the transient OS problem clears, recovery restores cleanly.
            let outcome = restore_with(&io, &kept).expect("recovery restore");
            assert!(outcome.restored.contains(&FIELD_PROXY_SERVER.to_string()));
            io.assert_restored();
            assert!(io.saved.borrow().is_none());
        }

        #[test]
        fn restore_continues_after_field_failure_notifies_and_keeps_snapshot() {
            let io = MockIo::clean();
            let written = apply_with(&io, &ep(7890), "s1").expect("apply");
            io.saved.borrow_mut().replace(written.clone());
            io.fail_write_fields.borrow_mut().insert(FIELD_PROXY_SERVER.to_string());
            let notifies_before = io.notify_count.get();
            let err = restore_with(&io, &written).expect_err("restore must report failure");
            assert!(err.to_string().contains("snapshot kept"), "unexpected error: {err}");
            // ProxyEnable and ProxyOverride WERE restored despite ProxyServer failing.
            assert_eq!(io.val(FIELD_PROXY_ENABLE).as_deref(), Some("0"));
            assert_eq!(io.val(FIELD_PROXY_OVERRIDE), None);
            assert_eq!(io.val(FIELD_PROXY_SERVER).as_deref(), Some("127.0.0.1:7890"));
            assert!(io.notify_count.get() > notifies_before, "WinINet notified even on partial restore");
            assert!(io.saved.borrow().is_some(), "snapshot kept for retry");
        }

        #[test]
        fn restore_preserves_external_takover_and_clears_snapshot() {
            let io = MockIo::clean();
            let written = apply_with(&io, &ep(7890), "s1").expect("apply");
            io.fields
                .borrow_mut()
                .insert(FIELD_PROXY_SERVER.to_string(), Some("192.168.1.5:8888".to_string()));
            let outcome = restore_with(&io, &written).expect("restore");
            assert!(outcome.has_external_owner());
            assert_eq!(outcome.taken_over, vec![FIELD_PROXY_SERVER.to_string()]);
            assert_eq!(io.val(FIELD_PROXY_SERVER).as_deref(), Some("192.168.1.5:8888"));
            assert_eq!(io.val(FIELD_PROXY_ENABLE).as_deref(), Some("0"));
            assert!(outcome.snapshot_cleared);
        }
    }
}
