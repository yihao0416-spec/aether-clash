//! Desktop app self-updater modeled on ChorusCode's `UpdateService`.
//!
//! * Checks GitHub Releases (`latest.json` first, falling back to the Releases
//!   API + `SHA256SUMS.txt`).
//! * Downloads the Windows zip archive with streaming progress, verifies
//!   SHA-256 and validates ZIP entry safety (no path traversal, contains
//!   `AetherClash.exe`).
//! * Stages the extracted payload and launches a hidden PowerShell apply script
//!   that waits for the current PID to exit, overwrites binaries while
//!   preserving `data/` and `aether-service.owner`, cleans up temporary files,
//!   and relaunches `AetherClash.exe`.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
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
const APP_EXE_NAME: &str = "AetherClash.exe";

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
}

pub struct AppUpdater {
    updates_dir: PathBuf,
    install_dir: PathBuf,
    current_version: String,
    manifest_url: String,
    api_latest_url: String,
    state: Mutex<UpdaterInner>,
    cancel_flag: Arc<AtomicBool>,
}

impl AppUpdater {
    pub fn new(data_root: PathBuf, install_dir: PathBuf) -> Self {
        let current_version = env!("CARGO_PKG_VERSION").trim().trim_start_matches(['v', 'V']).to_string();
        let (can_auto_update, reason) = inspect_install_capability(&install_dir);
        let updates_dir = data_root.join("updates");
        Self {
            updates_dir,
            install_dir,
            current_version,
            manifest_url: DEFAULT_MANIFEST_URL.to_string(),
            api_latest_url: DEFAULT_API_LATEST_URL.to_string(),
            state: Mutex::new(UpdaterInner {
                status: "idle".to_string(),
                latest_version: String::new(),
                tag: String::new(),
                published_at: String::new(),
                release_notes: String::new(),
                highlights: None,
                release_url: String::new(),
                asset_name: String::new(),
                download_url: String::new(),
                expected_sha256: String::new(),
                verified_sha256: String::new(),
                downloaded_file_path: None,
                downloaded_bytes: 0,
                total_bytes: 0,
                percent: 0,
                error: String::new(),
                checked_at: String::new(),
                message: String::new(),
                can_auto_update,
                blocked_reason: reason.unwrap_or_default(),
            }),
            cancel_flag: Arc::new(AtomicBool::new(false)),
        }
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

    pub fn check_for_updates(&self, proxy: Option<&str>) -> AppUpdateSnapshot {
        {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if s.status == "downloading" || s.status == "applying" {
                return self.snapshot_locked(&s);
            }
            s.status = "checking".to_string();
            s.error.clear();
            s.message = "正在检查 GitHub 最新版本…".to_string();
        }

        let fetched = self.fetch_manifest(proxy);
        let checked_at = now_iso_approx();
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.checked_at = checked_at;

        match fetched {
            Ok(None) => {
                s.status = "up_to_date".to_string();
                s.error.clear();
                s.message = "尚未发布 GitHub Release，当前已是最新版本。".to_string();
            }
            Ok(Some(manifest)) => {
                let is_newer =
                    paths::semver_cmp(&manifest.version, &self.current_version) == std::cmp::Ordering::Greater;
                s.latest_version = manifest.version.clone();
                s.tag = manifest.tag;
                s.published_at = manifest.published_at;
                s.release_notes = manifest.notes;
                s.highlights = manifest.highlights;
                s.release_url = manifest.release_url;
                s.asset_name = manifest.asset_name;
                s.download_url = manifest.download_url;
                s.expected_sha256 = manifest.sha256.clone();
                if manifest.size > 0 {
                    s.total_bytes = manifest.size;
                }
                s.error.clear();

                if !is_newer {
                    s.status = "up_to_date".to_string();
                    s.message = format!("已是最新版本（v{}）", self.current_version);
                } else {
                    let cached_zip = self.updates_dir.join(format!("AetherClash-{}.zip", manifest.version));
                    if let Some(verified) = verify_cached_zip(&cached_zip, &manifest.sha256) {
                        let len = std::fs::metadata(&cached_zip).map(|m| m.len()).unwrap_or(0);
                        s.downloaded_file_path = Some(cached_zip);
                        s.verified_sha256 = verified;
                        s.downloaded_bytes = len;
                        s.total_bytes = len;
                        s.percent = 100;
                        s.status = "ready".to_string();
                        s.message = format!("新版本 v{} 已下载并校验就绪，可立即安装并重启。", manifest.version);
                    } else {
                        s.downloaded_file_path = None;
                        s.verified_sha256.clear();
                        s.downloaded_bytes = 0;
                        s.percent = 0;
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
        self.snapshot_locked(&s)
    }

    pub fn start_download(self: &Arc<Self>, proxy: Option<String>) -> Result<AppUpdateSnapshot, String> {
        let (target_url, target_ver, expected_sha) = {
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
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
            if s.status == "ready"
                && s.downloaded_file_path
                    .as_ref()
                    .is_some_and(|p| p.is_file())
            {
                return Ok(self.snapshot_locked(&s));
            }
            if s.latest_version.is_empty() || s.download_url.is_empty() {
                return Err("请先检查更新获取新版本信息。".to_string());
            }
            if !is_allowed_download_url(&s.download_url, false) {
                return Err(format!(
                    "更新包下载地址不在允许的可信域名范围内：{}",
                    s.download_url
                ));
            }

            s.status = "downloading".to_string();
            s.error.clear();
            s.verified_sha256.clear();
            s.downloaded_bytes = 0;
            s.percent = 0;
            s.message = format!("正在下载 v{}…", s.latest_version);
            (
                s.download_url.clone(),
                s.latest_version.clone(),
                s.expected_sha256.clone(),
            )
        };

        self.cancel_flag.store(false, Ordering::SeqCst);
        let updater = Arc::clone(self);
        std::thread::spawn(move || {
            updater.download_worker(&target_url, &target_ver, &expected_sha, proxy.as_deref());
        });
        Ok(self.snapshot())
    }

    fn download_worker(
        &self,
        url: &str,
        version: &str,
        expected_sha: &str,
        proxy: Option<&str>,
    ) {
        if let Err(e) = std::fs::create_dir_all(&self.updates_dir) {
            self.set_download_error(format!("无法创建更新目录：{e}"));
            return;
        }
        let final_zip = self.updates_dir.join(format!("AetherClash-{version}.zip"));
        let part_path = self.updates_dir.join(format!("AetherClash-{version}.zip.part"));

        let headers = vec![
            ("User-Agent".to_string(), format!("AetherClash/{}", self.current_version)),
            ("Accept".to_string(), "application/octet-stream".to_string()),
        ];

        let mut update_progress = |downloaded: u64, total: u64| -> bool {
            if self.cancel_flag.load(Ordering::SeqCst) {
                return false;
            }
            let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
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
        if resp.is_err() {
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

        let (status, _hdrs, bytes) = match resp {
            Ok(v) => v,
            Err(e) => {
                let _ = std::fs::remove_file(&part_path);
                self.set_download_error(format!("下载更新失败：{e}"));
                return;
            }
        };
        if status != 200 {
            let _ = std::fs::remove_file(&part_path);
            self.set_download_error(format!("下载更新失败：HTTP {status}"));
            return;
        }
        if bytes.is_empty() {
            let _ = std::fs::remove_file(&part_path);
            self.set_download_error("下载更新失败：响应体为空".to_string());
            return;
        }

        let actual_hash = sha256_hex(&bytes);
        let expected_clean = expected_sha.trim().to_ascii_lowercase();
        if !expected_clean.is_empty() && actual_hash != expected_clean {
            let _ = std::fs::remove_file(&part_path);
            let exp_short: String = expected_clean.chars().take(12).collect();
            let act_short: String = actual_hash.chars().take(12).collect();
            self.set_download_error(format!(
                "更新包 SHA-256 校验失败（期望 {exp_short}，实际 {act_short}）"
            ));
            return;
        }

        if let Err(e) = validate_app_zip(&bytes) {
            let _ = std::fs::remove_file(&part_path);
            self.set_download_error(e);
            return;
        }

        if let Err(e) = std::fs::write(&part_path, &bytes) {
            let _ = std::fs::remove_file(&part_path);
            self.set_download_error(format!("写入更新包失败：{e}"));
            return;
        }
        if final_zip.exists() {
            let _ = std::fs::remove_file(&final_zip);
        }
        if let Err(e) = std::fs::rename(&part_path, &final_zip) {
            let _ = std::fs::remove_file(&part_path);
            self.set_download_error(format!("保存更新包失败：{e}"));
            return;
        }

        let total = bytes.len() as u64;
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.downloaded_file_path = Some(final_zip);
        s.verified_sha256 = actual_hash;
        s.downloaded_bytes = total;
        s.total_bytes = total;
        s.percent = 100;
        s.status = "ready".to_string();
        s.error.clear();
        s.message = format!("v{version} 下载并校验完成，点击「立即安装并重启」完成升级。");
    }

    fn set_download_error(&self, msg: String) {
        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.status = "error".to_string();
        s.error = msg.clone();
        s.message = msg;
    }

    pub fn apply_update(&self) -> Result<AppUpdateSnapshot, String> {
        let zip_path = {
            let s = self.state.lock().unwrap_or_else(|p| p.into_inner());
            if !s.can_auto_update {
                return Err(if s.blocked_reason.is_empty() {
                    "当前环境不支持应用内自动安装。".to_string()
                } else {
                    s.blocked_reason.clone()
                });
            }
            if s.status != "ready" {
                return Err("请先下载并校验更新包。".to_string());
            }
            s.downloaded_file_path
                .clone()
                .filter(|p| p.is_file())
                .ok_or_else(|| "更新包文件不存在，请重新下载。".to_string())?
        };

        let (_stage_dir, _payload_dir, script_path) = prepare_staging_and_script(
            &zip_path,
            &self.install_dir,
            &self.updates_dir,
            std::process::id(),
        )?;

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            Command::new("powershell.exe")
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
                .map_err(|e| format!("启动更新脚本失败：{e}"))?;
        }
        #[cfg(not(windows))]
        {
            let _ = script_path;
            return Err("当前平台暂不支持应用内自动替换。".to_string());
        }

        let mut s = self.state.lock().unwrap_or_else(|p| p.into_inner());
        s.status = "applying".to_string();
        s.message = "正在关闭并安装新版本，应用将自动重启…".to_string();
        Ok(self.snapshot_locked(&s))
    }

    fn http_get_with_fallback(
        &self,
        url: &str,
        accept: &str,
        timeout_ms: u32,
        proxy: Option<&str>,
    ) -> Result<(u16, Vec<u8>), String> {
        let headers = vec![
            ("User-Agent".to_string(), format!("AetherClash/{}", self.current_version)),
            ("Accept".to_string(), accept.to_string()),
        ];
        let getter = WinHttpGet;
        let max_body = 8 * 1024 * 1024;
        let should_fallback = |res: &Result<(u16, Vec<(String, String)>, Vec<u8>), String>| {
            matches!(res, Err(_) | Ok((502 | 503 | 504, _, _)))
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
        match self.http_get_with_fallback(&self.manifest_url, "application/json", 8_000, proxy) {
            Ok((200, body)) => {
                let text = String::from_utf8_lossy(&body);
                return parse_latest_json(&text).map(Some);
            }
            Ok((404, _)) => {}
            Ok((status, _)) => return Err(format!("latest.json 返回 HTTP {status}")),
            Err(_) => {
                // Fall through to GitHub Releases API below.
            }
        }

        let (status, body) = self.http_get_with_fallback(
            &self.api_latest_url,
            "application/vnd.github+json",
            8_000,
            proxy,
        )?;
        if status == 404 {
            return Ok(None);
        }
        if status != 200 {
            return Err(format!("GitHub API 返回 HTTP {status}"));
        }
        let text = String::from_utf8_lossy(&body);
        let mut manifest = parse_github_release_api(&text)?;

        if manifest.sha256.is_empty() && !manifest.asset_name.is_empty() {
            if let Ok(sums_url) = find_sha256sums_url(&text) {
                if let Some(url) = sums_url {
                    if is_allowed_download_url(&url, false) {
                        if let Ok((200, sums_body)) =
                            self.http_get_with_fallback(&url, "text/plain", 8_000, proxy)
                        {
                            let sums = String::from_utf8_lossy(&sums_body);
                            if let Some(hash) = parse_sha256sums(&sums, &manifest.asset_name) {
                                manifest.sha256 = hash;
                            }
                        }
                    }
                }
            }
        }
        Ok(Some(manifest))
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
    let host = if let Some(ipv6) = authority.strip_prefix('[') {
        ipv6.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    let host_lower = host.to_ascii_lowercase();
    if allow_loopback && (host_lower == "127.0.0.1" || host_lower == "localhost" || host_lower == "::1") {
        return scheme == "http" || scheme == "https";
    }
    scheme == "https" && ALLOWED_DOWNLOAD_HOSTS.iter().any(|h| *h == host_lower)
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
    Ok(AppUpdateManifest {
        version,
        tag,
        published_at: json_str(&root, "publishedAt"),
        notes,
        release_url: json_str(&root, "releaseUrl"),
        asset_name: json_str(&root, "assetName"),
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

    if let Some(assets) = root.get("assets").and_then(|v| v.as_array()) {
        for asset in assets {
            let name = json_str(asset, "name");
            let dl = json_str(asset, "browser_download_url");
            if name.to_ascii_lowercase().ends_with(".zip")
                && (download_url.is_empty() || name.to_ascii_lowercase().contains("win-x64"))
            {
                asset_name = name;
                download_url = dl;
                size = asset.get("size").and_then(|v| v.as_u64()).unwrap_or(0);
                sha256 = json_str(asset, "digest")
                    .strip_prefix("sha256:")
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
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
            if url.is_empty() { None } else { Some(url) }
        } else {
            None
        }
    }))
}

fn parse_sha256sums(sums: &str, asset_name: &str) -> Option<String> {
    for line in sums.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 2 && parts[parts.len() - 1].trim_start_matches('*').eq_ignore_ascii_case(asset_name) {
            let hash = parts[0].trim().to_ascii_lowercase();
            if hash.len() == 64 && hash.chars().all(|c| c.is_ascii_hexdigit()) {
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

fn verify_cached_zip(zip_path: &Path, expected_sha256: &str) -> Option<String> {
    let bytes = std::fs::read(zip_path).ok()?;
    let actual = sha256_hex(&bytes);
    let expected = expected_sha256.trim().to_ascii_lowercase();
    if !expected.is_empty() && actual != expected {
        return None;
    }
    validate_app_zip(&bytes).ok()?;
    Some(actual)
}

#[derive(Debug, Clone)]
struct AppZipEntry {
    full_name: String,
    method: u16,
    comp_size: usize,
    local_offset: usize,
}

fn parse_zip_entries(zip: &[u8]) -> Result<Vec<AppZipEntry>, String> {
    let eocd = find_eocd(zip).ok_or_else(|| "更新包不是有效的 ZIP 压缩包".to_string())?;
    let count = read_u16(zip, eocd + 10)? as usize;
    let cd_offset = read_u32(zip, eocd + 16)? as usize;
    let mut out = Vec::with_capacity(count);
    let mut cursor = cd_offset;
    for _ in 0..count {
        if read_u32(zip, cursor)? != 0x0201_4b50 {
            return Err("更新包 ZIP 中央目录损坏".to_string());
        }
        let method = read_u16(zip, cursor + 10)?;
        let comp_size = read_u32(zip, cursor + 20)? as usize;
        let name_len = read_u16(zip, cursor + 28)? as usize;
        let extra_len = read_u16(zip, cursor + 30)? as usize;
        let comment_len = read_u16(zip, cursor + 32)? as usize;
        let local_offset = read_u32(zip, cursor + 42)? as usize;
        let name_bytes = zip
            .get(cursor + 46..cursor + 46 + name_len)
            .ok_or_else(|| "更新包 ZIP 条目名被截断".to_string())?;
        let full_name = String::from_utf8_lossy(name_bytes).replace('\\', "/");
        out.push(AppZipEntry {
            full_name,
            method,
            comp_size,
            local_offset,
        });
        cursor += 46 + name_len + extra_len + comment_len;
    }
    Ok(out)
}

fn is_safe_zip_path(name: &str) -> bool {
    if name.is_empty() || name.starts_with('/') || name.contains(':') || name.contains('\0') {
        return false;
    }
    !name.split('/').any(|seg| seg == "..")
}

pub fn validate_app_zip(zip: &[u8]) -> Result<(), String> {
    let entries = parse_zip_entries(zip)?;
    let mut root_exe = false;
    let mut wrapper_dir: Option<String> = None;
    let mut wrapper_exe = false;
    let mut multiple_roots = false;

    for e in &entries {
        if !is_safe_zip_path(&e.full_name) {
            return Err(format!("更新包包含非法或越权路径：{}", e.full_name));
        }
        let parts: Vec<&str> = e.full_name.split('/').filter(|s| !s.is_empty()).collect();
        if parts.len() == 1 && parts[0].eq_ignore_ascii_case(APP_EXE_NAME) {
            root_exe = true;
        } else if parts.len() == 2 && parts[1].eq_ignore_ascii_case(APP_EXE_NAME) {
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
    std::fs::create_dir_all(dest_dir).map_err(|e| format!("创建解压目录失败：{e}"))?;
    for e in &entries {
        if !is_safe_zip_path(&e.full_name) {
            return Err(format!("拒绝解压非法路径：{}", e.full_name));
        }
        let rel = e.full_name.trim_end_matches('/');
        if rel.is_empty() {
            continue;
        }
        let target = dest_dir.join(rel);
        if e.full_name.ends_with('/') {
            std::fs::create_dir_all(&target).map_err(|err| format!("创建目录失败：{err}"))?;
            continue;
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("创建目录失败：{err}"))?;
        }
        let bytes = read_zip_entry(zip, e)?;
        std::fs::write(&target, &bytes).map_err(|err| format!("写入文件失败：{err}"))?;
    }
    Ok(())
}

fn read_zip_entry(zip: &[u8], entry: &AppZipEntry) -> Result<Vec<u8>, String> {
    if entry.comp_size == 0xFFFF_FFFF || entry.local_offset == 0xFFFF_FFFF {
        return Err("不支持 ZIP64 条目".to_string());
    }
    if read_u32(zip, entry.local_offset)? != 0x0403_4b50 {
        return Err("ZIP 本地文件头损坏".to_string());
    }
    let l_name = read_u16(zip, entry.local_offset + 26)? as usize;
    let l_extra = read_u16(zip, entry.local_offset + 28)? as usize;
    let start = entry.local_offset + 30 + l_name + l_extra;
    let data = zip
        .get(start..start + entry.comp_size)
        .ok_or_else(|| "ZIP 条目数据被截断".to_string())?;
    match entry.method {
        0 => Ok(data.to_vec()),
        8 => {
            let mut out = Vec::new();
            let mut dec = flate2::read::DeflateDecoder::new(data);
            dec.read_to_end(&mut out)
                .map_err(|e| format!("解压更新包失败：{e}"))?;
            Ok(out)
        }
        other => Err(format!("不支持的 ZIP 压缩方式：{other}")),
    }
}

fn resolve_payload_dir(stage_dir: &Path) -> Option<PathBuf> {
    if stage_dir.join(APP_EXE_NAME).is_file() {
        return Some(stage_dir.to_path_buf());
    }
    let rd = std::fs::read_dir(stage_dir).ok()?;
    for entry in rd.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_dir() && p.join(APP_EXE_NAME).is_file() {
            return Some(p);
        }
    }
    None
}

fn escape_ps_single(value: &str) -> String {
    value.replace('\'', "''")
}

pub fn prepare_staging_and_script(
    zip_path: &Path,
    install_dir: &Path,
    updates_dir: &Path,
    target_pid: u32,
) -> Result<(PathBuf, PathBuf, PathBuf), String> {
    let bytes = std::fs::read(zip_path).map_err(|e| format!("读取更新包失败：{e}"))?;
    validate_app_zip(&bytes)?;

    let ts = now_nanos();
    let stage_dir = updates_dir.join(format!("stage-{ts}"));
    extract_app_zip(&bytes, &stage_dir)?;
    let payload_dir = resolve_payload_dir(&stage_dir)
        .ok_or_else(|| format!("解压后的更新包中未找到 {APP_EXE_NAME}。"))?;

    let log_path = updates_dir.join("update.log");
    let script_path = std::env::temp_dir().join(format!("aether-apply-update-{ts}.ps1"));
    let src_escaped = escape_ps_single(&payload_dir.to_string_lossy());
    let dst_escaped = escape_ps_single(&install_dir.to_string_lossy().trim_end_matches(['\\', '/']));
    let stage_escaped = escape_ps_single(&stage_dir.to_string_lossy());
    let zip_escaped = escape_ps_single(&zip_path.to_string_lossy());
    let log_escaped = escape_ps_single(&log_path.to_string_lossy());

    let script = format!(
        r#"param()
$ErrorActionPreference = 'Stop'
$TargetPid = {target_pid}
$SourceDir = '{src_escaped}'
$TargetDir = '{dst_escaped}'
$StageDir  = '{stage_escaped}'
$ZipPath   = '{zip_escaped}'
$LogPath   = '{log_escaped}'

function Write-UpdateLog([string]$msg) {{
  try {{
    $line = "[$(Get-Date -Format 'o')] $msg"
    Add-Content -LiteralPath $LogPath -Value $line -Encoding UTF8
  }} catch {{}}
}}

Write-UpdateLog "Waiting for AetherClash PID=$TargetPid to exit..."
for ($i = 0; $i -lt 120; $i++) {{
  if (-not (Get-Process -Id $TargetPid -ErrorAction SilentlyContinue)) {{ break }}
  Start-Sleep -Milliseconds 250
}}

Write-UpdateLog "Copying updated files from $SourceDir to $TargetDir..."
$copied = $false
for ($attempt = 1; $attempt -le 8; $attempt++) {{
  try {{
    Get-ChildItem -LiteralPath $SourceDir -Force | ForEach-Object {{
      if ($_.Name -ieq 'aether-service.owner') {{ return }}
      if ($_.Name -ieq 'data') {{
        $srcCores = Join-Path $_.FullName 'cores'
        if (Test-Path -LiteralPath $srcCores) {{
          $dstCores = Join-Path $TargetDir 'data\cores'
          New-Item -ItemType Directory -Force -Path $dstCores | Out-Null
          Get-ChildItem -LiteralPath $srcCores -Force | ForEach-Object {{
            Copy-Item -LiteralPath $_.FullName -Destination $dstCores -Recurse -Force
          }}
        }}
        return
      }}
      Copy-Item -LiteralPath $_.FullName -Destination $TargetDir -Recurse -Force
    }}
    $copied = $true
    break
  }} catch {{
    Write-UpdateLog "Attempt $attempt copy failed: $($_.Exception.Message)"
    Start-Sleep -Milliseconds 500
  }}
}}

if ($copied) {{
  Write-UpdateLog "Copy succeeded. Cleaning staging files and restarting..."
  try {{ if (Test-Path -LiteralPath $StageDir) {{ Remove-Item -LiteralPath $StageDir -Recurse -Force }} }} catch {{}}
  try {{ if (Test-Path -LiteralPath $ZipPath) {{ Remove-Item -LiteralPath $ZipPath -Force }} }} catch {{}}
  $exe = Join-Path $TargetDir 'AetherClash.exe'
  if (Test-Path -LiteralPath $exe) {{
    Start-Process -FilePath $exe -WorkingDirectory $TargetDir
  }}
}} else {{
  Write-UpdateLog "Update copy failed after retries."
}}

try {{ Remove-Item -LiteralPath $PSCommandPath -Force }} catch {{}}
"#
    );

    // UTF-8 with BOM so Windows PowerShell 5.1 reads any non-ASCII path cleanly.
    let mut file_bytes = vec![0xEF, 0xBB, 0xBF];
    file_bytes.extend_from_slice(script.as_bytes());
    std::fs::write(&script_path, file_bytes).map_err(|e| format!("写入更新脚本失败：{e}"))?;

    Ok((stage_dir, payload_dir, script_path))
}

fn find_eocd(zip: &[u8]) -> Option<usize> {
    if zip.len() < 22 {
        return None;
    }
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
    let b = buf.get(at..at + 2).ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

fn read_u32(buf: &[u8], at: usize) -> Result<u32, String> {
    let b = buf.get(at..at + 4).ok_or_else(|| "ZIP 读取越界".to_string())?;
    Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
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

    fn build_stored_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let offset = zip.len() as u32;
            let name_bytes = name.as_bytes();
            let size = data.len() as u32;

            // Local file header
            zip.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            zip.extend_from_slice(&20u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes()); // method = store
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(&0u32.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&size.to_le_bytes());
            zip.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            zip.extend_from_slice(&0u16.to_le_bytes());
            zip.extend_from_slice(name_bytes);
            zip.extend_from_slice(data);

            // Central directory header
            cd.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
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
        assert!(!is_allowed_download_url("https://evil.example.com/foo.zip", false));
        assert!(is_allowed_download_url("http://127.0.0.1:8080/foo.zip", true));
    }

    #[test]
    fn validate_app_zip_rejects_traversal_and_missing_exe() {
        let ok_root = build_stored_zip(&[("AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&ok_root).is_ok());

        let ok_wrap = build_stored_zip(&[("AetherClash-win-x64/AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&ok_wrap).is_ok());

        let bad_trav = build_stored_zip(&[("../AetherClash.exe", b"MZtest")]);
        assert!(validate_app_zip(&bad_trav).is_err());

        let missing = build_stored_zip(&[("README.md", b"hello")]);
        assert!(validate_app_zip(&missing).is_err());
    }

    #[test]
    fn prepare_staging_and_script_preserves_data_and_owner() {
        let base = std::env::temp_dir().join(format!("aether-update-test-{}", now_nanos()));
        let install_dir = base.join("install");
        let updates_dir = base.join("updates");
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::create_dir_all(&updates_dir).unwrap();

        let zip_bytes = build_stored_zip(&[
            ("AetherClash.exe", b"MZ-new"),
            ("aether-service.exe", b"MZ-svc"),
        ]);
        let zip_path = updates_dir.join("AetherClash-0.2.0.zip");
        std::fs::write(&zip_path, &zip_bytes).unwrap();

        let (stage_dir, payload_dir, script_path) =
            prepare_staging_and_script(&zip_path, &install_dir, &updates_dir, 999999).unwrap();
        assert!(payload_dir.join("AetherClash.exe").is_file());
        let script = std::fs::read_to_string(&script_path).unwrap();
        assert!(script.contains("aether-service.owner"));
        assert!(script.contains("$_.Name -ieq 'data'"));
        assert!(script.contains("AetherClash.exe"));

        let _ = std::fs::remove_dir_all(&stage_dir);
        let _ = std::fs::remove_file(&script_path);
        let _ = std::fs::remove_dir_all(&base);
    }
}
