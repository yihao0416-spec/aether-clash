//! Lightweight app preferences, persisted as `<data_root>/app_prefs.json`.
//!
//! Only launch-behaviour settings live here (see [`AppPrefs`]). Subscription
//! state, kernel state and the traffic ring all keep their own on-disk files.
//!
//! Writes are atomic (temp sibling → fsync → rename) through
//! `aether_core::profile::store::atomic_write`, so a crash mid-write can never
//! leave a truncated preferences file behind.

use std::path::{Path, PathBuf};

use aether_core::profile::store::atomic_write;
use aether_core::state::ProxyMode;
use serde::{Deserialize, Serialize};

pub const PREFS_FILE: &str = "app_prefs.json";

/// Action to take when the main window is closed.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    /// Ask the user every time.
    Ask,
    /// Minimize to system tray.
    Tray,
    /// Exit the application.
    Exit,
}

impl Default for CloseAction {
    fn default() -> Self {
        CloseAction::Ask
    }
}

/// Visual style of the collapsed desktop floating widget.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum FloatingStyle {
    /// Default circular translucent liquid crystal sphere (76×76).
    Orb,
    /// Horizontal glowing cat-ear dual-speed monitor capsule (146×80).
    Cat,
}

impl Default for FloatingStyle {
    fn default() -> Self {
        FloatingStyle::Orb
    }
}

/// Persisted position and size of the main window (physical pixels).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    #[serde(default)]
    pub maximized: bool,
}

/// Normalise an outbound rule mode string (`rule` | `global` | `direct`).
pub fn normalize_rule_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "global" => "global",
        "direct" => "direct",
        _ => "rule",
    }
}

fn default_rule_mode() -> String {
    "rule".to_string()
}

/// Persisted launch behaviour.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppPrefs {
    /// Start the kernel automatically on launch when a usable profile exists.
    pub auto_start_kernel: bool,
    /// Re-apply the last successful proxy mode once the kernel is up.
    pub restore_last_mode: bool,
    /// Last proxy mode that was applied successfully. Defaults to `Direct`.
    pub last_mode: ProxyMode,
    /// Last outbound rule mode (`rule` | `global` | `direct`).
    #[serde(default = "default_rule_mode")]
    pub last_rule_mode: String,
    /// Remembered manual node selections per profile (`profile_id` -> `group` -> `member`).
    #[serde(default)]
    pub selected_proxies: std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    /// What to do when the main window is closed.
    pub close_action: CloseAction,
    /// Whether the floating ball is enabled.
    pub floating_enabled: bool,
    /// Visual style of the collapsed floating widget (`orb` | `cat`).
    pub floating_style: FloatingStyle,
    /// Last known position of the floating ball (x, y).
    pub floating_pos: Option<(i32, i32)>,
    /// Last known logical size (width, height) of the expanded floating panel.
    pub floating_size: Option<(u32, u32)>,
    /// Last known position and size of the main window (physical pixels).
    pub main_window_bounds: Option<WindowBounds>,
    /// Whether to check GitHub Releases for app updates automatically.
    pub auto_check_updates: bool,
    /// Version tag skipped by the user (suppresses startup reminder modal).
    pub skipped_update_version: Option<String>,
    /// Whether to check GitHub Releases for mihomo kernel updates automatically.
    pub auto_check_kernel_updates: bool,
    /// Kernel version tag skipped by the user (suppresses startup reminder modal).
    pub skipped_kernel_update_version: Option<String>,
}

impl Default for AppPrefs {
    fn default() -> Self {
        AppPrefs {
            auto_start_kernel: true,
            restore_last_mode: true,
            last_mode: ProxyMode::Direct,
            last_rule_mode: default_rule_mode(),
            selected_proxies: std::collections::BTreeMap::new(),
            close_action: CloseAction::Ask,
            floating_enabled: false,
            floating_style: FloatingStyle::Orb,
            floating_pos: None,
            floating_size: None,
            main_window_bounds: None,
            auto_check_updates: true,
            skipped_update_version: None,
            auto_check_kernel_updates: true,
            skipped_kernel_update_version: None,
        }
    }
}

/// Read prefs from `<data_root>`. A missing or unreadable file yields defaults,
/// and an unparseable file yields defaults plus a logged warning — preferences are
/// not worth refusing to launch over.
pub fn load(data_root: &Path) -> AppPrefs {
    let path = prefs_path(data_root);
    let raw = match std::fs::read(&path) {
        Ok(raw) => raw,
        Err(_) => return AppPrefs::default(),
    };
    match serde_json::from_slice::<AppPrefs>(&raw) {
        Ok(prefs) => prefs,
        Err(e) => {
            eprintln!("warning: ignoring malformed {PREFS_FILE}: {e}");
            AppPrefs::default()
        }
    }
}

/// Atomic write of `prefs`. Best-effort: callers decide whether a failed write
/// deserves a user-visible error (the UI surfaces it via the return value).
pub fn save(data_root: &Path, prefs: &AppPrefs) -> Result<(), String> {
    let path = prefs_path(data_root);
    let encoded = serde_json::to_vec_pretty(prefs)
        .map_err(|e| format!("encode prefs: {e}"))?;
    atomic_write(&path, &encoded).map_err(|e| format!("write prefs: {e}"))
}

/// The single file path for this data root.
pub fn prefs_path(data_root: &Path) -> PathBuf {
    data_root.join(PREFS_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-desktop-test-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("create temp dir");
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn round_trips_prefs() {
        let dir = TempDir::new("roundtrip");
        let root = dir.path();
        assert!(load(root).auto_start_kernel);

        let bounds = WindowBounds {
            x: 120,
            y: 80,
            width: 1360,
            height: 860,
            maximized: true,
        };
        let mut sel = std::collections::BTreeMap::new();
        let mut groups = std::collections::BTreeMap::new();
        groups.insert("GLOBAL".to_string(), "HK 01".to_string());
        sel.insert("airport-a".to_string(), groups);
        let prefs = AppPrefs {
            auto_start_kernel: false,
            restore_last_mode: false,
            last_mode: ProxyMode::Tun,
            last_rule_mode: "global".to_string(),
            selected_proxies: sel.clone(),
            close_action: CloseAction::Tray,
            floating_enabled: true,
            floating_style: FloatingStyle::Cat,
            floating_pos: Some((100, 200)),
            floating_size: Some((480, 640)),
            main_window_bounds: Some(bounds),
            auto_check_updates: false,
            skipped_update_version: Some("0.2.0".to_string()),
            auto_check_kernel_updates: false,
            skipped_kernel_update_version: Some("v1.20.0".to_string()),
        };
        save(root, &prefs).expect("save");
        let back = load(root);
        assert!(!back.auto_start_kernel);
        assert!(!back.restore_last_mode);
        assert_eq!(back.last_mode, ProxyMode::Tun);
        assert_eq!(back.last_rule_mode, "global");
        assert_eq!(back.selected_proxies, sel);
        assert_eq!(back.close_action, CloseAction::Tray);
        assert!(back.floating_enabled);
        assert_eq!(back.floating_style, FloatingStyle::Cat);
        assert_eq!(back.floating_pos, Some((100, 200)));
        assert_eq!(back.floating_size, Some((480, 640)));
        assert_eq!(back.main_window_bounds, Some(bounds));
        assert!(!back.auto_check_updates);
        assert_eq!(back.skipped_update_version.as_deref(), Some("0.2.0"));
        assert!(!back.auto_check_kernel_updates);
        assert_eq!(back.skipped_kernel_update_version.as_deref(), Some("v1.20.0"));
    }

    #[test]
    fn missing_file_returns_defaults() {
        let dir = TempDir::new("missing");
        let prefs = load(dir.path());
        assert!(prefs.auto_start_kernel);
        assert!(prefs.restore_last_mode);
        assert_eq!(prefs.last_mode, ProxyMode::Direct);
    }

    #[test]
    fn malformed_file_falls_back_to_defaults() {
        let dir = TempDir::new("malformed");
        std::fs::write(prefs_path(dir.path()), "{ not json").expect("write junk");
        let back = load(dir.path());
        assert!(back.auto_start_kernel);
        assert_eq!(back.last_mode, ProxyMode::Direct);
    }

    #[test]
    fn unknown_mode_field_falls_back() {
        let dir = TempDir::new("unknown-mode");
        std::fs::write(
            prefs_path(dir.path()),
            br#"{"auto_start_kernel":true,"restore_last_mode":true,"last_mode":"telegram"}"#,
        )
        .expect("write");
        // serde rejects the unknown enum variant, so the whole file is ignored.
        assert_eq!(load(dir.path()).last_mode, ProxyMode::Direct);
    }

    #[test]
    fn save_leaves_no_temp_sibling() {
        let dir = TempDir::new("atomic");
        let prefs = AppPrefs {
            auto_start_kernel: true,
            restore_last_mode: true,
            last_mode: ProxyMode::SystemProxy,
            last_rule_mode: default_rule_mode(),
            selected_proxies: std::collections::BTreeMap::new(),
            close_action: CloseAction::Ask,
            floating_enabled: false,
            floating_style: FloatingStyle::Orb,
            floating_pos: None,
            floating_size: None,
            main_window_bounds: None,
            auto_check_updates: true,
            skipped_update_version: None,
            auto_check_kernel_updates: true,
            skipped_kernel_update_version: None,
        };
        save(dir.path(), &prefs).expect("save");
        let bytes = std::fs::read(prefs_path(dir.path())).expect("read");
        assert!(serde_json::from_slice::<AppPrefs>(&bytes).is_ok());
        let leftover = std::fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().contains(".tmp-"));
        assert!(!leftover, "atomic_write left a temp sibling behind");
    }

    #[test]
    fn a_prefs_file_without_the_new_fields_still_loads() {
        // Older `app_prefs.json` files predate `close_action` / `floating_*`:
        // `#[serde(default)]` must fill them in instead of discarding the file.
        let dir = TempDir::new("legacy");
        std::fs::write(
            prefs_path(dir.path()),
            br#"{"auto_start_kernel":false,"restore_last_mode":false,"last_mode":"system_proxy"}"#,
        )
        .expect("write");
        let prefs = load(dir.path());
        assert!(!prefs.auto_start_kernel);
        assert!(!prefs.restore_last_mode);
        assert_eq!(prefs.last_mode, ProxyMode::SystemProxy);
        assert_eq!(prefs.close_action, CloseAction::Ask);
        assert!(!prefs.floating_enabled);
        assert_eq!(prefs.floating_style, FloatingStyle::Orb);
        assert_eq!(prefs.floating_pos, None);
        assert_eq!(prefs.main_window_bounds, None);
        assert!(prefs.auto_check_updates);
        assert_eq!(prefs.skipped_update_version, None);
        assert!(prefs.auto_check_kernel_updates);
        assert_eq!(prefs.skipped_kernel_update_version, None);
    }
}
