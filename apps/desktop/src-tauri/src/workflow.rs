//! Subscription workflow: fetch / import → render → write immutable version →
//! apply through the kernel manager (G1–G5 with staging + rollback).
//!
//! All mutable entry points run under a single commit lock so manual refresh,
//! scheduled refresh, override edits and profile switches are serialised.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aether_core::hash::sha256_hex;
use aether_core::profile::fetch::{fetch_subscription, HttpGetter, DEFAULT_USER_AGENT};
use aether_core::profile::local_import::{
    read_local_config, read_local_source_link, source_path_key, write_local_source_link,
    LocalSourceLink,
};
use aether_core::profile::manager::{now_epoch_secs, ProfileManager, ProfileMeta};
use aether_core::profile::render::{detect_kind, render, RenderInput, RuntimeSettings, SourceKind};
use aether_core::profile::staging::StagingPorts;
use aether_core::profile::store::{VersionId, VersionStore};
use aether_core::profile::vpn_scan::{
    discover_vpn_profiles, discover_vpn_profiles_in, is_clash_profile_yaml, VpnDiscovery,
    VpnProfileRoot,
};
use serde::Serialize;

use crate::kernel::{
    cleanup_runtime, free_mixed_port, local_files_of, pick_mixed_port, ApplyOutcome, KernelManager,
};

/// Outcome of an import/refresh/apply round-trip, surfaced to the UI.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub profile_id: String,
    pub version: Option<String>,
    pub kind: Option<SourceKind>,
    pub outcome: ApplyOutcome,
    pub error: Option<String>,
}

/// Outcome of importing / re-reading a locally chosen config file.
///
/// Importing only writes a **pending** immutable version; the returned report
/// never claims the config was applied. `pending` stays `true` until the user
/// applies it through the regular reapply / switch path.
#[derive(Debug, Clone, Serialize)]
pub struct LocalImportReport {
    pub profile_id: String,
    /// Pending (or last applied) version produced for this content.
    pub version: Option<String>,
    pub kind: Option<SourceKind>,
    /// SHA-256 of the raw file bytes.
    pub digest: String,
    /// `false` when the file content is identical to the last import.
    pub changed: bool,
    /// `true` while a pending version waits to be applied.
    pub pending: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VpnScanStatus {
    Imported,
    Updated,
    Unchanged,
    Failed,
}

/// Per-file outcome of an automatic installed-VPN scan.
#[derive(Debug, Clone, Serialize)]
pub struct VpnScanItem {
    pub profile_id: String,
    pub name: String,
    pub source_path: String,
    pub client: String,
    pub version: Option<String>,
    pub status: VpnScanStatus,
    pub pending: bool,
    pub error: Option<String>,
}

/// Outcome of an installed-VPN profile scan + pending-version import pass.
#[derive(Debug, Clone, Serialize)]
pub struct VpnScanReport {
    pub searched_roots: Vec<String>,
    pub detected_clients: Vec<String>,
    pub found: usize,
    pub imported: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub skipped: usize,
    pub metadata_updated: usize,
    pub items: Vec<VpnScanItem>,
    pub errors: Vec<String>,
}

impl VpnScanReport {
    pub fn has_changes(&self) -> bool {
        self.imported > 0 || self.updated > 0 || self.metadata_updated > 0
    }
}

/// Coordinates profile storage, rendering and kernel application.
pub struct Workflow {
    pub data_root: PathBuf,
    pub profiles: ProfileManager,
    pub kernel: KernelManager,
    commit_lock: Mutex<()>,
}

impl Workflow {
    pub fn new(data_root: PathBuf, kernel: KernelManager) -> Self {
        let profiles = ProfileManager::new(data_root.join("profiles"));
        Workflow {
            data_root,
            profiles,
            kernel,
            commit_lock: Mutex::new(()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.commit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn store_for(&self, profile_id: &str) -> VersionStore {
        VersionStore::new(self.data_root.join("profiles").join(profile_id))
    }

    /// Startup housekeeping: remove stale runtime/staging dirs and report
    /// whether a previous session left an unconfirmed switch (active != last_good).
    pub fn startup_housekeeping(&self) -> (usize, bool) {
        let removed = cleanup_runtime(&self.data_root);
        let mut needs_attention = false;
        if let Ok(list) = self.profiles.list() {
            for meta in list {
                let store = self.store_for(&meta.id);
                if let Ok(state) = store.read_state() {
                    if state.active != state.last_good {
                        needs_attention = true;
                    }
                }
            }
        }
        (removed, needs_attention)
    }

    /// Import pasted content (Clash YAML / base64 / node list) as a new version
    /// and apply it.
    pub fn import_pasted(
        &self,
        profile_id: &str,
        name: &str,
        content: &str,
        runtime_override: Option<&RuntimeSettings>,
    ) -> UpdateReport {
        let _guard = self.lock();
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return fail(profile_id, format!("{e}"));
        }
        if content.trim().is_empty() {
            return fail(profile_id, "imported content is empty".to_string());
        }
        self.ensure_profile(profile_id, name);
        self.write_and_apply(profile_id, content.as_bytes(), runtime_override, false)
    }

    /// Refresh a single profile's subscription metadata (name, userinfo,
    /// `updated_at`) without restarting the kernel or touching `active` /
    /// `last_good`. Used to update inactive URL subscriptions in bulk.
    pub fn refresh_profile_metadata(
        &self,
        profile_id: &str,
        getter: &dyn HttpGetter,
    ) -> Result<bool, String> {
        ProfileManager::validate_id(profile_id).map_err(|e| e.to_string())?;
        let meta = {
            let _guard = self.lock();
            match self.profiles.get(profile_id) {
                Ok(Some(m)) => m,
                Ok(None) => return Err("profile does not exist".to_string()),
                Err(e) => return Err(format!("{e}")),
            }
        };
        let Some(url) = meta.url.clone() else {
            return Ok(false);
        };
        let ua = meta.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT);
        let fetched = fetch_subscription(getter, &url, ua);
        let _guard = self.lock();
        match fetched {
            Ok(fetched) => {
                let Ok(Some(mut current)) = self.profiles.get(profile_id) else {
                    return Ok(false);
                };
                if current.url != meta.url {
                    return Ok(false);
                }
                current.update_suggested_name(fetched.suggested_name.as_deref());
                if fetched.userinfo.is_some() {
                    current.userinfo = fetched.userinfo;
                }
                current.updated_at = now_epoch_secs();
                current.last_error = None;
                self.profiles
                    .upsert(current)
                    .map_err(|e| format!("{e}"))?;
                Ok(true)
            }
            Err(e) => {
                let msg = format!("fetch failed: {e}");
                let _ = self.profiles.record_error(profile_id, msg.clone());
                Err(msg)
            }
        }
    }

    /// Refresh a profile from its subscription URL.
    pub fn refresh_profile(
        &self,
        profile_id: &str,
        getter: &dyn HttpGetter,
        runtime_override: Option<&RuntimeSettings>,
    ) -> UpdateReport {
        let _guard = self.lock();
        let meta = match self.profiles.get(profile_id) {
            Ok(Some(m)) => m,
            Ok(None) => return fail(profile_id, "profile does not exist".to_string()),
            Err(e) => return fail(profile_id, format!("{e}")),
        };
        let Some(url) = meta.url.clone() else {
            return fail(profile_id, "profile has no subscription url".to_string());
        };
        let ua = meta.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT);
        let fetched = match fetch_subscription(getter, &url, ua) {
            Ok(f) => f,
            Err(e) => {
                let _ = self.profiles.record_error(profile_id, e.to_string());
                return fail(profile_id, format!("fetch failed: {e}"));
            }
        };
        let report = self.write_and_apply(profile_id, &fetched.body, runtime_override, false);
        if let Ok(Some(mut updated)) = self.profiles.get(profile_id) {
            updated.update_suggested_name(fetched.suggested_name.as_deref());
            updated.userinfo = fetched.userinfo.clone();
            let _ = self.profiles.upsert(updated);
        }
        if report.error.is_none() {
            let _ = self.profiles.record_success(profile_id, fetched.userinfo, now_epoch_secs());
        } else if let Some(err) = &report.error {
            let _ = self.profiles.record_error(profile_id, err.clone());
        }
        report
    }

    /// Re-apply the current `last_good` version (e.g. after an override edit or
    /// when switching the active profile). Takes the commit lock itself; callers
    /// must NOT hold it.
    pub fn reapply_override(&self, profile_id: &str) -> UpdateReport {
        self.reapply_impl(profile_id, false)
    }

    /// Like [`Self::reapply_override`], but **forces the kernel to restart even
    /// when the rendered config is byte-identical** to what is currently served.
    /// Used after a kernel binary update: the content is the same by design,
    /// only the executable changed.
    pub fn reapply_override_forced(&self, profile_id: &str) -> UpdateReport {
        self.reapply_impl(profile_id, true)
    }

    fn reapply_impl(&self, profile_id: &str, force_restart: bool) -> UpdateReport {
        let _guard = self.lock();
        let store = self.store_for(profile_id);
        let profile_dir = self.profiles.profile_dir(profile_id);
        // A locally imported file leaves a pending version behind. Applying the
        // profile promotes that pending content through the regular pipeline;
        // only after the apply succeeds is the link marked as applied.
        if let Ok(Some(mut link)) = read_local_source_link(&profile_dir) {
            if let Some(pending) = link.pending_version {
                if store.version_is_usable(pending) {
                    if let Ok(bytes) = store.read_version_file(pending, "source.yaml") {
                        let report = self.write_and_apply(profile_id, &bytes, None, force_restart);
                        if report.error.is_none() {
                            let applied = report
                                .version
                                .as_deref()
                                .and_then(|v| VersionId::parse(v).ok())
                                .unwrap_or(pending);
                            link.mark_applied(applied);
                            if let Err(e) = write_local_source_link(&profile_dir, &link) {
                                eprintln!("local source link update failed: {e}");
                            }
                        }
                        return report;
                    }
                }
            }
        }
        let state = match store.recover_on_startup() {
            Ok(out) => out.state,
            Err(e) => return fail(profile_id, format!("state recovery: {e}")),
        };
        let Some(state) = state else {
            return fail(profile_id, "no usable version to re-render".to_string());
        };
        let source = match store.read_version_file(state.last_good, "source.yaml") {
            Ok(bytes) => bytes,
            Err(e) => return fail(profile_id, format!("read source.yaml: {e}")),
        };
        self.write_and_apply(profile_id, &source, None, force_restart)
    }

    /// Mark a locally discovered profile as explicitly adopted into the user's
    /// own subscription list (`我的订阅`) without restarting or switching the
    /// active kernel. Any `pending_version` is kept so applying/activating it
    /// later still runs the full staging pipeline.
    pub fn adopt_local_profile(&self, profile_id: &str) -> Result<(), String> {
        let _guard = self.lock();
        ProfileManager::validate_id(profile_id).map_err(|e| e.to_string())?;
        let profile_dir = self.profiles.profile_dir(profile_id);
        let mut link = read_local_source_link(&profile_dir)
            .map_err(|e| format!("read local source: {e}"))?
            .ok_or_else(|| "profile is not linked to a local file".to_string())?;
        if link.adopted {
            return Ok(());
        }
        link.mark_adopted();
        write_local_source_link(&profile_dir, &link)
            .map_err(|e| format!("write local source link: {e}"))
    }

    /// Local-source link of a profile, if it was imported from a local file.
    pub fn local_source_for(&self, profile_id: &str) -> Option<LocalSourceLink> {
        read_local_source_link(&self.profiles.profile_dir(profile_id))
            .ok()
            .flatten()
    }

    /// Scan the supported installed VPN profile directories and import every
    /// discovered Clash-compatible YAML config as a pending version. Nothing is
    /// applied or fetched.
    pub fn scan_vpn_profiles(&self) -> VpnScanReport {
        self.scan_vpn_discovery(discover_vpn_profiles())
    }

    /// Like [`Self::scan_vpn_profiles`] with explicit roots (tests).
    pub fn scan_vpn_profiles_in(&self, roots: &[VpnProfileRoot]) -> VpnScanReport {
        self.scan_vpn_discovery(discover_vpn_profiles_in(roots))
    }

    fn scan_vpn_discovery(&self, discovery: VpnDiscovery) -> VpnScanReport {
        let _guard = self.lock();
        let mut source_metadata = HashMap::new();
        for candidate in &discovery.candidates {
            if candidate.client == "FlClash" {
                let root = Path::new(&candidate.source_root);
                if let Some(database) = root.parent().map(|parent| parent.join("database.sqlite")) {
                    source_metadata.entry(database).or_insert_with(|| None);
                }
            }
        }
        for (path, rows) in &mut source_metadata {
            *rows = aether_sys::flclash_profile_metadata(path).ok();
        }
        let existing = self.profiles.list().unwrap_or_default();
        let existing_ids: HashSet<String> = existing.iter().map(|meta| meta.id.clone()).collect();
        let mut linked_by_path: HashMap<String, (String, String)> = HashMap::new();
        for meta in &existing {
            if let Ok(Some(link)) =
                read_local_source_link(&self.profiles.profile_dir(&meta.id))
            {
                linked_by_path
                    .entry(source_path_key(&link.source_path))
                    .or_insert_with(|| (meta.id.clone(), meta.name.clone()));
            }
        }
        let existing_names: HashMap<&str, &str> = existing
            .iter()
            .map(|meta| (meta.id.as_str(), meta.name.as_str()))
            .collect();

        let mut report = VpnScanReport {
            searched_roots: discovery.searched_roots,
            detected_clients: discovery.detected_clients,
            found: 0,
            imported: 0,
            updated: 0,
            unchanged: 0,
            failed: discovery.errors.len(),
            skipped: discovery.skipped,
            metadata_updated: 0,
            items: Vec::new(),
            errors: discovery.errors,
        };

        for candidate in discovery.candidates {
            report.found += 1;
            let mapped = linked_by_path.get(&source_path_key(&candidate.source_path));
            let (profile_id, previous_name) = match mapped {
                Some((id, name)) => (id.clone(), Some(name.clone())),
                None => (candidate.profile_id.clone(), None),
            };
            let existed = existing_ids.contains(&profile_id);
            let name = previous_name
                .or_else(|| existing_names.get(profile_id.as_str()).map(|s| (*s).to_string()))
                .unwrap_or_else(|| candidate.name.clone());

            let (source_path, bytes) = match read_local_config(Path::new(&candidate.source_path)) {
                Ok(value) => value,
                Err(e) => {
                    report.failed += 1;
                    report.items.push(VpnScanItem {
                        profile_id,
                        name,
                        source_path: candidate.source_path,
                        client: candidate.client,
                        version: None,
                        status: VpnScanStatus::Failed,
                        pending: false,
                        error: Some(e.to_string()),
                    });
                    continue;
                }
            };
            if !is_clash_profile_yaml(&bytes) {
                report.failed += 1;
                report.items.push(VpnScanItem {
                    profile_id,
                    name,
                    source_path,
                    client: candidate.client,
                    version: None,
                    status: VpnScanStatus::Failed,
                    pending: false,
                    error: Some("not a valid Clash YAML profile".to_string()),
                });
                continue;
            }

            let imported = self.import_local_bytes(&profile_id, &name, &source_path, &bytes);
            if let Some(error) = imported.error {
                report.failed += 1;
                report.items.push(VpnScanItem {
                    profile_id,
                    name,
                    source_path,
                    client: candidate.client,
                    version: imported.version,
                    status: VpnScanStatus::Failed,
                    pending: false,
                    error: Some(error),
                });
                continue;
            }

            let mut name = name;
            if let Some(source) = Path::new(&candidate.source_root).parent()
                .and_then(|parent| source_metadata.get(&parent.join("database.sqlite")))
                .and_then(Option::as_ref)
                .and_then(|rows| rows.iter().find(|row| Path::new(&source_path).file_stem().and_then(|stem| stem.to_str()) == Some(row.id.as_str())))
            {
                if let Ok(Some(mut meta)) = self.profiles.get(&profile_id) {
                    let previous = meta.clone();
                    meta.update_suggested_name(Some(&source.name));
                    if source.userinfo.is_some() { meta.userinfo = source.userinfo.clone(); }
                    if let Some(updated_at) = source.updated_at { meta.updated_at = updated_at; }
                    name = meta.name.clone();
                    if previous != meta && self.profiles.upsert(meta).is_ok() {
                        report.metadata_updated += 1;
                    }
                }
            }

            let status = if !imported.changed {
                report.unchanged += 1;
                VpnScanStatus::Unchanged
            } else if existed {
                report.updated += 1;
                VpnScanStatus::Updated
            } else {
                report.imported += 1;
                VpnScanStatus::Imported
            };
            report.items.push(VpnScanItem {
                profile_id,
                name,
                source_path,
                client: candidate.client,
                version: imported.version,
                status,
                pending: imported.pending,
                error: None,
            });
        }

        report
    }

    /// Import a user-chosen local YAML/config file into `profile_id` as a
    /// **pending** version. Does not touch the kernel, active profile, URL or
    /// system proxy.
    pub fn import_local_file(&self, profile_id: &str, name: &str, path: &str) -> LocalImportReport {
        let _guard = self.lock();
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return local_fail(profile_id, format!("{e}"));
        }
        let (source_path, bytes) = match read_local_config(std::path::Path::new(path)) {
            Ok(v) => v,
            Err(e) => return local_fail(profile_id, format!("{e}")),
        };
        self.import_local_bytes(profile_id, name, &source_path, &bytes)
    }

    /// Re-read the remembered local file of `profile_id` and, when its content
    /// changed, write a new pending version. Does not touch the kernel.
    pub fn sync_local_file(&self, profile_id: &str) -> LocalImportReport {
        let _guard = self.lock();
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return local_fail(profile_id, format!("{e}"));
        }
        let profile_dir = self.profiles.profile_dir(profile_id);
        let link = match read_local_source_link(&profile_dir) {
            Ok(Some(l)) => l,
            Ok(None) => {
                return local_fail(
                    profile_id,
                    "profile is not linked to a local file".to_string(),
                )
            }
            Err(e) => return local_fail(profile_id, format!("read local source: {e}")),
        };
        let (source_path, bytes) = match read_local_config(std::path::Path::new(&link.source_path))
        {
            Ok(v) => v,
            Err(e) => return local_fail(profile_id, format!("{e}")),
        };
        let name = self
            .profiles
            .get(profile_id)
            .ok()
            .flatten()
            .map(|m| m.name)
            .unwrap_or_default();
        self.import_local_bytes(profile_id, &name, &source_path, &bytes)
    }

    fn import_local_bytes(
        &self,
        profile_id: &str,
        name: &str,
        source_path: &str,
        bytes: &[u8],
    ) -> LocalImportReport {
        let now = now_epoch_secs();
        let digest = sha256_hex(bytes);
        let profile_dir = self.profiles.profile_dir(profile_id);
        let existing = read_local_source_link(&profile_dir).ok().flatten();
        if let Some(link) = &existing {
            if link.is_unchanged(&digest) {
                self.ensure_profile(profile_id, name);
                return LocalImportReport {
                    profile_id: profile_id.to_string(),
                    version: link.pending_version.or(link.applied_version).map(|v| v.to_string()),
                    kind: None,
                    digest,
                    changed: false,
                    pending: link.is_pending(),
                    error: None,
                };
            }
        }
        let store = self.store_for(profile_id);
        let version_id = match store.next_version_id() {
            Ok(v) => v,
            Err(e) => return local_fail(profile_id, format!("next version id: {e}")),
        };
        let override_yaml = self.profiles.read_override(profile_id).ok().flatten();
        let rendered = match render(&RenderInput {
            profile_id,
            version_dir: &version_id.dir_name(),
            source: bytes,
            override_yaml: override_yaml.as_deref(),
            runtime: &RuntimeSettings::default(),
        }) {
            Ok(r) => r,
            Err(e) => return local_fail(profile_id, format!("render failed: {e}")),
        };
        let (written_id, _) =
            match store.write_new_version(&[("source.yaml", rendered.source_yaml.as_slice())]) {
                Ok(v) => v,
                Err(e) => return local_fail(profile_id, format!("write version: {e}")),
            };
        debug_assert_eq!(written_id, version_id);

        self.ensure_profile(profile_id, name);
        if let Ok(Some(mut meta)) = self.profiles.get(profile_id) {
            meta.updated_at = now;
            meta.last_error = None;
            let _ = self.profiles.upsert(meta);
        }
        let mut link = existing.unwrap_or_default();
        link.mark_synced(source_path.to_string(), digest.clone(), Some(written_id), now);
        if let Err(e) = write_local_source_link(&profile_dir, &link) {
            return local_fail(profile_id, format!("write local source link: {e}"));
        }
        LocalImportReport {
            profile_id: profile_id.to_string(),
            version: Some(written_id.to_string()),
            kind: Some(rendered.kind),
            digest,
            changed: true,
            pending: true,
            error: None,
        }
    }

    fn ensure_profile(&self, profile_id: &str, name: &str) {
        if let Ok(Some(_)) = self.profiles.get(profile_id) {
            return;
        }
        let meta = ProfileMeta::new(profile_id, if name.is_empty() { profile_id } else { name });
        let _ = self.profiles.upsert(meta);
    }

    /// Render the payload, write a new immutable version, then run the full
    /// staging + G1–G5 pipeline against the kernel.
    ///
    /// `force_restart` disables the "same content" short-circuit: the kernel is
    /// restarted even when the rendered `final.yaml` is unchanged (a kernel
    /// binary update changes the executable, not the config).
    fn write_and_apply(
        &self,
        profile_id: &str,
        payload: &[u8],
        runtime_override: Option<&RuntimeSettings>,
        force_restart: bool,
    ) -> UpdateReport {
        let store = self.store_for(profile_id);
        let override_yaml = self.profiles.read_override(profile_id).ok().flatten();
        // Intentional kernel restart in progress: the background health monitor
        // must not treat the restart window as an unexpected exit.
        let _tg = self.kernel.begin_transition();

        // Decide the mixed port. **The port is sticky**: the Windows system-proxy
        // snapshot points at it, so silently picking a new port on a restart would
        // leave the system proxy pointing at a dead port. A running kernel keeps
        // its port; with none running (first start, or a restart after a stop /
        // failed update rollback) the last used port is preferred and only a port
        // that is actually taken is replaced by a free one.
        let mixed_port = if self.kernel.active_kernel() != crate::kernel::ActiveKernel::None {
            self.kernel.mixed_port()
        } else {
            let p = pick_mixed_port(self.kernel.mixed_port());
            *self
                .kernel
                .mixed_port
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = p;
            p
        };
        let runtime = runtime_override.cloned().unwrap_or_else(|| RuntimeSettings {
            mixed_port,
            controller_port: 0,
            secret: String::new(),
            mode: "rule".to_string(),
            log_level: "warning".to_string(),
            tun_enable: false,
        });

        // Allocate the next version id, then render with that directory name.
        let version_id = match store.next_version_id() {
            Ok(v) => v,
            Err(e) => return fail(profile_id, format!("next version id: {e}")),
        };
        let version_dir = version_id.dir_name();
        let kind = detect_kind(payload);
        let rendered = match render(&RenderInput {
            profile_id,
            version_dir: &version_dir,
            source: payload,
            override_yaml: override_yaml.as_deref(),
            runtime: &runtime,
        }) {
            Ok(r) => r,
            Err(e) => return fail(profile_id, format!("render failed: {e}")),
        };

        // "Same content" skip: only when the rendered final.yaml is byte-identical
        // to the current last_good's final.yaml (subscription, override, UI
        // options and template all unchanged) **and the running kernel is
        // actually serving this profile + that exact version**. Without the
        // second condition, switching back from profile B to A would be skipped
        // because A's history happens to render identically.
        //
        // Never skipped when `force_restart` is set (kernel binary update).
        if let Ok(state) = store.read_state() {
            let (running_profile, running_version) = self.kernel.running_target();
            let prev_final = store.read_version_file(state.last_good, "final.yaml").ok();
            if same_content_skip(
                force_restart,
                profile_id,
                state.last_good,
                running_profile.as_deref(),
                running_version,
                self.kernel.active_kernel(),
                prev_final.as_deref(),
                &rendered.final_yaml,
            ) {
                return UpdateReport {
                    profile_id: profile_id.to_string(),
                    version: Some(state.last_good.to_string()),
                    kind: Some(kind),
                    outcome: ApplyOutcome {
                        ok: true,
                        version: Some(state.last_good.to_string()),
                        gates: Vec::new(),
                        error: None,
                        rollback_failed: false,
                    },
                    error: None,
                };
            }
        }

        // Write the immutable version directory (source.yaml + final.yaml).
        let written = store.write_new_version(&[
            ("source.yaml", rendered.source_yaml.as_slice()),
            ("final.yaml", rendered.final_yaml.as_slice()),
        ]);
        let (written_id, _hashes) = match written {
            Ok(w) => w,
            Err(e) => return fail(profile_id, format!("write version: {e}")),
        };
        debug_assert_eq!(written_id, version_id);

        let local_files = local_files_of(&rendered.final_yaml);
        let staging_mixed = free_mixed_port();
        let staging_ctrl = (0..16).find_map(|_| {
            let p = free_port()?;
            if Some(p) != staging_mixed {
                Some(p)
            } else {
                None
            }
        });
        let staging_ports = match (staging_mixed, staging_ctrl) {
            (Some(m), Some(c)) => StagingPorts {
                mixed_port: m,
                controller_port: c,
            },
            _ => return fail(profile_id, "no free port for staging".to_string()),
        };

        let outcome = self.kernel.apply_candidate(
            profile_id,
            written_id,
            &rendered.final_yaml,
            &local_files,
            staging_ports,
        );
        let ok = outcome.ok;
        let error = if ok {
            None
        } else {
            Some(outcome.error.clone().unwrap_or_else(|| "apply failed".to_string()))
        };
        // A successful apply makes this profile the active one — keep
        // `profiles.json` in sync so the UI, TUN config and "same content" check
        // all agree on which subscription the kernel is serving.
        if ok {
            let _ = self.profiles.set_active(profile_id);
        }
        UpdateReport {
            profile_id: profile_id.to_string(),
            version: outcome.version.clone(),
            kind: Some(kind),
            outcome,
            error,
        }
    }

    /// List profile summaries for the UI.
    pub fn list_profiles(&self) -> aether_core::CoreResult<Vec<ProfileMeta>> {
        self.profiles.list()
    }

    pub fn refresh_subscription_metadata(&self, only_placeholders: bool) -> usize {
        let mut updated = 0;
        for meta in self.profiles.list().unwrap_or_default() {
            let Some(url) = meta.url.as_deref() else { continue };
            if only_placeholders {
                let mut probe = meta.clone();
                probe.update_suggested_name(Some("订阅名称"));
                if probe.name == meta.name { continue; }
            }
            let local_proxy = (self.kernel.active_kernel() != crate::kernel::ActiveKernel::None)
                .then(|| format!("127.0.0.1:{}", self.kernel.mixed_port()));
            let getter = aether_sys::FallbackHttpGetter { local_proxy };
            let Ok(fetched) = fetch_subscription(&getter, url, meta.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT)) else { continue };
            let _guard = self.lock();
            let Ok(Some(mut current)) = self.profiles.get(&meta.id) else { continue };
            if current.url != meta.url { continue; }
            let previous = current.clone();
            current.update_suggested_name(fetched.suggested_name.as_deref());
            if fetched.userinfo.is_some() { current.userinfo = fetched.userinfo; }
            if previous != current && self.profiles.upsert(current).is_ok() { updated += 1; }
        }
        updated
    }

    /// Ensure the sidecar kernel is running: if not, re-apply the active
    /// profile's `last_good` (full staging + G1–G5). Used when switching back
    /// from TUN (whose kernel is owned by the privileged helper) to SystemProxy.
    pub fn ensure_running(&self) -> UpdateReport {
        self.ensure_running_impl(false)
    }

    /// Like [`Self::ensure_running`], but **forces the kernel to restart even
    /// when the rendered config is byte-identical**. Used after a kernel binary
    /// update when no profile is marked active: the non-forced path would
    /// short-circuit on "same content" and leave the old process running.
    pub fn ensure_running_forced(&self) -> UpdateReport {
        self.ensure_running_impl(true)
    }

    fn ensure_running_impl(&self, force_restart: bool) -> UpdateReport {
        let active = self
            .profiles
            .list()
            .ok()
            .and_then(|list| {
                list.iter()
                    .find(|p| p.active)
                    .or_else(|| list.first())
                    .map(|p| p.id.clone())
            });
        let Some(id) = active else {
            return fail("", "no profile configured".to_string());
        };
        if force_restart {
            self.reapply_override_forced(&id)
        } else {
            self.reapply_override(&id)
        }
    }

    /// Delete a profile (stops the kernel first if it was active).
    ///
    /// The kernel is stopped via `stop_active`, so a helper-owned TUN kernel is
    /// stopped too; the caller (`remove_profile` command) then restores the
    /// system proxy and converges the mode machine.
    pub fn remove_profile(&self, profile_id: &str) -> Result<(), String> {
        let _guard = self.lock();
        let was_active = self
            .profiles
            .get(profile_id)
            .ok()
            .flatten()
            .map(|p| p.active)
            .unwrap_or(false);
        if was_active {
            self.kernel.stop_active();
        }
        self.profiles.remove(profile_id).map_err(|e| e.to_string())
    }

    /// Switch the active profile to `profile_id`, re-applying its `last_good`.
    ///
    /// If the re-apply fails, the previously active profile is restored so a
    /// failed cross-profile switch never leaves `profiles.json` pointing at a
    /// profile that is not actually being served.
    pub fn switch_profile(&self, profile_id: &str) -> UpdateReport {
        let previous_active: Option<String> = {
            let _guard = self.lock();
            let prev = self
                .profiles
                .list()
                .ok()
                .and_then(|l| l.iter().find(|p| p.active).map(|p| p.id.clone()));
            if let Err(e) = self.profiles.set_active(profile_id) {
                return fail(profile_id, format!("{e}"));
            }
            prev
        };
        let report = self.reapply_override(profile_id);
        if report.error.is_some() {
            if let Some(prev) = previous_active {
                if prev != profile_id {
                    let _guard = self.lock();
                    let _ = self.profiles.set_active(&prev);
                }
            }
        }
        report
    }

    /// Save a subscription URL + metadata for a profile (no fetch yet).
    pub fn save_profile_meta(&self, meta: ProfileMeta) -> Result<(), String> {
        let _guard = self.lock();
        self.profiles.upsert(meta).map_err(|e| e.to_string())
    }

    /// Write the user override YAML and re-apply the profile.
    pub fn save_override(&self, profile_id: &str, text: Option<&str>) -> UpdateReport {
        let _guard = self.lock();
        if let Err(e) = self.profiles.write_override(profile_id, text) {
            return fail(profile_id, format!("write override: {e}"));
        }
        drop(_guard);
        self.reapply_override(profile_id)
    }
}

fn free_port() -> Option<u16> {
    std::net::TcpListener::bind(("127.0.0.1", 0))
        .ok()
        .and_then(|l| l.local_addr().ok().map(|a| a.port()))
}

fn fail(profile_id: &str, error: String) -> UpdateReport {
    UpdateReport {
        profile_id: profile_id.to_string(),
        version: None,
        kind: None,
        outcome: ApplyOutcome {
            ok: false,
            version: None,
            gates: Vec::new(),
            error: Some(error.clone()),
            rollback_failed: false,
        },
        error: Some(error),
    }
}

fn local_fail(profile_id: &str, error: String) -> LocalImportReport {
    LocalImportReport {
        profile_id: profile_id.to_string(),
        version: None,
        kind: None,
        digest: String::new(),
        changed: false,
        pending: false,
        error: Some(error),
    }
}

/// Decide whether `write_and_apply` may short-circuit with "same content"
/// (skipping the kernel restart).
///
/// The skip is only legitimate when **all** of these hold:
/// * this is not a forced restart (a kernel binary update swaps the executable
///   while the rendered config stays byte-identical, so the skip would leave
///   the old process running);
/// * the running sidecar serves this profile at that exact `last_good` version;
/// * the rendered `final.yaml` is byte-identical to the stored one.
fn same_content_skip(
    force_restart: bool,
    profile_id: &str,
    last_good: VersionId,
    running_profile: Option<&str>,
    running_version: Option<VersionId>,
    active: crate::kernel::ActiveKernel,
    prev_final: Option<&[u8]>,
    rendered_final: &[u8],
) -> bool {
    if force_restart {
        return false;
    }
    let serving_this = running_profile == Some(profile_id)
        && running_version == Some(last_good)
        && active == crate::kernel::ActiveKernel::Sidecar;
    serving_this && prev_final == Some(rendered_final)
}

/// Shared handle type used by the Tauri app state.
pub type SharedWorkflow = Arc<Workflow>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::ActiveKernel;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-workflow-test-{}-{}-{}",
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

    fn local_workflow(tag: &str) -> (TempDir, Workflow) {
        let tmp = TempDir::new(tag);
        let data = tmp.path().join("data");
        let km = KernelManager::new(data.clone(), tmp.path().join("mihomo.exe"));
        (tmp, Workflow::new(data, km))
    }

    #[test]
    fn local_import_creates_pending_version_without_applying() {
        let (tmp, wf) = local_workflow("local-pending");
        let src = tmp.path().join("config.yaml");
        fs::write(&src, b"proxies:\n  - name: a\n    type: direct\n").unwrap();
        let report = wf.import_local_file("local-a", "A", src.to_str().unwrap());
        assert!(report.error.is_none(), "{:?}", report.error);
        assert!(report.changed);
        assert!(report.pending);
        assert_eq!(report.version.as_deref(), Some("v0001"));
        assert_eq!(report.kind, Some(SourceKind::ClashYaml));

        let meta = wf.profiles.get("local-a").unwrap().unwrap();
        assert!(!meta.active);
        assert!(meta.url.is_none());
        assert_eq!(meta.name, "A");

        let link = wf.local_source_for("local-a").unwrap();
        assert!(link.source_path.ends_with("config.yaml"));
        assert_eq!(link.pending_version, Some(VersionId(1)));
        assert!(link.applied_version.is_none());

        // Importing must not create a state pointer, mark the profile active or
        // start a kernel.
        let store = wf.store_for("local-a");
        assert!(store.read_state().is_err());
        assert_eq!(store.list_versions().unwrap(), vec![VersionId(1)]);
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);
        assert!(wf.profiles.list().unwrap().iter().all(|p| !p.active));
    }

    #[test]
    fn local_import_same_digest_does_not_add_a_version() {
        let (tmp, wf) = local_workflow("local-same");
        let src = tmp.path().join("config.yaml");
        fs::write(&src, b"proxies: []\n").unwrap();
        let first = wf.import_local_file("local-a", "A", src.to_str().unwrap());
        assert!(first.changed);

        let second = wf.import_local_file("local-a", "A", src.to_str().unwrap());
        assert!(second.error.is_none());
        assert!(!second.changed);
        assert!(second.pending);
        assert_eq!(second.version.as_deref(), Some("v0001"));
        assert_eq!(wf.store_for("local-a").list_versions().unwrap().len(), 1);
    }

    #[test]
    fn local_import_changed_file_creates_new_pending_version_after_apply() {
        let (tmp, wf) = local_workflow("local-changed");
        let src = tmp.path().join("config.yaml");
        fs::write(&src, b"proxies: []\n").unwrap();
        let first = wf.import_local_file("local-a", "A", src.to_str().unwrap());
        assert!(first.changed);
        assert_eq!(first.version.as_deref(), Some("v0001"));
        let first_digest = first.digest.clone();

        // Simulate a successful apply of the pending version (the kernel is not
        // available in unit tests, so only the link bookkeeping is updated).
        let profile_dir = wf.profiles.profile_dir("local-a");
        let mut link = wf.local_source_for("local-a").unwrap();
        link.mark_applied(VersionId(1));
        write_local_source_link(&profile_dir, &link).unwrap();
        let applied = wf.local_source_for("local-a").unwrap();
        assert!(!applied.is_pending());
        assert_eq!(applied.applied_digest.as_deref(), Some(first_digest.as_str()));

        fs::write(&src, b"proxies:\n  - name: b\n    type: direct\n").unwrap();
        let second = wf.import_local_file("local-a", "A", src.to_str().unwrap());
        assert!(second.error.is_none());
        assert!(second.changed);
        assert!(second.pending);
        assert_eq!(second.version.as_deref(), Some("v0002"));
        assert_ne!(second.digest, first_digest);

        let link = wf.local_source_for("local-a").unwrap();
        assert_eq!(link.pending_version, Some(VersionId(2)));
        assert_eq!(link.applied_version, Some(VersionId(1)));
        assert_eq!(link.applied_digest.as_deref(), Some(first_digest.as_str()));
        assert_eq!(wf.store_for("local-a").list_versions().unwrap().len(), 2);
    }

    #[test]
    fn local_import_rejects_invalid_input_without_creating_profile() {
        let (tmp, wf) = local_workflow("local-bad");
        let missing = wf.import_local_file("local-a", "A", tmp.path().join("nope.yaml").to_str().unwrap());
        assert!(missing.error.is_some());
        assert!(!missing.changed);
        assert!(wf.profiles.get("local-a").unwrap().is_none());

        let bad_id = wf.import_local_file("../evil", "A", "C:\\x.yaml");
        assert!(bad_id.error.is_some());
    }

    #[test]
    fn vpn_scan_imports_nested_valid_profiles_as_pending() {
        let (tmp, wf) = local_workflow("flclash-scan");
        let root = tmp.path().join("flclash-profiles");
        fs::create_dir_all(root.join("providers").join("nested")).unwrap();
        fs::create_dir_all(root.join("backup").join("airport")).unwrap();
        fs::write(
            root.join("369917993569751040.yaml"),
            b"proxies:\n  - name: n1\n    type: direct\n",
        )
        .unwrap();
        fs::write(
            root.join("374894468664397824.yml"),
            b"proxies:\n  - name: n2\n    type: direct\n",
        )
        .unwrap();
        fs::write(
            root.join("backup").join("airport").join("nested.yaml"),
            b"proxies:\n  - name: nested\n    type: direct\n",
        )
        .unwrap();
        fs::write(root.join("broken.yaml"), b"proxies: [").unwrap();
        fs::write(root.join("readme.txt"), b"not yaml").unwrap();
        fs::write(
            root.join("providers").join("nested").join("nested.yaml"),
            b"proxies: []\n",
        )
        .unwrap();

        let roots = [VpnProfileRoot {
            client: "FlClash".to_string(),
            path: root.clone(),
        }];
        let report = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(report.detected_clients, vec!["FlClash"]);
        assert_eq!(report.found, 4);
        assert_eq!(report.imported, 3);
        assert_eq!(report.updated, 0);
        assert_eq!(report.unchanged, 0);
        assert_eq!(report.failed, 1);
        assert_eq!(report.items.len(), 4);
        assert!(report.items.iter().all(|item| item.status != VpnScanStatus::Imported
            || item.pending));
        assert!(report.items.iter().any(|item| item.source_path.contains("backup")));
        assert!(wf.profiles.list().unwrap().iter().all(|meta| !meta.active));
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);

        // A second identical scan must be idempotent and must not add versions.
        let before: Vec<usize> = wf
            .profiles
            .list()
            .unwrap()
            .iter()
            .map(|meta| wf.store_for(&meta.id).list_versions().unwrap().len())
            .collect();
        let again = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(again.imported, 0);
        assert_eq!(again.updated, 0);
        assert_eq!(again.unchanged, 3);
        assert_eq!(again.failed, 1);
        let after: Vec<usize> = wf
            .profiles
            .list()
            .unwrap()
            .iter()
            .map(|meta| wf.store_for(&meta.id).list_versions().unwrap().len())
            .collect();
        assert_eq!(before, after);
    }

    #[test]
    fn vpn_scan_changed_file_creates_new_pending_version() {
        let (tmp, wf) = local_workflow("flclash-changed");
        let root = tmp.path().join("flclash-profiles");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("391433658428297216.yaml");
        fs::write(&file, b"proxies:\n  - name: one\n    type: direct\n").unwrap();
        let roots = [VpnProfileRoot {
            client: "FlClash".to_string(),
            path: root,
        }];

        let first = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(first.imported, 1);
        let id = first.items[0].profile_id.clone();
        assert_eq!(first.items[0].version.as_deref(), Some("v0001"));

        fs::write(&file, b"proxies:\n  - name: two\n    type: direct\n").unwrap();
        let second = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(second.imported, 0);
        assert_eq!(second.updated, 1);
        assert_eq!(second.unchanged, 0);
        assert_eq!(second.items[0].profile_id, id);
        assert_eq!(second.items[0].version.as_deref(), Some("v0002"));
        assert!(second.items[0].pending);
        assert_eq!(wf.store_for(&id).list_versions().unwrap().len(), 2);
    }

    #[test]
    fn vpn_scan_reuses_existing_profile_linked_to_same_path() {
        let (tmp, wf) = local_workflow("flclash-reuse");
        let root = tmp.path().join("flclash-profiles");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("393993697148014592.yaml");
        fs::write(&file, b"proxies:\n  - name: one\n    type: direct\n").unwrap();
        let manual = wf.import_local_file("my-flclash", "我的 FlClash 配置", file.to_str().unwrap());
        assert!(manual.error.is_none());
        let roots = [VpnProfileRoot {
            client: "FlClash".to_string(),
            path: root,
        }];

        let report = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(report.imported, 0);
        assert_eq!(report.updated, 0);
        assert_eq!(report.unchanged, 1);
        assert_eq!(report.items[0].profile_id, "my-flclash");
        assert_eq!(report.items[0].name, "我的 FlClash 配置");
        assert_eq!(wf.profiles.list().unwrap().len(), 1);
        assert_eq!(
            wf.profiles.get("my-flclash").unwrap().unwrap().name,
            "我的 FlClash 配置"
        );
    }

    #[test]
    fn adopt_local_profile_keeps_pending_version_and_survives_rescan() {
        let (tmp, wf) = local_workflow("flclash-adopt");
        let root = tmp.path().join("flclash-profiles");
        fs::create_dir_all(&root).unwrap();
        let file = root.join("sample.yaml");
        fs::write(&file, b"proxies:\n  - name: one\n    type: direct\n").unwrap();
        let roots = [VpnProfileRoot {
            client: "FlClash".to_string(),
            path: root,
        }];

        let first = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(first.imported, 1);
        let id = first.items[0].profile_id.clone();
        assert!(!wf.local_source_for(&id).unwrap().adopted);
        assert_eq!(wf.local_source_for(&id).unwrap().pending_version, Some(VersionId(1)));

        wf.adopt_local_profile(&id).unwrap();
        let adopted = wf.local_source_for(&id).unwrap();
        assert!(adopted.adopted);
        assert_eq!(adopted.pending_version, Some(VersionId(1)));

        let second = wf.scan_vpn_profiles_in(&roots);
        assert_eq!(second.unchanged, 1);
        let after = wf.local_source_for(&id).unwrap();
        assert!(after.adopted);
        assert_eq!(after.pending_version, Some(VersionId(1)));
    }

    #[test]
    fn refresh_profile_metadata_updates_inactive_url_without_activating() {
        struct MockGetter;
        impl HttpGetter for MockGetter {
            fn get(
                &self,
                _url: &str,
                _headers: &[(String, String)],
                _timeout_ms: u32,
            ) -> Result<aether_core::profile::fetch::HttpGetResponse, String> {
                Ok(aether_core::profile::fetch::HttpGetResponse {
                    status: 200,
                    headers: vec![(
                        "Subscription-Userinfo".to_string(),
                        "upload=10; download=20; total=100; expire=1800000000".to_string(),
                    )],
                    body: b"proxies:\n  - name: one\n    type: direct\n".to_vec(),
                })
            }
        }

        let (_tmp, wf) = local_workflow("meta-refresh");
        let mut meta = ProfileMeta::new("inactive-url", "备用订阅");
        meta.url = Some("https://example.com/sub".to_string());
        meta.active = false;
        meta.updated_at = 1;
        meta.last_error = Some("old error".to_string());
        wf.profiles.upsert(meta).unwrap();

        let updated = wf.refresh_profile_metadata("inactive-url", &MockGetter).unwrap();
        assert!(updated);

        let after = wf.profiles.get("inactive-url").unwrap().unwrap();
        assert!(!after.active);
        assert!(after.last_error.is_none());
        assert!(after.updated_at > 1);
        let ui = after.userinfo.expect("userinfo should be updated");
        assert_eq!(ui.upload, Some(10));
        assert_eq!(ui.download, Some(20));
        assert_eq!(ui.total, Some(100));
        assert_eq!(ui.expire, Some(1_800_000_000));
        assert!(wf.store_for("inactive-url").read_state().is_err());
        assert!(wf.store_for("inactive-url").list_versions().unwrap().is_empty());
    }

    #[test]
    fn fail_report_carries_error_and_is_not_ok() {
        let r = fail("p1", "boom".to_string());
        assert_eq!(r.profile_id, "p1");
        assert!(r.version.is_none());
        assert!(!r.outcome.ok);
        assert_eq!(r.error.as_deref(), Some("boom"));
        assert_eq!(r.outcome.error.as_deref(), Some("boom"));
    }

    #[test]
    fn identical_content_skips_the_restart_only_when_not_forced() {
        let v = VersionId::new(3);
        let same = b"final: yaml";
        // Baseline: same profile + same version + running sidecar + identical bytes.
        assert!(same_content_skip(false, "p1", v, Some("p1"), Some(v), ActiveKernel::Sidecar, Some(same), same));
        // A forced restart (kernel binary update) must never short-circuit.
        assert!(!same_content_skip(true, "p1", v, Some("p1"), Some(v), ActiveKernel::Sidecar, Some(same), same));
        // Different rendered config: never skipped.
        assert!(!same_content_skip(false, "p1", v, Some("p1"), Some(v), ActiveKernel::Sidecar, Some(same), b"other"));
        // A different profile / version / kernel kind is never skipped either.
        assert!(!same_content_skip(false, "p1", v, Some("p2"), Some(v), ActiveKernel::Sidecar, Some(same), same));
        assert!(!same_content_skip(false, "p1", v, Some("p1"), Some(VersionId::new(2)), ActiveKernel::Sidecar, Some(same), same));
        assert!(!same_content_skip(false, "p1", v, Some("p1"), Some(v), ActiveKernel::Tun, Some(same), same));
        assert!(!same_content_skip(false, "p1", v, None, None, ActiveKernel::None, None, same));
    }
}
