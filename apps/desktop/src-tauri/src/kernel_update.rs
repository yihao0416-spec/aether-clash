//! Kernel (mihomo) version discovery and one-click update.
//!
//! * [`version_info`] — local state: which binary is configured, which versions
//!   are installed under `<data_root>/cores/`.
//! * [`check_update`] — `GET api.github.com/repos/MetaCubeX/mihomo/releases/latest`
//!   through `aether_sys::http_get` (WinHTTP, no TLS crate), picking the asset
//!   that matches the current architecture.
//! * [`download_and_install`] — download the `.zip`, verify size + SHA-256
//!   (when the release publishes a digest), extract `mihomo.exe` into
//!   `<data_root>/cores/<version>/`, sanity-check it (`MZ` header + `-v`), then
//!   swap `KernelManager`'s binary path. Older version directories are kept
//!   during the swap so a failed restart can roll back to the previous binary,
//!   and are pruned automatically once the new kernel is verified running (see
//!   [`prune_old_versions`]).
//!
//! The caller (`commands::kernel_update`) restarts a running kernel afterwards
//! and restores the previous path if that restart fails.

use std::io::Read;
use std::path::PathBuf;
use std::process::Command;

use serde::{Deserialize, Serialize};

use aether_core::hash::sha256_hex;
use aether_sys::WinHttpGet;

use crate::kernel::KernelManager;
use crate::paths;

/// GitHub "latest release" endpoint for mihomo.
pub const RELEASES_LATEST: &str =
    "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest";

/// Hard cap for the downloaded release archive (the real one is ~15–20 MB).
const MAX_ARCHIVE_BYTES: usize = 96 * 1024 * 1024;

/// What we know about the kernel binary currently configured.
#[derive(Debug, Clone, Serialize)]
pub struct KernelVersionInfo {
    /// Full path of the binary `KernelManager` would spawn (may not exist yet).
    pub current_path: String,
    /// Version tag parsed from the path (`cores/v1.19.35/` → `v1.19.35`).
    pub current_version: Option<String>,
    /// Version tags with a `mihomo.exe` under `<data_root>/cores/`, oldest first.
    pub installed: Vec<String>,
    /// `windows-x86_64` / `windows-aarch64` / … (the asset family we look for).
    pub platform: String,
}

/// Result of a release check.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelUpdateInfo {
    pub current_version: Option<String>,
    pub latest_version: String,
    pub has_update: bool,
    pub published_at: Option<String>,
    pub release_url: Option<String>,
    pub asset_name: Option<String>,
    pub asset_url: Option<String>,
    pub asset_size: Option<u64>,
    /// `sha256:<hex>` published by the GitHub API (`assets[].digest`), if any.
    pub sha256: Option<String>,
    pub notes: Option<String>,
}

/// GitHub release JSON subset we care about.
#[derive(Debug, Deserialize)]
struct GhRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Debug, Deserialize)]
struct GhAsset {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: Option<String>,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    digest: Option<String>,
}

/// Local version inventory for the settings page.
pub fn version_info(km: &KernelManager) -> KernelVersionInfo {
    let exe = km.kernel_exe();
    let current_version = paths::version_of_kernel_path(&exe);
    let mut installed: Vec<String> = Vec::new();
    if let Ok(rd) = std::fs::read_dir(km.data_root.join("cores")) {
        for entry in rd.filter_map(|e| e.ok()) {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if !path.join("mihomo.exe").is_file() {
                continue;
            }
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if paths::parse_version(name).is_some() {
                    installed.push(name.to_string());
                }
            }
        }
    }
    installed.sort_by(|a, b| paths::semver_cmp(a, b));
    KernelVersionInfo {
        current_path: exe.to_string_lossy().to_string(),
        current_version,
        installed,
        platform: platform_key(),
    }
}

/// `windows-x86_64` etc. — mirrors the `platform` field of `cores.lock.json`.
pub fn platform_key() -> String {
    let os = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x86_64"
    };
    format!("{os}-{arch}")
}

/// Asset name prefix for this build. `windows-amd64-compatible` is the asset
/// `cores.lock.json` pins as well (runs on every x86-64 CPU, not only the ones
/// with the newer instructions).
fn asset_prefix() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("mihomo-windows-amd64-compatible-")
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        Some("mihomo-windows-arm64-")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("mihomo-darwin-amd64-")
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("mihomo-darwin-arm64-")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("mihomo-linux-amd64-")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("mihomo-linux-arm64-")
    } else {
        None
    }
}

/// HTTP GET with a generous body cap (release archives are tens of MB).
/// Prefers the running kernel's local proxy (with direct fallback on transport
/// errors or gateway 502/503/504 responses).
fn http_get_for(
    km: &KernelManager,
    url: &str,
    timeout_ms: u32,
) -> Result<(u16, Vec<(String, String)>, Vec<u8>), String> {
    let headers = vec![
        ("User-Agent".to_string(), "AetherClash/0.1".to_string()),
        ("Accept".to_string(), "application/vnd.github+json".to_string()),
    ];
    let getter = WinHttpGet;
    let proxy = (km.active_kernel() != crate::kernel::ActiveKernel::None)
        .then(|| format!("127.0.0.1:{}", km.mixed_port()));
    let should_fallback = |res: &Result<(u16, Vec<(String, String)>, Vec<u8>), String>| {
        matches!(res, Err(_) | Ok((502 | 503 | 504, _, _)))
    };
    let first = match proxy.as_deref() {
        Some(p) => getter.get_raw_capped_via(url, &headers, timeout_ms, MAX_ARCHIVE_BYTES, Some(p)),
        None => getter.get_raw_capped(url, &headers, timeout_ms, MAX_ARCHIVE_BYTES),
    };
    if !should_fallback(&first) {
        return first;
    }
    let second = getter.get_raw_direct_capped(url, &headers, timeout_ms.min(8_000), MAX_ARCHIVE_BYTES);
    if !should_fallback(&second) {
        return second;
    }
    match (first, second) {
        (_, Ok(ok)) => Ok(ok),
        (Ok(ok), Err(_)) => Ok(ok),
        (Err(e), Err(_)) => Err(e),
    }
}

/// Parse the GitHub release JSON for the asset that matches this platform.
fn parse_release(body: &[u8], current_version: Option<&str>) -> Result<KernelUpdateInfo, String> {
    let release: GhRelease =
        serde_json::from_slice(body).map_err(|e| format!("parse release json: {e}"))?;
    if release.tag_name.trim().is_empty() {
        return Err("release payload has no tag_name".to_string());
    }
    let latest_version = release.tag_name.trim().to_string();

    let prefix = asset_prefix();
    let asset = prefix.and_then(|prefix| {
        release.assets.iter().find(|a| {
            a.name.starts_with(prefix) && a.name.ends_with(".zip") && a.browser_download_url.is_some()
        })
    });

    let sha256 = asset
        .and_then(|a| a.digest.as_deref())
        .and_then(|d| d.strip_prefix("sha256:"))
        .map(|s| s.to_ascii_lowercase())
        .filter(|s| s.len() == 64);

    let has_update = match current_version {
        Some(cur) => paths::semver_cmp(&latest_version, cur) == std::cmp::Ordering::Greater,
        None => true,
    };

    Ok(KernelUpdateInfo {
        current_version: current_version.map(|s| s.to_string()),
        latest_version: latest_version.clone(),
        has_update,
        published_at: release.published_at,
        release_url: release.html_url,
        asset_name: asset.map(|a| a.name.clone()),
        asset_url: asset.and_then(|a| a.browser_download_url.clone()),
        asset_size: asset.and_then(|a| a.size),
        sha256,
        notes: release.body.map(|b| truncate_chars(&b, 1200)),
    })
}

fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max).collect();
    out.push('…');
    out
}

/// Ask GitHub for the latest mihomo release and compare it with the version
/// currently configured.
pub fn check_update(km: &KernelManager) -> Result<KernelUpdateInfo, String> {
    let current = paths::version_of_kernel_path(&km.kernel_exe());
    let (status, _headers, body) = http_get_for(km, RELEASES_LATEST, 8_000)?;
    if status != 200 {
        return Err(format!("GitHub API returned HTTP {status}"));
    }
    parse_release(&body, current.as_deref())
}

/// Download + verify + install the release asset into
/// `<data_root>/cores/<version>/mihomo.exe`. Returns the new binary path.
///
/// The caller is responsible for swapping `KernelManager`'s path (and for
/// restarting a running kernel / rolling back on failure).
pub fn download_and_install(km: &KernelManager, info: &KernelUpdateInfo) -> Result<PathBuf, String> {
    let asset_url = info
        .asset_url
        .as_deref()
        .ok_or_else(|| format!("no release asset for {}", platform_key()))?;
    let version = paths::version_dir_name(&info.latest_version);

    let (status, _headers, archive) = http_get_for(km, asset_url, 60_000)?;
    if status != 200 {
        return Err(format!("download failed: HTTP {status}"));
    }
    if archive.is_empty() {
        return Err("download failed: empty body".to_string());
    }
    if let Some(expected) = info.asset_size {
        if expected > 0 && archive.len() as u64 != expected {
            return Err(format!(
                "download truncated: got {} bytes, release says {expected}",
                archive.len()
            ));
        }
    }
    if let Some(expected) = info.sha256.as_deref() {
        let actual = sha256_hex(&archive);
        if actual != expected {
            return Err(format!(
                "sha256 mismatch: expected {expected}, got {actual}"
            ));
        }
    }

    let exe_bytes = extract_kernel_exe(&archive)?;
    if exe_bytes.len() < 1024 * 1024 {
        return Err(format!(
            "extracted mihomo.exe is implausibly small ({} bytes)",
            exe_bytes.len()
        ));
    }
    if !exe_bytes.starts_with(b"MZ") {
        return Err("extracted mihomo.exe is not a PE executable (missing MZ header)".to_string());
    }

    let dest_dir = km.data_root.join("cores").join(&version);
    std::fs::create_dir_all(&dest_dir).map_err(|e| format!("create {}: {e}", dest_dir.display()))?;
    let dest = dest_dir.join("mihomo.exe");
    // Write to a sibling temp file then rename, so a half-written binary is
    // never picked up by `paths::find_kernel` on the next launch.
    let tmp = dest_dir.join("mihomo.exe.tmp");
    std::fs::write(&tmp, &exe_bytes).map_err(|e| format!("write kernel: {e}"))?;
    if dest.exists() {
        std::fs::remove_file(&dest).map_err(|e| format!("replace existing kernel: {e}"))?;
    }
    std::fs::rename(&tmp, &dest).map_err(|e| format!("install kernel: {e}"))?;

    // Record provenance next to the binary (same shape as `fetch-core.ps1`).
    let manifest = serde_json::json!({
        "kernel": "mihomo",
        "version": info.latest_version,
        "platform": platform_key(),
        "asset": info.asset_name,
        "sha256": info.sha256,
        "source": info.release_url,
        "installedBy": "aether-clash-updater",
    });
    let _ = std::fs::write(
        dest_dir.join("manifest.json"),
        serde_json::to_vec_pretty(&manifest).unwrap_or_default(),
    );

    // Sanity-check that the new binary actually runs and reports a version.
    match Command::new(&dest).arg("-v").output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => {
            let _ = std::fs::remove_file(&dest);
            return Err(format!(
                "new kernel failed to start (exit {}): {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            return Err(format!("cannot execute new kernel: {e}"));
        }
    }
    Ok(dest)
}

/// Delete older `cores/<version>/` directories once `keep_exe` is verified.
///
/// Safety guards:
/// - Does nothing unless `keep_exe` exists as a file.
/// - Does nothing unless `keep_exe` lives directly inside
///   `<data_root>/cores/<version>/`.
/// - Never removes non-version directories, the kept directory itself, or any
///   directory whose parsed semver is newer than `keep_exe`.
/// - Retries briefly when Windows still holds a closing `mihomo.exe` handle;
///   failures are logged and never abort the caller.
pub fn prune_old_versions(
    data_root: &std::path::Path,
    keep_exe: &std::path::Path,
) -> Vec<String> {
    if !keep_exe.is_file() {
        return Vec::new();
    }
    let Some(keep_version) = paths::version_of_kernel_path(keep_exe) else {
        return Vec::new();
    };
    let cores_dir = data_root.join("cores");
    if keep_exe.parent() != Some(cores_dir.join(&keep_version).as_path()) {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(&cores_dir) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in rd.filter_map(|e| e.ok()) {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if paths::parse_version(name).is_none() {
            continue;
        }
        if name.eq_ignore_ascii_case(&keep_version) {
            continue;
        }
        if paths::semver_cmp(name, &keep_version) == std::cmp::Ordering::Greater {
            continue;
        }
        let mut last_err = None;
        for attempt in 1..=5 {
            match std::fs::remove_dir_all(&path) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    if !path.exists() {
                        last_err = None;
                        break;
                    }
                    last_err = Some(e);
                    if attempt < 5 {
                        std::thread::sleep(std::time::Duration::from_millis(150));
                    }
                }
            }
        }
        match last_err {
            None => removed.push(name.to_string()),
            Some(e) => eprintln!("warning: failed to remove old kernel dir {}: {e}", path.display()),
        }
    }
    removed.sort_by(|a, b| paths::semver_cmp(a, b));
    removed
}

/// One central-directory entry we care about.
#[derive(Debug, Clone)]
struct ZipEntry {
    /// Base name in lower case (directories stripped).
    base_name: String,
    method: u16,
    comp_size: usize,
    local_offset: usize,
}

/// Walk the central directory of a ZIP archive.
///
/// Minimal reader: locates the End-Of-Central-Directory record and iterates the
/// central directory (authoritative for sizes — local headers may carry data
/// descriptors with zeroed sizes).
fn zip_entries(zip: &[u8]) -> Result<Vec<ZipEntry>, String> {
    let eocd = find_eocd(zip).ok_or_else(|| "not a zip archive (no EOCD)".to_string())?;
    let count = read_u16(zip, eocd + 10)? as usize;
    let cd_offset = read_u32(zip, eocd + 16)? as usize;

    let mut out = Vec::with_capacity(count);
    let mut cursor = cd_offset;
    for _ in 0..count {
        if read_u32(zip, cursor)? != 0x0201_4b50 {
            return Err("corrupt central directory".to_string());
        }
        let method = read_u16(zip, cursor + 10)?;
        let comp_size = read_u32(zip, cursor + 20)? as usize;
        let name_len = read_u16(zip, cursor + 28)? as usize;
        let extra_len = read_u16(zip, cursor + 30)? as usize;
        let comment_len = read_u16(zip, cursor + 32)? as usize;
        let local_offset = read_u32(zip, cursor + 42)? as usize;
        let name_bytes = zip
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "truncated zip entry name".to_string())?;
        let full = String::from_utf8_lossy(name_bytes).to_ascii_lowercase();
        if !full.ends_with('/') {
            let base_name = full.rsplit('/').next().unwrap_or(&full).to_string();
            out.push(ZipEntry {
                base_name,
                method,
                comp_size,
                local_offset,
            });
        }
        cursor += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

/// Read the uncompressed bytes of one entry.
fn read_zip_entry(zip: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    if entry.comp_size == 0xFFFF_FFFF || entry.local_offset == 0xFFFF_FFFF {
        return Err("zip64 entries are not supported".to_string());
    }
    if read_u32(zip, entry.local_offset)? != 0x0403_4b50 {
        return Err("corrupt local file header".to_string());
    }
    let l_name = read_u16(zip, entry.local_offset + 26)? as usize;
    let l_extra = read_u16(zip, entry.local_offset + 28)? as usize;
    let start = entry.local_offset + 30 + l_name + l_extra;
    let data = zip
        .get(start..start + entry.comp_size)
        .ok_or_else(|| "truncated zip entry data".to_string())?;
    match entry.method {
        0 => Ok(data.to_vec()),
        8 => inflate_raw(data),
        other => Err(format!("unsupported zip compression method {other}")),
    }
}

/// Extract the entry whose base name equals `wanted` (case-insensitive).
pub fn extract_zip_entry(zip: &[u8], wanted: &str) -> Result<Vec<u8>, String> {
    let wanted_lower = wanted.to_ascii_lowercase();
    let entries = zip_entries(zip)?;
    let entry = entries
        .iter()
        .find(|e| e.base_name == wanted_lower)
        .ok_or_else(|| format!("{wanted} not found in archive"))?;
    read_zip_entry(zip, entry)
}

/// Extract the mihomo binary from a release archive.
///
/// Official mihomo zips name the executable after the asset
/// (`mihomo-windows-amd64-compatible.exe`), while `scripts/fetch-core.ps1`
/// installs it under the logical name `mihomo.exe`. Prefer a literal
/// `mihomo.exe`, otherwise accept the archive's **single** `.exe` entry.
pub fn extract_kernel_exe(zip: &[u8]) -> Result<Vec<u8>, String> {
    let entries = zip_entries(zip)?;
    if let Some(entry) = entries.iter().find(|e| e.base_name == "mihomo.exe") {
        return read_zip_entry(zip, entry);
    }
    let exes: Vec<&ZipEntry> = entries
        .iter()
        .filter(|e| e.base_name.ends_with(".exe"))
        .collect();
    match exes.as_slice() {
        [only] => read_zip_entry(zip, *only),
        [] => Err("archive contains no .exe".to_string()),
        _ => Err(format!(
            "archive contains {} .exe files; refusing to guess",
            exes.len()
        )),
    }
}

fn inflate_raw(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut decoder = flate2::read::DeflateDecoder::new(data);
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("inflate failed: {e}"))?;
    Ok(out)
}

fn find_eocd(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 {
        return None;
    }
    // The EOCD is at most 22 + 65535 (comment) bytes from the end.
    let min = zip.len().saturating_sub(22 + 65_535);
    let mut i = zip.len() - 22;
    loop {
        if zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]) {
            return Some(i);
        }
        if i == min {
            return None;
        }
        i -= 1;
    }
}

fn read_u16(buf: &[u8], at: usize) -> Result<u16, String> {
    let b = buf
        .get(at..at + 2)
        .ok_or_else(|| "zip read out of bounds".to_string())?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(buf: &[u8], at: usize) -> Result<u32, String> {
    let b = buf
        .get(at..at + 4)
        .ok_or_else(|| "zip read out of bounds".to_string())?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// Build a minimal stored (uncompressed) ZIP around one named entry — test-only
/// helper so the reader can be exercised without shipping a binary fixture.
#[cfg(test)]
fn make_stored_zip(name: &str, contents: &[u8]) -> Vec<u8> {
    let name_bytes = name.as_bytes();
    let crc = crc32(contents);
    let mut out = Vec::new();
    // Local file header
    out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    out.extend_from_slice(&0u16.to_le_bytes()); // mod time
    out.extend_from_slice(&0u16.to_le_bytes()); // mod date
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(name_bytes);
    out.extend_from_slice(contents);

    let cd_offset = out.len() as u32;
    // Central directory entry
    out.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
    out.extend_from_slice(&20u16.to_le_bytes()); // version made by
    out.extend_from_slice(&20u16.to_le_bytes()); // version needed
    out.extend_from_slice(&0u16.to_le_bytes()); // flags
    out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
    out.extend_from_slice(&0u16.to_le_bytes()); // mod time
    out.extend_from_slice(&0u16.to_le_bytes()); // mod date
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
    out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // extra len
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out.extend_from_slice(&0u16.to_le_bytes()); // disk start
    out.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // external attrs
    out.extend_from_slice(&0u32.to_le_bytes()); // local header offset
    out.extend_from_slice(name_bytes);

    let cd_size = out.len() as u32 - cd_offset;
    // End of central directory
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // this disk
    out.extend_from_slice(&0u16.to_le_bytes()); // cd disk
    out.extend_from_slice(&1u16.to_le_bytes()); // entries on this disk
    out.extend_from_slice(&1u16.to_le_bytes()); // total entries
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

#[cfg(test)]
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_a_stored_entry() {
        let payload = b"MZ fake pe bytes".to_vec();
        let zip = make_stored_zip("mihomo.exe", &payload);
        let out = extract_zip_entry(&zip, "mihomo.exe").expect("extract");
        assert_eq!(out, payload);
    }

    #[test]
    fn matches_entry_with_path_prefix_and_case() {
        let payload = b"binary".to_vec();
        let zip = make_stored_zip("dir/Mihomo.EXE", &payload);
        let out = extract_zip_entry(&zip, "mihomo.exe").expect("extract");
        assert_eq!(out, payload);
    }

    #[test]
    fn rejects_non_zip_input() {
        assert!(extract_zip_entry(b"not a zip at all, just text", "mihomo.exe").is_err());
        assert!(extract_zip_entry(&[], "mihomo.exe").is_err());
    }

    #[test]
    fn reports_missing_entry() {
        let zip = make_stored_zip("other.txt", b"x");
        let err = extract_zip_entry(&zip, "mihomo.exe").unwrap_err();
        assert!(err.contains("not found"), "{err}");
    }

    #[test]
    fn kernel_exe_prefers_the_literal_name() {
        let payload = b"MZ literal".to_vec();
        let zip = make_stored_zip("mihomo.exe", &payload);
        assert_eq!(extract_kernel_exe(&zip).expect("extract"), payload);
    }

    #[test]
    fn kernel_exe_accepts_the_single_renamed_exe_upstream_ships() {
        // Upstream names the binary after the asset, e.g.
        // `mihomo-windows-amd64-compatible.exe` — the PowerShell fetcher
        // installs that single .exe under the logical name too.
        let payload = b"MZ renamed".to_vec();
        let zip = make_stored_zip("mihomo-windows-amd64-compatible.exe", &payload);
        assert_eq!(extract_kernel_exe(&zip).expect("extract"), payload);
    }

    #[test]
    fn kernel_exe_refuses_an_archive_without_an_exe() {
        let zip = make_stored_zip("README.txt", b"nothing here");
        let err = extract_kernel_exe(&zip).unwrap_err();
        assert!(err.contains("no .exe"), "{err}");
    }

    #[test]
    fn inflates_a_raw_deflate_entry() {
        // Round-trip through `flate2`'s raw deflate encoder: the reader must
        // inflate method 8 entries, which is what GitHub release zips use.
        let payload: Vec<u8> = "MZ".bytes().chain(std::iter::repeat(b'x').take(4096)).collect();
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, &payload).unwrap();
        let compressed = enc.finish().unwrap();
        assert!(compressed.len() < payload.len(), "test payload should compress");

        // Hand-build a ZIP with method 8 and the compressed bytes.
        let name = b"mihomo.exe";
        let mut zip = Vec::new();
        zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes()); // deflate
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc32(&payload).to_le_bytes());
        zip.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(name);
        zip.extend_from_slice(&compressed);

        let cd_offset = zip.len() as u32;
        zip.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&20u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&8u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&crc32(&payload).to_le_bytes());
        zip.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        zip.extend_from_slice(&(name.len() as u16).to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(&0u32.to_le_bytes());
        zip.extend_from_slice(name);
        let cd_size = zip.len() as u32 - cd_offset;
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&1u16.to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());

        let out = extract_zip_entry(&zip, "mihomo.exe").expect("extract");
        assert_eq!(out, payload);
    }

    #[test]
    fn parses_release_and_picks_the_platform_asset() {
        let body = br#"{
            "tag_name": "v1.20.0",
            "html_url": "https://github.com/MetaCubeX/mihomo/releases/tag/v1.20.0",
            "published_at": "2026-12-01T00:00:00Z",
            "body": "notes",
            "assets": [
              {"name": "mihomo-linux-amd64-v1.20.0.gz", "browser_download_url": "https://x/l.gz", "size": 1},
              {"name": "PLACEHOLDER", "browser_download_url": "https://x/w.zip", "size": 42, "digest": "sha256:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"}
            ]
        }"#;
        // Replace the placeholder with the real asset name for this build.
        let prefix = asset_prefix().expect("platform supported");
        let text = String::from_utf8_lossy(body).replace(
            "PLACEHOLDER",
            &format!("{prefix}v1.20.0.zip"),
        );
        let info = parse_release(text.as_bytes(), Some("v1.19.35")).expect("parse");
        assert_eq!(info.latest_version, "v1.20.0");
        assert!(info.has_update);
        assert_eq!(info.asset_size, Some(42));
        let expected_digest = "a".repeat(64);
        assert_eq!(info.sha256.as_deref(), Some(expected_digest.as_str()));
        assert!(info.asset_name.as_deref().unwrap().starts_with(prefix));
    }

    #[test]
    fn reports_no_update_when_already_current() {
        let prefix = asset_prefix().expect("platform supported");
        let body = format!(
            r#"{{"tag_name":"v1.19.35","assets":[{{"name":"{prefix}v1.19.35.zip","browser_download_url":"https://x/a.zip"}}]}}"#
        );
        let info = parse_release(body.as_bytes(), Some("v1.19.35")).expect("parse");
        assert!(!info.has_update);
        let older = parse_release(body.as_bytes(), Some("v1.19.36")).expect("parse");
        assert!(!older.has_update);
    }

    #[test]
    fn missing_asset_is_reported_not_panicked() {
        let body = r#"{"tag_name":"v1.20.0","assets":[]}"#;
        let info = parse_release(body.as_bytes(), Some("v1.19.35")).expect("parse");
        assert!(info.asset_url.is_none());
        assert!(info.has_update);
    }

    #[test]
    fn rejects_garbage_release_json() {
        assert!(parse_release(b"<html>", None).is_err());
        assert!(parse_release(br#"{"assets":[]}"#, None).is_err());
    }

    #[test]
    fn platform_key_is_well_formed() {
        let key = platform_key();
        assert!(key.contains('-'));
        if cfg!(windows) {
            assert!(key.starts_with("windows-"));
        }
    }

    fn make_temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "aether-kernel-prune-{}-{}-{}",
            std::process::id(),
            tag,
            nanos
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("cores")).expect("create temp cores dir");
        dir
    }

    #[test]
    fn prune_old_versions_removes_older_dirs_and_keeps_active_and_non_version_entries() {
        let root = make_temp_root("older");
        let cores = root.join("cores");
        let old1 = cores.join("v1.19.34");
        let old2 = cores.join("v1.19.35");
        let keep_dir = cores.join("v1.19.36");
        let extra = cores.join("notes");
        for d in [&old1, &old2, &keep_dir, &extra] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(old1.join("mihomo.exe"), b"old1").unwrap();
        std::fs::write(old2.join("mihomo.exe"), b"old2").unwrap();
        std::fs::write(keep_dir.join("mihomo.exe"), b"keep").unwrap();
        std::fs::write(extra.join("keep.txt"), b"ok").unwrap();

        let removed = prune_old_versions(&root, &keep_dir.join("mihomo.exe"));
        assert_eq!(removed, vec!["v1.19.34".to_string(), "v1.19.35".to_string()]);
        assert!(!old1.exists());
        assert!(!old2.exists());
        assert!(keep_dir.join("mihomo.exe").is_file());
        assert!(extra.join("keep.txt").is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_old_versions_is_noop_when_keep_exe_missing_or_outside_cores() {
        let root = make_temp_root("noop");
        let cores = root.join("cores");
        let old = cores.join("v1.19.35");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("mihomo.exe"), b"old").unwrap();

        // Missing keep_exe
        let missing = cores.join("v1.19.36").join("mihomo.exe");
        assert!(prune_old_versions(&root, &missing).is_empty());
        assert!(old.exists());

        // File exists, but outside <data_root>/cores/<ver>/
        let outside = root.join("other").join("v1.19.36");
        std::fs::create_dir_all(&outside).unwrap();
        let outside_exe = outside.join("mihomo.exe");
        std::fs::write(&outside_exe, b"outside").unwrap();
        assert!(prune_old_versions(&root, &outside_exe).is_empty());
        assert!(old.exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prune_old_versions_does_not_delete_newer_versions() {
        let root = make_temp_root("newer");
        let cores = root.join("cores");
        let old = cores.join("v1.19.34");
        let keep_dir = cores.join("v1.19.35");
        let newer = cores.join("v1.19.36");
        for d in [&old, &keep_dir, &newer] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("mihomo.exe"), b"bin").unwrap();
        }

        let removed = prune_old_versions(&root, &keep_dir.join("mihomo.exe"));
        assert_eq!(removed, vec!["v1.19.34".to_string()]);
        assert!(!old.exists());
        assert!(keep_dir.exists());
        assert!(newer.exists());

        let _ = std::fs::remove_dir_all(&root);
    }
}
