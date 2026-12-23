//! Installed Clash-compatible VPN profile discovery.
//!
//! Only known per-client `profiles/` roots are inspected. The roots are walked
//! recursively (bounded in depth and file count) for `.yaml` / `.yml` configs,
//! while cache, log and provider-cache directories are skipped. We deliberately
//! do not touch application databases, shared preferences, logs or runtime
//! merged configs.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_yaml::Value;

use crate::hash::sha256_hex;
use crate::profile::local_import::{display_path, source_path_key, MAX_LOCAL_CONFIG_BYTES};

/// Safety cap for one scan batch.
pub const MAX_VPN_PROFILES: usize = 256;
const MAX_SCAN_DEPTH: usize = 8;

/// A known VPN client's profile root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VpnProfileRoot {
    pub client: String,
    pub path: PathBuf,
}

/// One discovered Clash-compatible VPN profile file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VpnProfileCandidate {
    /// Deterministic Aether profile id derived from the source path.
    pub profile_id: String,
    /// Default display name derived from the filename.
    pub name: String,
    /// Canonical source file path.
    pub source_path: String,
    /// Root directory in which the file was found.
    pub source_root: String,
    /// Detected VPN client that owns the source root.
    pub client: String,
}

/// Result of discovering installed VPN profile files.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VpnDiscovery {
    pub searched_roots: Vec<String>,
    pub detected_clients: Vec<String>,
    pub candidates: Vec<VpnProfileCandidate>,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// Standard per-user profile locations for supported Clash-compatible VPNs.
pub fn default_vpn_profile_roots() -> Vec<VpnProfileRoot> {
    let mut roots = Vec::new();
    let mut seen = HashSet::new();

    #[cfg(windows)]
    {
        if let Some(appdata) = non_empty_env("APPDATA") {
            let base = PathBuf::from(appdata);
            append_appdata_vpn_roots(&mut roots, &mut seen, &base);
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                base.join("com.follow").join("clash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                base.join("FlClash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                base.join("flclash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                base.join("io.github.clash-verge-rev.clash-verge-rev")
                    .join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                base.join("io.github.clash-verge-rev.clash-verge")
                    .join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                base.join("clash-verge").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                base.join("Clash Verge").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Mihomo Party",
                base.join("mihomo-party").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Mihomo Party",
                base.join("Mihomo Party").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Nyanpasu",
                base.join("clash-nyanpasu").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Nyanpasu",
                base.join("Clash Nyanpasu").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash for Windows",
                base.join("Clash for Windows").join("profiles"),
            );
        }
        if let Some(local) = non_empty_env("LOCALAPPDATA") {
            let base = PathBuf::from(local);
            append_appdata_vpn_roots(&mut roots, &mut seen, &base);
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                base.join("com.follow").join("clash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                base.join("FlClash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                base.join("io.github.clash-verge-rev.clash-verge-rev")
                    .join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Nyanpasu",
                base.join("clash-nyanpasu").join("profiles"),
            );
        }
        if let Some(home) = non_empty_env("USERPROFILE") {
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash for Windows",
                PathBuf::from(home)
                    .join(".config")
                    .join("clash")
                    .join("profiles"),
            );
        }
    }

    #[cfg(target_os = "macos")]
    {
        if let Some(home) = non_empty_env("HOME") {
            let support = PathBuf::from(home)
                .join("Library")
                .join("Application Support");
            append_appdata_vpn_roots(&mut roots, &mut seen, &support);
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                support.join("com.follow").join("clash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Verge",
                support
                    .join("io.github.clash-verge-rev.clash-verge-rev")
                    .join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Mihomo Party",
                support.join("mihomo-party").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Nyanpasu",
                support.join("clash-nyanpasu").join("profiles"),
            );
        }
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let data_base = non_empty_env("XDG_DATA_HOME")
            .map(PathBuf::from)
            .or_else(|| {
                non_empty_env("HOME").map(|home| PathBuf::from(home).join(".local").join("share"))
            });
        let config_base = non_empty_env("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| non_empty_env("HOME").map(|home| PathBuf::from(home).join(".config")));
        if let Some(data) = data_base {
            append_appdata_vpn_roots(&mut roots, &mut seen, &data);
            push_client_root(
                &mut roots,
                &mut seen,
                "FlClash",
                data.join("com.follow").join("clash").join("profiles"),
            );
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash Nyanpasu",
                data.join("clash-nyanpasu").join("profiles"),
            );
        }
        if let Some(config) = config_base {
            append_appdata_vpn_roots(&mut roots, &mut seen, &config);
            push_client_root(
                &mut roots,
                &mut seen,
                "Clash for Windows",
                config.join("clash").join("profiles"),
            );
        }
    }

    roots
}

/// Discover profiles from every detected Clash-compatible VPN on this machine.
pub fn discover_vpn_profiles() -> VpnDiscovery {
    discover_vpn_profiles_in(&default_vpn_profile_roots())
}

/// Discover profiles under explicit client roots (used by tests).
pub fn discover_vpn_profiles_in(roots: &[VpnProfileRoot]) -> VpnDiscovery {
    let mut out = VpnDiscovery::default();
    let mut seen_roots = HashSet::new();
    let mut seen_paths = HashSet::new();

    for root in roots {
        let root_key = source_path_key(&display_path(&root.path));
        if !seen_roots.insert(root_key) {
            continue;
        }
        out.searched_roots.push(display_path(&root.path));

        let root_meta = match fs::symlink_metadata(&root.path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                out.errors
                    .push(format!("{}: {e}", display_path(&root.path)));
                continue;
            }
        };
        if root_meta.file_type().is_symlink() || !root_meta.is_dir() {
            out.skipped += 1;
            continue;
        }
        if !out.detected_clients.contains(&root.client) {
            out.detected_clients.push(root.client.clone());
        }
        scan_dir_recursive(root, &root.path, 0, &mut seen_paths, &mut out);
    }

    out
}

/// `true` when the bytes parse as a YAML mapping with at least one Clash
/// profile-bearing top-level key.
pub fn is_clash_profile_yaml(bytes: &[u8]) -> bool {
    let Ok(doc) = serde_yaml::from_slice::<Value>(bytes) else {
        return false;
    };
    let Some(map) = doc.as_mapping() else {
        return false;
    };
    ["proxies", "proxy-providers", "proxy-groups"]
        .iter()
        .any(|key| map.contains_key(Value::String((*key).to_string())))
}

/// Deterministic profile id for one canonical source path.
pub fn profile_id_for_source_path(path: &Path) -> String {
    let key = source_path_key(&display_path(path));
    let digest = sha256_hex(key.as_bytes());
    format!("vpn-{}", &digest[..16])
}

/// User-facing default name derived from the profile filename.
pub fn display_name_for_path(path: &Path) -> String {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .trim();
    if stem.is_empty() {
        return "VPN 配置".to_string();
    }
    if stem.len() >= 8 && stem.bytes().all(|b| b.is_ascii_digit()) {
        format!("VPN 配置 {}", &stem[stem.len() - 8..])
    } else {
        format!("VPN {stem}")
    }
}

fn scan_dir_recursive(
    root: &VpnProfileRoot,
    dir: &Path,
    depth: usize,
    seen_paths: &mut HashSet<String>,
    out: &mut VpnDiscovery,
) {
    if depth > MAX_SCAN_DEPTH {
        out.skipped += 1;
        return;
    }
    let read_dir = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) => {
            out.errors.push(format!("{}: {e}", display_path(dir)));
            return;
        }
    };
    let mut entries: Vec<_> = read_dir.filter_map(Result::ok).collect();
    entries.sort_by_key(|entry| entry.file_name());

    for entry in entries {
        if out.candidates.len() >= MAX_VPN_PROFILES {
            out.skipped += 1;
            continue;
        }
        let path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(e) => {
                out.errors.push(format!("{}: {e}", display_path(&path)));
                out.skipped += 1;
                continue;
            }
        };
        if file_type.is_symlink() {
            out.skipped += 1;
            continue;
        }
        if file_type.is_dir() {
            if !is_skipped_profile_dir(&path) {
                scan_dir_recursive(root, &path, depth + 1, seen_paths, out);
            }
            continue;
        }
        if !file_type.is_file() || !has_yaml_extension(&path) || is_skipped_profile_file(&path) {
            continue;
        }
        let meta = match entry.metadata() {
            Ok(meta) => meta,
            Err(e) => {
                out.errors.push(format!("{}: {e}", display_path(&path)));
                out.skipped += 1;
                continue;
            }
        };
        if meta.len() == 0 || meta.len() > MAX_LOCAL_CONFIG_BYTES {
            out.skipped += 1;
            continue;
        }
        let canonical = match fs::canonicalize(&path) {
            Ok(path) => path,
            Err(e) => {
                out.errors.push(format!("{}: {e}", display_path(&path)));
                out.skipped += 1;
                continue;
            }
        };
        let source_path = display_path(&canonical);
        if !seen_paths.insert(source_path_key(&source_path)) {
            out.skipped += 1;
            continue;
        }
        out.candidates.push(VpnProfileCandidate {
            profile_id: profile_id_for_source_path(&canonical),
            name: display_name_for_path(&canonical),
            source_path,
            source_root: display_path(&root.path),
            client: root.client.clone(),
        });
    }
}

fn has_yaml_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml") || ext.eq_ignore_ascii_case("yml"))
}

fn is_skipped_profile_dir(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.')
        || matches!(
            lower.as_str(),
            "providers"
                | "rules"
                | "rule-providers"
                | "proxy-providers"
                | "cache"
                | "caches"
                | "logs"
                | "log"
                | "runtime"
        )
}

fn is_skipped_profile_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return true;
    };
    let lower = name.to_ascii_lowercase();
    lower.starts_with('.') || matches!(lower.as_str(), "profiles.yaml" | "profiles.yml")
}

fn non_empty_env(name: &str) -> Option<std::ffi::OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

fn append_appdata_vpn_roots(
    roots: &mut Vec<VpnProfileRoot>,
    seen: &mut HashSet<String>,
    base: &Path,
) {
    let Ok(read_dir) = fs::read_dir(base) else {
        return;
    };
    for entry in read_dir.filter_map(Result::ok) {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() || file_type.is_symlink() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(|s| s.to_ascii_lowercase()) else {
            continue;
        };
        if name.contains("aether") {
            continue;
        }
        let is_follow = name == "com.follow";
        let looks_clash = name.contains("clash") || name.contains("mihomo") || is_follow;
        if !looks_clash {
            continue;
        }
        let client = client_label_for_dir(&name).to_string();
        let dir = entry.path();
        let candidates = [
            dir.join("profiles"),
            dir.join("clash").join("profiles"),
            dir.join("data").join("profiles"),
        ];
        for candidate in candidates {
            push_client_root(roots, seen, &client, candidate);
        }
    }
}

fn client_label_for_dir(name: &str) -> &'static str {
    if name.contains("nyanpasu") {
        "Clash Nyanpasu"
    } else if name.contains("verge") {
        "Clash Verge"
    } else if name.contains("mihomo") {
        "Mihomo"
    } else if name == "com.follow" || name.contains("flclash") {
        "FlClash"
    } else {
        "Clash 兼容 VPN"
    }
}

fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .map(|meta| meta.is_dir() && !meta.file_type().is_symlink())
        .unwrap_or(false)
}

fn push_client_root(
    roots: &mut Vec<VpnProfileRoot>,
    seen: &mut HashSet<String>,
    client: &str,
    path: PathBuf,
) {
    if !is_real_dir(&path) {
        return;
    }
    let key = source_path_key(&display_path(&path));
    if seen.insert(key) {
        roots.push(VpnProfileRoot {
            client: client.to_string(),
            path,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-vpn-scan-test-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn recursively_discovers_profiles_and_skips_cache_and_provider_dirs() {
        let tmp = TempDir::new("discover");
        fs::write(tmp.path().join("369917993569751040.yaml"), b"proxies: []\n").unwrap();
        fs::write(tmp.path().join("notes.txt"), b"not a profile").unwrap();
        fs::write(tmp.path().join("empty.yml"), b"").unwrap();
        fs::write(tmp.path().join("config.yaml"), b"proxies: []\n").unwrap();
        let providers = tmp.path().join("providers").join("369917993569751040");
        fs::create_dir_all(&providers).unwrap();
        fs::write(providers.join("nested.yaml"), b"proxies: []\n").unwrap();
        let backup = tmp.path().join("backup").join("airport");
        fs::create_dir_all(&backup).unwrap();
        fs::write(backup.join("nested.yaml"), b"proxies: []\n").unwrap();

        let root = VpnProfileRoot {
            client: "FlClash".to_string(),
            path: tmp.path().to_path_buf(),
        };
        let found = discover_vpn_profiles_in(&[root]);
        assert!(found.errors.is_empty());
        assert_eq!(found.searched_roots.len(), 1);
        assert_eq!(found.detected_clients, vec!["FlClash"]);
        assert_eq!(found.candidates.len(), 3);
        assert_eq!(found.skipped, 1);
        let top = found
            .candidates
            .iter()
            .find(|c| c.source_path.ends_with("369917993569751040.yaml"))
            .unwrap();
        assert!(top.profile_id.starts_with("vpn-"));
        assert_eq!(top.name, "VPN 配置 69751040");
        assert!(found
            .candidates
            .iter()
            .any(|c| c.source_path.ends_with("backup\\airport\\nested.yaml")));
        assert!(found
            .candidates
            .iter()
            .any(|c| c.source_path.ends_with("config.yaml")));
    }

    #[test]
    fn duplicate_roots_and_paths_are_deduplicated() {
        let tmp = TempDir::new("dedup");
        fs::write(tmp.path().join("a.yaml"), b"proxies: []\n").unwrap();
        let roots = vec![
            VpnProfileRoot {
                client: "FlClash".to_string(),
                path: tmp.path().to_path_buf(),
            },
            VpnProfileRoot {
                client: "Clash Verge".to_string(),
                path: tmp.path().to_path_buf(),
            },
        ];
        let found = discover_vpn_profiles_in(&roots);
        assert_eq!(found.searched_roots.len(), 1);
        assert_eq!(found.candidates.len(), 1);
    }

    #[test]
    fn clash_profile_validation_requires_profile_bearing_keys() {
        assert!(is_clash_profile_yaml(b"proxies: []\n"));
        assert!(is_clash_profile_yaml(b"proxy-groups: []\n"));
        assert!(is_clash_profile_yaml(b"proxy-providers: {}\n"));
        assert!(!is_clash_profile_yaml(b"dns:\n  enable: true\n"));
        assert!(!is_clash_profile_yaml(b"proxies: ["));
        assert!(!is_clash_profile_yaml(b"- just\n- a\n- list\n"));
    }

    #[test]
    fn profile_id_is_stable_for_same_path() {
        let path = Path::new("/tmp/clash/profiles/123.yaml");
        assert_eq!(
            profile_id_for_source_path(path),
            profile_id_for_source_path(path)
        );
        assert_ne!(
            profile_id_for_source_path(path),
            profile_id_for_source_path(Path::new("/tmp/clash/profiles/456.yaml"))
        );
    }
}
