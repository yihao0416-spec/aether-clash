//! Prepare the `tun.enable: true` config for the privileged TUN helper.
//!
//! The helper (`aether-service`) launches `mihomo -d <data_root> -f <config>`.
//! The config is derived from the **active profile's confirmed `last_good`
//! version** (never "the first directory that has a state.json" — that could be
//! a different subscription than the one the user selected).

use std::path::{Path, PathBuf};

use aether_core::profile::manager::ProfileManager;
use aether_core::profile::store::VersionStore;
use serde_yaml::Value as Yaml;

/// Resolve the active profile id: `profiles.json` `active == true`, else the
/// profile recorded by the last successful apply, else `None`.
pub fn resolve_active_profile(data_root: &Path, last_applied: Option<&str>) -> Result<String, String> {
    let mgr = ProfileManager::new(data_root.join("profiles"));
    let list = mgr.list().map_err(|e| format!("read profiles.json: {e}"))?;
    if let Some(active) = list.iter().find(|p| p.active) {
        return Ok(active.id.clone());
    }
    if let Some(id) = last_applied {
        if list.iter().any(|p| p.id == id) {
            return Ok(id.to_string());
        }
    }
    list.first()
        .map(|p| p.id.clone())
        .ok_or_else(|| "no profile configured".to_string())
}

/// Build `runtime/tun/config.yaml` from the active profile's `last_good`.
///
/// Also assigns the TUN kernel its own controller port + CSPRNG secret and
/// returns them so the app's controller client keeps working while TUN is
/// active (the sidecar is stopped in that mode).
pub fn prepare_tun_config(
    data_root: &Path,
    last_applied: Option<&str>,
) -> Result<(PathBuf, u16, String), String> {
    let profile_id = resolve_active_profile(data_root, last_applied)?;
    prepare_tun_config_for(data_root, &profile_id)
}

/// Build the TUN config from an **explicit** profile's `last_good` (used for
/// subscription updates while TUN is active and for cross-profile rollback).
pub fn prepare_tun_config_for(
    data_root: &Path,
    profile_id: &str,
) -> Result<(PathBuf, u16, String), String> {
    let store = VersionStore::new(data_root.join("profiles").join(profile_id));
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
    prepare_tun_config_from_final(data_root, &final_path)
}

/// Build the TUN config from an explicit `final.yaml` path (the candidate
/// version being applied while TUN is active, or the rollback version).
pub fn prepare_tun_config_from_final(
    data_root: &Path,
    final_path: &Path,
) -> Result<(PathBuf, u16, String), String> {
    prepare_tun_config_from_final_with_mode(data_root, final_path, None)
}

/// Build a TUN-enabled config document derived from `final_path`.
fn build_tun_config_doc(
    data_root: &Path,
    final_path: &Path,
    rule_mode: Option<&str>,
) -> Result<Yaml, String> {
    let text = std::fs::read_to_string(final_path)
        .map_err(|e| format!("read {}: {e}", final_path.display()))?;
    let mut doc: Yaml =
        serde_yaml::from_str(&text).map_err(|e| format!("parse final.yaml: {e}"))?;
    crate::kernel::use_bundled_rules(&mut doc, data_root);
    crate::kernel::set_default_geo_update_interval(&mut doc);
    let Yaml::Mapping(map) = &mut doc else {
        return Err("final.yaml is not a mapping".to_string());
    };
    if let Some(mode) = rule_mode {
        map.insert(
            Yaml::String("mode".into()),
            Yaml::String(crate::prefs::normalize_rule_mode(mode).to_string()),
        );
    }
    let mut profile = map
        .get(&Yaml::String("profile".into()))
        .and_then(|v| v.as_mapping())
        .cloned()
        .unwrap_or_default();
    profile
        .entry(Yaml::String("store-selected".into()))
        .or_insert(Yaml::Bool(true));
    map.insert(Yaml::String("profile".into()), Yaml::Mapping(profile));
    let mut tun = match map
        .get(&Yaml::String("tun".into()))
        .and_then(|v| v.as_mapping())
    {
        Some(m) => m.clone(),
        None => serde_yaml::Mapping::new(),
    };
    tun.insert(Yaml::String("enable".into()), Yaml::Bool(true));
    tun.insert(Yaml::String("stack".into()), Yaml::String("system".into()));
    tun.insert(Yaml::String("auto-route".into()), Yaml::Bool(true));
    tun.insert(
        Yaml::String("auto-detect-interface".into()),
        Yaml::Bool(true),
    );
    tun.insert(
        Yaml::String("dns-hijack".into()),
        Yaml::Sequence(vec![Yaml::String("any:53".into())]),
    );
    map.insert(Yaml::String("tun".into()), Yaml::Mapping(tun));

    // Inject minimal DNS configuration if not already enabled.
    // TUN mode requires DNS to be enabled for proper operation.
    let mut dns = match map
        .get(&Yaml::String("dns".into()))
        .and_then(|v| v.as_mapping())
    {
        Some(m) => m.clone(),
        None => serde_yaml::Mapping::new(),
    };

    // Only inject if DNS is not already enabled
    let dns_enabled = dns
        .get(&Yaml::String("enable".into()))
        .and_then(|v| v.as_bool())
        .unwrap_or(false);

    if !dns_enabled {
        dns.insert(Yaml::String("enable".into()), Yaml::Bool(true));
        dns.insert(
            Yaml::String("enhanced-mode".into()),
            Yaml::String("fake-ip".into()),
        );
        dns.insert(
            Yaml::String("fake-ip-range".into()),
            Yaml::String("198.18.0.1/16".into()),
        );
        dns.insert(
            Yaml::String("nameserver".into()),
            Yaml::Sequence(vec![
                Yaml::String("223.5.5.5".into()),
                Yaml::String("119.29.29.29".into()),
            ]),
        );
        map.insert(Yaml::String("dns".into()), Yaml::Mapping(dns));
    }

    Ok(doc)
}

/// Like [`prepare_tun_config_from_final`], also injecting the remembered
/// outbound `mode` (`rule` | `global` | `direct`) and `profile.store-selected: true`.
pub fn prepare_tun_config_from_final_with_mode(
    data_root: &Path,
    final_path: &Path,
    rule_mode: Option<&str>,
) -> Result<(PathBuf, u16, String), String> {
    let mut doc = build_tun_config_doc(data_root, final_path, rule_mode)?;
    let Yaml::Mapping(map) = &mut doc else {
        return Err("final.yaml is not a mapping".to_string());
    };

    // Heal any stale mixed-port that is now occupied or inside a Windows UDP
    // exclusion range (keeps existing free ports such as 7891 untouched).
    if let Some(p) = map
        .get(&Yaml::String("mixed-port".into()))
        .and_then(|v| v.as_u64())
        .and_then(|v| u16::try_from(v).ok())
    {
        let healed = crate::kernel::pick_mixed_port(p);
        if healed != p {
            map.insert(
                Yaml::String("mixed-port".into()),
                Yaml::Number(u64::from(healed).into()),
            );
        }
    }

    // Own controller endpoint for the helper-owned kernel.
    let controller_port = std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok().map(|a| a.port()))
        .ok_or_else(|| "no free controller port for TUN".to_string())?;
    let secret = crate::kernel::new_secret();
    map.insert(
        Yaml::String("external-controller".into()),
        Yaml::String(format!("127.0.0.1:{controller_port}")),
    );
    map.insert(Yaml::String("secret".into()), Yaml::String(secret.clone()));

    let yaml = serde_yaml::to_string(&doc).map_err(|e| format!("serialize tun config: {e}"))?;
    let out = write_unique_tun_config(data_root, &yaml)?;
    Ok((out, controller_port, secret))
}

/// Build a TUN config for hot-reloading the live helper-owned kernel via
/// `PUT /configs?force=true`, preserving its live `mixed-port`,
/// `external-controller` port, and `secret`.
pub fn prepare_tun_reload_config(
    data_root: &Path,
    final_path: &Path,
    rule_mode: Option<&str>,
    mixed_port: u16,
    controller_port: u16,
    secret: &str,
) -> Result<PathBuf, String> {
    let mut doc = build_tun_config_doc(data_root, final_path, rule_mode)?;
    let Yaml::Mapping(map) = &mut doc else {
        return Err("final.yaml is not a mapping".to_string());
    };
    map.insert(
        Yaml::String("mixed-port".into()),
        Yaml::Number(u64::from(mixed_port).into()),
    );
    map.insert(
        Yaml::String("external-controller".into()),
        Yaml::String(format!("127.0.0.1:{controller_port}")),
    );
    map.insert(Yaml::String("secret".into()), Yaml::String(secret.to_string()));
    let yaml = serde_yaml::to_string(&doc).map_err(|e| format!("serialize tun config: {e}"))?;
    write_unique_tun_config(data_root, &yaml)
}

/// Write a TUN config to its own file under runtime/tun/ and clean up files
/// from older sessions (keeping recent ones in case the helper is still reading
/// them while an earlier kernel is winding down). Each TUN start gets a unique
/// path so an in-flight helper restart never reads a newer session's ports.
fn write_unique_tun_config(data_root: &Path, yaml: &str) -> Result<PathBuf, String> {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let runtime = data_root.join("runtime").join("tun");
    std::fs::create_dir_all(&runtime).map_err(|e| format!("create tun runtime dir: {e}"))?;
    // Restrict the runtime directory to the current user (contains the secret).
    let _ = aether_sys::restrict_dir_to_current_user(&runtime);
    let out = runtime.join(format!("config-{}-{seq}.yaml", std::process::id()));
    std::fs::write(&out, yaml).map_err(|e| format!("write tun config: {e}"))?;

    // Best-effort housekeeping of older configs in our own runtime/tun dir.
    let mut old: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(&runtime)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let name = p.file_name()?.to_string_lossy();
            if p != out && name.starts_with("config-") && name.ends_with(".yaml") {
                let mtime = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((mtime, p))
            } else {
                None
            }
        })
        .collect();
    old.sort_by_key(|(t, _)| *t);
    let excess = old.len().saturating_sub(4);
    for (_, p) in old.into_iter().take(excess) {
        let _ = std::fs::remove_file(p);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aether_core::profile::manager::ProfileMeta;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "aether-tun-test-{}-{tag}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn resolves_explicitly_active_profile() {
        let root = temp_dir("active");
        let mgr = ProfileManager::new(root.join("profiles"));
        mgr.upsert(ProfileMeta::new("p1", "One")).unwrap();
        mgr.upsert(ProfileMeta::new("p2", "Two")).unwrap();
        mgr.set_active("p2").unwrap();
        assert_eq!(resolve_active_profile(&root, None).unwrap(), "p2");
        // last_applied is ignored when an explicit active profile exists.
        assert_eq!(resolve_active_profile(&root, Some("p1")).unwrap(), "p2");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn falls_back_to_last_applied_then_first() {
        let root = temp_dir("fallback");
        let mgr = ProfileManager::new(root.join("profiles"));
        mgr.upsert(ProfileMeta::new("p1", "One")).unwrap();
        mgr.upsert(ProfileMeta::new("p2", "Two")).unwrap();
        assert_eq!(resolve_active_profile(&root, Some("p2")).unwrap(), "p2");
        assert_eq!(resolve_active_profile(&root, None).unwrap(), "p1");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn no_profile_is_an_error() {
        let root = temp_dir("none");
        assert!(resolve_active_profile(&root, None).is_err());
        assert!(prepare_tun_config(&root, None).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_uses_active_profile_last_good_and_enables_tun() {
        let root = temp_dir("prepare");
        let mgr = ProfileManager::new(root.join("profiles"));
        mgr.upsert(ProfileMeta::new("p1", "One")).unwrap();
        mgr.upsert(ProfileMeta::new("p2", "Two")).unwrap();
        mgr.set_active("p2").unwrap();

        // p1 has a valid version, p2 has none: the config must NOT silently fall
        // back to p1 (the user selected p2).
        let store1 = VersionStore::open(root.join("profiles").join("p1")).unwrap();
        let (v1, _) = store1
            .write_new_version(&[(
                "final.yaml",
                b"mixed-port: 7890\nproxies: []\n",
            )])
            .unwrap();
        store1
            .commit_state(&aether_core::profile::store::StatePointer::new(v1, v1, 0))
            .unwrap();
        assert!(prepare_tun_config(&root, None).is_err(), "p2 has no state yet");

        // Now give p2 a usable version.
        let store2 = VersionStore::open(root.join("profiles").join("p2")).unwrap();
        let (v2, _) = store2
            .write_new_version(&[(
                "final.yaml",
                b"mixed-port: 7891\nproxies: []\ntun:\n  enable: false\n",
            )])
            .unwrap();
        store2
            .commit_state(&aether_core::profile::store::StatePointer::new(v2, v2, 0))
            .unwrap();

        let (path, controller_port, secret) = prepare_tun_config(&root, None).unwrap();
        assert!(controller_port > 0);
        assert!(secret.len() == 64 || secret.len() == 32);
        let text = std::fs::read_to_string(&path).unwrap();
        let doc: Yaml = serde_yaml::from_str(&text).unwrap();
        assert_eq!(doc["tun"]["enable"], Yaml::Bool(true));
        assert_eq!(doc["tun"]["auto-route"], Yaml::Bool(true));
        // Came from p2 (mixed-port 7891), not p1 (7890).
        assert_eq!(doc["mixed-port"], Yaml::Number(7891u64.into()));
        // Own controller endpoint + secret for the helper-owned kernel.
        assert_eq!(
            doc["external-controller"].as_str(),
            Some(format!("127.0.0.1:{controller_port}").as_str())
        );
        assert_eq!(doc["secret"].as_str(), Some(secret.as_str()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_tun_config_injects_rule_mode_and_store_selected() {
        let root = temp_dir("mode");
        let final_path = root.join("final.yaml");
        std::fs::write(&final_path, "mixed-port: 7891\nmode: rule\nproxies: []\n").unwrap();
        let (path, _, _) =
            prepare_tun_config_from_final_with_mode(&root, &final_path, Some("global")).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let doc: Yaml = serde_yaml::from_str(&text).unwrap();
        assert_eq!(doc["mode"].as_str(), Some("global"));
        assert_eq!(doc["profile"]["store-selected"], Yaml::Bool(true));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn each_tun_config_gets_its_own_file_and_does_not_overwrite_previous() {
        let root = temp_dir("unique-cfg");
        let final_path = root.join("final.yaml");
        std::fs::write(&final_path, "mixed-port: 7891\nmode: rule\nproxies: []\n").unwrap();
        let (p1, _, _) = prepare_tun_config_from_final_with_mode(&root, &final_path, Some("rule")).unwrap();
        let (p2, _, _) = prepare_tun_config_from_final_with_mode(&root, &final_path, Some("global")).unwrap();
        assert_ne!(p1, p2, "two TUN starts must not share a mutable config.yaml");
        assert!(p1.is_file() && p2.is_file());
        let d1: Yaml = serde_yaml::from_str(&std::fs::read_to_string(&p1).unwrap()).unwrap();
        let d2: Yaml = serde_yaml::from_str(&std::fs::read_to_string(&p2).unwrap()).unwrap();
        assert_eq!(d1["mode"].as_str(), Some("rule"));
        assert_eq!(d2["mode"].as_str(), Some("global"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_tun_reload_config_preserves_live_ports_secret_tun_and_mode() {
        let root = temp_dir("reload-cfg");
        let final_path = root.join("final.yaml");
        std::fs::write(
            &final_path,
            "mixed-port: 7891\ngeo-update-interval: 0\nmode: rule\nproxies: []\n",
        )
        .unwrap();
        // Hold the live mixed port open to prove reload never calls pick_mixed_port.
        let occupied = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let live_mixed = occupied.local_addr().unwrap().port();
        let live_ctl = 19091u16;
        let live_secret = "live-session-secret";

        let path = prepare_tun_reload_config(
            &root,
            &final_path,
            Some("global"),
            live_mixed,
            live_ctl,
            live_secret,
        )
        .unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let doc: Yaml = serde_yaml::from_str(&text).unwrap();
        assert_eq!(doc["mixed-port"].as_u64(), Some(u64::from(live_mixed)));
        assert_eq!(doc["geo-update-interval"].as_u64(), Some(24));
        assert_eq!(doc["tun"]["enable"], Yaml::Bool(true));
        assert_eq!(doc["dns"]["enable"], Yaml::Bool(true));
        assert_eq!(doc["mode"].as_str(), Some("global"));
        assert_eq!(doc["profile"]["store-selected"], Yaml::Bool(true));
        assert_eq!(
            doc["external-controller"].as_str(),
            Some(format!("127.0.0.1:{live_ctl}").as_str())
        );
        assert_eq!(doc["secret"].as_str(), Some(live_secret));
        let _ = std::fs::remove_dir_all(&root);
    }
}
