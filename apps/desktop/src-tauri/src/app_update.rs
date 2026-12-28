//! Desktop app self-updater modeled on ChorusCode's `UpdateService`.
//!
//! * Checks GitHub Releases (`latest.json` first, falling back to the Releases
//!   API + `SHA256SUMS.txt`). Missing SHA-256 in `latest.json` is also resolved
//!   from the release's `SHA256SUMS.txt`; an update is never downloaded without
//!   a valid 64-hex SHA-256 digest.
//! * Downloads the Windows zip archive with streaming progress, verifies size +
//!   SHA-256 and validates ZIP structure (CRC-32, sizes, no path traversal,
//!   `AetherClash.exe` present). Cancel and retry are race-free: each attempt has
//!   its own cancellation token, generation counter and `.part` file.
//! * Stages the extracted payload and launches a hidden PowerShell apply script
//!   that waits for the current PID to actually exit, replaces program files and
//!   bundled `data/cores` + Geo databases while preserving user configuration and
//!   `aether-service.owner`, rolls back every changed file and restarts the app
//!   on any failure, and records a machine-readable result read on next launch.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_core::hash::sha256_hex;
use aether_sys::WinHttpGet;
use serde::{Deserialize, Serialize};

use crate::paths;

pub const DEFAULT_MANIFEST_URL: &str =
    "https://github.com/yihao0416-spec/aether-clash/releases/latest/download/latest.json";

pub const DEFAULT_API_LATEST_URL: &str =
    "https://api.github.com/repos/yihao0416-spec/aether-clash/releases/latest";

const ALLOWED_DOWNLOAD_HOSTS: &[&str] = &[
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
    "github-releases.githubusercontent.com",
];

const MAX_APP_ARCHIVE_BYTES: usize = 160 * 1024 * 1024;
const MAX_ZIP_ENTRY_UNCOMP_BYTES: u64 = 512 * 1024 * 1024;
const MAX_TOTAL_UNCOMP_BYTES: u64 = 1024 * 1024 * 1024;
const APP_EXE_NAME: &str = "AetherClash.exe";
const DEFAULT_ZIP_ASSET_NAME: &str = "AetherClash-win-x64.zip";

const GEO_DB_NAMES_CANONICAL: [&str; 5] = [
    "geoip.metadb",
    "geosite.dat",
    "geoip.dat",
    "Country.mmdb",
    "ASN.mmdb",
];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateHighlights {
    #[serde(default)]
    pub purpose: String,
    #[serde(default)]
    pub features: Vec<String>,
    #[serde(default)]
    pub fixes: Vec<String>,
    #[serde(default)]
    pub improvements: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateManifest {
    pub version: String,
    pub tag: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub release_url: String,
    #[serde(default)]
    pub asset_name: String,
    #[serde(default)]
    pub download_url: String,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub highlights: Option<AppUpdateHighlights>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppUpdateSnapshot {
    pub current_version: String,
    pub status: String,
    pub latest_version: String,
    pub tag: String,
    pub published_at: String,
    pub release_notes: String,
    pub release_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub expected_sha256: String,
    pub verified_sha256: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub percent: u8,
    pub can_auto_update: bool,
    pub auto_update_blocked_reason: String,
    pub error: String,
    pub checked_at: String,
    pub message: String,
    pub highlights: Option<AppUpdateHighlights>,
}

struct UpdaterInner {
    status: String,
    latest_version: String,
    tag: String,
    published_at: String,
    release_notes: String,
    highlights: Option<AppUpdateHighlights>,
    release_url: String,
    asset_name: String,
    download_url: String,
    expected_sha256: String,
    expected_size: u64,
    verified_sha256: String,
    downloaded_file_path: Option<PathBuf>,
    downloaded_bytes: u64,
    total_bytes: u64,
    percent: u8,
    error: String,
    checked_at: String,
    message: String,
    can_auto_update: bool,
    blocked_reason: String,
    /// Monotonic token for in-flight check requests so a slow, older check
    /// cannot overwrite a newer download or apply state.
    op_seq: u64,
    /// Monotonic token per download attempt; stale workers exit silently.
    generation: u64,
    cancel_token: Option<Arc<AtomicBool>>,
    /// True while apply_update is verifying/staging before status becomes applying.
    apply_in_flight: bool,
}

pub struct AppUpdater {
    updates_dir: PathBuf,
    data_root: PathBuf,
    install_dir: PathBuf,
    current_version: String,
    manifest_url: String,
    api_latest_url: String,
    allow_loopback_downloads: bool,
    state: Mutex<UpdaterInner>,
    /// Wakes callers waiting on an in-flight `check_for_updates`.
    check_cv: Condvar,
    /// Serialises apply_update end-to-end so concurrent callers never stage twice.
    apply_lock: Mutex<()>,
}

impl AppUpdater {
    pub fn new(data_root: PathBuf, install_dir: PathBuf) -> Self {
        Self::build(data_root, install_dir, false)
    }

    fn build(data_root: PathBuf, install_dir: PathBuf, allow_loopback: bool) -> Self {
        let current_version = env!("CARGO_PKG_VERSION")
            .trim()
            .trim_start_matches(['v', 'V'])
            .to_string();
        let (can_auto_update, reason) = inspect_install_capability(&install_dir);
        let updates_dir = data_root.join("updates");
        let (initial_status, initial_error, initial_message) =
            match recover_previous_update(&updates_dir, &install_dir, &data_root) {
                Ok(Some(msg)) => ("error", msg.clone(), msg),
                Ok(None) => ("idle", String::new(), String::new()),
                Err(msg) => ("error", msg.clone(), msg),
            };

        Self {
            updates_dir,
            data_root,
            install_dir,
            current_version,
            manifest_url: DEFAULT_MANIFEST_URL.to_string(),
            api_latest_url: DEFAULT_API_LATEST_URL.to_string(),
            allow_loopback_downloads: allow_loopback,
            state: Mutex::new(UpdaterInner {
                status: initial_status.to_string(),
                latest_version: String::new(),
                tag: String::new(),
                published_at: String::new(),
                release_notes: String::new(),
                highlights: None,
                release_url: String::new(),
                asset_name: String::new(),
                download_url: String::new(),
                expected_sha256: String::new(),
                expected_size: 0,
                verified_sha256: String::new(),
                downloaded_file_path: None,
                downloaded_bytes: 0,
                total_bytes: 0,
                percent: 0,
                error: initial_error,
                checked_at: String::new(),
                message: initial_message,
                can_auto_update,
                blocked_reason: reason.unwrap_or_default(),
                op_seq: 0,
                generation: 0,
                cancel_token: None,
                apply_in_flight: false,
            }),
            check_cv: Condvar::new(),
            apply_lock: Mutex::new(()),
        }
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, UpdaterInner> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn snapshot(&self) -> AppUpdateSnapshot {
        let guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        self.snapshot_locked(&guard)
    }

    fn snapshot_locked(&self, s: &UpdaterInner) -> AppUpdateSnapshot {
        AppUpdateSnapshot {
            current_version: self.current_version.clone(),
            status: s.status.clone(),
            latest_version: s.latest_version.clone(),
            tag: s.tag.clone(),
            published_at: s.published_at.clone(),
            release_notes: s.release_notes.clone(),
            release_url: s.release_url.clone(),
            asset_name: s.asset_name.clone(),
            download_url: s.download_url.clone(),
            expected_sha256: s.expected_sha256.clone(),
            verified_sha256: s.verified_sha256.clone(),
            downloaded_bytes: s.downloaded_bytes,
            total_bytes: s.total_bytes,
            percent: s.percent,
            can_auto_update: s.can_auto_update,
            auto_update_blocked_reason: s.blocked_reason.clone(),
            error: s.error.clone(),
            checked_at: s.checked_at.clone(),
            message: s.message.clone(),
            highlights: s.highlights.clone(),
        }
    }

    /// Cancel an in-flight download, returning the state to `"available"` so the
    /// user can retry immediately. Safe to call when not downloading.
    pub fn cancel_download(&self) -> AppUpdateSnapshot {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.status == "downloading" {
            if let Some(token) = s.cancel_token.take() {
                token.store(true, Ordering::SeqCst);
            }
            // Invalidate the running worker's generation right away: it will
            // clean only its own `.part` file and never touch shared state.
            s.generation = s.generation.wrapping_add(1);
            s.status = if s.latest_version.is_empty() {
                "idle"
            } else {
                "available"
            }
            .to_string();
            s.error.clear();
            s.downloaded_bytes = 0;
            s.verified_sha256.clear();
            s.downloaded_file_path = None;
            s.percent = 0;
            s.message = "已取消下载，可重新下载更新。".to_string();
        }
        self.snapshot_locked(&s)
    }

    pub fn check_for_updates(&self, proxy: Option<&str>) -> AppUpdateSnapshot {
        struct CheckingGuard<'a> {
            updater: &'a AppUpdater,
            seq: u64,
            committed: bool,
        }
        impl Drop for CheckingGuard<'_> {
            fn drop(&mut self) {
                if !self.committed {
                    let mut s = self.updater.lock_state();
                    if s.op_seq == self.seq && s.status == "checking" {
                        s.status = "error".to_string();
                        s.error = "检查更新意外中断，请重试。".to_string();
                        s.message = s.error.clone();
                    }
                    self.updater.check_cv.notify_all();
                }
            }
        }

        let seq = {
            let mut s = self.lock_state();
            let mut waited = false;
            while s.status == "checking" {
                waited = true;
                s = self.check_cv.wait(s).unwrap_or_else(|p| p.into_inner());
            }
            if waited
                || s.status == "downloading"
                || s.status == "applying"
                || s.apply_in_flight
            {
                return self.snapshot_locked(&s);
            }
            s.op_seq = s.op_seq.wrapping_add(1);
            s.status = "checking".to_string();
            s.error.clear();
            s.message = "正在检查 GitHub 最新版本…".to_string();
            s.op_seq
        };
        let mut guard = CheckingGuard {
            updater: self,
            seq,
            committed: false,
        };

        let fetched = self.fetch_manifest(proxy);
        let checked_at = now_iso_approx();
        let mut s = self.lock_state();
        if seq != s.op_seq
            || s.status == "downloading"
            || s.status == "applying"
            || s.apply_in_flight
        {
            guard.committed = true;
            self.check_cv.notify_all();
            return self.snapshot_locked(&s);
        }
        s.checked_at = checked_at;

        match fetched {
            Ok(None) => {
                clear_download_fields(&mut s);
                s.status = "up_to_date".to_string();
                s.error.clear();
                s.message = "尚未发布 GitHub Release，当前已是最新版本。".to_string();
            }
            Ok(Some(manifest)) => {
                if !is_safe_version_string(&manifest.version) {
                    clear_download_fields(&mut s);
                    s.status = "error".to_string();
                    s.error = "更新清单包含无效的版本号。".to_string();
                    s.message = s.error.clone();
                    guard.committed = true;
                    self.check_cv.notify_all();
                    return self.snapshot_locked(&s);
                }
                let is_newer = paths::semver_cmp(&manifest.version, &self.current_version)
                    == std::cmp::Ordering::Greater;
                s.latest_version = manifest.version.clone();
                s.tag = manifest.tag;
                s.published_at = manifest.published_at;
                s.release_notes = manifest.notes;
                s.highlights = manifest.highlights;
                s.release_url = manifest.release_url;
                s.asset_name = manifest.asset_name;
                s.download_url = manifest.download_url;
                s.expected_sha256 = normalize_sha256(&manifest.sha256).unwrap_or_default();
                s.expected_size = manifest.size;
                s.total_bytes = manifest.size;
                s.error.clear();
                clear_download_fields(&mut s);

                if !is_newer {
                    s.status = "up_to_date".to_string();
                    s.message = format!("已是最新版本（v{}）", self.current_version);
                } else {
                    let cached_zip = self
                        .updates_dir
                        .join(format!("AetherClash-{}.zip", manifest.version));
                    if let Some(verified) =
                        verify_cached_zip(&cached_zip, &manifest.sha256, manifest.size)
                    {
                        let len = std::fs::metadata(&cached_zip).map(|m| m.len()).unwrap_or(0);
                        s.downloaded_file_path = Some(cached_zip);
                        s.verified_sha256 = verified;
                        s.downloaded_bytes = len;
                        s.total_bytes = len;
                        s.percent = 100;
                        s.status = "ready".to_string();
                        s.message = format!(
                            "新版本 v{} 已下载并校验就绪，可立即安装并重启。",
                            manifest.version
                        );
                    } else {
                        s.status = "available".to_string();
                        s.message = format!("发现新版本 v{}", manifest.version);
                    }
                }
            }
            Err(err) => {
                s.status = "error".to_string();
                s.error = format!("检查更新失败：{err}");
                s.message = s.error.clone();
            }
        }
        guard.committed = true;
        self.check_cv.notify_all();
        self.snapshot_locked(&s)
    }

    pub fn start_download(
        self: &Arc<Self>,
        proxy: Option<String>,
    ) -> Result<AppUpdateSnapshot, String> {
        let (target_url, target_ver, expected_sha, expected_size, gen, cancel_token) = {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if s.status == "applying" || s.apply_in_flight {
                return Err("正在安装更新，请稍候。".to_string());
            }
            if s.status == "downloading" {
                return Ok(self.snapshot_locked(&s));
            }
            if !s.can_auto_update {
                return Err(if s.blocked_reason.is_empty() {
                    "当前环境不支持应用内自动更新。".to_string()
                } else {
                    s.blocked_reason.clone()
                });
            }
            if s.status == "ready" {
                if let Some(p) = &s.downloaded_file_path {
                    if verify_cached_zip(p, &s.expected_sha256, s.expected_size).is_some() {
                        return Ok(self.snapshot_locked(&s));
                    }
                }
                clear_download_fields(&mut s);
                s.status = "available".to_string();
            }
            if s.latest_version.is_empty() || s.download_url.is_empty() {
                return Err("请先检查更新获取新版本信息。".to_string());
            }
            if !is_safe_version_string(&s.latest_version) {
                return Err("版本号格式无效，请重新检查更新。".to_string());
            }
            if !is_allowed_download_url(&s.download_url, self.allow_loopback_downloads) {
                return Err(format!(
                    "更新包下载地址不在允许的可信域名范围内：{}",
                    s.download_url
                ));
            }
            let Some(sha) = normalize_sha256(&s.expected_sha256) else {
                s.status = "error".to_string();
                s.error = "更新清单缺少有效的 SHA-256 校验值，无法安全下载。".to_string();
                s.message = s.error.clone();
                return Err(s.error.clone());
            };

            if let Some(old) = s.cancel_token.take() {
                old.store(true, Ordering::SeqCst);
            }
            s.generation = s.generation.wrapping_add(1);
            let token = Arc::new(AtomicBool::new(false));
            s.cancel_token = Some(Arc::clone(&token));
            s.status = "downloading".to_string();
            s.error.clear();
            s.verified_sha256.clear();
            s.downloaded_file_path = None;
            s.downloaded_bytes = 0;
            s.total_bytes = s.expected_size;
            s.percent = 0;
            s.message = format!("正在下载 v{}…", s.latest_version);
            self.check_cv.notify_all();
            (
                s.download_url.clone(),
                s.latest_version.clone(),
                sha,
                s.expected_size,
                s.generation,
                token,
            )
        };

        self.cleanup_stale_parts(gen);
        let updater = Arc::clone(self);
        std::thread::spawn(move || {
            updater.download_worker(
                &target_url,
                &target_ver,
                &expected_sha,
                expected_size,
                proxy.as_deref(),
                gen,
                cancel_token,
            );
        });
        Ok(self.snapshot())
    }

    fn cleanup_stale_parts(&self, current_gen: u64) {
        let keep = format!(".part-{current_gen}");
        if let Ok(rd) = std::fs::read_dir(&self.updates_dir) {
            for entry in rd.filter_map(|e| e.ok()) {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("AetherClash-")
                    && name.contains(".part")
                    && !name.ends_with(&keep)
                {
                    let _ = std::fs::remove_file(entry.path());
                }
            }
        }
    }

    fn download_worker(
        &self,
        url: &str,
        version: &str,
        expected_sha: &str,
        expected_size: u64,
        proxy: Option<&str>,
        gen: u64,
        cancel_token: Arc<AtomicBool>,
    ) {
        let is_stale = |this: &Self| -> bool {
            if cancel_token.load(Ordering::SeqCst) {
                return true;
            }
            let s = this.state.lock().unwrap_or_else(|p| p.into_inner());
            s.generation != gen || s.status != "downloading"
        };

        if let Err(e) = std::fs::create_dir_all(&self.updates_dir) {
            if !is_stale(self) {
                self.set_download_error(gen, format!("无法创建更新目录：{e}"));
            }
            return;
        }
        let final_zip = self.updates_dir.join(format!("AetherClash-{version}.zip"));
        let part_path = self
            .updates_dir
            .join(format!("AetherClash-{version}.zip.part-{gen}"));

        let headers = vec![
            (
                "User-Agent".to_string(),
                format!("AetherClash/{}", self.current_version),
            ),
            ("Accept".to_string(), "application/octet-stream".to_string()),
        ];

        let mut update_progress = |downloaded: u64, total: u64| -> bool {
            if cancel_token.load(Ordering::SeqCst) {
                return false;
            }
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if s.generation != gen || s.status != "downloading" {
                return false;
            }
            s.downloaded_bytes = downloaded;
            if total > 0 {
                s.total_bytes = total;
            }
            if s.total_bytes > 0 {
                s.percent = ((downloaded.saturating_mul(100)) / s.total_bytes).min(99) as u8;
            }
            true
        };

        let getter = WinHttpGet;
        let mut resp = getter.get_raw_with_progress(
            url,
            &headers,
            180_000,
            MAX_APP_ARCHIVE_BYTES,
            None,
            &mut update_progress,
        );
        if !matches!(resp, Ok((200, _, _))) && !is_stale(self) {
            if let Some(p) = proxy {
                resp = getter.get_raw_with_progress(
                    url,
                    &headers,
                    180_000,
                    MAX_APP_ARCHIVE_BYTES,
                    Some(p),
                    &mut update_progress,
                );
            }
        }
        if !matches!(resp, Ok((200, _, _))) && !is_stale(self)
            && url == release_archive_url(version) && is_safe_version_string(version)
        {
            resp = github_asset(Some(version), MAX_APP_ARCHIVE_BYTES, proxy, |downloaded, _| {
                update_progress(downloaded, expected_size)
            })
                .map(|bytes| (200, Vec::new(), bytes));
        }

        if is_stale(self) {
            let _ = std::fs::remove_file(&part_path);
            self.finish_cancelled_download(gen);
            return;
        }

        let fail = |this: &Self, msg: String| {
            let _ = std::fs::remove_file(&part_path);
            if is_stale(this) {
                this.finish_cancelled_download(gen);
            } else {
                this.set_download_error(gen, msg);
            }
        };

        let (status, _hdrs, bytes) = match resp {
            Ok(v) => v,
            Err(e) => {
                if cancel_token.load(Ordering::SeqCst) || e.contains("cancelled") {
                    let _ = std::fs::remove_file(&part_path);
                    self.finish_cancelled_download(gen);
                    return;
                }
                fail(self, format!("下载更新失败：{e}"));
                return;
            }
        };
        if status != 200 {
            fail(self, format!("下载更新失败：HTTP {status}"));
            return;
        }
        if bytes.is_empty() {
            fail(self, "下载更新失败：响应体为空".to_string());
            return;
        }
        if expected_size > 0 && bytes.len() as u64 != expected_size {
            fail(
                self,
                format!(
                    "更新包大小校验失败（期望 {expected_size} 字节，实际 {} 字节）",
                    bytes.len()
                ),
            );
            return;
        }

        let actual_hash = sha256_hex(&bytes);
        if actual_hash != expected_sha {
            let exp_short: String = expected_sha.chars().take(12).collect();
            let act_short: String = actual_hash.chars().take(12).collect();
            fail(
                self,
                format!("更新包 SHA-256 校验失败（期望 {exp_short}，实际 {act_short}）"),
            );
            return;
        }

        if let Err(e) = validate_app_zip(&bytes) {
            fail(self, e);
            return;
        }

        if is_stale(self) {
            let _ = std::fs::remove_file(&part_path);
            self.finish_cancelled_download(gen);
            return;
        }

        if let Err(e) = std::fs::write(&part_path, &bytes).and_then(|()| {
            let written = std::fs::read(&part_path)?;
            if sha256_hex(&written) != actual_hash {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "written archive hash mismatch",
                ));
            }
            Ok(())
        }) {
            fail(self, format!("写入更新包失败：{e}"));
            return;
        }

        if is_stale(self) {
            let _ = std::fs::remove_file(&part_path);
            self.finish_cancelled_download(gen);
            return;
        }

        if let Err(e) = replace_file_preserving_old(&part_path, &final_zip) {
            fail(self, format!("保存更新包失败：{e}"));
            return;
        }

        let total = bytes.len() as u64;
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation != gen || s.status != "downloading" || cancel_token.load(Ordering::SeqCst) {
            drop(s);
            self.finish_cancelled_download(gen);
            return;
        }
        s.cancel_token = None;
        s.downloaded_file_path = Some(final_zip);
        s.verified_sha256 = actual_hash;
        s.downloaded_bytes = total;
        s.total_bytes = total;
        s.percent = 100;
        s.status = "ready".to_string();
        s.error.clear();
        s.message = format!("v{version} 下载并校验完成，点击「立即安装并重启」完成升级。");
    }

    fn finish_cancelled_download(&self, gen: u64) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation == gen && s.status == "downloading" {
            s.cancel_token = None;
            s.status = if s.latest_version.is_empty() {
                "idle"
            } else {
                "available"
            }
            .to_string();
            s.error.clear();
            s.downloaded_bytes = 0;
            s.verified_sha256.clear();
            s.downloaded_file_path = None;
            s.percent = 0;
            s.message = "已取消下载，可重新下载更新。".to_string();
        }
    }

    fn set_download_error(&self, gen: u64, msg: String) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if s.generation != gen || s.status != "downloading" {
            return;
        }
        s.cancel_token = None;
        s.status = "error".to_string();
        s.error = msg.clone();
        s.message = msg;
    }

    pub fn apply_update(&self) -> Result<AppUpdateSnapshot, String> {
        // Hold apply_lock for the WHOLE staging + spawn sequence: concurrent
        // apply_update calls queue here instead of each staging a copy and
        // spawning duplicate PowerShell scripts. The second caller acquires the
        // lock after the first finished and sees `status == "applying"`.
        let _apply_guard = self.apply_lock.lock().unwrap_or_else(|p| p.into_inner());

        {
            let mut s = self.lock_state();
            if s.status == "applying" {
                return Ok(self.snapshot_locked(&s));
            }
            if !s.can_auto_update {
                return Err(if s.blocked_reason.is_empty() {
                    "当前环境不支持应用内自动更新。".to_string()
                } else {
                    s.blocked_reason.clone()
                });
            }
            if s.status == "downloading" || s.status == "checking" {
                return Err("正在检查或下载更新，请稍候再安装。".to_string());
            }
            if s.status != "ready" {
                return Err("请先下载并校验更新包。".to_string());
            }
            if s.downloaded_file_path
                .as_ref()
                .filter(|p| p.is_file())
                .is_none()
            {
                return Err("更新包文件不存在，请重新下载。".to_string());
            }
            // Mark apply-in-flight and invalidate any in-flight check_for_updates
            // BEFORE releasing the state lock, so neither can overwrite our state.
            s.apply_in_flight = true;
            s.op_seq = s.op_seq.wrapping_add(1);
        }

        let result = self.apply_update_inner(std::process::id());

        {
            let mut s = self.lock_state();
            s.apply_in_flight = false;
        }
        result
    }

    fn apply_update_inner(&self, target_pid: u32) -> Result<AppUpdateSnapshot, String> {
        let (zip_path, expected_sha, expected_size, version) = {
            let s = self.lock_state();
            let zip_path = s
                .downloaded_file_path
                .clone()
                .filter(|p| p.is_file())
                .ok_or_else(|| "更新包文件不存在，请重新下载。".to_string())?;
            (
                zip_path,
                s.expected_sha256.clone(),
                s.expected_size,
                s.latest_version.clone(),
            )
        };

        if verify_cached_zip(&zip_path, &expected_sha, expected_size).is_none() {
            let _ = std::fs::remove_file(&zip_path);
            let mut s = self.lock_state();
            clear_download_fields(&mut s);
            s.status = "available".to_string();
            s.error = "更新包校验未通过（可能已损坏或被篡改），已清除缓存。".to_string();
            s.message = "更新包校验失败，请点击「立即更新」重新下载。".to_string();
            return Ok(self.snapshot_locked(&s));
        }

        // Recover (or finish rolling back) any interrupted previous attempt.
        // A recovery FAILURE must block installation so we never stack a new
        // update on top of an unrecovered mixed-version directory.
        if let Err(msg) =
            recover_previous_update(&self.updates_dir, &self.install_dir, &self.data_root)
        {
            let mut s = self.lock_state();
            s.status = "error".to_string();
            s.error = msg.clone();
            s.message = msg.clone();
            return Err(msg);
        }

        let (stage_dir, _payload_dir, script_path) = match prepare_staging_and_script_with_data(
            &zip_path,
            &self.install_dir,
            &self.data_root,
            &self.updates_dir,
            target_pid,
            Some(&version),
        ) {
            Ok(v) => v,
            Err(e) => {
                let mut s = self.lock_state();
                s.error = e.clone();
                s.message = e.clone();
                return Err(e);
            }
        };

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            let mut child = match Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-WindowStyle",
                    "Hidden",
                    "-File",
                ])
                .arg(&script_path)
                .current_dir(std::env::temp_dir())
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
            {
                Ok(c) => c,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    let _ = std::fs::remove_file(&script_path);
                    let msg = format!("启动更新脚本失败：{e}");
                    let mut s = self.lock_state();
                    s.error = msg.clone();
                    s.message = msg.clone();
                    return Err(msg);
                }
            };

            // Catch immediate script errors (bad params/syntax) before
            // commands.rs triggers process exit ~250 ms after we return Ok.
            std::thread::sleep(std::time::Duration::from_millis(350));
            match child.try_wait() {
                Ok(Some(status)) => {
                    let _ = std::fs::remove_dir_all(&stage_dir);
                    let _ = std::fs::remove_file(&script_path);
                    let mut msg = format!(
                        "更新脚本提前退出（状态 {status}），已取消本次安装。可重试或手动下载。"
                    );
                    if let Ok(log) = std::fs::read_to_string(self.updates_dir.join("update.log")) {
                        if let Some(tail) = log.lines().last() {
                            if !tail.trim().is_empty() {
                                msg.push_str("\n");
                                msg.push_str(tail.trim());
                            }
                        }
                    }
                    let mut s = self.lock_state();
                    s.error = msg.clone();
                    s.message = msg.clone();
                    return Err(msg);
                }
                Ok(None) => {}
                Err(e) => {
                    let msg = format!("检查更新脚本状态失败：{e}");
                    let mut s = self.lock_state();
                    s.error = msg.clone();
                    s.message = msg.clone();
                    return Err(msg);
                }
            }
        }
        #[cfg(not(windows))]
        {
            let _ = script_path;
            let _ = std::fs::remove_dir_all(&stage_dir);
            let msg = "当前平台暂不支持应用内自动替换。".to_string();
            let mut s = self.lock_state();
            s.error = msg.clone();
            s.message = msg.clone();
            return Err(msg);
        }

        let mut s = self.lock_state();
        if let Some(t) = s.cancel_token.take() {
            t.store(true, Ordering::SeqCst);
        }
        s.status = "applying".to_string();
        s.error.clear();
        s.message = "正在关闭并安装新版本，应用将自动重启。".to_string();
        self.check_cv.notify_all();
        Ok(self.snapshot_locked(&s))
    }

    fn http_get_with_fallback(
        &self,
        url: &str,
        accept: &str,
        timeout_ms: u32,
        proxy: Option<&str>,
        max_body: usize,
    ) -> Result<(u16, Vec<u8>), String> {
        let headers = vec![
            (
                "User-Agent".to_string(),
                format!("AetherClash/{}", self.current_version),
            ),
            ("Accept".to_string(), accept.to_string()),
        ];
        let getter = WinHttpGet;
        let should_fallback = |res: &Result<(u16, Vec<(String, String)>, Vec<u8>), String>| {
            matches!(res, Err(_) | Ok((403 | 429 | 502 | 503 | 504, _, _)))
        };
        let first = match proxy {
            Some(p) => getter.get_raw_capped_via(url, &headers, timeout_ms, max_body, Some(p)),
            None => getter.get_raw_capped(url, &headers, timeout_ms, max_body),
        };
        if !should_fallback(&first) {
            return first.map(|(status, _, body)| (status, body));
        }
        let second = getter.get_raw_direct_capped(url, &headers, timeout_ms.min(6_000), max_body);
        if !should_fallback(&second) {
            return second.map(|(status, _, body)| (status, body));
        }
        match (first, second) {
            (_, Ok((status, _, body))) => Ok((status, body)),
            (Ok((status, _, body)), Err(_)) => Ok((status, body)),
            (Err(e), Err(_)) => Err(e),
        }
    }

    fn fetch_manifest(&self, proxy: Option<&str>) -> Result<Option<AppUpdateManifest>, String> {
        let allow_loop = self.allow_loopback_downloads;
        match self.http_get_with_fallback(
            &self.manifest_url,
            "application/json",
            8_000,
            proxy,
            8 * 1024 * 1024,
        ) {
            Ok((200, body)) => {
                let text = String::from_utf8_lossy(&body);
                let mut m = parse_latest_json(&text)?;
                self.complete_manifest_sha256(&mut m, proxy)?;
                if !is_allowed_download_url(&m.download_url, allow_loop) {
                    return Err("更新包下载地址不受信任或格式无效。".to_string());
                }
                return Ok(Some(m));
            }
            _ => {}
        }

        let api = self.http_get_with_fallback(
            &self.api_latest_url,
            "application/vnd.github+json",
            8_000,
            proxy,
            8 * 1024 * 1024,
        );
        if self.manifest_url == DEFAULT_MANIFEST_URL && !matches!(api, Ok((200, _))) {
            let body = github_asset(None, 8 * 1024 * 1024, proxy, |_, _| true)?;
            let mut manifest = parse_latest_json(&String::from_utf8_lossy(&body))?;
            if manifest.download_url != release_archive_url(&manifest.version) {
                return Err("更新包与仓库发布版本不匹配".to_string());
            }
            self.complete_manifest_sha256(&mut manifest, proxy)?;
            return Ok(Some(manifest));
        }
        let (status, body) = api?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(format!("GitHub API 返回 HTTP {status}"));
        }
        let text = String::from_utf8_lossy(&body);
        let mut manifest = parse_github_release_api(&text)?;

        if normalize_sha256(&manifest.sha256).is_none() && !manifest.asset_name.is_empty() {
            if let Ok(Some(url)) = find_sha256sums_url(&text) {
                if is_allowed_download_url(&url, allow_loop) {
                    if let Ok((200, sums_body)) = self.http_get_with_fallback(
                        &url,
                        "text/plain",
                        8_000,
                        proxy,
                        2 * 1024 * 1024,
                    ) {
                        let sums = String::from_utf8_lossy(&sums_body);
                        if let Some(hash) = parse_sha256sums(&sums, &manifest.asset_name) {
                            manifest.sha256 = hash;
                        }
                    }
                }
            }
        }
        self.complete_manifest_sha256(&mut manifest, proxy)?;
        if manifest.download_url.is_empty()
            || !is_allowed_download_url(&manifest.download_url, allow_loop)
        {
            return Err("GitHub Release 缺少可信的 Windows 更新包下载地址。".to_string());
        }
        Ok(Some(manifest))
    }

    fn complete_manifest_sha256(
        &self,
        manifest: &mut AppUpdateManifest,
        proxy: Option<&str>,
    ) -> Result<(), String> {
        if !is_safe_version_string(&manifest.version) {
            return Err("更新清单包含无效的版本号。".to_string());
        }
        if let Some(h) = normalize_sha256(&manifest.sha256) {
            manifest.sha256 = h;
            return Ok(());
        }
        if manifest.asset_name.trim().is_empty() {
            manifest.asset_name = DEFAULT_ZIP_ASSET_NAME.to_string();
        }
        if let Some(sums_url) = sibling_sums_url(&manifest.download_url) {
            if is_allowed_download_url(&sums_url, self.allow_loopback_downloads) {
                if let Ok((200, body)) = self.http_get_with_fallback(
                    &sums_url,
                    "text/plain",
                    8_000,
                    proxy,
                    2 * 1024 * 1024,
                ) {
                    let sums = String::from_utf8_lossy(&body);
                    if let Some(h) = parse_sha256sums(&sums, &manifest.asset_name)
                        .or_else(|| parse_sha256sums(&sums, DEFAULT_ZIP_ASSET_NAME))
                    {
                        manifest.sha256 = h;
                        return Ok(());
                    }
                }
            }
        }
        Err(
            "更新清单缺少有效的 SHA-256 校验值，且无法从 SHA256SUMS.txt 补齐；已拒绝无校验安装。"
                .to_string(),
        )
    }
}

fn release_archive_url(version: &str) -> String {
    format!("https://github.com/yihao0416-spec/aether-clash/releases/download/v{version}/{DEFAULT_ZIP_ASSET_NAME}")
}

fn github_asset(
    version: Option<&str>,
    limit: usize,
    proxy: Option<&str>,
    mut progress: impl FnMut(u64, u64) -> bool,
) -> Result<Vec<u8>, String> {
    let first = github_asset_once(version, limit, proxy, &mut progress);
    if first.is_ok() || proxy.is_none() {
        return first;
    }
    if let Err(ref e) = first {
        if e.contains("已取消") || !progress(0, 0) {
            return first;
        }
    }
    // Proxy attempt failed (e.g. tunnel down / reset); retry once direct.
    let second = github_asset_once(version, limit, None, &mut progress);
    if second.is_ok() {
        second
    } else {
        first
    }
}

fn github_asset_once(
    version: Option<&str>,
    limit: usize,
    proxy: Option<&str>,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    let mut command = Command::new("gh");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    if let Some(endpoint) = proxy {
        let endpoint = endpoint.trim_start_matches("http://");
        if let Ok(address) = endpoint.parse::<std::net::SocketAddr>() {
            if address.ip().is_loopback() {
                command.env("HTTPS_PROXY", format!("http://{address}"));
            }
        }
    }
    command.args(["release", "download", "--repo", "github.com/yihao0416-spec/aether-clash"]);
    if let Some(version) = version {
        command.arg(format!("v{version}")).args(["-p", DEFAULT_ZIP_ASSET_NAME]);
    } else {
        command.args(["-p", "latest.json"]);
    }
    let mut child = command.args(["-O", "-"])
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .stdin(Stdio::null()).stderr(Stdio::null()).stdout(Stdio::piped())
        .spawn().map_err(|_| "无法匿名访问发布包。请安装 GitHub CLI 并用有仓库权限的账号执行 gh auth login。".to_string())?;
    let output = child.stdout.take().expect("piped stdout");
    let received = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = Arc::clone(&received);
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        let mut stream = output.take(limit as u64 + 1);
        let mut buffer = [0u8; 32768];
        loop {
            let count = stream.read(&mut buffer)?;
            if count == 0 { break; }
            bytes.extend_from_slice(&buffer[..count]);
            counter.store(bytes.len(), Ordering::Relaxed);
        }
        Ok::<_, std::io::Error>(bytes)
    });
    let timeout = std::time::Duration::from_secs(if version.is_some() { 90 } else { 20 });
    let mut last_change = std::time::Instant::now();
    let mut previous = 0;
    let success = loop {
        let downloaded = received.load(Ordering::Relaxed);
        if downloaded != previous {
            previous = downloaded;
            last_change = std::time::Instant::now();
        }
        if last_change.elapsed() >= timeout || !progress(downloaded as u64, 0) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("GitHub 下载已取消或超时".to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status.success(),
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(100)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    let bytes = reader.join().ok().and_then(Result::ok)
        .filter(|bytes| success && !bytes.is_empty() && bytes.len() <= limit)
        .ok_or("无法读取 GitHub 发布包，请检查网络及 gh auth status，确认账号有权访问私有仓库。")?;
    Ok(bytes)
}

fn clear_download_fields(s: &mut UpdaterInner) {
    s.downloaded_file_path = None;
    s.verified_sha256.clear();
    s.downloaded_bytes = 0;
    s.percent = 0;
}

fn is_safe_version_string(v: &str) -> bool {
    let t = v.trim();
    !t.is_empty()
        && !t.contains('/')
        && !t.contains('\\')
        && !t.contains(':')
        && !t.contains("..")
        && paths::parse_version(t).is_some()
}

fn replace_file_preserving_old(part_path: &Path, final_path: &Path) -> Result<(), String> {
    let backup = final_path.with_extension(format!("zip.bak-{}", now_nanos()));
    let mut moved_old = false;
    if final_path.exists() {
        std::fs::rename(final_path, &backup).map_err(|e| format!("备份旧缓存失败：{e}"))?;
        moved_old = true;
    }
    match std::fs::rename(part_path, final_path) {
        Ok(()) => {
            if moved_old {
                let _ = std::fs::remove_file(&backup);
            }
            Ok(())
        }
        Err(e) => {
            if moved_old {
                let _ = std::fs::rename(&backup, final_path);
            }
            Err(format!("{e}"))
        }
    }
}

pub fn inspect_install_capability(install_dir: &Path) -> (bool, Option<String>) {
    let exe_path = install_dir.join(APP_EXE_NAME);
    if !exe_path.is_file() {
        return (
            false,
            Some("当前为开发调试环境，请前往 GitHub Releases 手动下载正式发布包。".to_string()),
        );
    }
    let probe = install_dir.join(format!(".aether-update-probe-{}", now_nanos()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(file) => {
            drop(file);
            let _ = std::fs::remove_file(&probe);
            (true, None)
        }
        Err(_) => (
            false,
            Some("程序所在目录无写入权限（如 Program Files），请以管理员身份运行或前往 GitHub Releases 手动更新。".to_string()),
        ),
    }
}

pub fn is_allowed_download_url(url: &str, allow_loopback: bool) -> bool {
    let trimmed = url.trim();
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    // Never allow credentials embedded in the authority.
    let (scheme, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        ("https", r)
    } else if allow_loopback {
        if let Some(r) = trimmed.strip_prefix("http://") {
            ("http", r)
        } else {
            return false;
        }
    } else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return false;
    }
    let host = if let Some(ipv6) = authority.strip_prefix('[') {
        let Some((h, rest_after)) = ipv6.split_once(']') else {
            return false;
        };
        if !rest_after.is_empty() {
            let Some(port_str) = rest_after.strip_prefix(':') else {
                return false;
            };
            if !is_valid_port_str(port_str) {
                return false;
            }
        }
        h.to_string()
    } else {
        if authority.contains('[') || authority.contains(']') {
            return false;
        }
        match authority.split_once(':') {
            Some((h, p)) => {
                if h.contains(':') || !is_valid_port_str(p) {
                    return false;
                }
                h.to_string()
            }
            None => authority.to_string(),
        }
    };
    if host.is_empty() {
        return false;
    }
    let host_lower = host.to_ascii_lowercase();
    if allow_loopback
        && (host_lower == "127.0.0.1" || host_lower == "localhost" || host_lower == "::1")
    {
        return scheme == "http" || scheme == "https";
    }
    scheme == "https" && ALLOWED_DOWNLOAD_HOSTS.iter().any(|h| *h == host_lower)
}

fn is_valid_port_str(p: &str) -> bool {
    !p.is_empty()
        && p.bytes().all(|b| b.is_ascii_digit())
        && p.parse::<u32>()
            .map(|n| (1..=65535).contains(&n))
            .unwrap_or(false)
}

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

fn sibling_sums_url(download_url: &str) -> Option<String> {
    let trimmed = download_url.trim();
    let no_frag = trimmed.split('#').next().unwrap_or(trimmed);
    let no_query = no_frag.split('?').next().unwrap_or(no_frag);
    let (prefix, _) = no_query.rsplit_once('/')?;
    Some(format!("{prefix}/SHA256SUMS.txt"))
}

pub fn parse_latest_json(json: &str) -> Result<AppUpdateManifest, String> {
    let root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("解析 latest.json 失败：{e}"))?;
    let mut version = json_str(&root, "version")
        .trim()
        .trim_start_matches(['v', 'V'])
        .to_string();
    let mut tag = json_str(&root, "tag").trim().to_string();
    if tag.is_empty() && !version.is_empty() {
        tag = format!("v{version}");
    }
    if version.is_empty() && !tag.is_empty() {
        version = tag.trim_start_matches(['v', 'V']).to_string();
    }
    if version.is_empty() {
        return Err("latest.json 缺少 version 字段。".to_string());
    }
    let highlights = root
        .get("highlights")
        .and_then(|v| v.as_object())
        .and_then(|obj| {
            let purpose = obj
                .get("purpose")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            let features = json_str_list(obj.get("features"));
            let fixes = json_str_list(obj.get("fixes"));
            let improvements = json_str_list(obj.get("improvements"));
            build_highlights(purpose, features, fixes, improvements)
        });
    let notes = json_str(&root, "notes");
    let highlights = highlights.or_else(|| parse_release_body_highlights(&notes));
    let asset_name = json_str(&root, "assetName");
    Ok(AppUpdateManifest {
        version,
        tag,
        published_at: json_str(&root, "publishedAt"),
        notes,
        release_url: json_str(&root, "releaseUrl"),
        asset_name: if asset_name.is_empty() {
            DEFAULT_ZIP_ASSET_NAME.to_string()
        } else {
            asset_name
        },
        download_url: json_str(&root, "downloadUrl"),
        sha256: json_str(&root, "sha256").trim().to_ascii_lowercase(),
        size: root.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
        highlights,
    })
}

pub fn parse_release_body_highlights(body: &str) -> Option<AppUpdateHighlights> {
    if body.trim().is_empty() {
        return None;
    }
    let mut purpose_lines = Vec::new();
    let mut features = Vec::new();
    let mut fixes = Vec::new();
    let mut improvements = Vec::new();
    let mut section: Option<&str> = None;

    for raw in body.lines() {
        let line = raw.trim();
        if let Some(heading) = line.strip_prefix("## ") {
            section = Some(heading.trim());
            continue;
        }
        if line.is_empty() {
            continue;
        }
        match section {
            Some("更新目的") => purpose_lines.push(line.to_string()),
            Some(sec @ ("新增功能" | "问题修复" | "体验优化")) => {
                let item = line
                    .strip_prefix("- ")
                    .or_else(|| line.strip_prefix("* "))
                    .or_else(|| line.strip_prefix("• "))
                    .map(str::trim)
                    .unwrap_or("");
                if item.is_empty() {
                    continue;
                }
                match sec {
                    "新增功能" => features.push(item.to_string()),
                    "问题修复" => fixes.push(item.to_string()),
                    _ => improvements.push(item.to_string()),
                }
            }
            _ => {}
        }
    }
    build_highlights(purpose_lines.join("\n"), features, fixes, improvements)
}

fn build_highlights(
    purpose: String,
    features: Vec<String>,
    fixes: Vec<String>,
    improvements: Vec<String>,
) -> Option<AppUpdateHighlights> {
    if purpose.is_empty() && features.is_empty() && fixes.is_empty() && improvements.is_empty() {
        return None;
    }
    Some(AppUpdateHighlights {
        purpose,
        features,
        fixes,
        improvements,
    })
}

fn asset_rank_for_windows_zip(name: &str) -> Option<u8> {
    let lower = name.to_ascii_lowercase();
    if !lower.ends_with(".zip") {
        return None;
    }
    // Exclude explicit non-Windows or architecture-specific non-x64 assets.
    for bad in [
        "linux",
        "darwin",
        "macos",
        "mac-",
        "osx",
        "android",
        "ios",
        "arm64",
        "aarch64",
        "win-arm",
        "windows-arm",
        "x86.zip",
        "-x86-",
    ] {
        if lower.contains(bad) {
            return None;
        }
    }
    if lower == "aetherclash-win-x64.zip" {
        return Some(0);
    }
    if lower.contains("win-x64") || lower.contains("windows-x86_64") || lower.contains("win32-x64")
    {
        return Some(1);
    }
    if lower.contains("windows") || lower.starts_with("aetherclash") {
        return Some(2);
    }
    None
}

fn parse_github_release_api(json: &str) -> Result<AppUpdateManifest, String> {
    let root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("解析 GitHub Release JSON 失败：{e}"))?;
    let tag = json_str(&root, "tag_name").trim().to_string();
    let version = tag.trim_start_matches(['v', 'V']).to_string();
    if version.is_empty() {
        return Err("GitHub Release 缺少 tag_name。".to_string());
    }
    let notes = json_str(&root, "body");
    let mut asset_name = String::new();
    let mut download_url = String::new();
    let mut size = 0u64;
    let mut sha256 = String::new();
    let mut best_rank = u8::MAX;

    if let Some(assets) = root.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = json_str(asset, "name");
            let dl = json_str(asset, "browser_download_url");
            if dl.is_empty() {
                continue;
            }
            if let Some(rank) = asset_rank_for_windows_zip(&name) {
                if rank < best_rank {
                    best_rank = rank;
                    asset_name = name;
                    download_url = dl;
                    size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                    sha256 = normalize_sha256(&json_str(asset, "digest")).unwrap_or_default();
                }
            }
        }
    }

    Ok(AppUpdateManifest {
        version,
        tag,
        published_at: json_str(&root, "published_at"),
        highlights: parse_release_body_highlights(&notes),
        notes,
        release_url: json_str(&root, "html_url"),
        asset_name,
        download_url,
        sha256,
        size,
    })
}

fn find_sha256sums_url(json: &str) -> Result<Option<String>, String> {
    let root: serde_json::Value = serde_json::from_str(json).map_err(|e| e.to_string())?;
    let Some(assets) = root.get("assets").and_then(|v| v.as_array()) else {
        return Ok(None);
    };
    Ok(assets.iter().find_map(|a| {
        if json_str(a, "name").eq_ignore_ascii_case("SHA256SUMS.txt") {
            let url = json_str(a, "browser_download_url");
            if url.is_empty() {
                None
            } else {
                Some(url)
            }
        } else {
            None
        }
    }))
}

fn parse_sha256sums(sums: &str, asset_name: &str) -> Option<String> {
    if asset_name.trim().is_empty() {
        return None;
    }
    for line in sums.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 2 {
            continue;
        }
        let raw_name = parts[parts.len() - 1].trim();
        let stripped = raw_name.strip_prefix('*').unwrap_or(raw_name);
        let replaced = stripped.replace('\\', "/");
        let mut name: &str = replaced.as_str();
        while let Some(rest) = name.strip_prefix("./") {
            name = rest;
        }
        let base = name.rsplit('/').next().unwrap_or(name);
        if base.eq_ignore_ascii_case(asset_name) {
            if let Some(hash) = normalize_sha256(parts[0]) {
                return Some(hash);
            }
        }
    }
    None
}

fn json_str(v: &serde_json::Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string()
}

fn json_str_list(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|item| item.as_str().map(str::trim))
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

fn verify_cached_zip(zip_path: &Path, expected_sha256: &str, expected_size: u64) -> Option<String> {
    let expected = normalize_sha256(expected_sha256)?;
    let meta = std::fs::metadata(zip_path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if expected_size > 0 && meta.len() != expected_size {
        return None;
    }
    if meta.len() == 0 || meta.len() as usize > MAX_APP_ARCHIVE_BYTES * 2 {
        return None;
    }
    let bytes = std::fs::read(zip_path).ok()?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return None;
    }
    validate_app_zip(&bytes).ok()?;
    Some(actual)
}

#[derive(Debug, Clone)]
struct AppZipEntry {
    full_name: String,
    flags: u16,
    method: u16,
    crc32: u32,
    comp_size: u64,
    uncomp_size: u64,
    local_offset: u64,
}

fn parse_zip_entries(zip: &[u8]) -> Result<Vec<AppZipEntry>, String> {
    let eocd = find_eocd(zip).ok_or_else(|| "更新包不是有效的 ZIP 压缩包".to_string())?;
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
        return Err("更新包不支持多卷或 ZIP64 格式".to_string());
    }
    let cd_start = cd_offset as usize;
    let cd_end = cd_start
        .checked_add(cd_size as usize)
        .ok_or_else(|| "更新包中央目录大小溢出".to_string())?;
    if cd_end > eocd || cd_end > zip.len() {
        return Err("更新包中央目录超出压缩包范围".to_string());
    }

    let mut out = Vec::with_capacity((count as usize).min(8192));
    let mut cursor = cd_start;
    for _ in 0..count {
        if cursor >= cd_end || read_u32(zip, cursor)? != 0x0201_4b50 {
            return Err("更新包 ZIP 中央目录损坏".to_string());
        }
        let flags = read_u16(zip, cursor + 8)?;
        let method = read_u16(zip, cursor + 10)?;
        let crc32 = read_u32(zip, cursor + 16)?;
        let comp_size = read_u32(zip, cursor + 20)? as u64;
        let uncomp_size = read_u32(zip, cursor + 24)? as u64;
        let name_len = read_u16(zip, cursor + 28)? as usize;
        let extra_len = read_u16(zip, cursor + 30)? as usize;
        let comment_len = read_u16(zip, cursor + 32)? as usize;
        let disk_start = read_u16(zip, cursor + 34)?;
        let local_offset = read_u32(zip, cursor + 42)? as u64;
        let entry_end = cursor
            .checked_add(46 + name_len + extra_len + comment_len)
            .ok_or_else(|| "更新包 ZIP 条目长度溢出".to_string())?;
        if entry_end > cd_end || disk_start != 0 {
            return Err("更新包 ZIP 条目被截断或跨盘".to_string());
        }
        let name_bytes = zip
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "更新包 ZIP 条目名被截断".to_string())?;
        let full_name = String::from_utf8_lossy(name_bytes).replace('\\', "/");
        out.push(AppZipEntry {
            full_name,
            flags,
            method,
            crc32,
            comp_size,
            uncomp_size,
            local_offset,
        });
        cursor = entry_end;
    }
    Ok(out)
}

fn is_safe_zip_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains(':') || name.contains('\0') {
        return false;
    }
    !name.split('/').any(|seg| seg == "..")
}

/// Normalize an archive entry name: convert backslashes, strip leading "./",
/// and drop macOS metadata entries (__MACOSX/, .DS_Store, ._*) so mac-zipped
/// releases never get mistaken for a wrapper root or pollute the install dir.
fn normalized_entry_name(raw: &str) -> Option<String> {
    let mut s = raw.replace('\\', "/");
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    if s.is_empty() || !is_safe_zip_path(&s) {
        return None;
    }
    let parts: Vec<&str> = s.split('/').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return None;
    }
    if parts.iter().any(|seg| {
        seg.eq_ignore_ascii_case("__MACOSX") || *seg == ".DS_Store" || seg.starts_with("._")
    }) {
        return None;
    }
    let mut norm = parts.join("/");
    if s.ends_with('/') {
        norm.push('/');
    }
    Some(norm)
}

pub fn validate_app_zip(zip: &[u8]) -> Result<(), String> {
    let entries = parse_zip_entries(zip)?;
    let mut root_exe = false;
    let mut wrapper_dir: Option<String> = None;
    let mut wrapper_exe = false;
    let mut multiple_roots = false;
    let mut total_uncomp: u64 = 0;

    for e in &entries {
        if !is_safe_zip_path(&e.full_name) {
            return Err(format!("更新包包含非法或越权路径：{}", e.full_name));
        }
        if e.flags & 0x0001 != 0 {
            return Err("更新包包含加密条目，不支持自动安装。".to_string());
        }
        if e.uncomp_size > MAX_ZIP_ENTRY_UNCOMP_BYTES {
            return Err("更新包内单个文件解压后超出大小上限。".to_string());
        }
        total_uncomp = total_uncomp.saturating_add(e.uncomp_size);
        if total_uncomp > MAX_TOTAL_UNCOMP_BYTES {
            return Err("更新包解压后总大小超出上限。".to_string());
        }

        let Some(norm) = normalized_entry_name(&e.full_name) else {
            if e.full_name.starts_with('/')
                || e.full_name.contains(':')
                || e.full_name.split(['/', '\\']).any(|s| s == "..")
            {
                return Err(format!("更新包包含非法或越权路径：{}", e.full_name));
            }
            continue; // metadata junk
        };
        let parts: Vec<&str> = norm.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() == 1 && parts[0].eq_ignore_ascii_case(APP_EXE_NAME) && !norm.ends_with('/') {
            root_exe = true;
        } else if parts.len() == 2
            && parts[1].eq_ignore_ascii_case(APP_EXE_NAME)
            && !norm.ends_with('/')
        {
            match &wrapper_dir {
                None => {
                    wrapper_dir = Some(parts[0].to_string());
                    wrapper_exe = true;
                }
                Some(existing) if existing.eq_ignore_ascii_case(parts[0]) => {
                    wrapper_exe = true;
                }
                Some(_) => multiple_roots = true,
            }
        }
    }

    if root_exe || (wrapper_exe && !multiple_roots) {
        Ok(())
    } else {
        Err(format!("更新包中缺少 {APP_EXE_NAME} 主程序文件。"))
    }
}

fn extract_app_zip(zip: &[u8], dest_dir: &Path) -> Result<(), String> {
    let entries = parse_zip_entries(zip)?;
    let result = (|| -> Result<(), String> {
        std::fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
        let mut seen_targets: Vec<String> = Vec::new();
        let mut total_written: u64 = 0;
        for e in &entries {
            if e.flags & 0x0001 != 0 {
                return Err("更新包包含加密条目，拒绝解压。".to_string());
            }
            if !is_safe_zip_path(&e.full_name) {
                return Err(format!("拒绝解压非法路径：{}", e.full_name));
            }
            let Some(norm) = normalized_entry_name(&e.full_name) else {
                continue;
            };
            let rel = norm.trim_end_matches('/');
            if rel.is_empty() {
                continue;
            }
            let key = rel.to_ascii_lowercase();
            if seen_targets.iter().any(|k| k == &key) {
                return Err(format!("更新包包含重复的文件路径：{rel}"));
            }
            seen_targets.push(key);
            let target = dest_dir.join(rel);
            if norm.ends_with('/') {
                std::fs::create_dir_all(&target).map_err(|err| format!("创建目录失败：{err}"))?;
                continue;
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
            }
            let bytes = read_zip_entry(zip, e)?;
            total_written = total_written.saturating_add(bytes.len() as u64);
            if total_written > MAX_TOTAL_UNCOMP_BYTES {
                return Err("更新包解压后总大小超出上限。".to_string());
            }
            std::fs::write(&target, &bytes).map_err(|err| format!("写入文件失败：{err}"))?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_dir_all(dest_dir);
    }
    result
}

fn read_zip_entry(zip: &[u8], entry: &AppZipEntry) -> Result<Vec<u8>, String> {
    if entry.comp_size == 0xFFFF_FFFF
        || entry.uncomp_size == 0xFFFF_FFFF
        || entry.local_offset == 0xFFFF_FFFF
    {
        return Err("不支持 ZIP64 条目".to_string());
    }
    if entry.uncomp_size > MAX_ZIP_ENTRY_UNCOMP_BYTES {
        return Err("更新包条目超出解压大小上限".to_string());
    }
    let local_off = usize::try_from(entry.local_offset).map_err(|_| "ZIP 偏移溢出".to_string())?;
    let comp_len = usize::try_from(entry.comp_size).map_err(|_| "ZIP 大小溢出".to_string())?;
    if read_u32(zip, local_off)? != 0x0403_4b50 {
        return Err("ZIP 本地文件头损坏".to_string());
    }
    let l_name = read_u16(zip, local_off + 26)? as usize;
    let l_extra = read_u16(zip, local_off + 28)? as usize;
    let start = local_off
        .checked_add(30 + l_name + l_extra)
        .ok_or_else(|| "ZIP 偏移溢出".to_string())?;
    let end = start
        .checked_add(comp_len)
        .ok_or_else(|| "ZIP 大小溢出".to_string())?;
    let data = zip
        .get(start..end)
        .ok_or_else(|| "ZIP 条目数据被截断".to_string())?;
    let out = match entry.method {
        0 => data.to_vec(),
        8 => {
            let mut out = Vec::new();
            let dec = flate2::read::DeflateDecoder::new(data);
            dec.take(MAX_ZIP_ENTRY_UNCOMP_BYTES + 1)
                .read_to_end(&mut out)
                .map_err(|e| format!("解压更新包失败：{e}"))?;
            out
        }
        other => return Err(format!("不支持的 ZIP 压缩方式：{other}")),
    };
    if out.len() as u64 != entry.uncomp_size {
        return Err("更新包条目解压后大小与目录记录不一致".to_string());
    }
    if crc32(&out) != entry.crc32 {
        return Err("更新包条目 CRC32 校验失败".to_string());
    }
    Ok(out)
}

fn resolve_payload_dir(stage_dir: &Path) -> Option<PathBuf> {
    if stage_dir.join(APP_EXE_NAME).is_file() {
        return Some(stage_dir.to_path_buf());
    }
    let rd = std::fs::read_dir(stage_dir).ok()?;
    let mut found: Option<PathBuf> = None;
    for entry in rd.filter_map(|e| e.ok()) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.eq_ignore_ascii_case("__MACOSX") || name.starts_with("._") {
            continue;
        }
        let p = entry.path();
        if p.is_dir() && p.join(APP_EXE_NAME).is_file() {
            if found.is_some() {
                return None; // ambiguous wrapper directories
            }
            found = Some(p);
        }
    }
    found
}

fn escape_ps_single(value: &str) -> String {
    value.replace(char::from(39), "''")
}

/// Backward-compatible entry point (4 arguments): derives `data_root` from the
/// install directory (`<install_dir>/data`), matching legacy callers.
pub fn prepare_staging_and_script(
    zip_path: &Path,
    install_dir: &Path,
    updates_dir: &Path,
    target_pid: u32,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let data_root = install_dir.join("data");
    prepare_staging_and_script_with_data(
        zip_path,
        install_dir,
        &data_root,
        updates_dir,
        target_pid,
        None,
    )
}

fn prepare_staging_and_script_with_data(
    zip_path: &Path,
    install_dir: &Path,
    data_root: &Path,
    updates_dir: &Path,
    target_pid: u32,
    version: Option<&str>,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let bytes = std::fs::read(zip_path).map_err(|e| format!("读取更新包失败：{e}"))?;
    validate_app_zip(&bytes)?;

    let ts = now_nanos();
    let stage_dir = updates_dir.join(format!("stage-{ts}"));
    extract_app_zip(&bytes, &stage_dir)?;

    let inner = (|| -> Result<(PathBuf, PathBuf), String> {
        let payload_dir = resolve_payload_dir(&stage_dir)
            .ok_or_else(|| format!("解压后的更新包中未找到唯一的 {APP_EXE_NAME} 主程序。"))?;
        if !install_dir.join(APP_EXE_NAME).is_file() {
            return Err(format!(
                "目标目录 {} 中不存在 {APP_EXE_NAME}，已取消安装。",
                install_dir.display()
            ));
        }

        std::fs::create_dir_all(updates_dir).map_err(|e| format!("创建更新目录失败：{e}"))?;
        let log_path = updates_dir.join("update.log");
        // Keep the script in this updater's own updates_dir so concurrent
        // processes/tests never see or remove each other's scripts.
        let script_path = updates_dir.join(format!("apply-update-{ts}-{target_pid}.ps1"));

        let ver_str = version.unwrap_or("");
        let script = build_apply_script(ApplyScriptPaths {
            src_dir: &payload_dir,
            target_dir: install_dir,
            data_root,
            stage_dir: &stage_dir,
            zip_path,
            log_path: &log_path,
            updates_dir,
            target_pid,
            version: ver_str,
        });

        // UTF-8 with BOM so Windows PowerShell 5.1 reads non-ASCII paths cleanly.
        let mut file_bytes = vec![0xEF, 0xBB, 0xBF];
        file_bytes.extend_from_slice(script.as_bytes());
        std::fs::write(&script_path, file_bytes).map_err(|e| format!("写入更新脚本失败：{e}"))?;
        Ok((payload_dir, script_path))
    })();

    match inner {
        Ok((payload_dir, script_path)) => Ok((stage_dir, payload_dir, script_path)),
        Err(e) => {
            let _ = std::fs::remove_dir_all(&stage_dir);
            Err(e)
        }
    }
}

struct ApplyScriptPaths<'a> {
    src_dir: &'a Path,
    target_dir: &'a Path,
    data_root: &'a Path,
    stage_dir: &'a Path,
    zip_path: &'a Path,
    log_path: &'a Path,
    updates_dir: &'a Path,
    target_pid: u32,
    version: &'a str,
}

fn build_apply_script(p: ApplyScriptPaths<'_>) -> String {
    let clean = |path: &Path| {
        path.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .to_string()
    };
    let src_escaped = escape_ps_single(&clean(p.src_dir));
    let dst_escaped = escape_ps_single(&clean(p.target_dir));
    let data_escaped = escape_ps_single(&clean(p.data_root));
    let stage_escaped = escape_ps_single(&clean(p.stage_dir));
    let zip_escaped = escape_ps_single(&clean(p.zip_path));
    let log_escaped = escape_ps_single(&clean(p.log_path));
    let updates_escaped = escape_ps_single(&clean(p.updates_dir));
    let ver_escaped = escape_ps_single(p.version);

    let template = r##"param(
  [Alias('WaitSeconds')] [int]$WaitTimeoutSeconds = 45,
  [switch]$SkipRelaunch
)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$TargetPid = __TARGET_PID__
$SourceDir = '__SRC__'
$TargetDir = '__DST__'
$DataRoot  = '__DATA_ROOT__'
$StageDir  = '__STAGE__'
$ZipPath   = '__ZIP__'
$LogPath   = '__LOG__'
$UpdatesDir = '__UPDATES__'
$Version   = '__VERSION__'
$ResultPath = Join-Path $UpdatesDir 'apply-result.json'
$BackupRoot = Join-Path $TargetDir '.aether-update-backup'
$JournalPath = Join-Path $BackupRoot 'journal.json'
$RunId = [guid]::NewGuid().ToString('N')
$Utf8NoBom = New-Object System.Text.UTF8Encoding($false)

function Write-UpdateLog([string]$msg) {
  try {
    $dir = Split-Path -Parent $LogPath
    if ($dir -and -not (Test-Path -LiteralPath $dir)) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
    $line = "[$(Get-Date -Format 'o')] $msg"
    [System.IO.File]::AppendAllText($LogPath, $line + [Environment]::NewLine, $Utf8NoBom)
  } catch {}
}

function Get-Sha256Hex([string]$path) {
  $sha = [System.Security.Cryptography.SHA256]::Create()
  try {
    $fs = [System.IO.File]::Open($path, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, ([System.IO.FileShare]::ReadWrite -bor [System.IO.FileShare]::Delete))
    try {
      return ([BitConverter]::ToString($sha.ComputeHash($fs))).Replace('-', '')
    } finally { $fs.Dispose() }
  } finally { $sha.Dispose() }
}

function Write-AtomicJson([string]$path, $obj) {
  $json = $obj | ConvertTo-Json -Depth 6 -Compress
  $tmp = $path + '.tmp-' + $RunId
  [System.IO.File]::WriteAllText($tmp, $json, $Utf8NoBom)
  Move-Item -LiteralPath $tmp -Destination $path -Force
}

function Write-ApplyResult([string]$status, [string]$msg, [bool]$rolledBack) {
  try {
    if (-not (Test-Path -LiteralPath $UpdatesDir)) { New-Item -ItemType Directory -Force -Path $UpdatesDir | Out-Null }
    $payload = [ordered]@{
      status = $status
      version = $Version
      message = $msg
      rolledBack = $rolledBack
      time = (Get-Date).ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
    [System.IO.File]::WriteAllText($ResultPath, ($payload | ConvertTo-Json -Compress), $Utf8NoBom)
  } catch {
    Write-UpdateLog "Failed to write apply-result.json: $($_.Exception.Message)"
  }
}

function Save-Journal([string]$state, $entries) {
  $list = New-Object System.Collections.ArrayList
  foreach ($e in @($entries)) {
    if ($null -ne $e) {
      $list.Add([pscustomobject]@{
        src = [string]$e.src
        dst = [string]$e.dst
        bak = [string]$e.bak
        tmp = [string]$e.tmp
        existed = [bool]$e.existed
        origHash = [string]$e.origHash
        state = [string]$e.state
      }) | Out-Null
    }
  }
  $obj = [ordered]@{ state = $state; entries = @($list.ToArray()) }
  Write-AtomicJson $JournalPath $obj
}

function Restart-App([string]$reason) {
  if ($SkipRelaunch) {
    Write-UpdateLog "Skipping relaunch ($reason)."
    return
  }
  $exe = Join-Path $TargetDir 'AetherClash.exe'
  if (Test-Path -LiteralPath $exe) {
    try {
      Start-Process -FilePath $exe -WorkingDirectory $TargetDir
      Write-UpdateLog "Relaunched AetherClash.exe ($reason)."
    } catch {
      Write-UpdateLog "Failed to relaunch AetherClash.exe ($reason): $($_.Exception.Message)"
    }
  } else {
    Write-UpdateLog "Cannot relaunch: missing $exe"
  }
}

function Test-UnderRoot([string]$path, [string]$root) {
  if (-not $path -or -not $root) { return $false }
  $p = $path.TrimEnd('\')
  $r = $root.TrimEnd('\')
  return ($p.StartsWith($r + '\', [System.StringComparison]::OrdinalIgnoreCase))
}

function Get-RelativePathUnder([string]$filePath, [string]$baseDir) {
  $root = $baseDir.TrimEnd('\')
  $prefix = $root + '\'
  if (-not $filePath.StartsWith($prefix, [System.StringComparison]::OrdinalIgnoreCase)) {
    throw "Path prefix mismatch under '$root': $filePath"
  }
  $rel = $filePath.Substring($prefix.Length)
  if ([string]::IsNullOrEmpty($rel) -or [System.IO.Path]::IsPathRooted($rel) -or $rel.Contains(':')) {
    throw "Invalid relative path '$rel' derived under '$root'."
  }
  foreach ($seg in ($rel -split '[\\/]')) {
    if ($seg -eq '' -or $seg -eq '.' -or $seg -eq '..') {
      throw "Unsafe relative path segment in '$rel' under '$root'."
    }
  }
  return $rel
}

function Remove-EmptyParents([string]$startDir, [string]$stopDir) {
  $cur = $startDir
  while ($cur -and $cur.Length -gt $stopDir.Length -and (Test-UnderRoot $cur $stopDir)) {
    if (Test-Path -LiteralPath $cur) {
      try {
        if (@(Get-ChildItem -LiteralPath $cur -Force).Count -eq 0) {
          Remove-Item -LiteralPath $cur -Force -ErrorAction SilentlyContinue
        } else { break }
      } catch { break }
    }
    $cur = Split-Path -Parent $cur
  }
}

function Invoke-Rollback($entries, [string]$rootTarget, [string]$rootData) {
  $ok = $true
  $rev = @($entries)
  [array]::Reverse($rev)
  foreach ($e in $rev) {
    if ($null -eq $e) { continue }
    try {
      $dst = [string]$e.dst
      $bak = [string]$e.bak
      $tmp = [string]$e.tmp
      $inScope = ((Test-UnderRoot $dst $rootTarget) -or (Test-UnderRoot $dst $rootData))
      if (-not $inScope) { $ok = $false; continue }

      if ($tmp -and (Test-Path -LiteralPath $tmp)) {
        Remove-Item -LiteralPath $tmp -Force -ErrorAction SilentlyContinue
      }
      if ([string]$e.state -eq 'pending') {
        continue
      }

      $restoreOne = $false
      if ([bool]$e.existed) {
        if (Test-Path -LiteralPath $bak -PathType Leaf) {
          if (Test-Path -LiteralPath $dst) {
            $bad = $dst + '.failed-' + $RunId
            try { Move-Item -LiteralPath $dst -Destination $bad -Force -ErrorAction Stop } catch {
              Remove-Item -LiteralPath $dst -Force -ErrorAction SilentlyContinue
            }
            if (Test-Path -LiteralPath $bad) { Remove-Item -LiteralPath $bad -Force -ErrorAction SilentlyContinue }
          }
          if (Test-Path -LiteralPath $dst) {
            # Destination still locked and could not be moved aside.
            $ok = $false
          } else {
            Move-Item -LiteralPath $bak -Destination $dst -Force -ErrorAction Stop
            $restoreOne = $true
          }
        } elseif (Test-Path -LiteralPath $dst -PathType Leaf) {
          # Original file never replaced yet; verify its hash when known.
          $curHash = (Get-Sha256Hex $dst)
          if (-not $e.origHash -or $curHash -eq $e.origHash) { $restoreOne = $true }
        }
      } else {
        if (Test-Path -LiteralPath $dst) {
          $bad = $dst + '.failed-' + $RunId
          try { Move-Item -LiteralPath $dst -Destination $bad -Force -ErrorAction Stop } catch {
            Remove-Item -LiteralPath $dst -Force -ErrorAction SilentlyContinue
          }
          if (Test-Path -LiteralPath $bad) { Remove-Item -LiteralPath $bad -Force -ErrorAction SilentlyContinue }
        }
        if (-not (Test-Path -LiteralPath $dst)) { $restoreOne = $true }
      }

      if ($restoreOne) {
        $e.state = 'restored'
        if ([bool]$e.existed -and $e.origHash) {
          $afterHash = (Get-Sha256Hex $dst)
          if ($afterHash -ne $e.origHash) { $ok = $false }
        }
      } else {
        $ok = $false
      }
      if (-not $restoreOne) { $e.state = 'restore_failed' }
    } catch {
      $ok = $false
      try { $e.state = 'restore_failed' } catch {}
      Write-UpdateLog "Rollback item failed ($($e.dst)): $($_.Exception.Message)"
    }
  }
  return $ok
}

function Clear-Backups($entries) {
  foreach ($e in @($entries)) {
    if ($null -eq $e) { continue }
    try {
      foreach ($p in @([string]$e.bak, [string]$e.tmp)) {
        if ($p -and (Test-Path -LiteralPath $p)) {
          try { [System.IO.File]::Delete($p) } catch { Remove-Item -LiteralPath $p -Force -ErrorAction SilentlyContinue }
        }
      }
    } catch {}
  }
}

try {
  Write-UpdateLog "Waiting for AetherClash PID=$TargetPid to exit (timeout=${WaitTimeoutSeconds}s)..."
  $deadline = (Get-Date).AddSeconds($WaitTimeoutSeconds)
  $stillRunning = $false
  while ($true) {
    $proc = Get-Process -Id $TargetPid -ErrorAction SilentlyContinue
    if ($null -eq $proc) { break }
    if ((Get-Date) -ge $deadline) { $stillRunning = $true; break }
    Start-Sleep -Milliseconds 250
  }
  if (-not $stillRunning) {
    if ($null -ne (Get-Process -Id $TargetPid -ErrorAction SilentlyContinue)) { $stillRunning = $true }
  }
  if ($stillRunning) {
    $msg = "Target process PID=$TargetPid did not exit within $WaitTimeoutSeconds seconds; aborted without modifying files."
    Write-UpdateLog $msg
    Write-ApplyResult 'aborted' $msg $false
    try { if (Test-Path -LiteralPath $StageDir) { Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue } } catch {}
    try { Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue } catch {}
    exit 3
  }

  if (-not (Test-Path -LiteralPath $SourceDir)) { throw "Staging source directory missing: $SourceDir" }
  if (-not (Test-Path -LiteralPath (Join-Path $TargetDir 'AetherClash.exe') -PathType Leaf)) { throw "Target AetherClash.exe missing in $TargetDir" }
  if (-not (Test-Path -LiteralPath $DataRoot)) { New-Item -ItemType Directory -Force -Path $DataRoot | Out-Null }

  # Canonicalize roots with the same FileSystem provider used by Get-ChildItem so
  # 8.3 short paths (e.g. RUNNER~1) never mix with expanded .FullName prefixes.
  $SourceDir  = (Get-Item -LiteralPath $SourceDir -Force).FullName.TrimEnd('\')
  $TargetDir  = (Get-Item -LiteralPath $TargetDir -Force).FullName.TrimEnd('\')
  $DataRoot   = (Get-Item -LiteralPath $DataRoot -Force).FullName.TrimEnd('\')
  $UpdatesDir = (Get-Item -LiteralPath $UpdatesDir -Force).FullName.TrimEnd('\')
  $ResultPath = Join-Path $UpdatesDir 'apply-result.json'
  $BackupRoot = Join-Path $TargetDir '.aether-update-backup'
  $JournalPath = Join-Path $BackupRoot 'journal.json'

  $ops = New-Object System.Collections.ArrayList
  foreach ($item in (Get-ChildItem -LiteralPath $SourceDir -Force | Sort-Object Name)) {
    if ($item.Name -ieq 'data') { continue }
    if ($item.Name -ieq 'aether-service.owner') { continue }
    if ($item.Name -ieq '.aether-update-backup') { continue }
    if ($item.Name.StartsWith('.aether-')) { continue }
    if ($item.PSIsContainer) {
      $base = (Get-Item -LiteralPath $item.FullName -Force).FullName.TrimEnd('\')
      $dstBase = Join-Path $TargetDir $item.Name
      foreach ($f in (Get-ChildItem -LiteralPath $base -Recurse -File -Force)) {
        if ($f.Name -like '.aether-*') { continue }
        $rel = Get-RelativePathUnder $f.FullName $base
        $srcPath = Join-Path $base $rel
        $dstPath = Join-Path $dstBase $rel
        if (-not (Test-UnderRoot $srcPath $base) -or -not (Test-UnderRoot $dstPath $dstBase)) {
          throw "Staged item path scope mismatch: $srcPath -> $dstPath"
        }
        $ops.Add([pscustomobject]@{ src = $srcPath; dst = $dstPath }) | Out-Null
      }
    } else {
      $ops.Add([pscustomobject]@{ src = $item.FullName; dst = (Join-Path $TargetDir $item.Name) }) | Out-Null
    }
  }

  $srcCores = Join-Path $SourceDir 'data\cores'
  $expectedCores = @{}
  if (Test-Path -LiteralPath $srcCores -PathType Container) {
    $srcCores = (Get-Item -LiteralPath $srcCores -Force).FullName.TrimEnd('\')
    $dstCores = Join-Path $DataRoot 'cores'
    foreach ($f in (Get-ChildItem -LiteralPath $srcCores -Recurse -File -Force)) {
      if ($f.Name -ieq '.aether-quarantined' -or $f.Name -like '*.quarantined*' -or $f.Name -like '*.tmp') { continue }
      $rel = Get-RelativePathUnder $f.FullName $srcCores
      $srcPath = Join-Path $srcCores $rel
      $dstPath = Join-Path $dstCores $rel
      if (-not (Test-UnderRoot $srcPath $srcCores) -or -not (Test-UnderRoot $dstPath $dstCores)) {
        throw "Core path scope mismatch: $srcPath -> $dstPath"
      }
      if ($expectedCores.ContainsKey($dstPath)) { throw "Duplicate core destination: $dstPath" }
      $expectedCores[$dstPath] = $srcPath
      $ops.Add([pscustomobject]@{ src = $srcPath; dst = $dstPath }) | Out-Null
    }
  }

  $srcData = Join-Path $SourceDir 'data'
  if (Test-Path -LiteralPath $srcData -PathType Container) {
    $srcData = (Get-Item -LiteralPath $srcData -Force).FullName.TrimEnd('\')
    $geoNames = @(__GEO_NAMES__)
    foreach ($canon in $geoNames) {
      $found = @(Get-ChildItem -LiteralPath $srcData -File -Force | Where-Object { $_.Name -ieq $canon -and $_.Length -ge 1024 }) | Select-Object -First 1
      if ($null -ne $found) {
        $existingDst = $null
        if (Test-Path -LiteralPath $DataRoot) {
          $existingDst = @(Get-ChildItem -LiteralPath $DataRoot -File -ErrorAction SilentlyContinue | Where-Object { $_.Name -ieq $canon }) | Select-Object -First 1
        }
        $dstName = if ($null -ne $existingDst) { $existingDst.Name } else { $canon }
        $ops.Add([pscustomobject]@{ src = $found.FullName; dst = (Join-Path $DataRoot $dstName) }) | Out-Null
      }
    }
  }

  if ($ops.Count -eq 0) { throw 'Update payload contains no installable files.' }

  # Preflight BEFORE modifying any file: validate scopes, source files, and that no
  # destination is a directory or reparse point.
  $seenDst = @{}
  foreach ($op in $ops) {
    if (-not (Test-Path -LiteralPath $op.src -PathType Leaf)) { throw "Missing source file: $($op.src)" }
    if (-not (Test-UnderRoot $op.src $SourceDir)) {
      throw "Source outside staging payload: $($op.src)"
    }
    if (-not ((Test-UnderRoot $op.dst $TargetDir) -or (Test-UnderRoot $op.dst $DataRoot))) {
      throw "Destination outside allowed directories: $($op.dst)"
    }
    if ([System.IO.Path]::GetFileName($op.src) -ne [System.IO.Path]::GetFileName($op.dst)) {
      throw "Source/destination file name mismatch: $($op.src) -> $($op.dst)"
    }
    if ($seenDst.ContainsKey($op.dst)) { throw "Duplicate update destination: $($op.dst)" }
    $seenDst[$op.dst] = $true
    if (Test-Path -LiteralPath $op.dst -PathType Container) {
      throw "Destination path is an existing directory (conflict): $($op.dst)"
    }
    if (Test-Path -LiteralPath $op.dst) {
      $di = Get-Item -LiteralPath $op.dst -Force
      if ($di.Attributes -band [System.IO.FileAttributes]::ReparsePoint) {
        throw "Refusing to overwrite reparse point: $($op.dst)"
      }
    }
  }

  if (Test-Path -LiteralPath $BackupRoot) { Remove-Item -LiteralPath $BackupRoot -Recurse -Force -ErrorAction SilentlyContinue }
  New-Item -ItemType Directory -Force -Path $BackupRoot | Out-Null

  $entries = New-Object System.Collections.ArrayList
  foreach ($op in $ops) {
    $parent = Split-Path -Parent $op.dst
    $existed = Test-Path -LiteralPath $op.dst
    $origHash = ''
    if ($existed) { $origHash = (Get-Sha256Hex $op.dst) }
    $idx = $entries.Count
    $entries.Add([pscustomobject]@{
      src = $op.src
      dst = $op.dst
      bak = (Join-Path $parent ('.aether-txn-' + $RunId + '-' + $idx + '.bak'))
      tmp = (Join-Path $parent ('.aether-new-' + $RunId + '-' + $idx + '.tmp'))
      existed = [bool]$existed
      origHash = $origHash
      state = 'pending'
    }) | Out-Null
  }
  Save-Journal 'in_progress' $entries
  Write-UpdateLog "Prepared $($entries.Count) file operations; applying transactionally."

  $appliedCount = 0
  $failureReason = ''
  for ($i = 0; $i -lt $entries.Count; $i++) {
    $e = $entries[$i]
    $parent = Split-Path -Parent $e.dst
    if (-not (Test-Path -LiteralPath $parent)) { New-Item -ItemType Directory -Force -Path $parent | Out-Null }
    $srcItem = Get-Item -LiteralPath $e.src -Force
    $srcLen = $srcItem.Length
    $srcHash = (Get-Sha256Hex $e.src)

    $e.state = 'applying'
    Save-Journal 'in_progress' $entries

    $itemDone = $false
    for ($attempt = 1; $attempt -le 6; $attempt++) {
      try {
        if (Test-Path -LiteralPath $e.tmp) { Remove-Item -LiteralPath $e.tmp -Force -ErrorAction SilentlyContinue }
        if (-not (Test-Path -LiteralPath $e.dst)) {
          if (Test-Path -LiteralPath $e.bak -PathType Leaf) {
            Move-Item -LiteralPath $e.bak -Destination $e.dst -Force -ErrorAction Stop
          } elseif ($e.existed) {
            throw "Original destination disappeared during retry: $($e.dst)"
          }
        }

        Copy-Item -LiteralPath $e.src -Destination $e.tmp -Force -ErrorAction Stop
        $tmpItem = Get-Item -LiteralPath $e.tmp -Force
        if ($tmpItem.Length -ne $srcLen) { throw "Size mismatch after copy for $($e.dst)" }
        $tmpHash = (Get-Sha256Hex $e.tmp)
        if ($tmpHash -ne $srcHash) { throw "SHA-256 mismatch after copy for $($e.dst)" }

        if (Test-Path -LiteralPath $e.dst) {
          Move-Item -LiteralPath $e.dst -Destination $e.bak -Force -ErrorAction Stop
          $e.existed = $true
        } else {
          $e.existed = $false
        }
        try {
          Move-Item -LiteralPath $e.tmp -Destination $e.dst -Force -ErrorAction Stop
        } catch {
          if ($e.existed -and (Test-Path -LiteralPath $e.bak -PathType Leaf)) {
            Move-Item -LiteralPath $e.bak -Destination $e.dst -Force -ErrorAction SilentlyContinue
          }
          throw
        }
        $e.state = 'applied'
        $itemDone = $true
        break
      } catch {
        Write-UpdateLog "Item $i attempt $attempt failed ($($e.dst)): $($_.Exception.Message)"
        try {
          if (Test-Path -LiteralPath $e.tmp) { Remove-Item -LiteralPath $e.tmp -Force -ErrorAction SilentlyContinue }
        } catch {}
        if ($attempt -lt 6) { Start-Sleep -Milliseconds 300 }
      }
    }
    if (-not $itemDone) {
      $failureReason = "Failed to replace file after retries: $($e.dst)"
      Save-Journal 'in_progress' $entries
      break
    }
    $appliedCount++
  }

  if ($appliedCount -eq $entries.Count -and -not $failureReason) {
    foreach ($dstCore in @($expectedCores.Keys)) {
      $srcCore = $expectedCores[$dstCore]
      if (-not (Test-Path -LiteralPath $dstCore -PathType Leaf)) {
        $failureReason = "Core payload file missing at destination after apply: $dstCore"
        break
      }
      if ((Get-Sha256Hex $dstCore) -ne (Get-Sha256Hex $srcCore)) {
        $failureReason = "Core payload hash mismatch at destination after apply: $dstCore"
        break
      }
    }
  }

  if ($appliedCount -eq $entries.Count -and -not $failureReason) {
    Save-Journal 'committed' $entries
    Clear-Backups $entries
    try { Remove-Item -LiteralPath $JournalPath -Force -ErrorAction SilentlyContinue } catch {}
    for ($k = 0; $k -lt 5 -and (Test-Path -LiteralPath $BackupRoot); $k++) {
      try { [System.IO.Directory]::Delete($BackupRoot, $true) } catch { Start-Sleep -Milliseconds 150 }
    }

    if (Test-Path -LiteralPath $srcCores) {
      foreach ($d in (Get-ChildItem -LiteralPath $srcCores -Directory -ErrorAction SilentlyContinue)) {
        $targetVerDir = Join-Path (Join-Path $DataRoot 'cores') $d.Name
        $qmark = Join-Path $targetVerDir '.aether-quarantined'
        try { if (Test-Path -LiteralPath $qmark) { Remove-Item -LiteralPath $qmark -Force -ErrorAction SilentlyContinue } } catch {}
      }
    }

    Write-UpdateLog "Update committed successfully. Cleaning staging and restarting."
    try { if (Test-Path -LiteralPath $StageDir) { Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue } } catch {}
    try { if (Test-Path -LiteralPath $ZipPath) { Remove-Item -LiteralPath $ZipPath -Force -ErrorAction SilentlyContinue } } catch {}
    Write-ApplyResult 'ok' "Updated to v$Version." $false
    Restart-App 'update committed'
    try { Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue } catch {}
    exit 0
  }

  Save-Journal 'rolling_back' $entries
  Write-UpdateLog "Update failed: $failureReason. Rolling back modified files..."
  $rollbackOk = Invoke-Rollback $entries $TargetDir $DataRoot
  Save-Journal $(if ($rollbackOk) { 'rolled_back' } else { 'rollback_incomplete' }) $entries
  if ($rollbackOk) {
    Clear-Backups $entries
    try { Remove-Item -LiteralPath $JournalPath -Force -ErrorAction SilentlyContinue } catch {}
    for ($k = 0; $k -lt 5 -and (Test-Path -LiteralPath $BackupRoot); $k++) {
      try { [System.IO.Directory]::Delete($BackupRoot, $true) } catch { Start-Sleep -Milliseconds 150 }
    }
    Write-ApplyResult 'rolled_back' "$failureReason（更新失败，已回滚全部已修改文件并恢复原版本。）" $true
  } else {
    Write-ApplyResult 'rollback_incomplete' "$failureReason（自动回滚未完全成功，备份保留在 $BackupRoot，正在尝试重启应用。）" $false
  }

  try { if (Test-Path -LiteralPath $StageDir) { Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue } } catch {}
  Restart-App 'restored previous version after failed update'
  try { Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue } catch {}
  if ($rollbackOk) { exit 1 } else { exit 2 }
}
catch {
  $msg = "Unhandled updater error: $($_.Exception.Message)"
  Write-UpdateLog $msg
  try {
    if (Test-Path -LiteralPath $JournalPath) {
      $j = Get-Content -LiteralPath $JournalPath -Raw | ConvertFrom-Json
      if ($j.state -ne 'committed') {
        $rbOk = Invoke-Rollback @($j.entries) $TargetDir $DataRoot
        $st = if ($rbOk) { 'rolled_back' } else { 'rollback_incomplete' }
        Write-ApplyResult $st "$msg（已尝试恢复原始文件。）" $rbOk
        if ($rbOk) {
          try { Remove-Item -LiteralPath $BackupRoot -Recurse -Force -ErrorAction SilentlyContinue } catch {}
        }
      } else {
        Write-ApplyResult 'ok' 'Files were already committed.' $false
      }
    } else {
      Write-ApplyResult 'aborted' $msg $false
    }
  } catch {}
  try { if (Test-Path -LiteralPath $StageDir) { Remove-Item -LiteralPath $StageDir -Recurse -Force -ErrorAction SilentlyContinue } } catch {}
  Restart-App 'recovered after updater error'
  try { Remove-Item -LiteralPath $PSCommandPath -Force -ErrorAction SilentlyContinue } catch {}
  exit 1
}
"##;

    template
        .replace("__TARGET_PID__", &p.target_pid.to_string())
        .replace("__SRC__", &src_escaped)
        .replace("__DST__", &dst_escaped)
        .replace("__DATA_ROOT__", &data_escaped)
        .replace("__STAGE__", &stage_escaped)
        .replace("__ZIP__", &zip_escaped)
        .replace("__LOG__", &log_escaped)
        .replace("__UPDATES__", &updates_escaped)
        .replace("__VERSION__", &ver_escaped)
        .replace(
            "__GEO_NAMES__",
            &GEO_DB_NAMES_CANONICAL
                .iter()
                .map(|n| format!("'{n}'"))
                .collect::<Vec<_>>()
                .join(", "),
        )
}

/// Recover any interrupted or failed update recorded on disk.
///
/// * `Ok(None)` — nothing needed recovery (or a previous update committed cleanly).
/// * `Ok(Some(msg))` — previous attempt was rolled back / aborted; `msg` explains it.
/// * `Err(msg)` — recovery could not restore everything. The caller must NOT stack
///   another install on top of an inconsistent directory.
fn recover_previous_update(
    updates_dir: &Path,
    install_dir: &Path,
    data_root: &Path,
) -> Result<Option<String>, String> {
    let mut messages: Vec<String> = Vec::new();

    let mut journals = vec![
        install_dir
            .join(".aether-update-backup")
            .join("journal.json"),
        updates_dir.join("apply-journal.json"),
    ];
    journals.dedup();

    for journal_path in journals {
        if !journal_path.is_file() {
            continue;
        }
        let raw = std::fs::read_to_string(&journal_path)
            .map_err(|e| format!("读取更新事务日志失败（{}）：{e}", journal_path.display()))?;
        let v: serde_json::Value = serde_json::from_str(raw.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("更新事务日志格式损坏（{}）：{e}", journal_path.display()))?;

        let state = v
            .get("state")
            .or_else(|| v.get("status"))
            .and_then(|x| x.as_str())
            .unwrap_or("in_progress")
            .to_ascii_lowercase();

        let entries: Vec<&serde_json::Value> = match v.get("entries") {
            Some(serde_json::Value::Array(arr)) => arr.iter().collect(),
            Some(obj @ serde_json::Value::Object(_)) => vec![obj],
            _ => Vec::new(),
        };

        if state == "committed" || state == "rolled_back" {
            // Already fully committed or already rolled back: only clean temp files.
            for e in &entries {
                if let Some(tmp) = e.get("tmp").and_then(|x| x.as_str()) {
                    let tp = PathBuf::from(tmp);
                    if is_valid_txn_artifact(&tp, install_dir, data_root, "tmp") {
                        let _ = std::fs::remove_file(tp);
                    }
                }
            }
            let _ = std::fs::remove_file(&journal_path);
            cleanup_backup_container(&journal_path, install_dir);
            if state == "committed" {
                messages.push("检测到上次更新已写入全部文件，正在完成收尾。".to_string());
            }
            continue;
        }

        // Uncommitted transaction (crash, power loss, or interrupted rollback): roll back.
        let mut failures: Vec<String> = Vec::new();
        for e in entries.iter().rev() {
            let Some(dst_s) = e.get("dst").and_then(|x| x.as_str()) else {
                continue;
            };
            let dst = PathBuf::from(dst_s);
            if !(is_strictly_under(&dst, install_dir) || is_strictly_under(&dst, data_root)) {
                failures.push(format!("事务日志包含越界路径：{}", dst.display()));
                continue;
            }
            let item_state = e
                .get("state")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if item_state == "pending" {
                // This entry was never started (still original / absent).
                let tmp = e.get("tmp").and_then(|x| x.as_str()).map(PathBuf::from);
                if let Some(tp) = tmp {
                    if is_valid_txn_artifact(&tp, install_dir, data_root, "tmp") {
                        let _ = std::fs::remove_file(tp);
                    }
                }
                continue;
            }

            if let Some(tmp) = e.get("tmp").and_then(|x| x.as_str()).map(PathBuf::from) {
                if is_valid_txn_artifact(&tmp, install_dir, data_root, "tmp") {
                    let _ = std::fs::remove_file(tmp);
                }
            }

            let existed = e.get("existed").and_then(|x| x.as_bool()).unwrap_or(true);
            let orig_hash = e
                .get("origHash")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();

            if existed {
                let already_original = !orig_hash.is_empty()
                    && dst.is_file()
                    && std::fs::read(&dst)
                        .map(|b| sha256_hex(&b).eq_ignore_ascii_case(&orig_hash))
                        .unwrap_or(false);
                if already_original {
                    if let Some(bak) = e.get("bak").and_then(|x| x.as_str()).map(PathBuf::from) {
                        if is_valid_txn_artifact(&bak, install_dir, data_root, "bak") {
                            let _ = std::fs::remove_file(bak);
                        }
                    }
                    continue;
                }

                let bak = e.get("bak").and_then(|x| x.as_str()).map(PathBuf::from);
                match bak {
                    Some(bak)
                        if is_valid_txn_artifact(&bak, install_dir, data_root, "bak")
                            && bak.is_file() =>
                    {
                        if let Err(err) = restore_backup_file(&bak, &dst) {
                            failures.push(format!("{}：{}", dst.display(), err));
                        }
                    }
                    _ => {
                        if dst.is_file() {
                            // No backup exists for this item: our apply loop only
                            // touches a file after moving it to its .bak, so a
                            // missing .bak means dst was never replaced.
                            if !orig_hash.is_empty() {
                                let ok = std::fs::read(&dst)
                                    .map(|b| sha256_hex(&b).eq_ignore_ascii_case(&orig_hash))
                                    .unwrap_or(false);
                                if !ok {
                                    failures.push(format!(
                                        "{} 已被修改但找不到备份文件",
                                        dst.display()
                                    ));
                                }
                            }
                        } else {
                            failures.push(format!("{} 缺失且无可用备份", dst.display()));
                        }
                    }
                }
            } else if dst.exists() {
                if let Err(err) = remove_new_file(&dst) {
                    failures.push(format!("无法移除新增文件 {}：{}", dst.display(), err));
                } else {
                    prune_empty_dirs(dst.parent(), install_dir, data_root);
                }
            }
        }

        if failures.is_empty() {
            let _ = std::fs::remove_file(&journal_path);
            cleanup_backup_container(&journal_path, install_dir);
            let msg = "上次更新中途失败或被中断，已自动恢复原版本文件，用户配置未受影响。可重新安装更新。";
            write_apply_result_json(updates_dir, "rolled_back", msg, true, None);
            messages.push(msg.to_string());
        } else {
            let joined = failures.join("；");
            write_apply_result_json(
                updates_dir,
                "rollback_incomplete",
                &format!("上次更新中断且部分文件未能恢复（{joined}），请手动重新安装。"),
                false,
                Some(&install_dir.join(".aether-update-backup").to_string_lossy()),
            );
            return Err(format!(
                "上次更新中断后的自动恢复未能完成（{joined}）。已保留备份与事务日志，请手动处理后再安装。"
            ));
        }
    }

    // Consume the script's one-shot result record (if any).
    let result_path = updates_dir.join("apply-result.json");
    if result_path.is_file() {
        let parsed = std::fs::read_to_string(&result_path).ok().and_then(|raw| {
            serde_json::from_str::<serde_json::Value>(raw.trim_start_matches('\u{feff}')).ok()
        });
        let _ = std::fs::remove_file(&result_path);
        if let Some(v) = parsed {
            let status = v
                .get("status")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let msg = v
                .get("message")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .trim()
                .to_string();
            match status.as_str() {
                "ok" => {
                    if messages.is_empty() {
                        // Successful update completed and app restarted into new version.
                        return Ok(None);
                    }
                }
                "rolled_back" => {
                    messages.push(if msg.is_empty() {
                        "上次更新失败，已自动回滚到原版本。更新包仍保留，可直接重试。".to_string()
                    } else {
                        msg
                    });
                }
                "aborted" => {
                    messages.push(if msg.is_empty() {
                        "应用进程未在规定时间内退出，已取消本次更新（未修改任何文件）。退出应用后请重试。"
                            .to_string()
                    } else {
                        format!("{msg}（未修改任何文件，退出应用后可重试。）")
                    });
                }
                "rollback_incomplete" => {
                    return Err(if msg.is_empty() {
                        "上次更新失败且自动回滚未完全成功，备份已保留。请重新安装或联系支持。"
                            .to_string()
                    } else {
                        msg
                    });
                }
                _ => {}
            }
        }
    }

    // Clean abandoned staging directories older than 15 minutes (never a stage
    // currently being extracted by another process).
    let cutoff = SystemTime::now()
        .checked_sub(std::time::Duration::from_secs(15 * 60))
        .unwrap_or(UNIX_EPOCH);
    if let Ok(rd) = std::fs::read_dir(updates_dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("stage-") && entry.path().is_dir() {
                let old = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(|t| t < cutoff)
                    .unwrap_or(false);
                if old {
                    let _ = std::fs::remove_dir_all(entry.path());
                }
            }
        }
    }

    if messages.is_empty() {
        Ok(None)
    } else {
        Ok(Some(messages.join("\n")))
    }
}

fn write_apply_result_json(
    updates_dir: &Path,
    status: &str,
    message: &str,
    rolled_back: bool,
    backup_dir: Option<&str>,
) {
    if std::fs::create_dir_all(updates_dir).is_err() {
        return;
    }
    let mut obj = serde_json::json!({
        "status": status,
        "message": message,
        "rolledBack": rolled_back,
        "time": now_iso_approx(),
    });
    if let Some(b) = backup_dir {
        obj["backupDir"] = serde_json::Value::String(b.to_string());
    }
    if let Ok(bytes) = serde_json::to_vec(&obj) {
        let tmp = updates_dir.join(format!("apply-result.json.tmp-{}", now_nanos()));
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, updates_dir.join("apply-result.json"));
        }
    }
}

fn path_cmp_key(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_lowercase()
}

fn is_strictly_under(child: &Path, root: &Path) -> bool {
    if child
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let ck = path_cmp_key(child);
    let rk = path_cmp_key(root);
    ck.len() > rk.len() + 1 && ck.starts_with(&rk) && ck.as_bytes().get(rk.len()) == Some(&b'\\')
}

fn is_valid_txn_artifact(p: &Path, install_dir: &Path, data_root: &Path, kind: &str) -> bool {
    if !(is_strictly_under(p, install_dir) || is_strictly_under(p, data_root)) {
        return false;
    }
    let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    match kind {
        "bak" => lower.starts_with(".aether-txn-") && lower.ends_with(".bak"),
        "tmp" => lower.starts_with(".aether-new-") && lower.ends_with(".tmp"),
        _ => false,
    }
}

fn restore_backup_file(bak: &Path, dst: &Path) -> Result<(), String> {
    if let Some(parent) = dst.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("创建目录失败：{e}"))?;
    }
    let mut moved_aside: Option<PathBuf> = None;
    if dst.exists() {
        let aside = dst.with_file_name(format!(
            "{}.aether-failed-{}",
            dst.file_name().and_then(|s| s.to_str()).unwrap_or("file"),
            now_nanos()
        ));
        match std::fs::rename(dst, &aside) {
            Ok(()) => moved_aside = Some(aside),
            Err(_) => {
                std::fs::remove_file(dst).map_err(|e| format!("移走新版本文件失败：{e}"))?;
            }
        }
    }
    match std::fs::rename(bak, dst) {
        Ok(()) => {
            if let Some(aside) = moved_aside {
                let _ = std::fs::remove_file(aside);
            }
            Ok(())
        }
        Err(e) => {
            if let Some(aside) = &moved_aside {
                let _ = std::fs::rename(aside, dst);
            }
            Err(format!("恢复备份失败：{e}"))
        }
    }
}

fn remove_new_file(dst: &Path) -> Result<(), String> {
    std::fs::remove_file(dst).map_err(|e| e.to_string())
}

fn cleanup_backup_container(journal_path: &Path, install_dir: &Path) {
    if let Some(parent) = journal_path.parent() {
        if parent
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|n| n.eq_ignore_ascii_case(".aether-update-backup"))
            && parent.parent() == Some(install_dir)
        {
            let _ = std::fs::remove_dir_all(parent);
        }
    }
}

fn prune_empty_dirs(mut dir: Option<&Path>, install_dir: &Path, data_root: &Path) {
    while let Some(d) = dir {
        if !is_strictly_under(d, install_dir) && !is_strictly_under(d, data_root) {
            break;
        }
        let empty = std::fs::read_dir(d)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !empty {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        dir = d.parent();
    }
}

fn find_eocd(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 {
        return None;
    }
    let min = zip.len().saturating_sub(22 + 65_535);
    let mut i = zip.len() - 22;
    loop {
        if zip[i..].starts_with(&[0x50, 0x4b, 0x05, 0x06]) {
            // EOCD comment length must reach exactly EOF: prevents matching a
            // fake `PK\x05\x06` signature inside a ZIP comment or entry data.
            let clen = u16::from_le_bytes([zip[i + 20], zip[i + 21]]) as usize;
            if i + 22 + clen == zip.len() {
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
        .ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(buf: &[u8], at: usize) -> Result<u32, String> {
    let b = buf
        .get(at..at + 4)
        .ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

const CRC32_TABLE: [u32; 256] = [
    0x00000000, 0x77073096, 0xee0e612c, 0x990951ba, 0x076dc419, 0x706af48f, 0xe963a535, 0x9e6495a3,
    0x0edb8832, 0x79dcb8a4, 0xe0d5e91e, 0x97d2d988, 0x09b64c2b, 0x7eb17cbd, 0xe7b82d07, 0x90bf1d91,
    0x1db71064, 0x6ab020f2, 0xf3b97148, 0x84be41de, 0x1adad47d, 0x6ddde4eb, 0xf4d4b551, 0x83d385c7,
    0x136c9856, 0x646ba8c0, 0xfd62f97a, 0x8a65c9ec, 0x14015c4f, 0x63066cd9, 0xfa0f3d63, 0x8d080df5,
    0x3b6e20c8, 0x4c69105e, 0xd56041e4, 0xa2677172, 0x3c03e4d1, 0x4b04d447, 0xd20d85fd, 0xa50ab56b,
    0x35b5a8fa, 0x42b2986c, 0xdbbbc9d6, 0xacbcf940, 0x32d86ce3, 0x45df5c75, 0xdcd60dcf, 0xabd13d59,
    0x26d930ac, 0x51de003a, 0xc8d75180, 0xbfd06116, 0x21b4f4b5, 0x56b3c423, 0xcfba9599, 0xb8bda50f,
    0x2802b89e, 0x5f058808, 0xc60cd9b2, 0xb10be924, 0x2f6f7c87, 0x58684c11, 0xc1611dab, 0xb6662d3d,
    0x76dc4190, 0x01db7106, 0x98d220bc, 0xefd5102a, 0x71b18589, 0x06b6b51f, 0x9fbfe4a5, 0xe8b8d433,
    0x7807c9a2, 0x0f00f934, 0x9609a88e, 0xe10e9818, 0x7f6a0dbb, 0x086d3d2d, 0x91646c97, 0xe6635c01,
    0x6b6b51f4, 0x1c6c6162, 0x856530d8, 0xf262004e, 0x6c0695ed, 0x1b01a57b, 0x8208f4c1, 0xf50fc457,
    0x65b0d9c6, 0x12b7e950, 0x8bbeb8ea, 0xfcb9887c, 0x62dd1ddf, 0x15da2d49, 0x8cd37cf3, 0xfbd44c65,
    0x4db26158, 0x3ab551ce, 0xa3bc0074, 0xd4bb30e2, 0x4adfa541, 0x3dd895d7, 0xa4d1c46d, 0xd3d6f4fb,
    0x4369e96a, 0x346ed9fc, 0xad678846, 0xda60b8d0, 0x44042d73, 0x33031de5, 0xaa0a4c5f, 0xdd0d7cc9,
    0x5005713c, 0x270241aa, 0xbe0b1010, 0xc90c2086, 0x5768b525, 0x206f85b3, 0xb966d409, 0xce61e49f,
    0x5edef90e, 0x29d9c998, 0xb0d09822, 0xc7d7a8b4, 0x59b33d17, 0x2eb40d81, 0xb7bd5c3b, 0xc0ba6cad,
    0xedb88320, 0x9abfb3b6, 0x03b6e20c, 0x74b1d29a, 0xead54739, 0x9dd277af, 0x04db2615, 0x73dc1683,
    0xe3630b12, 0x94643b84, 0x0d6d6a3e, 0x7a6a5aa8, 0xe40ecf0b, 0x9309ff9d, 0x0a00ae27, 0x7d079eb1,
    0xf00f9344, 0x8708a3d2, 0x1e01f268, 0x6906c2fe, 0xf762575d, 0x806567cb, 0x196c3671, 0x6e6b06e7,
    0xfed41b76, 0x89d32be0, 0x10da7a5a, 0x67dd4acc, 0xf9b9df6f, 0x8ebeeff9, 0x17b7be43, 0x60b08ed5,
    0xd6d6a3e8, 0xa1d1937e, 0x38d8c2c4, 0x4fdff252, 0xd1bb67f1, 0xa6bc5767, 0x3fb506dd, 0x48b2364b,
    0xd80d2bda, 0xaf0a1b4c, 0x36034af6, 0x41047a60, 0xdf60efc3, 0xa867df55, 0x316e8eef, 0x4669be79,
    0xcb61b38c, 0xbc66831a, 0x256fd2a0, 0x5268e236, 0xcc0c7795, 0xbb0b4703, 0x220216b9, 0x5505262f,
    0xc5ba3bbe, 0xb2bd0b28, 0x2bb45a92, 0x5cb36a04, 0xc2d7ffa7, 0xb5d0cf31, 0x2cd99e8b, 0x5bdeae1d,
    0x9b64c2b0, 0xec63f226, 0x756aa39c, 0x026d930a, 0x9c0906a9, 0xeb0e363f, 0x72076785, 0x05005713,
    0x95bf4a82, 0xe2b87a14, 0x7bb12bae, 0x0cb61b38, 0x92d28e9b, 0xe5d5be0d, 0x7cdcefb7, 0x0bdbdf21,
    0x86d3d2d4, 0xf1d4e242, 0x68ddb3f8, 0x1fda836e, 0x81be16cd, 0xf6b9265b, 0x6fb077e1, 0x18b74777,
    0x88085ae6, 0xff0f6a70, 0x66063bca, 0x11010b5c, 0x8f659eff, 0xf862ae69, 0x616bffd3, 0x166ccf45,
    0xa00ae278, 0xd70dd2ee, 0x4e048354, 0x3903b3c2, 0xa7672661, 0xd06016f7, 0x4969474d, 0x3e6e77db,
    0xaed16a4a, 0xd9d65adc, 0x40df0b66, 0x37d83bf0, 0xa9bcae53, 0xdebb9ec5, 0x47b2cf7f, 0x30b5ffe9,
    0xbdbdf21c, 0xcabac28a, 0x53b39330, 0x24b4a3a6, 0xbad03605, 0xcdd70693, 0x54de5729, 0x23d967bf,
    0xb3667a2e, 0xc4614ab8, 0x5d681b02, 0x2a6f2b94, 0xb40bbe37, 0xc30c8ea1, 0x5a05df1b, 0x2d02ef8d,
];

fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0xFFFF_FFFF;
    for &b in data {
        c = CRC32_TABLE[((c ^ b as u32) & 0xFF) as usize] ^ (c >> 8);
    }
    c ^ 0xFFFF_FFFF
}

fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

fn now_iso_approx() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    secs.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as IoWrite;

    pub(super) struct TempDir(pub(super) PathBuf);
    impl TempDir {
        pub(super) fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "aether-au-{tag}-{}-{}",
                std::process::id(),
                now_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        pub(super) fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub(super) fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;
            let crc = crc32(data);

            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 names
            zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0x0800u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&size.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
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

    /// Builds a ZIP that uses method 8 (deflate) + data descriptor (flag 0x0808)
    /// like PowerShell's `Compress-Archive` (System.IO.Compression).
    fn build_deflate_dd_zip(entries: &[(&str, &[u8])], comment: &[u8]) -> Vec<u8> {
        use flate2::write::DeflateEncoder;
        use flate2::Compression;

        let mut zip = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let name_bytes = name.as_bytes();
            let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
            enc.write_all(data).unwrap();
            let comp = enc.finish().unwrap();
            let crc = crc32(data);
            let csize = comp.len() as u32;
            let usize_ = data.len() as u32;
            let flags: u16 = 0x0008 | 0x0800; // data descriptor + UTF-8

            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&flags.to_le_bytes());
            zip.extend_from_slice(&8u16.to_le_bytes()); // deflate
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            // Local header has zero crc/sizes when data descriptor is used.
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(&comp);
            // Data descriptor with signature (PK\x07\x08)
            zip.extend_from_slice(&0x0807_4b50u32.to_le_bytes());
            zip.extend_from_slice(&crc.to_le_bytes());
            zip.extend_from_slice(&csize.to_le_bytes());
            zip.extend_from_slice(&usize_.to_le_bytes());

            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&flags.to_le_bytes());
            cd.extend_from_slice(&8u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&csize.to_le_bytes());
            cd.extend_from_slice(&usize_.to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&offset.to_le_bytes());
            cd.extend_from_slice(name_bytes);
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
        zip.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        zip.extend_from_slice(comment);
        zip
    }

    #[test]
    #[ignore = "requires GitHub Release access"]
    fn live_release_check_and_download_without_applying() {
        let base = TempDir::new("live-update");
        let install = base.path().join("install");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("AetherClash.exe"), b"MZ").unwrap();
        let mut updater = AppUpdater::new(base.path().join("data"), install);
        updater.current_version = "0.0.1".into();
        let updater = Arc::new(updater);
        let check = updater.check_for_updates(None);
        assert_eq!(check.status, "available", "{}", check.error);
        println!("release v{} ({} bytes)", check.latest_version, check.total_bytes);
        updater.start_download(None).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(1200);
        let mut percent = 0;
        loop {
            let current = updater.snapshot();
            if current.total_bytes == check.total_bytes && current.percent >= percent + 10 {
                percent = current.percent;
                println!("received {} bytes", current.downloaded_bytes);
            }
            if current.status != "downloading" {
                assert_eq!(current.status, "ready", "{}", current.error);
                assert_eq!(current.verified_sha256, check.expected_sha256);
                break;
            }
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }

    #[test]
    fn parse_latest_json_extracts_manifest_and_highlights() {
        let json = r#"{
            "version": "0.2.0",
            "tag": "v0.2.0",
            "publishedAt": "2026-12-24T00:00:00Z",
            "notes": "release notes",
            "releaseUrl": "https://github.com/yihao0416-spec/aether-clash/releases/tag/v0.2.0",
            "assetName": "AetherClash-win-x64.zip",
            "downloadUrl": "https://github.com/yihao0416-spec/aether-clash/releases/download/v0.2.0/AetherClash-win-x64.zip",
            "sha256": "ABCDEF",
            "size": 12345,
            "highlights": {
                "purpose": "新增应用内更新",
                "features": ["自动检查更新"],
                "fixes": ["修复端口冲突"],
                "improvements": ["动效升级"]
            }
        }"#;
        let m = parse_latest_json(json).unwrap();
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.tag, "v0.2.0");
        assert_eq!(m.sha256, "abcdef");
        assert_eq!(m.size, 12345);
        let h = m.highlights.unwrap();
        assert_eq!(h.purpose, "新增应用内更新");
        assert_eq!(h.features, vec!["自动检查更新"]);
        assert_eq!(h.fixes, vec!["修复端口冲突"]);
        assert_eq!(h.improvements, vec!["动效升级"]);
    }

    #[test]
    fn parse_release_body_highlights_splits_chinese_sections() {
        let body = "## 更新目的\n提升稳定性\n\n## 新增功能\n- 应用内更新\n## 问题修复\n* 端口检测\n## 体验优化\n• 灵动动画\n";
        let h = parse_release_body_highlights(body).unwrap();
        assert_eq!(h.purpose, "提升稳定性");
        assert_eq!(h.features, vec!["应用内更新"]);
        assert_eq!(h.fixes, vec!["端口检测"]);
        assert_eq!(h.improvements, vec!["灵动动画"]);
    }

    #[test]
    fn concurrent_check_for_updates_coalesces_and_returns_final_status() {
        use std::io::Write;
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_srv = Arc::clone(&hits);
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                hits_srv.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 1024];
                let _ = stream.read(&mut buf);
                std::thread::sleep(std::time::Duration::from_millis(250));
                let body = format!(
                    r#"{{"version":"9.9.9","tag":"v9.9.9","publishedAt":"2026-12-28T00:00:00Z","notes":"ok","releaseUrl":"http://127.0.0.1:{port}/rel","assetName":"AetherClash-win-x64.zip","downloadUrl":"http://127.0.0.1:{port}/app.zip","sha256":"{}","size":123}}"#,
                    "a".repeat(64)
                );
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let base = TempDir::new("coalesce-check");
        let install = base.path().join("install");
        std::fs::create_dir_all(&install).unwrap();
        std::fs::write(install.join("AetherClash.exe"), b"MZ").unwrap();
        let mut updater = AppUpdater::build(base.path().join("data"), install, true);
        updater.current_version = "0.1.7".into();
        updater.manifest_url = format!("http://127.0.0.1:{port}/latest.json");
        updater.api_latest_url = format!("http://127.0.0.1:{port}/api-unused");
        let updater = Arc::new(updater);

        let u1 = Arc::clone(&updater);
        let t1 = std::thread::spawn(move || u1.check_for_updates(None));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while updater.snapshot().status != "checking" && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(updater.snapshot().status, "checking");

        let s2 = updater.check_for_updates(None);
        let s1 = t1.join().unwrap();
        server.join().unwrap();

        assert_eq!(s1.status, "available");
        assert_eq!(s1.latest_version, "9.9.9");
        assert_eq!(s2.status, "available");
        assert_eq!(s2.latest_version, "9.9.9");
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn allowed_download_url_enforces_https_and_github_hosts() {
        assert!(is_allowed_download_url(
            "https://github.com/yihao0416-spec/aether-clash/releases/download/v0.1.0/AetherClash-win-x64.zip",
            false
        ));
        assert!(is_allowed_download_url(
            "https://objects.githubusercontent.com/abc/file.zip",
            false
        ));
        assert!(!is_allowed_download_url("http://github.com/foo.zip", false));
        assert!(!is_allowed_download_url(
            "https://evil.example.com/foo.zip",
            false
        ));
        assert!(is_allowed_download_url(
            "http://127.0.0.1:8080/foo.zip",
            true
        ));
        assert!(is_allowed_download_url(
            "http://localhost:8080/foo.zip?token=x#f",
            true
        ));
        assert!(!is_allowed_download_url(
            "http://127.0.0.1:8080/foo.zip",
            false
        ));
        assert!(!is_allowed_download_url(
            "https://user:pass@github.com/foo.zip",
            false
        ));
        assert!(!is_allowed_download_url(
            "https://github.com.evil.com/foo.zip",
            false
        ));
        assert!(!is_allowed_download_url(
            "https://github.com:99999/foo.zip",
            false
        ));
    }

    #[test]
    fn validate_app_zip_rejects_traversal_and_missing_exe() {
        let ok_root = build_stored_zip(&[("AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&ok_root).is_ok());

        let ok_wrap = build_stored_zip(&[("AetherClash-win-x64/AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&ok_wrap).is_ok());

        let bad_trav = build_stored_zip(&[("../AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&bad_trav).is_err());

        let bad_trav2 = build_stored_zip(&[
            ("AetherClash.exe", b"MZtest"),
            ("assets/../../evil.dll", b"evil"),
        ]);
        assert!(validate_app_zip(&bad_trav2).is_err());

        let missing = build_stored_zip(&[("README.md", b"hello")]);
        assert!(validate_app_zip(&missing).is_err());
    }

    #[test]
    fn zip_crc_encryption_comment_and_data_descriptor_compatibility() {
        // CRC32 mismatch must be caught at extraction/read time AND validate_app_zip checks structure.
        let mut corrupt = build_stored_zip(&[("AetherClash.exe", b"MZpayload-bytes")]);
        // Flip a byte inside the stored file data.
        let pos = corrupt.windows(6).position(|w| w == b"MZpayl").unwrap();
        corrupt[pos] ^= 0xFF;
        assert!(extract_app_zip(
            &corrupt,
            &std::env::temp_dir().join(format!("crc-bad-{}", now_nanos()))
        )
        .is_err());

        // Encrypted flag (bit 0) must be rejected.
        let mut enc = build_stored_zip(&[("AetherClash.exe", b"MZtest")]);
        let cd_off = u32::from_le_bytes([
            enc[enc.len() - 6],
            enc[enc.len() - 5],
            enc[enc.len() - 4],
            enc[enc.len() - 3],
        ]) as usize;
        enc[cd_off + 8] |= 1;
        assert!(validate_app_zip(&enc).is_err());

        // EOCD signature bytes inside the ZIP comment must not fool find_eocd.
        let with_comment = build_deflate_dd_zip(
            &[
                ("AetherClash.exe", b"MZ-deflated-exe"),
                ("data/geoip.metadb", &[7u8; 2048]),
            ],
            b"comment with fake PK\x05\x06 signature inside",
        );
        assert!(validate_app_zip(&with_comment).is_ok());
        let tmp = TempDir::new("dd-zip");
        let dest = tmp.path().join("out");
        extract_app_zip(&with_comment, &dest).unwrap();
        assert_eq!(
            std::fs::read(dest.join("AetherClash.exe")).unwrap(),
            b"MZ-deflated-exe"
        );
        assert_eq!(
            std::fs::read(dest.join("data/geoip.metadb")).unwrap(),
            vec![7u8; 2048]
        );

        // __MACOSX / .DS_Store junk alongside a wrapper directory must be ignored.
        let mac_zip = build_stored_zip(&[
            ("__MACOSX/._AetherClash.exe", b"junk"),
            ("__MACOSX/AetherClash/._foo", b"junk"),
            ("AetherClash/AetherClash.exe", b"MZmain"),
            ("AetherClash/.DS_Store", b"junk"),
        ]);
        assert!(validate_app_zip(&mac_zip).is_ok());
        let mac_dest = tmp.path().join("mac-out");
        extract_app_zip(&mac_zip, &mac_dest).unwrap();
        assert!(resolve_payload_dir(&mac_dest)
            .unwrap()
            .join("AetherClash.exe")
            .is_file());
        assert!(!mac_dest.join("__MACOSX").exists());
    }

    #[test]
    fn prepare_staging_and_script_preserves_data_and_owner() {
        let base = TempDir::new("prep-stage");
        let install_dir = base.path().join("install");
        let updates_dir = base.path().join("updates");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::create_dir_all(&updates_dir).unwrap();
        std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-old").unwrap();

        let zip_bytes = build_stored_zip(&[
            ("AetherClash.exe", b"MZ-new"),
            ("aether-service.exe", b"MZ-svc"),
        ]);
        let zip_path = updates_dir.join("AetherClash-0.2.0.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let (stage_dir, payload_dir, script_path) =
            prepare_staging_and_script(&zip_path, &install_dir, &updates_dir, 999999).unwrap();
        assert!(payload_dir.join("AetherClash.exe").is_file());
        let raw = std::fs::read(&script_path).unwrap();
        assert!(
            raw.starts_with(&[0xEF, 0xBB, 0xBF]),
            "script should be UTF-8 with BOM for PS 5.1"
        );
        let script = String::from_utf8(raw[3..].to_vec()).unwrap();
        assert!(script.contains("aether-service.owner"));
        assert!(script.contains("$item.Name -ieq 'data'"));
        assert!(script.contains("AetherClash.exe"));
        assert!(
            script.contains("geoip.metadb")
                && script.contains("ASN.mmdb")
                && script.contains("Country.mmdb")
        );

        let _ = std::fs::remove_dir_all(&stage_dir);
        let _ = std::fs::remove_file(&script_path);
    }

    mod apply_script_tests {
        use super::*;
        use std::io::Read as IoRead;
        use std::net::{TcpListener, TcpStream};
        use std::sync::atomic::{AtomicUsize, Ordering as AOrdering};

        fn run_ps(script: &Path, args: &[&str]) -> std::process::Output {
            Command::new("powershell.exe")
                .arg("-NoProfile")
                .arg("-ExecutionPolicy")
                .arg("Bypass")
                .arg("-File")
                .arg(script)
                .args(args)
                .output()
                .expect("run powershell")
        }

        fn read_result(updates_dir: &Path) -> serde_json::Value {
            let raw = std::fs::read_to_string(updates_dir.join("apply-result.json"))
                .expect("apply-result.json should exist");
            serde_json::from_str(&raw).expect("valid result json")
        }

        fn payload_zip() -> Vec<u8> {
            let geo = vec![b'G'; 2048];
            build_stored_zip(&[
                ("AetherClash.exe", b"MZ-NEW-APP"),
                ("aether-service.exe", b"MZ-NEW-SVC"),
                ("LICENSE", b"MIT-NEW"),
                ("data/geoip.metadb", &geo),
                ("data/geosite.dat", &geo),
                ("data/geoip.dat", &geo),
                ("data/Country.mmdb", &geo),
                ("data/ASN.mmdb", &geo),
                ("aether-service.owner", b"WRONG-OWNER"),
                ("data/app_prefs.json", b"{\"evil\":true}"),
                ("data/profiles.json", b"{\"evil\":true}"),
                ("data/cores/v1.20.0/mihomo.exe", b"MZ-NEW-CORE"),
                (
                    "data/cores/v1.20.0/manifest.json",
                    b"{\"version\":\"v1.20.0\"}",
                ),
            ])
        }

        #[test]
        #[cfg(windows)]
        fn script_updates_exes_geo_and_cores_preserves_owner_and_user_data() {
            let base = TempDir::new("apply-ok");
            let install_dir = base.path().join("install");
            let data_root = base.path().join("AppData-AetherClash");
            let updates_dir = data_root.join("updates");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(data_root.join("cores/v1.19.35")).unwrap();
            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-OLD-APP").unwrap();
            std::fs::write(install_dir.join("aether-service.exe"), b"MZ-OLD-SVC").unwrap();
            std::fs::write(install_dir.join("aether-service.owner"), b"S-1-5-21-OWNER").unwrap();
            std::fs::write(data_root.join("app_prefs.json"), b"{\"user\":\"prefs\"}").unwrap();
            std::fs::write(data_root.join("profiles.json"), b"{\"user\":\"profiles\"}").unwrap();
            std::fs::write(
                data_root.join("traffic_stats.json"),
                b"{\"user\":\"stats\"}",
            )
            .unwrap();
            std::fs::write(data_root.join("geoip.metadb"), vec![0u8; 2048]).unwrap();
            std::fs::write(data_root.join("cores/v1.19.35/mihomo.exe"), b"MZ-OLD-CORE").unwrap();

            let zip_path = updates_dir.join("AetherClash-0.2.0.zip");
            std::fs::create_dir_all(&updates_dir).unwrap();
            std::fs::write(&zip_path, payload_zip()).unwrap();

            let (stage_dir, _payload, script) = prepare_staging_and_script_with_data(
                &zip_path,
                &install_dir,
                &data_root,
                &updates_dir,
                999999,
                Some("0.2.0"),
            )
            .unwrap();

            let out = run_ps(&script, &["-WaitTimeoutSeconds", "3", "-SkipRelaunch"]);
            assert!(
                out.status.success(),
                "script failed: {}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );

            assert_eq!(
                std::fs::read(install_dir.join("AetherClash.exe")).unwrap(),
                b"MZ-NEW-APP"
            );
            assert_eq!(
                std::fs::read(install_dir.join("aether-service.exe")).unwrap(),
                b"MZ-NEW-SVC"
            );
            assert_eq!(
                std::fs::read(install_dir.join("aether-service.owner")).unwrap(),
                b"S-1-5-21-OWNER"
            );
            assert_eq!(
                std::fs::read(data_root.join("app_prefs.json")).unwrap(),
                b"{\"user\":\"prefs\"}"
            );
            assert_eq!(
                std::fs::read(data_root.join("profiles.json")).unwrap(),
                b"{\"user\":\"profiles\"}"
            );
            assert_eq!(
                std::fs::read(data_root.join("traffic_stats.json")).unwrap(),
                b"{\"user\":\"stats\"}"
            );
            for g in [
                "geoip.metadb",
                "geosite.dat",
                "geoip.dat",
                "Country.mmdb",
                "ASN.mmdb",
            ] {
                assert_eq!(
                    std::fs::read(data_root.join(g)).unwrap(),
                    vec![b'G'; 2048],
                    "missing geo {g}"
                );
            }
            assert_eq!(
                std::fs::read(data_root.join("cores/v1.20.0/mihomo.exe")).unwrap(),
                b"MZ-NEW-CORE"
            );
            assert_eq!(
                std::fs::read(data_root.join("cores/v1.19.35/mihomo.exe")).unwrap(),
                b"MZ-OLD-CORE"
            );
            assert!(!install_dir.join("data/cores").exists());

            assert!(!zip_path.exists(), "zip should be removed after success");
            assert!(
                !stage_dir.exists(),
                "stage dir should be removed after success"
            );
            assert!(!install_dir.join(".aether-update-backup").exists());
            assert!(!script.exists(), "script should self-delete");

            let res = read_result(&updates_dir);
            assert_eq!(res["status"], "ok");
            let upd = AppUpdater::new(data_root.clone(), install_dir.clone());
            let snap = upd.snapshot();
            assert_eq!(snap.status, "idle", "unexpected error: {}", snap.error);
            assert!(!updates_dir.join("apply-result.json").exists());
        }

        #[cfg(windows)]
        fn short_path(p: &Path) -> PathBuf {
            use std::os::windows::ffi::{OsStrExt, OsStringExt};
            #[link(name = "kernel32")]
            extern "system" {
                fn GetShortPathNameW(
                    lpsz_long_path: *const u16,
                    lpsz_short_path: *mut u16,
                    cch_buffer: u32,
                ) -> u32;
            }
            let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
            let len = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
            assert!(len > 0, "GetShortPathNameW failed for {}", p.display());
            let mut buf = vec![0u16; len as usize];
            let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), len) };
            assert!(written > 0 && written <= len);
            PathBuf::from(std::ffi::OsString::from_wide(&buf[..written as usize]))
        }

        #[test]
        #[cfg(windows)]
        fn script_with_8dot3_short_paths_places_cores_and_subdirs_correctly() {
            let base = TempDir::new("apply-83");
            let outer = base.path().join("a83-long-parent");
            let install_long = outer.join("install-long-dir");
            let data_long = outer.join("data-long-root");
            let updates_long = outer.join("updates-long-dir");
            std::fs::create_dir_all(&install_long).unwrap();
            std::fs::create_dir_all(data_long.join("cores/v1.19.35")).unwrap();
            std::fs::create_dir_all(&updates_long).unwrap();
            std::fs::write(install_long.join("AetherClash.exe"), b"MZ-OLD-APP").unwrap();
            std::fs::write(install_long.join("aether-service.owner"), b"S-1-5-21-OWNER").unwrap();
            std::fs::write(data_long.join("app_prefs.json"), b"{\"user\":\"prefs\"}").unwrap();
            std::fs::write(data_long.join("cores/v1.19.35/mihomo.exe"), b"MZ-OLD-CORE").unwrap();

            let geo = vec![b'G'; 2048];
            let zip_bytes = build_stored_zip(&[
                ("AetherClash.exe", b"MZ-NEW-APP"),
                ("resources/sub directory/nested.bin", b"NESTED-PAYLOAD"),
                ("data/geoip.metadb", &geo),
                ("data/cores/v1.20.0/mihomo.exe", b"MZ-NEW-CORE"),
                (
                    "data/cores/v1.20.0/manifest.json",
                    b"{\"version\":\"v1.20.0\"}",
                ),
            ]);
            let zip_long = updates_long.join("AetherClash-0.3.0.zip");
            std::fs::write(&zip_long, &zip_bytes).unwrap();

            // Pass 8.3 short paths (as when TEMP contains RUNNER~1) to every root.
            let install_short = short_path(&install_long);
            let data_short = short_path(&data_long);
            let updates_short = short_path(&updates_long);
            let zip_short = short_path(&zip_long);

            let (_stage_dir, _payload, script) = prepare_staging_and_script_with_data(
                &zip_short,
                &install_short,
                &data_short,
                &updates_short,
                999999,
                Some("0.3.0"),
            )
            .unwrap();

            let out = run_ps(&script, &["-WaitTimeoutSeconds", "3", "-SkipRelaunch"]);
            let diag =
                std::fs::read_to_string(updates_long.join("apply-result.json")).unwrap_or_default();
            let log = std::fs::read_to_string(updates_long.join("update.log")).unwrap_or_default();
            assert!(
                out.status.success(),
                "script failed under 8.3 paths: {}\n{}\n{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr),
                diag,
                log
            );

            assert_eq!(
                std::fs::read(install_long.join("AetherClash.exe")).unwrap(),
                b"MZ-NEW-APP"
            );
            assert_eq!(
                std::fs::read(install_long.join("aether-service.owner")).unwrap(),
                b"S-1-5-21-OWNER"
            );
            assert_eq!(
                std::fs::read(install_long.join("resources/sub directory/nested.bin")).unwrap(),
                b"NESTED-PAYLOAD"
            );
            assert_eq!(
                std::fs::read(data_long.join("app_prefs.json")).unwrap(),
                b"{\"user\":\"prefs\"}"
            );
            assert_eq!(std::fs::read(data_long.join("geoip.metadb")).unwrap(), geo);
            assert_eq!(
                std::fs::read(data_long.join("cores/v1.20.0/mihomo.exe")).unwrap(),
                b"MZ-NEW-CORE"
            );
            assert_eq!(
                std::fs::read(data_long.join("cores/v1.20.0/manifest.json")).unwrap(),
                b"{\"version\":\"v1.20.0\"}"
            );
            assert_eq!(
                std::fs::read(data_long.join("cores/v1.19.35/mihomo.exe")).unwrap(),
                b"MZ-OLD-CORE"
            );
            assert!(!install_long.join("data").exists());

            // No mangled relative directories may be created beside the real cores.
            let mut core_dirs: Vec<String> = std::fs::read_dir(data_long.join("cores"))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            core_dirs.sort();
            assert_eq!(core_dirs, vec!["v1.19.35", "v1.20.0"]);
            let mut data_entries: Vec<String> = std::fs::read_dir(&data_long)
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            data_entries.sort();
            assert_eq!(
                data_entries,
                vec!["app_prefs.json", "cores", "geoip.metadb"]
            );

            let res = read_result(&updates_long);
            assert_eq!(res["status"], "ok");
            assert!(!zip_long.exists(), "zip should be removed after success");
            assert!(!script.exists(), "script should self-delete");
        }

        #[cfg(windows)]
        mod win_lock {
            use std::ffi::c_void;
            use std::path::Path;
            #[link(name = "kernel32")]
            extern "system" {
                fn CreateFileW(
                    name: *const u16,
                    access: u32,
                    share: u32,
                    sa: *mut c_void,
                    disp: u32,
                    flags: u32,
                    tmpl: *mut c_void,
                ) -> *mut c_void;
                fn CloseHandle(h: *mut c_void) -> i32;
            }

            pub fn open_exclusive(path: &Path) -> *mut c_void {
                use std::os::windows::ffi::OsStrExt;
                let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
                let h = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        0x8000_0000,
                        0x1,
                        std::ptr::null_mut(),
                        3,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                assert_ne!(h as isize, -1, "CreateFileW failed");
                h
            }
            pub unsafe fn close(h: *mut c_void) {
                CloseHandle(h);
            }
        }

        #[test]
        #[cfg(windows)]
        fn script_rolls_back_all_files_and_keeps_zip_on_partial_failure() {
            let base = TempDir::new("apply-rb");
            let install_dir = base.path().join("install");
            let data_root = install_dir.join("data");
            let updates_dir = data_root.join("updates");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(&updates_dir).unwrap();

            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-OLD-APP").unwrap();
            std::fs::write(install_dir.join("a-first.dll"), b"OLD-DLL").unwrap();
            let locked_dst = install_dir.join("z-locked.bin");
            std::fs::write(&locked_dst, b"OLD-LOCKED").unwrap();
            std::fs::write(data_root.join("app_prefs.json"), b"{\"keep\":1}").unwrap();
            std::fs::write(data_root.join("geoip.metadb"), vec![9u8; 2048]).unwrap();

            let zip_path = updates_dir.join("AetherClash-0.2.0.zip");
            let zip_bytes = build_stored_zip(&[
                ("AetherClash.exe", b"MZ-NEW-APP"),
                ("a-first.dll", b"NEW-DLL"),
                ("z-locked.bin", b"NEW-LOCKED"),
                ("brand-new-file.txt", b"BRAND-NEW"),
                ("data/geoip.metadb", &[b'G'; 2048]),
            ]);
            std::fs::write(&zip_path, &zip_bytes).unwrap();

            let handle = win_lock::open_exclusive(&locked_dst);
            let (stage_dir, _p, script) = prepare_staging_and_script_with_data(
                &zip_path,
                &install_dir,
                &data_root,
                &updates_dir,
                999999,
                Some("0.2.0"),
            )
            .unwrap();

            let out = run_ps(&script, &["-WaitTimeoutSeconds", "2", "-SkipRelaunch"]);
            unsafe { win_lock::close(handle) };

            assert!(
                !out.status.success(),
                "script must exit non-zero on failure"
            );
            assert_eq!(
                std::fs::read(install_dir.join("AetherClash.exe")).unwrap(),
                b"MZ-OLD-APP"
            );
            assert_eq!(
                std::fs::read(install_dir.join("a-first.dll")).unwrap(),
                b"OLD-DLL"
            );
            assert_eq!(std::fs::read(&locked_dst).unwrap(), b"OLD-LOCKED");
            assert_eq!(
                std::fs::read(data_root.join("app_prefs.json")).unwrap(),
                b"{\"keep\":1}"
            );
            assert_eq!(
                std::fs::read(data_root.join("geoip.metadb")).unwrap(),
                vec![9u8; 2048]
            );
            assert!(
                !install_dir.join("brand-new-file.txt").exists(),
                "newly added file must be rolled back"
            );
            assert!(
                !install_dir.join(".aether-update-backup").exists(),
                "clean rollback removes backups"
            );
            assert!(zip_path.exists(), "zip must be kept on failure for retry");
            assert!(!stage_dir.exists(), "stage cleaned on failure");

            let res = read_result(&updates_dir);
            assert_eq!(res["status"], "rolled_back");

            let upd = AppUpdater::new(data_root.clone(), install_dir.clone());
            let snap = upd.snapshot();
            assert_eq!(snap.status, "error");
            assert!(!snap.error.is_empty());
            assert!(
                !updates_dir.join("apply-result.json").exists(),
                "result consumed once"
            );

            let (_s2, _p2, script2) = prepare_staging_and_script_with_data(
                &zip_path,
                &install_dir,
                &data_root,
                &updates_dir,
                999999,
                Some("0.2.0"),
            )
            .unwrap();
            let out2 = run_ps(&script2, &["-WaitTimeoutSeconds", "2", "-SkipRelaunch"]);
            assert!(
                out2.status.success(),
                "retry failed: {}",
                String::from_utf8_lossy(&out2.stderr)
            );
            assert_eq!(
                std::fs::read(install_dir.join("AetherClash.exe")).unwrap(),
                b"MZ-NEW-APP"
            );
            assert_eq!(
                std::fs::read(install_dir.join("a-first.dll")).unwrap(),
                b"NEW-DLL"
            );
            assert_eq!(std::fs::read(&locked_dst).unwrap(), b"NEW-LOCKED");
            assert!(!zip_path.exists());
        }

        #[test]
        #[cfg(windows)]
        fn script_aborts_without_touching_files_when_process_still_running() {
            let base = TempDir::new("apply-busy");
            let install_dir = base.path().join("install");
            let data_root = base.path().join("data");
            let updates_dir = data_root.join("updates");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(&updates_dir).unwrap();
            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-OLD-APP").unwrap();

            let zip_path = updates_dir.join("AetherClash-0.2.0.zip");
            std::fs::write(&zip_path, payload_zip()).unwrap();

            let mut sleeper = Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 30"])
                .spawn()
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(400));

            let (stage_dir, _p, script) = prepare_staging_and_script_with_data(
                &zip_path,
                &install_dir,
                &data_root,
                &updates_dir,
                sleeper.id(),
                Some("0.2.0"),
            )
            .unwrap();
            let out = run_ps(&script, &["-WaitTimeoutSeconds", "1", "-SkipRelaunch"]);
            let _ = sleeper.kill();
            let _ = sleeper.wait();

            assert_eq!(out.status.code(), Some(3), "expected abort exit code 3");
            assert_eq!(
                std::fs::read(install_dir.join("AetherClash.exe")).unwrap(),
                b"MZ-OLD-APP"
            );
            assert!(!install_dir.join("aether-service.exe").exists());
            assert!(!data_root.join("geoip.metadb").exists());
            assert!(zip_path.exists(), "zip kept when aborted");
            assert!(!stage_dir.exists(), "stage cleaned when aborted");

            let upd = AppUpdater::new(data_root.clone(), install_dir.clone());
            let snap = upd.snapshot();
            assert_eq!(snap.status, "error");
            assert!(snap.message.contains("aborted") || snap.message.contains("未修改"));
        }

        #[test]
        fn interrupted_journal_recovery_restores_original_files_on_startup() {
            let base = TempDir::new("journal-rec");
            let install_dir = base.path().join("install");
            let data_root = base.path().join("data");
            let updates_dir = data_root.join("updates");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(&updates_dir).unwrap();

            let a = install_dir.join("a.dll");
            let b_new = install_dir.join("sub").join("new.dll");
            std::fs::write(&a, b"PARTIAL-NEW-A").unwrap();
            let a_bak = install_dir.join(".aether-txn-test-0.bak");
            std::fs::write(&a_bak, b"ORIGINAL-A").unwrap();
            std::fs::create_dir_all(b_new.parent().unwrap()).unwrap();
            std::fs::write(&b_new, b"NEW-B").unwrap();

            let c_pending = install_dir.join("c.dll");
            std::fs::write(&c_pending, b"ORIGINAL-C").unwrap();

            let j = serde_json::json!({
                "state": "in_progress",
                "entries": [
                    {
                        "src": "s1", "dst": a, "bak": a_bak,
                        "tmp": install_dir.join(".aether-new-test-0.tmp"),
                        "existed": true, "origHash": sha256_hex(b"ORIGINAL-A"),
                        "state": "applying"
                    },
                    {
                        "src": "s2", "dst": b_new, "bak": install_dir.join(".aether-txn-test-1.bak"),
                        "tmp": install_dir.join(".aether-new-test-1.tmp"),
                        "existed": false, "origHash": "",
                        "state": "applied"
                    },
                    {
                        "src": "s3", "dst": c_pending, "bak": install_dir.join(".aether-txn-test-2.bak"),
                        "tmp": install_dir.join(".aether-new-test-2.tmp"),
                        "existed": true, "origHash": sha256_hex(b"ORIGINAL-C"),
                        "state": "pending"
                    }
                ]
            });
            let journal_path = install_dir
                .join(".aether-update-backup")
                .join("journal.json");
            std::fs::create_dir_all(journal_path.parent().unwrap()).unwrap();
            std::fs::write(&journal_path, serde_json::to_vec(&j).unwrap()).unwrap();

            let upd = AppUpdater::new(data_root.clone(), install_dir.clone());
            let snap = upd.snapshot();
            assert_eq!(snap.status, "error");
            assert_eq!(std::fs::read(&a).unwrap(), b"ORIGINAL-A");
            assert!(
                !b_new.exists(),
                "new file added by interrupted update must be removed"
            );
            assert_eq!(std::fs::read(&c_pending).unwrap(), b"ORIGINAL-C");
            assert!(!journal_path.exists());
            assert!(!install_dir.join(".aether-update-backup").exists());
        }

        #[test]
        fn recovery_failure_is_reported_as_err_and_blocks_install() {
            let base = TempDir::new("journal-fail");
            let install_dir = base.path().join("install");
            let data_root = base.path().join("data");
            let updates_dir = data_root.join("updates");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::create_dir_all(&updates_dir).unwrap();
            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-NEW-APP").unwrap();
            let missing_dst = install_dir.join("gone.exe");

            let j = serde_json::json!({
                "state": "in_progress",
                "entries": [{
                    "src": "s", "dst": missing_dst, "bak": install_dir.join(".aether-txn-missing-0.bak"),
                    "existed": true, "origHash": sha256_hex(b"ORIG"), "state": "applied"
                }]
            });
            std::fs::write(
                updates_dir.join("apply-journal.json"),
                serde_json::to_vec(&j).unwrap(),
            )
            .unwrap();

            let err = recover_previous_update(&updates_dir, &install_dir, &data_root).unwrap_err();
            assert!(err.contains("未能完成"), "unexpected err: {err}");
            assert!(updates_dir.join("apply-journal.json").exists());
        }

        fn handle_http_conn(
            stream: &mut TcpStream,
            handler: &dyn Fn(&str) -> (u16, &'static str, Vec<u8>),
        ) {
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(3)))
                .ok();
            stream
                .set_write_timeout(Some(std::time::Duration::from_secs(3)))
                .ok();
            let mut buf = Vec::new();
            let mut tmp = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match stream.read(&mut tmp) {
                    Ok(0) | Err(_) => return,
                    Ok(n) => buf.extend_from_slice(&tmp[..n]),
                }
            }
            let req = String::from_utf8_lossy(&buf);
            let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
            let (status, ctype, body) = handler(&path);
            let reason = match status {
                200 => "OK",
                404 => "Not Found",
                _ => "Error",
            };
            let hdr = format!("HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            if stream.write_all(hdr.as_bytes()).is_err() {
                return;
            }
            for chunk in body.chunks(8192) {
                if stream.write_all(chunk).is_err() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(3));
            }
        }

        fn spawn_loopback_server(
            f: impl Fn(&str, std::net::SocketAddr) -> (u16, &'static str, Vec<u8>)
                + Send
                + Sync
                + 'static,
        ) -> (std::net::SocketAddr, Arc<AtomicBool>) {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_c = Arc::clone(&stop);
            let f = Arc::new(f);
            std::thread::spawn(move || {
                while !stop_c.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let fc = Arc::clone(&f);
                            std::thread::spawn(move || {
                                handle_http_conn(&mut stream, &|p| fc(p, addr));
                            });
                        }
                        Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
                    }
                }
            });
            (addr, stop)
        }

        fn make_loopback_updater(
            base: &TempDir,
            manifest_url: String,
            api_url: String,
        ) -> Arc<AppUpdater> {
            let install_dir = base.path().join("install");
            let data_root = base.path().join("data");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-EXISTING").unwrap();
            let mut u = AppUpdater::build(data_root, install_dir, true);
            u.manifest_url = manifest_url;
            u.api_latest_url = api_url;
            Arc::new(u)
        }

        #[test]
        fn manifest_without_sha256_falls_back_to_sums_and_fails_closed_without_sums() {
            let zip = build_stored_zip(&[("AetherClash.exe", b"MZ-new-app")]);
            let zip_hash = sha256_hex(&zip);
            let zip_hash_c = zip_hash.clone();
            let zip_c = zip.clone();

            let (addr_ok, stop_ok) = spawn_loopback_server(move |path, addr| match path {
                "/latest.json" => {
                    let body = format!(
                        r#"{{"version":"9.9.9","tag":"v9.9.9","downloadUrl":"http://{addr}/pkg.zip","assetName":"AetherClash-win-x64.zip"}}"#
                    );
                    (200, "application/json", body.into_bytes())
                }
                "/pkg.zip" => (200, "application/octet-stream", zip_c.clone()),
                "/SHA256SUMS.txt" => (
                    200,
                    "text/plain",
                    format!("{zip_hash_c}  *AetherClash-win-x64.zip\r\n").into_bytes(),
                ),
                _ => (404, "text/plain", Vec::new()),
            });

            let base = TempDir::new("sums-fb");
            let u = make_loopback_updater(
                &base,
                format!("http://{addr_ok}/latest.json"),
                format!("http://{addr_ok}/api"),
            );
            let snap = u.check_for_updates(None);
            assert_eq!(
                snap.status, "available",
                "err={} msg={}",
                snap.error, snap.message
            );
            assert_eq!(snap.expected_sha256, zip_hash);
            stop_ok.store(true, Ordering::SeqCst);

            let (addr_bad, stop_bad) = spawn_loopback_server(|path, addr| {
                match path {
                "/latest.json" => (
                    200,
                    "application/json",
                    format!(r#"{{"version":"9.9.9","tag":"v9.9.9","downloadUrl":"http://{addr}/pkg.zip","assetName":"AetherClash-win-x64.zip","sha256":"not-a-hash"}}"#).into_bytes(),
                ),
                _ => (404, "text/plain", Vec::new()),
            }
            });
            let base2 = TempDir::new("no-sums");
            let u2 = make_loopback_updater(
                &base2,
                format!("http://{addr_bad}/latest.json"),
                format!("http://{addr_bad}/api"),
            );
            let snap2 = u2.check_for_updates(None);
            assert_eq!(
                snap2.status, "error",
                "missing sha256 must fail closed, got: {snap2:?}"
            );
            assert!(snap2.error.contains("SHA-256"));
            stop_bad.store(true, Ordering::SeqCst);
        }

        #[test]
        fn cancel_mid_download_then_immediate_retry_succeeds_without_stale_overwrite() {
            let zip = build_stored_zip(&[("AetherClash.exe", &vec![b'M'; 256 * 1024])]);
            let zip_hash = sha256_hex(&zip);
            let zip_hash_c = zip_hash.clone();
            let zip_c2 = zip.clone();

            let pkg_hits = Arc::new(AtomicUsize::new(0));
            let pkg_hits_c = Arc::clone(&pkg_hits);
            let (addr, stop) = spawn_loopback_server(move |path, addr| {
                match path {
                "/latest.json" => (
                    200,
                    "application/json",
                    format!(r#"{{"version":"9.9.9","tag":"v9.9.9","downloadUrl":"http://{addr}/pkg.zip","assetName":"AetherClash-win-x64.zip","sha256":"{zip_hash_c}"}}"#).into_bytes(),
                ),
                "/pkg.zip" => {
                    let n = pkg_hits_c.fetch_add(1, AOrdering::SeqCst);
                    if n == 0 {
                        (200, "application/octet-stream", vec![0u8; 24 * 1024 * 1024])
                    } else {
                        (200, "application/octet-stream", zip_c2.clone())
                    }
                }
                _ => (404, "text/plain", Vec::new()),
            }
            });

            let base = TempDir::new("cancel-retry");
            let u = make_loopback_updater(
                &base,
                format!("http://{addr}/latest.json"),
                format!("http://{addr}/api"),
            );
            let checked = u.check_for_updates(None);
            assert_eq!(checked.status, "available", "{}", checked.error);

            u.start_download(None).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(80));
            let cancelled = u.cancel_download();
            assert_eq!(cancelled.status, "available");
            assert!(cancelled.error.is_empty());

            let retry = u.start_download(None).unwrap();
            assert_eq!(retry.status, "downloading");

            let checked_during = u.check_for_updates(None);
            assert_eq!(checked_during.status, "downloading");

            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
            let final_snap = loop {
                let snap = u.snapshot();
                if snap.status == "ready"
                    || snap.status == "error"
                    || std::time::Instant::now() > deadline
                {
                    break snap;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            };
            assert_eq!(
                final_snap.status, "ready",
                "err={} msg={}",
                final_snap.error, final_snap.message
            );
            assert_eq!(final_snap.verified_sha256, zip_hash);

            std::thread::sleep(std::time::Duration::from_millis(600));
            let after = u.snapshot();
            assert_eq!(after.status, "ready");
            assert_eq!(after.verified_sha256, zip_hash);
            assert_eq!(pkg_hits.load(AOrdering::SeqCst), 2);

            let leftovers: Vec<_> = std::fs::read_dir(base.path().join("data/updates"))
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| e.file_name().to_string_lossy().contains(".part"))
                .collect();
            assert!(leftovers.is_empty(), "leftover .part files: {leftovers:?}");

            stop.store(true, Ordering::SeqCst);
        }

        #[test]
        #[cfg(windows)]
        fn concurrent_apply_update_spawns_only_once_and_blocks_check_and_download() {
            fn list_update_scripts(dir: &Path) -> Vec<PathBuf> {
                std::fs::read_dir(dir)
                    .map(|rd| {
                        rd.filter_map(|e| e.ok())
                            .map(|e| e.path())
                            .filter(|p| {
                                p.file_name().and_then(|s| s.to_str()).is_some_and(|n| {
                                    n.starts_with("apply-update-") && n.ends_with(".ps1")
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }

            let base = TempDir::new("apply-conc");
            let install_dir = base.path().join("install");
            let data_root = base.path().join("data");
            std::fs::create_dir_all(&install_dir).unwrap();
            std::fs::write(install_dir.join("AetherClash.exe"), b"MZ-OLD").unwrap();
            let zip = payload_zip();
            let zip_hash = sha256_hex(&zip);
            let zip_len = zip.len() as u64;

            let u = Arc::new(AppUpdater::build(
                data_root.clone(),
                install_dir.clone(),
                false,
            ));
            {
                let mut s = u.lock_state();
                s.status = "ready".to_string();
                s.latest_version = "9.9.9".to_string();
                s.expected_sha256 = zip_hash;
                s.expected_size = zip_len;
                std::fs::create_dir_all(&u.updates_dir).unwrap();
                let zp = u.updates_dir.join("AetherClash-9.9.9.zip");
                std::fs::write(&zp, &zip).unwrap();
                s.downloaded_file_path = Some(zp);
            }

            let before_scripts: std::collections::HashSet<PathBuf> =
                list_update_scripts(&u.updates_dir).into_iter().collect();

            let mut handles = Vec::new();
            for _ in 0..6 {
                let uc = Arc::clone(&u);
                handles.push(std::thread::spawn(move || uc.apply_update()));
            }
            for h in handles {
                let snap = h.join().unwrap().expect("apply should succeed");
                assert_eq!(snap.status, "applying");
            }

            let new_scripts: Vec<PathBuf> = list_update_scripts(&u.updates_dir)
                .into_iter()
                .filter(|p| !before_scripts.contains(p))
                .collect();
            assert_eq!(
                new_scripts.len(),
                1,
                "expected exactly 1 apply script, got {new_scripts:?}"
            );

            let stage_count = std::fs::read_dir(&u.updates_dir)
                .unwrap()
                .filter_map(|e| e.ok())
                .filter(|e| {
                    e.file_name().to_string_lossy().starts_with("stage-") && e.path().is_dir()
                })
                .count();
            assert_eq!(
                stage_count, 1,
                "concurrent apply_update staged {stage_count} times instead of 1"
            );

            let chk = u.check_for_updates(None);
            assert_eq!(chk.status, "applying");
            assert!(u.start_download(None).is_err());
            assert_eq!(u.snapshot().status, "applying");
            assert_eq!(
                std::fs::read(install_dir.join("AetherClash.exe")).unwrap(),
                b"MZ-OLD"
            );

            let script_name = new_scripts[0]
                .file_name()
                .unwrap()
                .to_string_lossy()
                .replace('\\', "'");
            let parent_dir = u.updates_dir.to_string_lossy().replace('\\', "'");
            let filter = format!(
                "Get-CimInstance Win32_Process -Filter \"Name='powershell.exe'\" | Where-Object {{ $_.ProcessId -ne $PID -and $_.CommandLine -like '*{script_name}*' -and $_.CommandLine -like '*{parent_dir}*' }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"
            );
            let _ = Command::new("powershell.exe")
                .args(["-NoProfile", "-Command", &filter])
                .output();
            std::thread::sleep(std::time::Duration::from_millis(300));
            let _ = std::fs::remove_file(&new_scripts[0]);
        }
    }
}
