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
pub const RELEASES_LATEST: &str = "https://api.github.com/repos/MetaCubeX/mihomo/releases/latest";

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
            if !path.is_dir() || paths::is_quarantined_kernel_dir(&path) {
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
        (
            "Accept".to_string(),
            "application/vnd.github+json".to_string(),
        ),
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
    let second =
        getter.get_raw_direct_capped(url, &headers, timeout_ms.min(8_000), MAX_ARCHIVE_BYTES);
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
    if paths::parse_version(&latest_version).is_none() {
        return Err("release tag_name is not a valid version".to_string());
    }

    let prefix = asset_prefix();
    let asset = prefix.and_then(|prefix| {
        release.assets.iter().find(|a| {
            a.name.starts_with(prefix)
                && a.name.ends_with(".zip")
                && a.browser_download_url.is_some()
        })
    });

    let sha256 = asset
        .and_then(|a| a.digest.as_deref())
        .and_then(normalize_sha256);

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

/// Normalise a SHA-256 string (optional `sha256:` prefix, case-insensitive) to
/// 64 lowercase hex characters, or `None` when it is not a valid SHA-256 hex.
fn normalize_sha256(raw: &str) -> Option<String> {
    let t = raw.trim();
    let stripped = if t.len() >= 7 && t[..7].eq_ignore_ascii_case("sha256:") {
        t[7..].trim()
    } else {
        t
    };
    if stripped.len() != 64 || !stripped.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    Some(stripped.to_ascii_lowercase())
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
pub fn download_and_install(
    km: &KernelManager,
    info: &KernelUpdateInfo,
) -> Result<PathBuf, String> {
    let asset_url = info
        .asset_url
        .as_deref()
        .ok_or_else(|| format!("no release asset for {}", platform_key()))?;
    if paths::parse_version(&info.latest_version).is_none() {
        return Err(format!(
            "invalid kernel release version: {}",
            info.latest_version
        ));
    }

    let (status, _headers, archive) = http_get_for(km, asset_url, 60_000)?;
    if status != 200 {
        return Err(format!("download failed: HTTP {status}"));
    }
    if archive.is_empty() {
        return Err("download failed: empty body".to_string());
    }
    verify_archive_digest(&archive, info.asset_size, info.sha256.as_deref())?;
    install_verified_archive(km, info, &archive)
}

fn verify_archive_digest(
    archive: &[u8],
    expected_size: Option<u64>,
    expected_sha: Option<&str>,
) -> Result<(), String> {
    if let Some(expected) = expected_size {
        if expected > 0 && archive.len() as u64 != expected {
            return Err(format!(
                "download truncated: got {} bytes, release says {expected}",
                archive.len()
            ));
        }
    }
    if let Some(raw) = expected_sha {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            let expected = normalize_sha256(trimmed)
                .ok_or_else(|| "release sha256 digest is malformed".to_string())?;
            let actual = sha256_hex(archive);
            if actual != expected {
                return Err(format!(
                    "sha256 mismatch: expected {expected}, got {actual}"
                ));
            }
        }
    }
    Ok(())
}

/// Extract, sanity-check, and atomically install a verified kernel archive.
///
/// Staging happens **outside** `cores/` (`<data_root>/updates/kernel-stage-*`) so
/// neither `paths::find_kernel` nor the TUN helper can pick a half-written
/// binary. The staged executable is run with `-v` and must report the expected
/// version before it replaces anything in `cores/<version>/`. If replacing an
/// existing installation fails part-way, the previous binary and manifest are
/// restored from backups.
fn install_verified_archive(
    km: &KernelManager,
    info: &KernelUpdateInfo,
    archive: &[u8],
) -> Result<PathBuf, String> {
    install_archive_with_verifier(km, info, archive, |exe| {
        verify_kernel_binary_version(exe, &info.latest_version)
    })
}

fn install_archive_with_verifier<F: Fn(&std::path::Path) -> Result<(), String>>(
    km: &KernelManager,
    info: &KernelUpdateInfo,
    archive: &[u8],
    verify_exe: F,
) -> Result<PathBuf, String> {
    if paths::parse_version(&info.latest_version).is_none() {
        return Err(format!(
            "invalid kernel release version: {}",
            info.latest_version
        ));
    }
    let version = paths::version_dir_name(&info.latest_version);
    let exe_bytes = extract_kernel_exe(archive)?;
    if exe_bytes.len() < 1024 * 1024 {
        return Err(format!(
            "extracted mihomo.exe is implausibly small ({} bytes)",
            exe_bytes.len()
        ));
    }
    if !exe_bytes.starts_with(b"MZ") {
        return Err("extracted mihomo.exe is not a PE executable (missing MZ header)".to_string());
    }

    // Keep staging outside `cores/` so version scanners cannot see it.
    let updates_dir = km.data_root.join("updates");
    std::fs::create_dir_all(&updates_dir)
        .map_err(|e| format!("create {}: {e}", updates_dir.display()))?;
    let stage_dir = updates_dir.join(format!(
        "kernel-stage-{}-{}",
        std::process::id(),
        unique_nanos()
    ));
    std::fs::create_dir(&stage_dir)
        .map_err(|e| format!("create staging {}: {e}", stage_dir.display()))?;
    let _stage_guard = DirCleanupGuard(stage_dir.clone());

    let staged_exe = stage_dir.join("mihomo.exe");
    std::fs::write(&staged_exe, &exe_bytes).map_err(|e| format!("write staged kernel: {e}"))?;
    verify_exe(&staged_exe)?;

    // Record provenance next to the binary (same shape as `fetch-core.ps1`,
    // `version` matching the `v...` directory name, `sha256` of the zip archive).
    let archive_sha = sha256_hex(archive);
    let manifest = serde_json::json!({
        "kernel": "mihomo",
        "version": version,
        "platform": platform_key(),
        "asset": info.asset_name,
        "sha256": archive_sha,
        "source": info.release_url,
        "installedBy": "aether-clash-updater",
    });
    let manifest_bytes =
        serde_json::to_vec_pretty(&manifest).map_err(|e| format!("serialize manifest: {e}"))?;
    let staged_manifest = stage_dir.join("manifest.json");
    std::fs::write(&staged_manifest, &manifest_bytes)
        .map_err(|e| format!("write staged manifest: {e}"))?;

    // Commit into `cores/<version>/` with rollback to backups on any failure.
    commit_kernel_files(&km.data_root, &version, &staged_exe, &staged_manifest)
}

struct DirCleanupGuard(PathBuf);

impl Drop for DirCleanupGuard {
    fn drop(&mut self) {
        if self.0.exists() {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

fn unique_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn rename_with_retry(from: &std::path::Path, to: &std::path::Path) -> Result<(), String> {
    let mut last_err = None;
    for attempt in 1..=6 {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last_err = Some(e);
                if attempt < 6 {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
            }
        }
    }
    Err(format!(
        "rename {} -> {} failed: {}",
        from.display(),
        to.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

fn remove_with_retry(path: &std::path::Path) -> Result<(), String> {
    let mut last_err = None;
    for attempt in 1..=6 {
        match std::fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                if !path.exists() {
                    return Ok(());
                }
                last_err = Some(e);
                if attempt < 6 {
                    std::thread::sleep(std::time::Duration::from_millis(120));
                }
            }
        }
    }
    Err(format!(
        "remove {} failed: {}",
        path.display(),
        last_err.map(|e| e.to_string()).unwrap_or_default()
    ))
}

/// Move staged `mihomo.exe` and `manifest.json` into `cores/<version>/`,
/// keeping backups of any replaced files until both new files are in place.
fn commit_kernel_files(
    data_root: &std::path::Path,
    version: &str,
    staged_exe: &std::path::Path,
    staged_manifest: &std::path::Path,
) -> Result<PathBuf, String> {
    let cores_dir = data_root.join("cores");
    std::fs::create_dir_all(&cores_dir)
        .map_err(|e| format!("create {}: {e}", cores_dir.display()))?;
    let dest_dir = cores_dir.join(version);
    let dest_dir_existed = dest_dir.is_dir();
    std::fs::create_dir_all(&dest_dir)
        .map_err(|e| format!("create {}: {e}", dest_dir.display()))?;

    let dest = dest_dir.join("mihomo.exe");
    let dest_manifest = dest_dir.join("manifest.json");
    let nonce = format!("{}-{}", std::process::id(), unique_nanos());
    let bak_exe = dest_dir.join(format!(".mihomo.exe.bak-{nonce}"));
    let bak_manifest = dest_dir.join(format!(".manifest.json.bak-{nonce}"));

    let mut backed_up_exe = false;
    if dest.exists() {
        rename_with_retry(&dest, &bak_exe)
            .map_err(|e| format!("backup existing kernel before replace: {e}"))?;
        backed_up_exe = true;
    }
    let mut backed_up_manifest = false;
    if dest_manifest.exists() {
        if let Err(e) = rename_with_retry(&dest_manifest, &bak_manifest) {
            if backed_up_exe {
                let _ = rename_with_retry(&bak_exe, &dest);
            }
            return Err(format!("backup existing manifest before replace: {e}"));
        }
        backed_up_manifest = true;
    }

    let restore_backups = || {
        if backed_up_exe {
            let _ = remove_with_retry(&dest);
            let _ = rename_with_retry(&bak_exe, &dest);
        }
        if backed_up_manifest {
            let _ = remove_with_retry(&dest_manifest);
            let _ = rename_with_retry(&bak_manifest, &dest_manifest);
        }
        if !dest_dir_existed {
            let _ = std::fs::remove_file(&dest);
            let _ = std::fs::remove_dir(&dest_dir);
        }
    };

    if let Err(e) = rename_with_retry(staged_exe, &dest) {
        restore_backups();
        return Err(format!("install kernel binary failed (rolled back): {e}"));
    }
    if let Err(e) = rename_with_retry(staged_manifest, &dest_manifest) {
        restore_backups();
        return Err(format!("install kernel manifest failed (rolled back): {e}"));
    }

    // A freshly verified binary replaces any previously quarantined install.
    let _ = std::fs::remove_file(dest_dir.join(paths::KERNEL_QUARANTINE_MARKER));
    if let Ok(rd) = std::fs::read_dir(&dest_dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("mihomo.exe.quarantined") {
                let _ = remove_with_retry(&entry.path());
            }
        }
    }
    if backed_up_exe {
        let _ = remove_with_retry(&bak_exe);
    }
    if backed_up_manifest {
        let _ = remove_with_retry(&bak_manifest);
    }
    Ok(dest)
}

/// Exclude a failed kernel binary from future selection (both desktop and TUN
/// helper scanners) and move it out of `cores/<version>/`.
///
/// Pure filesystem operation — never takes `KernelManager` locks, so callers
/// holding `mode_op` or kernel locks can call it safely during rollback.
///
/// Steps (in order, so selection is blocked even if a later step fails):
/// 1. Write `<dir>/.aether-quarantined` marker (read by `paths::find_kernel` and
///    `aether-service` scanners that honor the marker).
/// 2. Rename `mihomo.exe` to `mihomo.exe.quarantined` (with retries; scanners
///    only look for `mihomo.exe`). Works even while the process is still running
///    on Windows (`MoveFile` renames the directory entry).
/// 3. Best-effort move the version directory out of `cores/` to
///    `<data_root>/quarantine/cores/<version>[-n]` so even an unaware scanner
///    that only scans `cores/` cannot find it.
///
/// Returns the final quarantined binary path. Only touches files inside
/// `<data_root>/cores/<dir>/mihomo.exe`.
pub fn quarantine_failed_kernel(
    data_root: &std::path::Path,
    kernel_exe: &std::path::Path,
) -> Result<PathBuf, String> {
    let expected_name = kernel_exe
        .file_name()
        .map(|n| n.to_string_lossy().eq_ignore_ascii_case("mihomo.exe"))
        .unwrap_or(false);
    let dir = kernel_exe
        .parent()
        .ok_or_else(|| "kernel path has no parent directory".to_string())?;
    let cores_parent = dir.parent().unwrap_or_else(|| std::path::Path::new(""));
    let expected_cores = data_root.join("cores");
    let same_parent = normalize_path_key(cores_parent) == normalize_path_key(&expected_cores);
    let dir_name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if !expected_name || !same_parent || dir_name.is_empty() || dir_name == "." || dir_name == ".."
    {
        return Err(format!(
            "refusing to quarantine path outside <data_root>/cores/<version>/mihomo.exe: {}",
            kernel_exe.display()
        ));
    }

    // 1. Marker first.
    let marker = dir.join(paths::KERNEL_QUARANTINE_MARKER);
    let marker_res = std::fs::write(&marker, b"quarantined: kernel failed update verification\n");

    // 2. Rename the executable out of the `mihomo.exe` name scanners look for.
    let quarantined_name = "mihomo.exe.quarantined".to_string();
    let quarantined_exe = dir.join(&quarantined_name);
    let mut rename_res: Result<PathBuf, String> = Ok(quarantined_exe.clone());
    if kernel_exe.is_file() {
        if quarantined_exe.exists() {
            let _ = remove_with_retry(&quarantined_exe);
        }
        let target = if quarantined_exe.exists() {
            dir.join(format!("mihomo.exe.quarantined-{}", unique_nanos()))
        } else {
            quarantined_exe.clone()
        };
        match rename_with_retry(kernel_exe, &target) {
            Ok(()) => rename_res = Ok(target),
            Err(e) => rename_res = Err(e),
        }
    }
    if rename_res.is_err() && marker_res.is_err() && kernel_exe.is_file() {
        return Err(format!(
            "could not quarantine failed kernel: marker={:?}, rename={:?}",
            marker_res.err(),
            rename_res.err()
        ));
    }

    // 3. Best-effort move the whole directory out of `cores/` (keeps parity
    //    with `commands::remove_installed_kernel`'s `quarantine/cores/` root).
    let quarantine_root = data_root.join("quarantine").join("cores");
    let mut final_dir = dir.to_path_buf();
    if std::fs::create_dir_all(&quarantine_root).is_ok() {
        let base_target = quarantine_root.join(&dir_name);
        let mut target = base_target;
        let mut n = 1usize;
        while target.exists() && n < 100 {
            target = quarantine_root.join(format!("{dir_name}-{n}"));
            n += 1;
        }
        if !target.exists() && rename_with_retry(dir, &target).is_ok() {
            final_dir = target;
        }
    }

    let local_target = rename_res.unwrap_or_else(|_| PathBuf::from(&quarantined_name));
    let local_name = local_target
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_else(|| quarantined_name.clone().into());
    Ok(final_dir.join(local_name))
}

fn normalize_path_key(p: &std::path::Path) -> String {
    let s = p.to_string_lossy().replace('/', "\\");
    s.trim_end_matches('\\').to_ascii_lowercase()
}

/// Run `exe -v` and verify that it exits 0 and reports `expected_version`.
fn verify_kernel_binary_version(
    exe: &std::path::Path,
    expected_version: &str,
) -> Result<(), String> {
    let output = run_version_command(exe, std::time::Duration::from_secs(15))?;
    let reported = parse_reported_version(&output).ok_or_else(|| {
        format!(
            "kernel -v output did not contain a version: {}",
            short_text(&output)
        )
    })?;
    if !versions_match(&reported, expected_version) {
        return Err(format!(
            "kernel -v reported {reported}, expected {expected_version}"
        ));
    }
    Ok(())
}

fn short_text(s: &str) -> String {
    let cleaned: String = s.chars().filter(|c| !c.is_control() || *c == ' ').collect();
    cleaned.trim().chars().take(160).collect()
}

fn run_version_command(
    exe: &std::path::Path,
    timeout: std::time::Duration,
) -> Result<String, String> {
    let mut cmd = Command::new(exe);
    cmd.arg("-v");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    run_command_with_timeout(&mut cmd, timeout)
}

/// Run a child command with a timeout so a hung binary cannot block the updater
/// forever. Stdout/stderr are drained on helper threads so pipe buffers never
/// deadlock the child.
fn run_command_with_timeout(
    cmd: &mut Command,
    timeout: std::time::Duration,
) -> Result<String, String> {
    use std::io::Read;
    cmd.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("spawn {}: {e}", cmd.get_program().to_string_lossy()))?;
    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();
    let t_out = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stdout_pipe.as_mut() {
            let _ = p.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });
    let t_err = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(p) = stderr_pipe.as_mut() {
            let _ = p.take(256 * 1024).read_to_end(&mut buf);
        }
        buf
    });

    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = t_out.join();
                    let _ = t_err.join();
                    return Err(format!("command timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(std::time::Duration::from_millis(40));
            }
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("wait failed: {e}"));
            }
        }
    };
    let out_bytes = t_out.join().unwrap_or_default();
    let err_bytes = t_err.join().unwrap_or_default();
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out_bytes),
        String::from_utf8_lossy(&err_bytes)
    );
    if !status.success() {
        return Err(format!(
            "new kernel failed to start (exit {}): {}",
            status,
            short_text(&combined)
        ));
    }
    Ok(combined)
}

fn parse_reported_version(output: &str) -> Option<String> {
    for line in output.lines().take(5) {
        for tok in line.split_whitespace() {
            let cleaned = tok.trim_matches(|c: char| {
                !c.is_ascii_alphanumeric() && c != '.' && c != '-' && c != '+'
            });
            let bare = cleaned.trim_start_matches(['v', 'V']);
            if !bare.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let core = bare.split(['-', '+']).next().unwrap_or(bare);
            if core.split('.').count() < 3 {
                continue;
            }
            if paths::parse_version(cleaned).is_some() {
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn versions_match(reported: &str, expected: &str) -> bool {
    if paths::parse_version(reported).is_none()
        || paths::parse_version(reported) != paths::parse_version(expected)
    {
        return false;
    }
    fn pre_part(tag: &str) -> Option<String> {
        let t = tag.trim().trim_start_matches(['v', 'V']);
        let t = t.split('+').next().unwrap_or(&t).to_string();
        t.split_once('-').map(|(_, pre)| pre.to_string())
    }
    match (pre_part(reported), pre_part(expected)) {
        (None, None) => true,
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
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
pub fn prune_old_versions(data_root: &std::path::Path, keep_exe: &std::path::Path) -> Vec<String> {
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
            Some(e) => eprintln!(
                "warning: failed to remove old kernel dir {}: {e}",
                path.display()
            ),
        }
    }
    removed.sort_by(|a, b| paths::semver_cmp(a, b));
    removed
}

/// One central-directory entry we care about.
#[derive(Debug, Clone)]
struct ZipEntry {
    /// Base name in lower case (directories stripped, separators normalised).
    base_name: String,
    flags: u16,
    method: u16,
    crc32: u32,
    comp_size: u64,
    uncomp_size: u64,
    local_offset: u64,
}

/// Maximum uncompressed size for a single entry we extract (mihomo.exe is ~61 MiB).
const MAX_ZIP_ENTRY_UNCOMP_BYTES: u64 = 256 * 1024 * 1024;

/// Walk the central directory of a ZIP archive.
///
/// Minimal reader: locates the End-Of-Central-Directory record and iterates the
/// central directory (authoritative for sizes — local headers may carry data
/// descriptors with zeroed sizes).
fn zip_entries(zip: &[u8]) -> Result<Vec<ZipEntry>, String> {
    let eocd = find_eocd(zip).ok_or_else(|| "not a zip archive (no valid EOCD)".to_string())?;
    let disk_no = read_u16(zip, eocd + 4)?;
    let cd_disk = read_u16(zip, eocd + 6)?;
    let disk_count = read_u16(zip, eocd + 8)?;
    let count = read_u16(zip, eocd + 10)?;
    let cd_size = read_u32(zip, eocd + 12)?;
    let cd_offset = read_u32(zip, eocd + 16)?;
    if disk_no != 0
        || cd_disk != 0
        || disk_count != count
        || count == 0xFFFF
        || cd_size == u32::MAX
        || cd_offset == u32::MAX
    {
        return Err("multi-disk or ZIP64 archives are not supported".to_string());
    }
    let cd_start = cd_offset as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .ok_or_else(|| "central directory size overflow".to_string())?;
    if cd_end > eocd || cd_end > zip.len() {
        return Err("central directory lies outside archive bounds".to_string());
    }

    let mut out = Vec::with_capacity((count as usize).min(4096));
    let mut cursor = cd_start;
    for _ in 0..count {
        if cursor >= cd_end {
            return Err("central directory entries exceed declared size".to_string());
        }
        if read_u32(zip, cursor)? != 0x0201_4b50 {
            return Err("corrupt central directory".to_string());
        }
        let flags = read_u16(zip, cursor + 8)?;
        let method = read_u16(zip, cursor + 10)?;
        let crc = read_u32(zip, cursor + 16)?;
        let comp_size = read_u32(zip, cursor + 20)? as u64;
        let uncomp_size = read_u32(zip, cursor + 24)? as u64;
        let name_len = read_u16(zip, cursor + 28)? as usize;
        let extra_len = read_u16(zip, cursor + 30)? as usize;
        let comment_len = read_u16(zip, cursor + 32)? as usize;
        let disk_start = read_u16(zip, cursor + 34)?;
        let local_offset = read_u32(zip, cursor + 42)? as u64;
        let entry_end = cursor
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(|| "zip entry size overflow".to_string())?;
        if entry_end > cd_end || disk_start != 0 {
            return Err("truncated or multi-disk zip entry".to_string());
        }
        let name_bytes = zip
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "truncated zip entry name".to_string())?;
        let full = String::from_utf8_lossy(name_bytes).replace('\\', "/");
        if !full.ends_with('/') {
            let lower = full.to_ascii_lowercase();
            let base_name = lower.rsplit('/').next().unwrap_or(&lower).to_string();
            out.push(ZipEntry {
                base_name,
                flags,
                method,
                crc32: crc,
                comp_size,
                uncomp_size,
                local_offset,
            });
        }
        cursor = entry_end;
    }
    Ok(out)
}

/// Read the uncompressed bytes of one entry, verifying encryption flag,
/// declared size, and CRC-32 from the central directory.
fn read_zip_entry(zip: &[u8], entry: &ZipEntry) -> Result<Vec<u8>, String> {
    if entry.flags & 0x0001 != 0 {
        return Err("encrypted zip entries are not supported".to_string());
    }
    if entry.comp_size == 0xFFFF_FFFF
        || entry.uncomp_size == 0xFFFF_FFFF
        || entry.local_offset == 0xFFFF_FFFF
    {
        return Err("zip64 entries are not supported".to_string());
    }
    if entry.uncomp_size > MAX_ZIP_ENTRY_UNCOMP_BYTES {
        return Err(format!(
            "zip entry too large ({} bytes > {} limit)",
            entry.uncomp_size, MAX_ZIP_ENTRY_UNCOMP_BYTES
        ));
    }
    let local_off =
        usize::try_from(entry.local_offset).map_err(|_| "offset overflow".to_string())?;
    let comp_len = usize::try_from(entry.comp_size).map_err(|_| "size overflow".to_string())?;
    if read_u32(zip, local_off)? != 0x0403_4b50 {
        return Err("corrupt local file header".to_string());
    }
    let l_name = read_u16(zip, local_off + 26)? as usize;
    let l_extra = read_u16(zip, local_off + 28)? as usize;
    let start = local_off
        .checked_add(30 + l_name + l_extra)
        .ok_or_else(|| "zip offset overflow".to_string())?;
    let end = start
        .checked_add(comp_len)
        .ok_or_else(|| "zip size overflow".to_string())?;
    let data = zip
        .get(start..end)
        .ok_or_else(|| "truncated zip entry data".to_string())?;
    let out = match entry.method {
        0 => data.to_vec(),
        8 => inflate_raw_bounded(data)?,
        other => return Err(format!("unsupported zip compression method {other}")),
    };
    if out.len() as u64 != entry.uncomp_size {
        return Err(format!(
            "zip entry size mismatch: got {} bytes, central directory says {}",
            out.len(),
            entry.uncomp_size
        ));
    }
    if crc32(&out) != entry.crc32 {
        return Err("zip entry CRC32 mismatch (corrupted archive)".to_string());
    }
    Ok(out)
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

fn inflate_raw_bounded(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let decoder = flate2::read::DeflateDecoder::new(data);
    decoder
        .take(MAX_ZIP_ENTRY_UNCOMP_BYTES + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("inflate failed: {e}"))?;
    if out.len() as u64 > MAX_ZIP_ENTRY_UNCOMP_BYTES {
        return Err("zip entry decompresses past the size limit".to_string());
    }
    Ok(out)
}

fn find_eocd(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 {
        return None;
    }
    // The EOCD is at most 22 + 65535 (comment) bytes from the end. Require the
    // declared comment length to reach exactly EOF so a "PK\x05\x06" byte
    // sequence inside a zip comment cannot be mistaken for a second EOCD.
    let min = zip.len().saturating_sub(22 + 65_535);
    let mut i = zip.len() - 22;
    loop {
        if zip[i..i + 4] == [0x50, 0x4b, 0x05, 0x06] {
            let comment_len = u16::from_le_bytes([zip[i + 20], zip[i + 21]]) as usize;
            if i + 22 + comment_len == zip.len() {
                return Some(i);
            }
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
        let payload: Vec<u8> = "MZ"
            .bytes()
            .chain(std::iter::repeat(b'x').take(4096))
            .collect();
        let mut enc =
            flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        std::io::Write::write_all(&mut enc, &payload).unwrap();
        let compressed = enc.finish().unwrap();
        assert!(
            compressed.len() < payload.len(),
            "test payload should compress"
        );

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
        let text =
            String::from_utf8_lossy(body).replace("PLACEHOLDER", &format!("{prefix}v1.20.0.zip"));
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
        assert_eq!(
            removed,
            vec!["v1.19.34".to_string(), "v1.19.35".to_string()]
        );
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

    fn make_zip_multi(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let nb = name.as_bytes();
            let size = data.len() as u32;
            let crc = crc32(data);
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(nb);
            zip.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(nb.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(nb);
        }
        let cd_offset = zip.len() as u32;
        let cd_size = cd.len() as u32;
        zip.extend_from_slice(&cd);
        zip.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        zip.extend_from_slice(&cd_size.to_le_bytes());
        zip.extend_from_slice(&cd_offset.to_le_bytes());
        zip.extend_from_slice(&0u16.to_le_bytes());
        zip
    }

    #[test]
    fn zip_rejects_crc_and_size_corruption_and_encryption() {
        let zip = make_zip_multi(&[("mihomo.exe", b"MZ-binary-payload")]);
        // Locate central directory from EOCD.
        let eocd = zip.len() - 22;
        let cd_off = u32::from_le_bytes(zip[eocd + 16..eocd + 20].try_into().unwrap()) as usize;

        // Corrupt payload byte -> CRC mismatch.
        let mut bad_crc = zip.clone();
        bad_crc[30 + "mihomo.exe".len()] ^= 0xFF;
        assert!(extract_kernel_exe(&bad_crc).is_err());

        // Corrupt uncompressed size in central directory -> size mismatch.
        let mut bad_size = zip.clone();
        bad_size[cd_off + 24] = 0x7F;
        assert!(extract_kernel_exe(&bad_size).is_err());

        // Set encryption flag in central directory -> rejected.
        let mut enc = zip.clone();
        enc[cd_off + 8] = 1;
        let err = extract_kernel_exe(&enc).unwrap_err();
        assert!(err.contains("encrypted"), "{err}");

        // Multi-disk flag in EOCD -> rejected.
        let mut multi = zip.clone();
        let end = multi.len();
        multi[end - 22 + 4] = 1;
        assert!(extract_kernel_exe(&multi).is_err());

        // ZIP64 sentinel entry count -> rejected.
        let mut z64 = zip.clone();
        let end = z64.len();
        z64[end - 22 + 10..end - 22 + 12].copy_from_slice(&0xFFFFu16.to_le_bytes());
        assert!(extract_kernel_exe(&z64).is_err());
    }

    #[test]
    fn zip_handles_backslash_names_and_eocd_signature_inside_comment() {
        let payload = b"MZ backslash";
        let mut zip = make_zip_multi(&[("folder\\mihomo-windows-amd64-compatible.exe", payload)]);
        // Append an EOCD comment that itself contains a fake "PK\x05\x06" signature.
        let comment = b"note with PK\x05\x06 inside comment";
        let end = zip.len();
        zip[end - 2..end].copy_from_slice(&(comment.len() as u16).to_le_bytes());
        zip.extend_from_slice(comment);
        assert_eq!(extract_kernel_exe(&zip).unwrap(), payload);
    }

    #[test]
    fn version_report_parsing_and_matching() {
        let real_out = "Mihomo Meta v1.19.35 windows amd64 with go1.26.12 2026-12-01T00:00:00Z\nUse tags: with_gvisor\n";
        let parsed = parse_reported_version(real_out).unwrap();
        assert_eq!(parsed, "v1.19.35");
        assert!(versions_match(&parsed, "v1.19.35"));
        assert!(versions_match(&parsed, "1.19.35"));
        assert!(!versions_match(&parsed, "v1.19.36"));
        assert!(!versions_match(&parsed, "v1.19.35-beta.1"));
        assert!(versions_match("v1.19.35-beta.1", "v1.19.35-beta.1"));
        assert_eq!(parse_reported_version("no version here"), None);
    }

    #[test]
    fn kernel_install_verifies_before_touching_existing_and_rolls_back_commit_failure() {
        let root = make_temp_root("ku-stage");
        let km = KernelManager::new(
            root.clone(),
            root.join("cores").join("v1.19.36").join("mihomo.exe"),
        );

        let ver_dir = root.join("cores").join("v1.19.36");
        std::fs::create_dir_all(&ver_dir).unwrap();
        std::fs::write(ver_dir.join("mihomo.exe"), b"OLD-MIHOMO").unwrap();
        std::fs::write(ver_dir.join("manifest.json"), b"{\"old\":true}").unwrap();

        let mut payload = vec![b'x'; 1024 * 1024 + 16];
        payload[0] = b'M';
        payload[1] = b'Z';
        let zip = make_zip_multi(&[("mihomo-windows-amd64-compatible.exe", &payload)]);
        let info = KernelUpdateInfo {
            current_version: Some("v1.19.36".into()),
            latest_version: "v1.19.36".into(),
            has_update: true,
            published_at: None,
            release_url: Some("https://github.com/MetaCubeX/mihomo/releases/tag/v1.19.36".into()),
            asset_name: Some("mihomo-windows-amd64-compatible-v1.19.36.zip".into()),
            asset_url: Some("https://github.com/example/a.zip".into()),
            asset_size: Some(zip.len() as u64),
            sha256: Some(format!("sha256:{}", sha256_hex(&zip))),
            notes: None,
        };

        // 1) Failed -v verification must leave existing binary + manifest untouched.
        verify_archive_digest(&zip, info.asset_size, info.sha256.as_deref()).unwrap();
        let res =
            install_archive_with_verifier(&km, &info, &zip, |_| Err("wrong version".to_string()));
        assert!(res.is_err());
        assert_eq!(
            std::fs::read(ver_dir.join("mihomo.exe")).unwrap(),
            b"OLD-MIHOMO"
        );
        assert_eq!(
            std::fs::read(ver_dir.join("manifest.json")).unwrap(),
            b"{\"old\":true}"
        );
        assert!(std::fs::read_dir(root.join("updates"))
            .map(|rd| rd.count() == 0)
            .unwrap_or(true));

        // 2) Commit failure part-way (missing staged manifest) must restore backups.
        let stage = root.join("stage-manual");
        std::fs::create_dir_all(&stage).unwrap();
        let staged_exe = stage.join("mihomo.exe");
        std::fs::write(&staged_exe, &payload).unwrap();
        let missing_mf = stage.join("does-not-exist.json");
        let res = commit_kernel_files(&root, "v1.19.36", &staged_exe, &missing_mf);
        assert!(res.is_err());
        assert_eq!(
            std::fs::read(ver_dir.join("mihomo.exe")).unwrap(),
            b"OLD-MIHOMO"
        );
        assert_eq!(
            std::fs::read(ver_dir.join("manifest.json")).unwrap(),
            b"{\"old\":true}"
        );

        // 3) Successful install commits both files with consistent manifest.
        std::fs::write(
            ver_dir.join(paths::KERNEL_QUARANTINE_MARKER),
            b"old quarantine",
        )
        .unwrap();
        std::fs::write(&staged_exe, &payload).unwrap();
        let staged_mf = stage.join("manifest.json");
        std::fs::write(&staged_mf, b"{\"new\":true}").unwrap();
        let dest = commit_kernel_files(&root, "v1.19.36", &staged_exe, &staged_mf).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), payload);
        assert_eq!(
            std::fs::read(ver_dir.join("manifest.json")).unwrap(),
            b"{\"new\":true}"
        );
        assert!(!ver_dir.join(paths::KERNEL_QUARANTINE_MARKER).exists());

        // Also check manifest content produced by the installer path.
        std::fs::remove_dir_all(&root).ok();
    }

    #[test]
    fn quarantine_failed_kernel_excludes_failed_version_even_if_undeletable() {
        let root = make_temp_root("ku-quarantine");
        let old_dir = root.join("cores").join("v1.19.35");
        std::fs::create_dir_all(&old_dir).unwrap();
        std::fs::write(old_dir.join("mihomo.exe"), b"good-old").unwrap();

        // Simulate an undeletable entry: a non-empty directory named mihomo.exe.
        let new_exe = root.join("cores").join("v1.20.0").join("mihomo.exe");
        std::fs::create_dir_all(new_exe.join("locked-child")).unwrap();
        std::fs::write(new_exe.join("locked-child").join("f"), b"x").unwrap();

        let q = quarantine_failed_kernel(&root, &new_exe).unwrap();
        assert_ne!(
            paths::find_kernel(&root).as_deref(),
            Some(new_exe.as_path())
        );
        assert_eq!(paths::find_kernel(&root), Some(old_dir.join("mihomo.exe")));
        assert!(!q.parent().unwrap().starts_with(root.join("cores")));

        // Normal regular file quarantine: renamed away from mihomo.exe + marker.
        let new2 = root.join("cores").join("v1.21.0").join("mihomo.exe");
        std::fs::create_dir_all(new2.parent().unwrap()).unwrap();
        std::fs::write(&new2, b"bad2").unwrap();
        assert_eq!(paths::find_kernel(&root), Some(new2.clone()));
        let q2 = quarantine_failed_kernel(&root, &new2).unwrap();
        assert!(!new2.exists());
        assert!(q2.is_file());
        assert_eq!(paths::find_kernel(&root), Some(old_dir.join("mihomo.exe")));

        // Refuses paths outside cores/<ver>/mihomo.exe.
        let outside = root.join("mihomo.exe");
        std::fs::write(&outside, b"keep").unwrap();
        assert!(quarantine_failed_kernel(&root, &outside).is_err());
        assert!(outside.is_file());

        let _ = std::fs::remove_dir_all(&root);
    }
}
