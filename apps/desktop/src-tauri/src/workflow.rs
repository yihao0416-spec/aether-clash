//! Subscription workflow: fetch / import → render → write immutable version →
//! apply through the kernel manager (G1–G5 with staging + rollback).
//!
//! All mutable entry points run under a single commit lock so manual refresh,
//! scheduled refresh, override edits and profile switches are serialised.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use aether_core::hash::sha256_hex;
use aether_core::profile::fetch::{
    fetch_subscription, validate_subscription_url, HttpGetter, DEFAULT_USER_AGENT,
};
use aether_core::profile::local_import::{
    read_local_config, read_local_source_link, source_path_key, write_local_source_link,
    LocalSourceLink,
};
use aether_core::profile::manager::{now_epoch_secs, ProfileManager, ProfileMeta};
use aether_core::profile::render::{
    render, validate_override, RenderInput, RuntimeSettings, SourceKind,
};
use aether_core::profile::staging::StagingPorts;
use aether_core::CoreResult;
use aether_core::profile::store::StartupDecision;
use aether_core::profile::store::{VersionId, VersionStore};
use aether_core::profile::vpn_scan::{
    discover_vpn_profiles, discover_vpn_profiles_in, is_clash_profile_yaml, VpnDiscovery,
    VpnProfileRoot,
};
use serde::Serialize;

use crate::kernel::{
    cleanup_runtime, free_controller_port, free_mixed_port, pick_mixed_port, ApplyOutcome, KernelManager,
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
    manual_start: bool,
}

impl Workflow {
    pub fn new(data_root: PathBuf, kernel: KernelManager) -> Self {
        let profiles = ProfileManager::new(data_root.join("profiles"));
        Workflow {
            data_root,
            profiles,
            kernel,
            commit_lock: Mutex::new(()),
            manual_start: false,
        }
    }

    pub fn with_manual_start(mut self) -> Self {
        self.manual_start = true;
        self
    }

    fn offline(&self) -> bool {
        self.manual_start && self.kernel.active_kernel() == crate::kernel::ActiveKernel::None
    }

    pub fn queued_version(&self, id: &str) -> Option<VersionId> {
        let path = self.profiles.profile_dir(id).join("queued-version");
        let version = std::fs::read_to_string(path).ok()?;
        VersionId::parse(version.trim()).ok()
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
        let _guard = self.lock();
        let mut removed = cleanup_runtime(&self.data_root);
        // Clean up staging directories left behind if a process crashed after
        // renaming a profile dir out of profiles/ (never touch live processes').
        if let Ok(entries) = std::fs::read_dir(&self.data_root) {
            let self_pid = format!("{}-", std::process::id());
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if let Some(rest) = name.strip_prefix(".profile-removing-") {
                    if !rest.starts_with(&self_pid) && entry.path().is_dir()
                        && std::fs::remove_dir_all(entry.path()).is_ok()
                    {
                        removed += 1;
                    }
                }
            }
        }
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
    /// and apply it. A brand-new profile whose first apply fails is cleaned up so
    /// a failed paste never leaves a broken empty card behind; re-importing into
    /// an existing profile keeps its previous last_good on failure.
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
        let created = match self.ensure_profile(profile_id, name) {
            Ok(created) => created,
            Err(e) => return fail(profile_id, e),
        };
        let report =
            self.write_and_apply(profile_id, content.as_bytes(), runtime_override, false, None);
        if report.outcome.ok {
            self.clear_stale_pending_link(profile_id);
            if let Ok(Some(mut meta)) = self.profiles.get(profile_id) {
                meta.updated_at = now_epoch_secs();
                meta.last_error = None;
                let _ = self.profiles.upsert(meta);
            }
        }
        if created && !report.outcome.ok {
            if let Err(e) = self.profiles.remove(profile_id) {
                return fail(
                    profile_id,
                    format!(
                        "{}; failed to clean up failed import: {e}",
                        report.error.as_deref().unwrap_or("apply failed")
                    ),
                );
            }
        }
        report
    }

    /// Refresh a single profile's subscription metadata (name, userinfo,
    /// updated_at) without restarting the kernel or touching active /
    /// last_good. Used to update inactive URL subscriptions in bulk.
    pub fn refresh_profile_metadata(
        &self,
        profile_id: &str,
        getter: &dyn HttpGetter,
    ) -> Result<bool, String> {
        ProfileManager::validate_id(profile_id).map_err(|e| e.to_string())?;
        let meta = {
            let _guard = self.lock();
            match self.profiles.get(profile_id) {
                Ok(Some(mut m)) => {
                    if m.url.is_none() {
                        if let Some(url) = self.backfill_profile_url_locked(&mut m) {
                            m.url = Some(url);
                        }
                    }
                    m
                }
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
        let current = match self.profiles.get(profile_id) {
            Ok(Some(current)) => current,
            Ok(None) => return Ok(false),
            Err(e) => return Err(format!("{e}")),
        };
        if current.url.as_deref() != Some(url.as_str()) {
            // URL changed while fetching: never write stale userinfo/timestamps
            // (or a fetch error from the old URL) onto the new subscription.
            return Ok(false);
        }
        match fetched {
            Ok(fetched) => {
                let mut current = current;
                current.apply_suggested_name(
                    fetched.suggested_name.as_deref(),
                    fetched.suggested_name_is_fallback,
                );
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
                self.profiles
                    .record_error(profile_id, msg.clone())
                    .map_err(|write_err| format!("{msg} (record error failed: {write_err})"))?;
                Err(msg)
            }
        }
    }

    /// Refresh a profile from its subscription URL. The network fetch runs
    /// outside the commit lock; before applying we re-check under the lock that
    /// the profile still exists and its URL was not changed in the meantime.
    /// Refresh a profile from its subscription URL. The network fetch runs
    /// outside the commit lock; before applying we re-check under the lock that
    /// the profile still exists and its URL was not changed in the meantime.
    pub fn refresh_profile(
        &self,
        profile_id: &str,
        getter: &dyn HttpGetter,
        runtime_override: Option<&RuntimeSettings>,
    ) -> UpdateReport {
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return fail(profile_id, format!("{e}"));
        }
        let meta = {
            let _guard = self.lock();
            match self.profiles.get(profile_id) {
                Ok(Some(mut m)) => {
                    if m.url.is_none() {
                        if let Some(url) = self.backfill_profile_url_locked(&mut m) {
                            m.url = Some(url);
                        }
                    }
                    m
                }
                Ok(None) => return fail(profile_id, "profile does not exist".to_string()),
                Err(e) => return fail(profile_id, format!("{e}")),
            }
        };
        let Some(raw_url) = meta.url.as_deref() else {
            return fail(profile_id, "profile has no subscription url".to_string());
        };
        let url = match validate_subscription_url(raw_url) {
            Ok(u) => u,
            Err(e) => {
                let msg = e.to_string();
                let _ = self.profiles.record_error(profile_id, msg.clone());
                return fail(profile_id, format!("fetch failed: {msg}"));
            }
        };
        let ua = meta.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT);
        let fetched = fetch_subscription(getter, &url, ua);

        let _guard = self.lock();
        let current = match self.profiles.get(profile_id) {
            Ok(Some(m)) => m,
            Ok(None) => return fail(profile_id, "profile was removed during refresh".to_string()),
            Err(e) => return fail(profile_id, format!("{e}")),
        };
        if current.url.as_deref().map(str::trim) != Some(raw_url.trim()) {
            // URL changed (or profile was edited) while fetching: do not apply
            // bytes fetched from the old URL onto the new URL, and do not write
            // the old URL's userinfo/timestamps onto the new subscription.
            return fail(
                profile_id,
                "subscription url changed during refresh; retry refresh".to_string(),
            );
        }

        let fetched = match fetched {
            Ok(f) => f,
            Err(e) => {
                let msg = format!("fetch failed: {e}");
                if let Err(record_err) = self.profiles.record_error(profile_id, msg.clone()) {
                    return fail(
                        profile_id,
                        format!("{msg}; record error failed: {record_err}"),
                    );
                }
                return fail(profile_id, msg);
            }
        };

        let report = self.write_and_apply(profile_id, &fetched.body, runtime_override, false, None);
        match self.profiles.get(profile_id) {
            Ok(Some(mut updated)) => {
                updated.apply_suggested_name(
                    fetched.suggested_name.as_deref(),
                    fetched.suggested_name_is_fallback,
                );
                if report.outcome.ok {
                    updated.updated_at = now_epoch_secs();
                    if fetched.userinfo.is_some() {
                        updated.userinfo = fetched.userinfo.clone();
                    }
                    updated.last_error = None;
                    self.clear_stale_pending_link(profile_id);
                } else if let Some(err) = &report.error {
                    updated.last_error = Some(err.clone());
                }
                if let Err(e) = self.profiles.upsert(updated) {
                    return fail(
                        profile_id,
                        format!(
                            "{}; update profile metadata failed: {e}",
                            report.error.as_deref().unwrap_or("apply failed")
                        ),
                    );
                }
            }
            Ok(None) => {
                return fail(profile_id, "profile was removed during apply".to_string());
            }
            Err(e) => {
                return fail(profile_id, format!("read updated profile metadata: {e}"));
            }
        }
        report
    }

    /// Re-apply the current last_good version (or a local profile's pending
    /// version, e.g. after a local file edit or when switching to a pending local
    /// profile). Takes the commit lock itself; internal callers that already
    /// hold the lock must call reapply_locked.
    pub fn reapply_override(&self, profile_id: &str) -> UpdateReport {
        let _guard = self.lock();
        self.reapply_locked(profile_id, false, None)
    }

    /// Like reapply_override, but forces the kernel to restart even when the
    /// rendered config is byte-identical to what is currently served. Used after
    /// a kernel binary update: the content is the same by design, only the
    /// executable changed.
    pub fn reapply_override_forced(&self, profile_id: &str) -> UpdateReport {
        let _guard = self.lock();
        self.reapply_locked(profile_id, true, None)
    }

    /// Caller must hold self.commit_lock.
    ///
    /// override_choice: None renders with the on-disk override.yaml;
    /// Some(candidate) renders with candidate (used by save_override to verify
    /// a candidate override on the real kernel before persisting it).
    fn reapply_locked(
        &self,
        profile_id: &str,
        force_restart: bool,
        override_choice: Option<Option<&str>>,
    ) -> UpdateReport {
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return fail(profile_id, e.to_string());
        }
        match self.profiles.get(profile_id) {
            Ok(Some(_)) => {}
            Ok(None) => return fail(profile_id, "profile does not exist".to_string()),
            Err(e) => return fail(profile_id, format!("read profile metadata: {e}")),
        }

        let store = self.store_for(profile_id);
        let profile_dir = self.profiles.profile_dir(profile_id);
        let link = match read_local_source_link(&profile_dir) {
            Ok(link) => link,
            Err(e) => return fail(profile_id, format!("read local source link: {e}")),
        };
        // A locally imported file leaves a pending version behind. Applying the
        // profile promotes that pending content through the regular pipeline;
        // only after the apply succeeds is the link marked as applied. On failure
        // pending_version is kept so retrying reapply tries the same pending
        // content again; a missing/corrupt pending version is an explicit error
        // (sync_local_file heals it) rather than silently running last_good.
        if let Some(version) = self.queued_version(profile_id) {
            if !store.version_is_usable(version) {
                return fail(profile_id, "待启用配置损坏，请刷新订阅".to_string());
            }
            let source = match store.read_version_file(version, "source.yaml") {
                Ok(source) => source,
                Err(error) => return fail(profile_id, error.to_string()),
            };
            return self.write_and_apply(profile_id, &source, None, force_restart, override_choice);
        }
        if let Some(mut link) = link {
            if let Some(pending) = link.pending_version {
                if !store.version_is_usable(pending) {
                    return fail(
                        profile_id,
                        format!(
                            "pending local version {pending} is missing or failed its integrity check; sync the local file again"
                        ),
                    );
                }
                let bytes = match store.read_version_file(pending, "source.yaml") {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        return fail(
                            profile_id,
                            format!("read pending source.yaml ({pending}): {e}"),
                        )
                    }
                };
                let report =
                    self.write_and_apply(profile_id, &bytes, None, force_restart, override_choice);
                if report.outcome.ok && !self.offline() {
                    let applied = report
                        .version
                        .as_deref()
                        .and_then(|v| VersionId::parse(v).ok())
                        .unwrap_or(pending);
                    link.mark_applied(applied);
                    if let Err(e) = write_link_with_retry(&profile_dir, &link) {
                        // The applied config IS running and confirmed in
                        // state.json; pending stays on disk and the next
                        // reapply idempotently retries mark_applied.
                        eprintln!("local source link update failed (will retry on next reapply): {e}");
                    }
                }
                return report;
            }
        }

        let out = match store.recover_on_startup() {
            Ok(out) => out,
            Err(e) => return fail(profile_id, format!("state recovery: {e}")),
        };
        match out.decision {
            StartupDecision::RunActive(v) | StartupDecision::FellBackToLastGood { to: v, .. } => {
                if !store.version_is_usable(v) {
                    return fail(
                        profile_id,
                        format!("last_good {v} failed its integrity check"),
                    );
                }
                let source = match store.read_version_file(v, "source.yaml") {
                    Ok(bytes) => bytes,
                    Err(e) => return fail(profile_id, format!("read source.yaml: {e}")),
                };
                self.write_and_apply(profile_id, &source, None, force_restart, override_choice)
            }
            StartupDecision::NoUsableHistory(reason) => {
                // Retry path: a first import/refresh that failed after writing
                // its immutable version directory (e.g. temporary port conflict
                // or a bad override that was later fixed) leaves a complete,
                // hash-verified version with source.yaml but no last_good yet.
                // Re-run the FULL staging + G1–G5 pipeline on the newest intact
                // version instead of refusing retry; state.json and active are
                // only updated if it verifies now.
                let mut versions = store.list_versions().unwrap_or_default();
                versions.sort();
                for vid in versions.into_iter().rev() {
                    if !store.version_is_usable(vid) {
                        continue;
                    }
                    if let Ok(source) = store.read_version_file(vid, "source.yaml") {
                        return self.write_and_apply(
                            profile_id,
                            &source,
                            None,
                            true,
                            override_choice,
                        );
                    }
                }
                fail(
                    profile_id,
                    format!("no usable version to re-render ({reason:?})"),
                )
            }
        }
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

    /// Backfill missing subscription URLs, names, and newer userinfo for
    /// locally discovered VPN profiles from their source client metadata
    /// (FlClash `database.sqlite`, Clash Verge/Nyanpasu/Party/CFW `profiles.yaml`).
    pub fn backfill_local_source_metadata(&self) -> usize {
        let _guard = self.lock();
        let Ok(existing) = self.profiles.list() else {
            return 0;
        };
        let mut sqlite_cache = HashMap::new();
        let mut yaml_cache = HashMap::new();
        let mut updated = 0;
        for mut meta in existing {
            if meta.url.is_some() && !meta.has_placeholder_name() && !meta.has_automatic_name() {
                continue;
            }
            let Ok(Some(link)) = read_local_source_link(&self.profiles.profile_dir(&meta.id))
            else {
                continue;
            };
            let Some(source) = load_source_metadata_cached(
                Path::new(&link.source_path),
                &mut sqlite_cache,
                &mut yaml_cache,
            ) else {
                continue;
            };
            if apply_vpn_source_metadata(&mut meta, &source, true)
                && self.profiles.upsert(meta).is_ok()
            {
                updated += 1;
            }
        }
        updated
    }

    fn backfill_profile_url_locked(&self, meta: &mut ProfileMeta) -> Option<String> {
        let link = read_local_source_link(&self.profiles.profile_dir(&meta.id))
            .ok()
            .flatten()?;
        let mut sqlite_cache = HashMap::new();
        let mut yaml_cache = HashMap::new();
        let source = load_source_metadata_cached(
            Path::new(&link.source_path),
            &mut sqlite_cache,
            &mut yaml_cache,
        )?;
        if apply_vpn_source_metadata(meta, &source, true) {
            let _ = self.profiles.upsert(meta.clone());
        }
        meta.url.clone()
    }

    fn scan_vpn_discovery(&self, discovery: VpnDiscovery) -> VpnScanReport {
        let _guard = self.lock();
        let mut sqlite_cache = HashMap::new();
        let mut yaml_cache = HashMap::new();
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

            if !existed {
                if let Ok(Some(mut meta)) = self.profiles.get(&profile_id) {
                    if meta.automatic_name.is_none() {
                        meta.automatic_name = Some(meta.name.clone());
                        let _ = self.profiles.upsert(meta);
                    }
                }
            }

            let mut name = name;
            if let Some(source) = load_source_metadata_cached(
                Path::new(&source_path),
                &mut sqlite_cache,
                &mut yaml_cache,
            ) {
                if let Ok(Some(mut meta)) = self.profiles.get(&profile_id) {
                    let changed = apply_vpn_source_metadata(&mut meta, &source, true);
                    name = meta.name.clone();
                    if changed && self.profiles.upsert(meta).is_ok() {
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
        let name = match self.profiles.get(profile_id) {
            Ok(Some(meta)) => meta.name,
            Ok(None) => link.source_path.clone(),
            Err(e) => return local_fail(profile_id, format!("{e}")),
        };
        let report = self.import_local_bytes(profile_id, &name, &source_path, &bytes);
        if report.error.is_none() {
            let mut sqlite_cache = HashMap::new();
            let mut yaml_cache = HashMap::new();
            if let Some(source) = load_source_metadata_cached(
                Path::new(&source_path),
                &mut sqlite_cache,
                &mut yaml_cache,
            ) {
                if let Ok(Some(mut meta)) = self.profiles.get(profile_id) {
                    if apply_vpn_source_metadata(&mut meta, &source, true) {
                        let _ = self.profiles.upsert(meta);
                    }
                }
            }
        }
        report
    }

    fn import_local_bytes(
        &self,
        profile_id: &str,
        name: &str,
        source_path: &str,
        bytes: &[u8],
    ) -> LocalImportReport {
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return local_fail(profile_id, format!("{e}"));
        }
        let now = now_epoch_secs();
        let digest = sha256_hex(bytes);
        let profile_dir = self.profiles.profile_dir(profile_id);
        let store = self.store_for(profile_id);
        let existing = match read_local_source_link(&profile_dir) {
            Ok(link) => link,
            Err(e) => return local_fail(profile_id, format!("read local source link: {e}")),
        };
        if let Some(link) = &existing {
            if link.is_unchanged(&digest) {
                let pending_usable = link
                    .pending_version
                    .map(|v| store.version_is_usable(v))
                    .unwrap_or(false);
                // Only short-circuit when there is no pending version (already
                // applied) or the pending version is actually intact on disk.
                if link.pending_version.is_none() || pending_usable {
                    if let Err(e) = self.ensure_profile(profile_id, name) {
                        return local_fail(profile_id, e);
                    }
                    return LocalImportReport {
                        profile_id: profile_id.to_string(),
                        version: link
                            .pending_version
                            .or(link.applied_version)
                            .map(|v| v.to_string()),
                        kind: None,
                        digest,
                        changed: false,
                        pending: link.is_pending(),
                        error: None,
                    };
                }
            }
        }
        let override_yaml = match self.profiles.read_override(profile_id) {
            Ok(v) => v,
            Err(e) => return local_fail(profile_id, format!("read override.yaml: {e}")),
        };
        if let Err(e) = validate_override(override_yaml.as_deref()) {
            return local_fail(profile_id, format!("{e}"));
        }
        let version_id = match store.next_version_id() {
            Ok(v) => v,
            Err(e) => return local_fail(profile_id, format!("next version id: {e}")),
        };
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

        if let Err(e) = self.ensure_profile(profile_id, name) {
            return local_fail(profile_id, e);
        }
        if let Ok(Some(mut meta)) = self.profiles.get(profile_id) {
            meta.updated_at = now;
            meta.last_error = None;
            if let Err(e) = self.profiles.upsert(meta) {
                return local_fail(profile_id, format!("update profile metadata: {e}"));
            }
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

    /// Ensure a metadata entry exists for profile_id; returns true when a new
    /// entry was created by this call. Metadata I/O errors are surfaced.
    fn ensure_profile(&self, profile_id: &str, name: &str) -> Result<bool, String> {
        ProfileManager::validate_id(profile_id).map_err(|e| e.to_string())?;
        match self.profiles.get(profile_id).map_err(|e| e.to_string())? {
            Some(_) => Ok(false),
            None => {
                let clean = name.trim();
                let mut meta = ProfileMeta::new(
                    profile_id,
                    if clean.is_empty() { profile_id } else { clean },
                );
                if clean.is_empty() {
                    meta.update_suggested_name(Some(profile_id));
                }
                self.profiles.upsert(meta).map_err(|e| e.to_string())?;
                Ok(true)
            }
        }
    }

    /// Caller must hold self.commit_lock.
    ///
    /// Render the payload, verify it on the real kernel (G1–G5), then commit
    /// active metadata. active is never changed before apply succeeds: a failed
    /// switch therefore never marks the target active (even when there was no
    /// previously active profile), and never clears the previous active flag.
    /// When an apply fails after the kernel started touching state, active is
    /// reconciled to the profile the kernel actually serves (or restored to
    /// previous_active), and any failure to write that reconciliation is
    /// reported rather than swallowed.
    ///
    /// override_choice: None uses on-disk override.yaml (read errors are
    /// surfaced, never silently treated as no override); Some(candidate)
    /// renders with candidate in memory so save_override can validate on the
    /// kernel before persisting.
    fn write_and_apply(
        &self,
        profile_id: &str,
        payload: &[u8],
        runtime_override: Option<&RuntimeSettings>,
        force_restart: bool,
        override_choice: Option<Option<&str>>,
    ) -> UpdateReport {
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return fail(profile_id, format!("{e}"));
        }
        let previous_active: Option<String> = match self.profiles.list() {
            Ok(list) => {
                if !list.iter().any(|p| p.id == profile_id) {
                    return fail(profile_id, "profile does not exist".to_string());
                }
                list.iter().find(|p| p.active).map(|p| p.id.clone())
            }
            Err(e) => return fail(profile_id, format!("read profile metadata: {e}")),
        };

        let override_yaml = match override_choice {
            Some(candidate) => candidate.map(str::to_string),
            None => match self.profiles.read_override(profile_id) {
                Ok(v) => v,
                Err(e) => return fail(profile_id, format!("read override.yaml: {e}")),
            },
        };
        if let Err(e) = validate_override(override_yaml.as_deref()) {
            return fail(profile_id, format!("{e}"));
        }

        let store = self.store_for(profile_id);

        // Decide the mixed port. The port is sticky: the Windows system-proxy
        // snapshot points at it, so silently picking a new port on a restart
        // would leave the system proxy pointing at a dead port.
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

        // Reuse a settled, hash-verified `last_good` only when BOTH the
        // normalised `source_yaml` AND the `final.yaml` rendered for that
        // existing version directory (so node-list self-reference paths match)
        // are byte-identical to the stored `source.yaml` and `final.yaml`.
        // Because `render` normalises base64 into `source_yaml`, a base64
        // payload and its decoded YAML compare by their canonical source.
        let has_pending_local = read_local_source_link(&self.profiles.profile_dir(profile_id))
            .ok()
            .flatten()
            .and_then(|l| l.pending_version)
            .is_some();
        let last_good_candidate = if has_pending_local {
            None
        } else if let Some(queued) = self.queued_version(profile_id) {
            store.version_is_usable(queued).then_some(queued)
        } else {
            match store.read_state() {
                Ok(state)
                    if state.is_settled()
                        && store.version_is_usable(state.last_good) =>
                {
                    Some(state.last_good)
                }
                _ => None,
            }
        };

        let mut reused = None;
        if let Some(last_good) = last_good_candidate {
            let prev_source = store.read_version_file(last_good, "source.yaml").ok();
            let prev_final = store.read_version_file(last_good, "final.yaml").ok();
            let candidate_rendered = render(&RenderInput {
                profile_id,
                version_dir: &last_good.dir_name(),
                source: payload,
                override_yaml: override_yaml.as_deref(),
                runtime: &runtime,
            });
            if let (Some(prev_src), Ok(rendered)) = (prev_source.as_deref(), candidate_rendered) {
                if rendered.source_yaml == prev_src
                    && Some(rendered.final_yaml.as_slice()) == prev_final.as_deref()
                {
                    reused = Some((last_good, rendered));
                }
            }
        }

        // Fast path: the running kernel (Sidecar or live TUN) already serves
        // this exact settled `last_good` and this is a non-forced same-content
        // re-apply (e.g. background/manual subscription refresh while already
        // running). Never taken for switch-back from another profile, stopped
        // kernel, unresponsive TUN controller, or forced restart.
        if let Some((last_good, rendered)) = &reused {
            let active = self.kernel.active_kernel();
            let (running_profile, running_version) = self.kernel.running_target();
            if same_content_skip(
                force_restart,
                profile_id,
                *last_good,
                running_profile.as_deref(),
                running_version,
                active,
            ) && (active != crate::kernel::ActiveKernel::Tun || self.kernel.probe_controller())
            {
                if let Err(e) =
                    self.reconcile_active_after_apply(profile_id, previous_active.as_deref(), true)
                {
                    return fail(profile_id, format!("persist active profile failed: {e}"));
                }
                return UpdateReport {
                    profile_id: profile_id.to_string(),
                    version: Some(last_good.to_string()),
                    kind: Some(rendered.kind),
                    outcome: ApplyOutcome {
                        ok: true,
                        version: Some(last_good.to_string()),
                        gates: Vec::new(),
                        error: None,
                        rollback_failed: false,
                    },
                    error: None,
                };
            }
        }

        // Render for the new immutable directory unless we reuse `last_good`.
        let (version_id, rendered, write_files) = match reused {
            Some((last_good, rendered)) => (last_good, rendered, false),
            None => {
                let version_id = match store.next_version_id() {
                    Ok(v) => v,
                    Err(e) => return fail(profile_id, format!("next version id: {e}")),
                };
                let rendered = match render(&RenderInput {
                    profile_id,
                    version_dir: &version_id.dir_name(),
                    source: payload,
                    override_yaml: override_yaml.as_deref(),
                    runtime: &runtime,
                }) {
                    Ok(r) => r,
                    Err(e) => return fail(profile_id, format!("render failed: {e}")),
                };
                (version_id, rendered, true)
            }
        };

        // Reserve staging ports before writing a new immutable version so a
        // missing port never leaves an unreferenced version directory behind.
        let local_files = &rendered.local_files;
        let own_source = format!("./profiles/{profile_id}/versions/{version_id}/source.yaml");
        let confirmed_restart = force_restart && self.offline() && !write_files
            && previous_active.as_deref() == Some(profile_id)
            && !has_pending_local && self.queued_version(profile_id).is_none()
            && local_files.iter().all(|path| path == &own_source)
            && store.read_state().is_ok_and(|state| state.is_settled() && state.last_good == version_id);
        let staging_ports = if confirmed_restart || (!force_restart && self.offline()) {
            None
        } else {
            let Some(mixed_port) = free_mixed_port() else {
                return fail(profile_id, "no free mixed port for staging".to_string());
            };
            let Some(controller_port) = free_controller_port(mixed_port) else {
                return fail(profile_id, "no free controller port for staging".to_string());
            };
            Some(StagingPorts { mixed_port, controller_port })
        };

        // Ensure active-profile metadata can actually be persisted before we
        // touch the kernel, so a read-only/unwritable profiles.json fails fast
        // with the kernel and active flag untouched (never swallowed later).
        if let Err(e) = self.preflight_active_write() {
            return fail(profile_id, format!("active metadata is not writable: {e}"));
        }

        if write_files {
            // Write the immutable version directory (source.yaml + final.yaml).
            let written = store.write_new_version(&[
                ("source.yaml", rendered.source_yaml.as_slice()),
                ("final.yaml", rendered.final_yaml.as_slice()),
            ]);
            let (written_id, _hashes) = match written {
                Ok(w) => w,
                Err(e) => return fail(profile_id, format!("write version: {e}")),
            };
            if let Err(e) = ensure_written_version_matches(version_id, written_id) {
                // Do NOT apply: `rendered.final_yaml` and node-list paths were
                // rendered for `version_id`, so running a different directory
                // would serve mismatched content/paths. Existing last_good and
                // kernel are untouched.
                return fail(profile_id, e);
            }
        }

        // Intentional kernel restart in progress: the background health monitor
        // must not treat the restart window as an unexpected exit.
        let queue_path = self.profiles.profile_dir(profile_id).join("queued-version");
        if !force_restart && self.offline() {
            let local_pending = self.local_source_for(profile_id).and_then(|link| link.pending_version);
            if local_pending.is_none() {
                if let Err(error) = aether_core::profile::store::atomic_write(
                    &queue_path, version_id.to_string().as_bytes(),
                ) {
                    return fail(profile_id, format!("保存待启用配置失败：{error}"));
                }
            }
            if let Err(error) = self.profiles.set_active(profile_id) {
                return fail(profile_id, format!("保存当前配置失败：{error}"));
            }
            return UpdateReport {
                profile_id: profile_id.to_string(),
                version: Some(version_id.to_string()),
                kind: Some(rendered.kind),
                outcome: ApplyOutcome {
                    ok: true,
                    version: Some(version_id.to_string()),
                    gates: Vec::new(),
                    error: None,
                    rollback_failed: false,
                },
                error: None,
            };
        }
        let _tg = self.kernel.begin_transition();

        let outcome = self.kernel.apply_candidate(
            profile_id,
            version_id,
            &rendered.final_yaml,
            local_files,
            staging_ports,
            !force_restart,
        );
        let ok = outcome.ok;
        let mut error = if ok {
            None
        } else {
            Some(outcome.error.clone().unwrap_or_else(|| "apply failed".to_string()))
        };

        // A successful apply makes this profile the active one. If the apply
        // failed, reconcile active to whichever profile the kernel is actually
        // running after rollback (or restore the previous active flag).
        if let Err(e) =
            self.reconcile_active_after_apply(profile_id, previous_active.as_deref(), ok)
        {
            let msg = format!("failed to persist active profile flag: {e}");
            error = Some(match error {
                Some(prev) => format!("{prev}; {msg}"),
                None => msg,
            });
        }

        // Keep outcome.ok / error / outcome.error consistent for callers that
        // check either field (frontend checks outcome.ok, some backend paths
        // historically checked error.is_none()).
        if ok && queue_path.exists() {
            if let Err(cleanup) = std::fs::remove_file(&queue_path) {
                error = Some(format!("清除待启用状态失败：{cleanup}"));
            }
        }
        let mut outcome = outcome;
        if let Some(err) = &error {
            outcome.ok = false;
            outcome.error = Some(err.clone());
        } else {
            outcome.error = None;
        }

        UpdateReport {
            profile_id: profile_id.to_string(),
            version: outcome.version.clone(),
            kind: Some(rendered.kind),
            outcome,
            error,
        }
    }
    /// After a non-local apply (paste/URL refresh) succeeds, clear any leftover
    /// pending local version so a later reapply cannot silently revert to it.
    fn clear_stale_pending_link(&self, profile_id: &str) {
        let profile_dir = self.profiles.profile_dir(profile_id);
        let Ok(Some(mut link)) = read_local_source_link(&profile_dir) else {
            return;
        };
        if link.pending_version.is_some() {
            link.pending_version = None;
            let _ = write_local_source_link(&profile_dir, &link);
        }
    }

    /// Probe the exact atomic-replace write used by ProfileManager::set_active
    /// on profiles.json (writing identical bytes) so read-only files or ACL
    /// restrictions surface before the kernel is restarted.
    fn preflight_active_write(&self) -> Result<(), String> {
        let path = self.profiles.file_path();
        match std::fs::metadata(&path) {
            Ok(meta) => {
                if meta.permissions().readonly() {
                    return Err("profiles.json is read-only".to_string());
                }
                let bytes = std::fs::read(&path).map_err(|e| format!("read profiles.json: {e}"))?;
                aether_core::profile::store::atomic_write(&path, &bytes)
                    .map_err(|e| format!("profiles.json cannot be atomically replaced: {e}"))?;
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("stat profiles.json: {e}")),
        }
    }

    /// Persist the single-active flag matching the post-apply state.
    fn reconcile_active_after_apply(
        &self,
        profile_id: &str,
        previous_active: Option<&str>,
        applied_ok: bool,
    ) -> CoreResult<()> {
        if applied_ok {
            return with_io_retry(|| self.profiles.set_active(profile_id));
        }
        // Failed apply: trust the kernel's actual running target first (covers
        // kernel rollback to a previous profile), then fall back to the
        // previously active metadata (or clear it when there was none).
        let (running_profile, _) = self.kernel.running_target();
        if self.kernel.active_kernel() != crate::kernel::ActiveKernel::None {
            if let Some(rp) = running_profile {
                if let Ok(Some(meta)) = self.profiles.get(&rp) {
                    return self.profiles.set_active(&meta.id);
                }
            }
        }
        match previous_active {
            Some(prev) if self.profiles.get(prev).ok().flatten().is_some() => {
                with_io_retry(|| self.profiles.set_active(prev))
            }
            _ => with_io_retry(|| self.profiles.clear_active()),
        }
    }

    /// List profile summaries for the UI.
    pub fn list_profiles(&self) -> CoreResult<Vec<ProfileMeta>> {
        let _guard = self.lock();
        self.profiles.list()
    }

    pub fn refresh_subscription_metadata(&self, only_placeholders: bool) -> usize {
        let Ok(list) = self.profiles.list() else {
            return 0;
        };
        let mut updated = 0;
        for meta in list {
            let Some(url) = meta.url.as_deref() else { continue };
            if only_placeholders && !meta.has_placeholder_name() {
                continue;
            }
            // Network fetch happens outside commit_lock so a slow subscription
            // never blocks profile switches or mode transitions.
            let local_proxy = (self.kernel.active_kernel() != crate::kernel::ActiveKernel::None)
                .then(|| format!("127.0.0.1:{}", self.kernel.mixed_port()));
            let getter = aether_sys::FallbackHttpGetter { local_proxy };
            let Ok(fetched) = fetch_subscription(
                &getter,
                url,
                meta.user_agent.as_deref().unwrap_or(DEFAULT_USER_AGENT),
            ) else {
                continue;
            };
            let _guard = self.lock();
            let Ok(Some(mut current)) = self.profiles.get(&meta.id) else {
                continue;
            };
            if current.url.as_deref() != Some(url) {
                continue;
            }
            let previous = current.clone();
            current.apply_suggested_name(
                fetched.suggested_name.as_deref(),
                fetched.suggested_name_is_fallback,
            );
            if fetched.userinfo.is_some() {
                current.userinfo = fetched.userinfo;
            }
            if previous != current && self.profiles.upsert(current).is_ok() {
                updated += 1;
            }
        }
        updated
    }

    /// Ensure the sidecar kernel is running: if not, re-apply the active
    /// profile's last_good (full staging + G1–G5). Used when switching back
    /// from TUN (whose kernel is owned by the privileged helper) to SystemProxy.
    /// `true` when at least one active or adopted profile has a usable version/source
    /// suitable for launch-time auto-start (never auto-connects an unadopted local discovery).
    pub fn has_usable_profile_for_autostart(&self) -> bool {
        let Ok(list) = self.profiles.list() else {
            return false;
        };
        list.iter().any(|p| {
            self.profile_has_usable_source(p) && (p.active || !self.is_unadopted_discovery(p))
        })
    }

    pub fn ensure_running(&self) -> UpdateReport {
        let _guard = self.lock();
        self.ensure_running_impl(false)
    }

    /// Like ensure_running, but forces the kernel to restart even when the
    /// rendered config is byte-identical. Used after a kernel binary update
    /// when no profile is marked active: the non-forced path would short-circuit
    /// on same content and leave the old process running.
    pub fn ensure_running_forced(&self) -> UpdateReport {
        let _guard = self.lock();
        self.ensure_running_impl(true)
    }

    /// Caller must hold self.commit_lock.
    fn ensure_running_impl(&self, force_restart: bool) -> UpdateReport {
        let list = match self.profiles.list() {
            Ok(list) => list,
            Err(e) => return fail("", format!("read profile list: {e}")),
        };
        if list.is_empty() {
            return fail("", "no profile configured".to_string());
        }

        let usable: Vec<&ProfileMeta> = list
            .iter()
            .filter(|p| self.profile_has_usable_source(p))
            .collect();
        let chosen = usable
            .iter()
            .copied()
            .find(|p| p.active)
            .or_else(|| {
                usable
                    .iter()
                    .copied()
                    .find(|p| !self.is_unadopted_discovery(p))
            })
            .or_else(|| usable.first().copied())
            // Nothing has a usable version yet: still try the active (or first
            // non-discovery) profile so the caller gets a specific error.
            .or_else(|| list.iter().find(|p| p.active))
            .or_else(|| {
                list.iter()
                    .find(|p| !self.is_unadopted_discovery(p))
            })
            .or_else(|| list.first());

        let Some(meta) = chosen else {
            return fail("", "no profile configured".to_string());
        };
        self.reapply_locked(&meta.id, force_restart || self.offline(), None)
    }

    fn has_usable_last_good(&self, meta: &ProfileMeta) -> bool {
        let store = self.store_for(&meta.id);
        store
            .read_state()
            .ok()
            .is_some_and(|s| store.version_is_usable(s.last_good))
    }

    fn profile_has_usable_source(&self, meta: &ProfileMeta) -> bool {
        let store = self.store_for(&meta.id);
        if let Some(version) = self.queued_version(&meta.id) {
            return store.version_is_usable(version);
        }
        if let Ok(Some(link)) = read_local_source_link(&self.profiles.profile_dir(&meta.id)) {
            if let Some(pending) = link.pending_version {
                if store.version_is_usable(pending) {
                    return true;
                }
            }
        }
        self.has_usable_last_good(meta)
    }

    fn is_unadopted_discovery(&self, meta: &ProfileMeta) -> bool {
        if meta.active || self.has_usable_last_good(meta) {
            return false;
        }
        match read_local_source_link(&self.profiles.profile_dir(&meta.id)) {
            Ok(Some(link)) => {
                !link.adopted && link.applied_version.is_none() && link.pending_version.is_some()
            }
            _ => false,
        }
    }

    /// Delete a profile (stops the kernel first if it was serving this profile).
    ///
    /// The kernel is stopped via 'stop_active', so a helper-owned TUN kernel is
    /// stopped too; the caller ('remove_profile' command) then restores the
    /// system proxy and converges the mode machine.
    pub fn remove_profile(&self, profile_id: &str) -> Result<(), String> {
        let _guard = self.lock();
        ProfileManager::validate_id(profile_id).map_err(|e| e.to_string())?;
        let meta = self.profiles.get(profile_id).map_err(|e| e.to_string())?;
        if meta.is_none() {
            // Idempotent cleanup of an orphaned directory if present.
            return self.profiles.remove(profile_id).map_err(|e| e.to_string());
        }
        let meta_active = meta.as_ref().is_some_and(|m| m.active);
        let kernel_running = self.kernel.active_kernel() != crate::kernel::ActiveKernel::None;
        let (running_profile, _) = self.kernel.running_target();
        let kernel_profile = running_profile
            .as_deref()
            .map(str::to_string)
            .or_else(|| self.kernel.active_profile());
        // Only stop the running kernel when it is actually serving the deleted
        // profile. If another profile is serving traffic, deleting a stale
        // active-flagged entry must not interrupt it.
        let stop_for_this = kernel_running
            && match kernel_profile.as_deref() {
                Some(rp) => rp == profile_id,
                None => meta_active,
            };

        if stop_for_this {
            self.kernel.stop_active();
            if self.kernel.active_kernel() != crate::kernel::ActiveKernel::None {
                return Err(
                    "kernel did not stop before removing the active profile; retry"
                        .to_string(),
                );
            }
        }
        if let Err(e) = self.profiles.remove(profile_id) {
            // Deletion rolled back: bring the previously active kernel back so a
            // failed metadata delete does not leave the user with no proxy.
            if stop_for_this {
                let _ = self.reapply_locked(profile_id, false, None);
            }
            return Err(e.to_string());
        }
        if meta_active && !stop_for_this && kernel_running {
            // Removed a stale active-flagged entry while another profile keeps
            // serving traffic: point active at what is actually running.
            if let Some(rp) = kernel_profile.as_deref() {
                if self.profiles.get(rp).ok().flatten().is_some() {
                    let _ = self.profiles.set_active(rp);
                }
            }
        }
        Ok(())
    }

    /// Switch the active profile to profile_id, applying its pending local
    /// version (if any) or its last_good through the full staging pipeline.
    ///
    /// The commit lock is held continuously from before reading previous state
    /// until after apply + active-flag reconciliation completes. active is only
    /// persisted after apply succeeds; on failure, active stays on the profile
    /// that is actually serving (or stays unset when there was no active profile
    /// and no kernel running).
    pub fn switch_profile(&self, profile_id: &str) -> UpdateReport {
        let _guard = self.lock();
        self.reapply_locked(profile_id, false, None)
    }

    /// Save a subscription URL + metadata for a profile (no fetch yet).
    ///
    /// Preserves server/applied state that the caller (commands::save_profile
    /// passing ProfileMeta::new) does not know about: active, userinfo, updated_at
    /// and last_error are kept when editing an existing profile. The active flag
    /// is never set or cleared here — only successful apply changes it.
    ///
    /// When the subscription URL changes, traffic/expiry metadata (userinfo),
    /// updated_at and last_error belong to the OLD subscription and are cleared,
    /// and the name is marked as automatic so the new subscription's title can
    /// replace it on refresh (unless the user explicitly renamed in this call).
    pub fn save_profile_meta(&self, meta: ProfileMeta) -> Result<(), String> {
        let _guard = self.lock();
        ProfileManager::validate_id(&meta.id).map_err(|e| e.to_string())?;

        // url / user_agent passed as None means "not specified by this call"
        // (e.g. a rename that only sends name) -> keep the stored values.
        // url: Some(blank) explicitly clears the subscription URL from a
        // cleared input box; non-blank Some must be a valid http(s) URL.
        let url_specified = meta.url.is_some();
        let ua_specified = meta.user_agent.is_some();
        let new_url: Option<String> = match meta.url.as_deref() {
            Some(u) if !u.trim().is_empty() => Some(
                validate_subscription_url(u).map_err(|e| format!("invalid subscription url: {e}"))?,
            ),
            _ => None,
        };
        let new_ua = meta
            .user_agent
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let incoming_name = meta.name.trim().to_string();

        let existing = self.profiles.get(&meta.id).map_err(|e| e.to_string())?;
        let next = match existing {
            Some(prev) => {
                let mut next = prev.clone();
                let prev_was_auto = prev.has_automatic_name() || prev.has_placeholder_name();
                let mut url_changed = false;
                if url_specified {
                    let old_url_trimmed = prev.url.as_deref().map(str::trim).unwrap_or("");
                    let new_url_str = next_url_str(&new_url);
                    url_changed = old_url_trimmed != new_url_str;
                    next.url = new_url;

                    if url_changed {
                        // Old URL's quota/timestamp/error must not leak onto the new URL.
                        next.userinfo = None;
                        next.updated_at = 0;
                        next.last_error = None;
                        if incoming_name.is_empty() || (incoming_name == prev.name && prev_was_auto) {
                            // Treat the current label as auto-managed so the next fetch's
                            // profile-title / host fallback updates it.
                            next.automatic_name = Some(next.name.clone());
                        }
                    }
                }
                if ua_specified {
                    next.user_agent = new_ua;
                }
                // Never let a metadata-only save toggle active.
                next.active = prev.active;

                if !incoming_name.is_empty() && (!url_changed || incoming_name != prev.name) {
                    next.name = incoming_name;
                    next.automatic_name = None;
                }

                next
            }
            None => {
                let mut next = meta;
                if incoming_name.is_empty() {
                    next.name = next.id.clone();
                    next.automatic_name = Some(next.id.clone());
                } else {
                    next.name = incoming_name;
                    next.automatic_name = None;
                }
                next.url = new_url;
                next.user_agent = new_ua;
                next.active = false;
                next
            }
        };
        self.profiles.upsert(next).map_err(|e| e.to_string())
    }

    /// Validate and apply the user override YAML, persisting override.yaml only
    /// after the candidate override passes G1–G5 on the real kernel.
    ///
    /// On failure override.yaml on disk is never modified (not even transiently),
    /// so read_override / proxy preview / later reapply all keep the last known
    /// good override and retrying works consistently.
    pub fn save_override(&self, profile_id: &str, text: Option<&str>) -> UpdateReport {
        let _guard = self.lock();
        if let Err(e) = ProfileManager::validate_id(profile_id) {
            return fail(profile_id, format!("{e}"));
        }
        match self.profiles.get(profile_id) {
            Ok(Some(_)) => {}
            Ok(None) => return fail(profile_id, "profile does not exist".to_string()),
            Err(e) => return fail(profile_id, format!("read profile metadata: {e}")),
        }
        if let Err(e) = validate_override(text) {
            return fail(profile_id, format!("{e}"));
        }
        // Preflight the override file write (same atomic replace, unchanged
        // bytes) before touching kernel or pending-version bookkeeping, so a
        // read-only override.yaml fails before we start.
        let override_path = self.profiles.override_path(profile_id);
        if override_path.exists() {
            match std::fs::read(&override_path) {
                Ok(existing_bytes) => {
                    if let Err(e) =
                        aether_core::profile::store::atomic_write(&override_path, &existing_bytes)
                    {
                        return fail(profile_id, format!("override.yaml is not writable: {e}"));
                    }
                }
                Err(e) => return fail(profile_id, format!("read override.yaml: {e}")),
            }
        }

        let report = self.reapply_locked(profile_id, false, Some(text));
        if !report.outcome.ok {
            return report;
        }
        if let Err(e) = self.profiles.write_override(profile_id, text) {
            // Kernel is running the candidate override, but override.yaml could
            // not be updated: converge the kernel back to the stored override so
            // disk and runtime do not silently diverge.
            let rollback = self.reapply_locked(profile_id, !self.offline(), None);
            let extra = if rollback.outcome.ok {
                String::new()
            } else {
                format!(" (converging back to stored override also failed: {})", rollback.error.unwrap_or_default())
            };
            return fail(
                profile_id,
                format!("override applied but failed to persist override.yaml: {e}{extra}"),
            );
        }
        report
    }
}

fn next_url_str(url: &Option<String>) -> &str {
    url.as_deref().unwrap_or("")
}

/// Retry a small atomic metadata write a few times to ride out transient
/// Windows file-lock contention (AV / search indexer); real errors still
/// surface to the caller after the bounded retries.
fn with_io_retry<T>(mut f: impl FnMut() -> CoreResult<T>) -> CoreResult<T> {
    let mut attempt = 0;
    loop {
        match f() {
            Ok(v) => return Ok(v),
            Err(e) => {
                attempt += 1;
                if attempt >= 3 {
                    return Err(e);
                }
                std::thread::sleep(std::time::Duration::from_millis(25 * attempt as u64));
            }
        }
    }
}

fn write_link_with_retry(
    profile_dir: &Path,
    link: &LocalSourceLink,
) -> CoreResult<()> {
    with_io_retry(|| write_local_source_link(profile_dir, link))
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

fn apply_vpn_source_metadata(
    meta: &mut ProfileMeta,
    source: &aether_sys::VpnProfileMetadata,
    refresh_userinfo: bool,
) -> bool {
    let previous = meta.clone();
    if meta.url.is_none() {
        if let Some(raw_url) = source.url.as_deref() {
            if let Ok(valid) = validate_subscription_url(raw_url) {
                meta.url = Some(valid);
            }
        }
    }
    if !source.name.trim().is_empty() {
        meta.adopt_source_client_name(Some(&source.name));
    }
    if let Some(ui) = &source.userinfo {
        let source_ts = source.updated_at.unwrap_or(0);
        if meta.userinfo.is_none() || (refresh_userinfo && source_ts >= meta.updated_at) {
            meta.userinfo = Some(ui.clone());
            if source_ts > meta.updated_at {
                meta.updated_at = source_ts;
            }
        }
    }
    previous != *meta
}

fn parse_verge_profiles_yaml(
    path: &Path,
) -> Option<Vec<(Option<String>, aether_sys::VpnProfileMetadata)>> {
    let text = std::fs::read_to_string(path).ok()?;
    let doc: serde_yaml::Value = serde_yaml::from_str(&text).ok()?;
    let items = doc.get("items")?.as_sequence()?;
    let mut rows = Vec::new();
    for item in items {
        let file = item
            .get("file")
            .and_then(serde_yaml::Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let id = item
            .get("uid")
            .or_else(|| item.get("id"))
            .and_then(serde_yaml::Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let name = item
            .get("name")
            .and_then(serde_yaml::Value::as_str)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let url = item
            .get("url")
            .and_then(serde_yaml::Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let updated_at = item.get("updated").and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<u64>().ok()))
        });
        let updated_at = updated_at.map(|ts| if ts > 10_000_000_000 { ts / 1000 } else { ts });
        let userinfo = item.get("extra").and_then(|extra| {
            let num = |k: &str| -> Option<u64> {
                extra.get(k).and_then(|v| {
                    v.as_u64().or_else(|| {
                        let f = v.as_f64()?;
                        if f.is_finite() && f >= 0.0 && f <= (u64::MAX as f64) {
                            Some(f.round() as u64)
                        } else {
                            None
                        }
                    })
                })
            };
            let upload = num("upload");
            let download = num("download");
            let total = num("total");
            let expire = num("expire").filter(|&n| n != 0);
            if upload.is_some() || download.is_some() || total.is_some() || expire.is_some() {
                Some(aether_core::profile::SubscriptionUserinfo {
                    upload,
                    download,
                    total,
                    expire,
                })
            } else {
                None
            }
        });
        rows.push((
            file,
            aether_sys::VpnProfileMetadata {
                id,
                name,
                url,
                updated_at,
                userinfo,
            },
        ));
    }
    Some(rows)
}

fn load_source_metadata_cached(
    source_path: &Path,
    sqlite_cache: &mut HashMap<PathBuf, Option<Vec<aether_sys::VpnProfileMetadata>>>,
    yaml_cache: &mut HashMap<PathBuf, Option<Vec<(Option<String>, aether_sys::VpnProfileMetadata)>>>,
) -> Option<aether_sys::VpnProfileMetadata> {
    let stem = source_path.file_stem().and_then(|s| s.to_str())?;
    let file_name = source_path.file_name().and_then(|s| s.to_str());
    let profiles_dir = source_path.parent()?;
    let client_dir = profiles_dir.parent();

    // 1. FlClash database.sqlite
    if let Some(parent) = client_dir {
        let db_path = parent.join("database.sqlite");
        let rows = sqlite_cache
            .entry(db_path.clone())
            .or_insert_with(|| {
                if db_path.is_file() {
                    aether_sys::flclash_profile_metadata(&db_path).ok()
                } else {
                    None
                }
            });
        if let Some(rows) = rows.as_ref() {
            if let Some(hit) = rows.iter().find(|row| row.id == stem) {
                return Some(hit.clone());
            }
        }
    }

    // 2. Clash Verge / Nyanpasu / Mihomo Party / CFW profiles.yaml / profile.yaml
    let mut candidates = Vec::new();
    for dir in [Some(profiles_dir), client_dir].into_iter().flatten() {
        candidates.push(dir.join("profiles.yaml"));
        candidates.push(dir.join("profile.yaml"));
    }
    for yaml_path in candidates {
        let rows = yaml_cache
            .entry(yaml_path.clone())
            .or_insert_with(|| {
                if yaml_path.is_file() {
                    parse_verge_profiles_yaml(&yaml_path)
                } else {
                    None
                }
            });
        if let Some(rows) = rows.as_ref() {
            if let Some((_, hit)) = rows.iter().find(|(file, row)| {
                (!row.id.is_empty() && row.id == stem)
                    || (file.is_some() && file.as_deref() == file_name)
                    || file
                        .as_deref()
                        .and_then(|f| Path::new(f).file_stem().and_then(|s| s.to_str()))
                        == Some(stem)
            }) {
                return Some(hit.clone());
            }
        }
    }

    None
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

/// Guard against applying a different immutable directory than the one the
/// candidate `final.yaml` (and node-list self-reference paths) was rendered for.
fn ensure_written_version_matches(expected: VersionId, written: VersionId) -> Result<(), String> {
    if written != expected {
        return Err(format!(
            "written version {written} does not match rendered version {expected}; refusing to apply"
        ));
    }
    Ok(())
}

/// Decide whether `write_and_apply` may short-circuit with "same content"
/// (skipping the kernel restart).
///
/// The skip is only legitimate when **all** of these hold:
/// * this is not a forced restart (a kernel binary update swaps the executable
///   while the rendered config stays byte-identical, so the skip would leave
///   the old process running);
/// * the running sidecar serves this profile at that exact `last_good` version.
///
/// * the running kernel (Sidecar or helper-owned TUN) serves this profile
///   at that exact `last_good` version.
/// Content equality (both normalised `source.yaml` and `final.yaml` rendered
/// for `last_good`) is verified by the caller *before* calling this helper.
/// Callers also probe the TUN controller before taking the skip path.
fn same_content_skip(
    force_restart: bool,
    profile_id: &str,
    last_good: VersionId,
    running_profile: Option<&str>,
    running_version: Option<VersionId>,
    active: crate::kernel::ActiveKernel,
) -> bool {
    if force_restart {
        return false;
    }
    running_profile == Some(profile_id)
        && running_version == Some(last_good)
        && matches!(
            active,
            crate::kernel::ActiveKernel::Sidecar | crate::kernel::ActiveKernel::Tun
        )
}

/// Shared handle type used by the Tauri app state.
pub type SharedWorkflow = Arc<Workflow>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::ActiveKernel;
    use crate::temp_dir::TempDir;
    use crate::test_controller::TestController;
    use std::fs;
    use std::sync::atomic::{AtomicU32, Ordering};

    fn local_workflow(tag: &str) -> (TempDir, Workflow) {
        let tmp = TempDir::new(tag);
        let data = tmp.path().join("data");
        let km = KernelManager::new(data.clone(), tmp.path().join("mihomo.exe"));
        (tmp, Workflow::new(data, km))
    }

    #[test]
    fn offline_selection_queues_the_latest_source_without_confirming_or_starting() {
        let (_root, workflow) = local_workflow("offline");
        let workflow = workflow.with_manual_start();
        for node in ["first", "second"] {
            let report = workflow.import_pasted("sub", "Sub", &clash_with_node(node), None);
            assert!(report.outcome.ok, "{:?}", report.error);
            let queued = workflow.queued_version("sub").unwrap();
            let store = workflow.store_for("sub");
            assert!(store.read_state().is_err());
            let bytes = store.read_version_file(queued, "source.yaml").unwrap();
            assert!(String::from_utf8_lossy(&bytes).contains(node));
        }
        assert!(workflow.switch_profile("sub").outcome.ok);
        assert_eq!(workflow.kernel.active_kernel(), ActiveKernel::None);
        assert_eq!(active_ids(&workflow), vec!["sub"]);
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
        // Baseline: same profile + same version + running sidecar or TUN.
        assert!(same_content_skip(false, "p1", v, Some("p1"), Some(v), ActiveKernel::Sidecar));
        assert!(same_content_skip(false, "p1", v, Some("p1"), Some(v), ActiveKernel::Tun));
        // A forced restart (kernel binary update) must never short-circuit.
        assert!(!same_content_skip(true, "p1", v, Some("p1"), Some(v), ActiveKernel::Sidecar));
        assert!(!same_content_skip(true, "p1", v, Some("p1"), Some(v), ActiveKernel::Tun));
        // A different profile / version / stopped kernel is never skipped either.
        assert!(!same_content_skip(false, "p1", v, Some("p2"), Some(v), ActiveKernel::Sidecar));
        assert!(!same_content_skip(false, "p1", v, Some("p1"), Some(VersionId::new(2)), ActiveKernel::Sidecar));
        assert!(!same_content_skip(false, "p1", v, Some("p2"), Some(v), ActiveKernel::Tun));
        assert!(!same_content_skip(false, "p1", v, Some("p1"), Some(VersionId::new(2)), ActiveKernel::Tun));
        assert!(!same_content_skip(false, "p1", v, None, None, ActiveKernel::None));
    }

    fn real_mihomo_exe() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os("AETHER_TEST_MIHOMO") {
            return Some(PathBuf::from(path));
        }
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let candidates = [
            manifest.join("../../../data/cores/v1.19.35/mihomo.exe"),
            manifest.join("../../../../data/cores/v1.19.35/mihomo.exe"),
            manifest.join("data/cores/v1.19.35/mihomo.exe"),
        ];
        if let Some(found) = candidates.iter().find(|p| p.is_file()) {
            return Some(found.clone());
        }
        None
    }

    fn real_workflow(tag: &str) -> Option<(TempDir, Workflow)> {
        let exe = real_mihomo_exe()?;
        let tmp = TempDir::new(tag);
        let data = tmp.path().join("data");
        // Pick a free loopback mixed port so tests never collide with a dev
        // instance already listening on 7890.
        let mixed = free_mixed_port().expect("no available TCP+UDP test port");
        let km = KernelManager::new(data.clone(), exe);
        *km.mixed_port.lock().unwrap_or_else(|p| p.into_inner()) = mixed;
        Some((tmp, Workflow::new(data, km)))
    }

    fn clash_with_node(node_name: &str) -> String {
        format!(
            "mixed-port: 0\nproxies:\n  - name: {node_name}\n    type: ss\n    server: 127.0.0.1\n    port: 12345\n    cipher: aes-256-gcm\n    password: secretpass\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [{node_name}, DIRECT]\nrules:\n  - MATCH,Proxy\n"
        )
    }

    fn active_ids(wf: &Workflow) -> Vec<String> {
        wf.profiles
            .list()
            .unwrap()
            .into_iter()
            .filter(|p| p.active)
            .map(|p| p.id)
            .collect()
    }

    fn node_list_with_port(port: u16) -> String {
        format!("ss://YWVzLTI1Ni1nY206cHc@127.0.0.1:{port}#HK-01\n")
    }

    struct StaticGetter {
        body: Vec<u8>,
        userinfo: Option<&'static str>,
    }

    impl HttpGetter for StaticGetter {
        fn get(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _timeout_ms: u32,
        ) -> Result<aether_core::profile::fetch::HttpGetResponse, String> {
            let mut headers = Vec::new();
            if let Some(ui) = self.userinfo {
                headers.push(("subscription-userinfo".to_string(), ui.to_string()));
            }
            Ok(aether_core::profile::fetch::HttpGetResponse {
                status: 200,
                headers,
                body: self.body.clone(),
            })
        }
    }

    fn url_meta(id: &str, name: &str) -> ProfileMeta {
        let mut meta = ProfileMeta::new(id, name);
        meta.url = Some("http://127.0.0.1:9/sub".to_string());
        meta
    }

    fn assert_g1_to_g5_ran(outcome: &ApplyOutcome) {
        for gate in ["G1", "staging -t", "staging G2", "staging G3", "G2", "G3", "G4", "G5"] {
            assert!(
                outcome.gates.iter().any(|g| g.gate == gate && g.ok),
                "expected {gate} to run and pass, got {:?}",
                outcome.gates
            );
        }
    }

    #[test]
    fn manual_restart_only_skips_staging_after_confirmation() {
        let Some((_tmp, workflow)) = real_workflow("manual-restart") else { return };
        let workflow = workflow.with_manual_start();
        workflow.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        let getter = StaticGetter { body: clash_with_node("test").into_bytes(), userinfo: None };
        assert!(workflow.refresh_profile("sub", &getter, None).outcome.ok);
        let start = std::time::Instant::now();
        let initial = workflow.reapply_override_forced("sub");
        assert_g1_to_g5_ran(&initial.outcome);
        let first = start.elapsed();
        workflow.kernel.stop_active();
        let start = std::time::Instant::now();
        let repeat = workflow.reapply_override_forced("sub");
        eprintln!("full validation: {first:?}, confirmed restart: {:?}", start.elapsed());
        assert!(repeat.outcome.ok, "{:?}", repeat.error);
        assert_eq!(initial.version, repeat.version);
        let passed: Vec<_> = repeat.outcome.gates.iter().filter(|gate| gate.ok).map(|gate| gate.gate).collect();
        assert_eq!(passed, ["G1", "G2", "G3", "G4", "G5"]);
        workflow.kernel.stop_active();
    }

    #[test]
    fn restart_reuses_settled_last_good_without_rewriting_and_runs_full_gates() {
        let Some((_tmp, wf)) = real_workflow("reuse-restart") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        let body = clash_with_node("n1");
        let getter = StaticGetter { body: body.as_bytes().to_vec(), userinfo: None };

        let r1 = wf.refresh_profile("sub", &getter, None);
        assert!(r1.outcome.ok, "initial refresh failed: {:?}", r1.error);
        assert_eq!(r1.version.as_deref(), Some("v0001"));
        assert_g1_to_g5_ran(&r1.outcome);
        let v1_dir = wf.store_for("sub").version_dir(VersionId(1));
        let v1_meta_before = fs::read(v1_dir.join("meta.json")).unwrap();

        // Simulate an application restart: kernel stopped, running_target None.
        wf.kernel.stop_active();
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);

        let r2 = wf.refresh_profile("sub", &getter, None);
        assert!(r2.outcome.ok, "post-restart refresh failed: {:?}", r2.error);
        assert_eq!(r2.version.as_deref(), Some("v0001"), "must reuse last_good version");
        assert_g1_to_g5_ran(&r2.outcome);
        assert_eq!(wf.store_for("sub").list_versions().unwrap(), vec![VersionId(1)]);
        assert_eq!(fs::read(v1_dir.join("meta.json")).unwrap(), v1_meta_before);
        assert!(wf.store_for("sub").read_state().unwrap().is_settled());
        assert_eq!(active_ids(&wf), vec!["sub".to_string()]);

        // Non-forced same-content reapply while the exact sidecar is running
        // still skips restart (and writes no version).
        let r3 = wf.reapply_override("sub");
        assert!(r3.outcome.ok, "{:?}", r3.error);
        assert_eq!(r3.version.as_deref(), Some("v0001"));
        assert!(r3.outcome.gates.is_empty(), "live sidecar same-content skips restart");
        assert_eq!(wf.store_for("sub").list_versions().unwrap().len(), 1);

        wf.kernel.stop_active();
    }

    #[test]
    fn subscription_refresh_same_content_running_skips_restart_but_forced_and_switch_back_do_not() {
        let Some((_tmp, wf)) = real_workflow("reuse-forced-switch") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("p1", "One")).unwrap();
        wf.profiles.upsert(url_meta("p2", "Two")).unwrap();
        let g1 = StaticGetter { body: clash_with_node("n1").into_bytes(), userinfo: None };
        let g2 = StaticGetter { body: clash_with_node("n2").into_bytes(), userinfo: None };

        assert!(wf.refresh_profile("p1", &g1, None).outcome.ok);
        // Unchanged background/manual refresh while p1 sidecar serves v0001:
        // reuses v0001 and skips restart (G1-G5 not needed because already running).
        let r_same = wf.refresh_profile("p1", &g1, None);
        assert!(r_same.outcome.ok, "{:?}", r_same.error);
        assert_eq!(r_same.version.as_deref(), Some("v0001"));
        assert!(r_same.outcome.gates.is_empty());
        assert_eq!(wf.store_for("p1").list_versions().unwrap(), vec![VersionId(1)]);

        // Forced restart on the SAME profile must run G1-G5 and reuse v0001.
        let r_forced = wf.reapply_override_forced("p1");
        assert!(r_forced.outcome.ok, "{:?}", r_forced.error);
        assert_eq!(r_forced.version.as_deref(), Some("v0001"));
        assert_g1_to_g5_ran(&r_forced.outcome);
        assert_eq!(wf.store_for("p1").list_versions().unwrap(), vec![VersionId(1)]);

        // Switch to p2 then switch back to p1: must run G1-G5 on p1 v0001 and
        // not write a new version for p1.
        assert!(wf.switch_profile("p2").outcome.ok || {
            // p2 needs content first.
            assert!(wf.refresh_profile("p2", &g2, None).outcome.ok);
            wf.switch_profile("p2").outcome.ok
        });
        assert_eq!(active_ids(&wf), vec!["p2".to_string()]);

        let r_back = wf.switch_profile("p1");
        assert!(r_back.outcome.ok, "switch back failed: {:?}", r_back.error);
        assert_eq!(r_back.version.as_deref(), Some("v0001"));
        assert_g1_to_g5_ran(&r_back.outcome);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert_eq!(wf.kernel.running_target(), (Some("p1".to_string()), Some(VersionId(1))));
        assert_eq!(wf.store_for("p1").list_versions().unwrap(), vec![VersionId(1)]);

        wf.kernel.stop_active();
    }

    #[test]
    fn tun_same_content_skip_requires_live_controller_and_updates_metadata() {
        let (_tmp, wf) = local_workflow("tun-same-content-skip");
        let mut meta = url_meta("sub", "Sub");
        meta.updated_at = 1;
        wf.profiles.upsert(meta).unwrap();
        wf.profiles.set_active("sub").unwrap();

        let body = clash_with_node("n1");
        let mixed = wf.kernel.mixed_port();
        let store = wf.store_for("sub");
        let v1 = store.next_version_id().unwrap();
        let runtime = RuntimeSettings {
            mixed_port: mixed,
            controller_port: 0,
            secret: String::new(),
            mode: "rule".to_string(),
            log_level: "warning".to_string(),
            tun_enable: false,
        };
        let rendered = render(&RenderInput {
            profile_id: "sub",
            version_dir: &v1.dir_name(),
            source: body.as_bytes(),
            override_yaml: None,
            runtime: &runtime,
        })
        .unwrap();
        let (written, _) = store
            .write_new_version(&[
                ("source.yaml", rendered.source_yaml.as_slice()),
                ("final.yaml", rendered.final_yaml.as_slice()),
            ])
            .unwrap();
        store
            .commit_state(&aether_core::profile::store::StatePointer::new(written, written, 0))
            .unwrap();

        let server = TestController::start(|method, path| match (method, path) {
            ("GET", "/version") => (200, r#"{"version":"v1.19.35"}"#.to_string()),
            _ => (404, "{}".to_string()),
        });
        let start_calls = Arc::new(AtomicU32::new(0));
        let stop_calls = Arc::new(AtomicU32::new(0));
        let sc = Arc::clone(&start_calls);
        let stc = Arc::clone(&stop_calls);
        wf.kernel.set_tun_hooks(crate::kernel::TunHooks {
            start: Arc::new(move |_| {
                sc.fetch_add(1, Ordering::SeqCst);
                Err("mock tun start should not be called".to_string())
            }),
            stop: Arc::new(move || {
                stc.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        });
        wf.kernel.set_external_controller(server.port, "secret".to_string());
        wf.kernel.mark_external_running(Some("sub"), Some(written));

        let g = StaticGetter {
            body: body.clone().into_bytes(),
            userinfo: Some("upload=11; download=22; total=100; expire=1900000000"),
        };
        let r1 = wf.refresh_profile("sub", &g, None);
        assert!(r1.outcome.ok, "live TUN same-content refresh must succeed: {:?}", r1.error);
        assert!(r1.outcome.gates.is_empty(), "live TUN same-content must skip restart");
        assert_eq!(start_calls.load(Ordering::SeqCst), 0);
        assert_eq!(stop_calls.load(Ordering::SeqCst), 0);
        let after = wf.profiles.get("sub").unwrap().unwrap();
        assert!(after.updated_at > 1);
        let ui = after.userinfo.expect("userinfo must be refreshed on skip");
        assert_eq!(ui.upload, Some(11));
        assert_eq!(ui.download, Some(22));
        assert_eq!(ui.total, Some(100));

        // Kill the mock TUN controller: same-content skip must NOT fire when unresponsive.
        drop(server);
        let r2 = wf.refresh_profile("sub", &g, None);
        assert!(
            !r2.outcome.gates.is_empty() || !r2.outcome.ok,
            "unresponsive TUN controller must not short-circuit as skipped"
        );
    }

    #[test]
    fn refresh_with_changed_content_hot_reloads_without_restarting_kernel_and_forced_restarts() {
        let Some((_tmp, wf)) = real_workflow("hot-reload-sidecar") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        let g1 = StaticGetter { body: clash_with_node("n1").into_bytes(), userinfo: None };
        let g2 = StaticGetter { body: clash_with_node("n2").into_bytes(), userinfo: None };

        let r1 = wf.refresh_profile("sub", &g1, None);
        assert!(r1.outcome.ok, "{:?}", r1.error);
        let pid1 = wf.kernel.sidecar_runtime().expect("sidecar running").0;
        let ctl1 = wf.kernel.controller_info().expect("controller info");

        let r2 = wf.refresh_profile("sub", &g2, None);
        assert!(r2.outcome.ok, "hot-reload failed: {:?}", r2.error);
        assert_eq!(r2.version.as_deref(), Some("v0002"));
        assert_g1_to_g5_ran(&r2.outcome);
        let g2_gate = r2.outcome.gates.iter().find(|g| g.gate == "G2").unwrap();
        assert!(
            g2_gate.detail.contains("hot-reloaded"),
            "expected hot-reload G2 detail, got: {}",
            g2_gate.detail
        );
        assert_eq!(wf.kernel.sidecar_runtime().expect("still running").0, pid1);
        assert_eq!(wf.kernel.controller_info(), Some(ctl1));
        let proxies = wf.kernel.list_proxies().expect("list proxies");
        assert!(proxies.contains_key("n2"), "new node n2 should be loaded after hot-reload");
        assert!(!proxies.contains_key("n1"), "old node n1 should be replaced after hot-reload");

        // Forced restart (e.g. kernel binary swap) must still spawn a new process.
        let r3 = wf.reapply_override_forced("sub");
        assert!(r3.outcome.ok, "forced restart failed: {:?}", r3.error);
        assert_g1_to_g5_ran(&r3.outcome);
        let pid3 = wf.kernel.sidecar_runtime().expect("sidecar running after forced").0;
        assert_ne!(pid3, pid1, "forced restart must replace the process");

        wf.kernel.stop_active();
    }

    #[test]
    fn hot_reload_failure_falls_back_to_full_restart() {
        let Some((_tmp, wf)) = real_workflow("hot-reload-tun-fallback") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        wf.profiles.set_active("sub").unwrap();

        let body1 = clash_with_node("n1");
        let mixed = wf.kernel.mixed_port();
        let store = wf.store_for("sub");
        let v1 = store.next_version_id().unwrap();
        let runtime = RuntimeSettings {
            mixed_port: mixed,
            controller_port: 0,
            secret: String::new(),
            mode: "rule".to_string(),
            log_level: "warning".to_string(),
            tun_enable: false,
        };
        let rendered = render(&RenderInput {
            profile_id: "sub",
            version_dir: &v1.dir_name(),
            source: body1.as_bytes(),
            override_yaml: None,
            runtime: &runtime,
        })
        .unwrap();
        let (written, _) = store
            .write_new_version(&[
                ("source.yaml", rendered.source_yaml.as_slice()),
                ("final.yaml", rendered.final_yaml.as_slice()),
            ])
            .unwrap();
        store
            .commit_state(&aether_core::profile::store::StatePointer::new(written, written, 0))
            .unwrap();

        let server1 = TestController::start(move |method, path| match (method, path) {
            ("GET", "/version") => (200, r#"{"version":"v1.19.35"}"#.to_string()),
            ("GET", "/configs") => (
                200,
                format!(r#"{{"mixed-port":{mixed},"geo-update-interval":24}}"#),
            ),
            ("GET", "/proxies") => (
                200,
                r#"{"proxies":{"n1":{"name":"n1","type":"Shadowsocks"}}}"#.to_string(),
            ),
            ("PUT", p) if p.starts_with("/configs") => (500, r#"{"message":"reload boom"}"#.to_string()),
            _ => (404, "{}".to_string()),
        });
        let server2 = TestController::start(move |method, path| match (method, path) {
            ("GET", "/version") => (200, r#"{"version":"v1.19.35"}"#.to_string()),
            ("GET", "/configs") => (
                200,
                format!(r#"{{"mixed-port":{mixed},"geo-update-interval":24}}"#),
            ),
            ("GET", "/proxies") => (
                200,
                r#"{"proxies":{"n2":{"name":"n2","type":"Shadowsocks"}}}"#.to_string(),
            ),
            _ => (404, "{}".to_string()),
        });
        let s2_port = server2.port;
        let stop_calls = Arc::new(AtomicU32::new(0));
        let start_calls = Arc::new(AtomicU32::new(0));
        let stc = Arc::clone(&stop_calls);
        let sc = Arc::clone(&start_calls);
        wf.kernel.set_tun_hooks(crate::kernel::TunHooks {
            start: Arc::new(move |_| {
                sc.fetch_add(1, Ordering::SeqCst);
                Ok((s2_port, "secret2".to_string(), None))
            }),
            stop: Arc::new(move || {
                stc.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        });
        wf.kernel.set_external_controller(server1.port, "secret1".to_string());
        wf.kernel.mark_external_running(Some("sub"), Some(written));

        let g2 = StaticGetter { body: clash_with_node("n2").into_bytes(), userinfo: None };
        let r = wf.refresh_profile("sub", &g2, None);
        assert!(r.outcome.ok, "fallback restart should succeed: {:?}", r.error);
        assert!(stop_calls.load(Ordering::SeqCst) >= 1, "expected tun_stop on fallback");
        assert_eq!(start_calls.load(Ordering::SeqCst), 1, "expected single tun_start on fallback");
        let g2_gate = r.outcome.gates.iter().find(|g| g.gate == "G2").unwrap();
        assert!(
            g2_gate.detail.contains("restart fallback"),
            "expected restart fallback G2 detail, got: {}",
            g2_gate.detail
        );
        let _keep = (server1, server2);
    }

    #[test]
    fn source_change_hidden_by_override_still_writes_new_version() {
        let Some((_tmp, wf)) = real_workflow("source-changed-override") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        // Override replaces `proxies` completely, hiding any source node edits.
        wf.profiles
            .write_override(
                "sub",
                Some(
                    "proxies:\n  - name: fixed\n    type: direct\nproxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [fixed, DIRECT]\n",
                ),
            )
            .unwrap();
        let body_a = clash_with_node("nodeA");
        let body_b = clash_with_node("nodeB");
        let ga = StaticGetter { body: body_a.into_bytes(), userinfo: Some("upload=1; download=2; total=100") };
        let gb = StaticGetter { body: body_b.into_bytes(), userinfo: Some("upload=3; download=4; total=100") };

        let r1 = wf.refresh_profile("sub", &ga, None);
        assert!(r1.outcome.ok, "{:?}", r1.error);
        assert_eq!(r1.version.as_deref(), Some("v0001"));

        // Source changes, final.yaml does NOT change because override masks it.
        // Must NOT reuse v0001 or drop the source update.
        let r2 = wf.refresh_profile("sub", &gb, None);
        assert!(r2.outcome.ok, "{:?}", r2.error);
        assert_eq!(r2.version.as_deref(), Some("v0002"), "source change must create a new version");
        assert_g1_to_g5_ran(&r2.outcome);
        assert_eq!(wf.store_for("sub").list_versions().unwrap(), vec![VersionId(1), VersionId(2)]);
        assert_ne!(
            wf.store_for("sub").read_version_file(VersionId(1), "source.yaml").unwrap(),
            wf.store_for("sub").read_version_file(VersionId(2), "source.yaml").unwrap()
        );

        // Re-fetching gb again (now settled at v0002) reuses v0002 with zero new dirs.
        let r3 = wf.refresh_profile("sub", &gb, None);
        assert!(r3.outcome.ok, "{:?}", r3.error);
        assert_eq!(r3.version.as_deref(), Some("v0002"));
        assert_eq!(wf.store_for("sub").list_versions().unwrap().len(), 2);

        wf.kernel.stop_active();
    }

    #[test]
    fn node_list_reuses_last_good_via_old_dir_render_and_creates_new_on_source_change() {
        let Some((_tmp, wf)) = real_workflow("node-list-reuse") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("nl", "Nodes")).unwrap();
        let g1 = StaticGetter { body: node_list_with_port(12345).into_bytes(), userinfo: None };
        let r1 = wf.refresh_profile("nl", &g1, None);
        assert!(r1.outcome.ok, "node list initial apply failed: {:?}", r1.error);
        assert_eq!(r1.kind, Some(SourceKind::NodeList));
        assert_eq!(r1.version.as_deref(), Some("v0001"));
        let final_v1 = wf.store_for("nl").read_version_file(VersionId(1), "final.yaml").unwrap();
        assert!(String::from_utf8_lossy(&final_v1).contains("v0001/source.yaml"));

        // Stop kernel and re-fetch identical node list: final.yaml rendered for
        // a new dir would differ in path; rendering with v0001 must match.
        wf.kernel.stop_active();
        let r2 = wf.refresh_profile("nl", &g1, None);
        assert!(r2.outcome.ok, "node list reuse failed: {:?}", r2.error);
        assert_eq!(r2.version.as_deref(), Some("v0001"));
        assert_g1_to_g5_ran(&r2.outcome);
        assert_eq!(wf.store_for("nl").list_versions().unwrap(), vec![VersionId(1)]);

        // Changed node list creates a new version with its own self path.
        let g2 = StaticGetter { body: node_list_with_port(23456).into_bytes(), userinfo: None };
        let r3 = wf.refresh_profile("nl", &g2, None);
        assert!(r3.outcome.ok, "node list change failed: {:?}", r3.error);
        assert_eq!(r3.version.as_deref(), Some("v0002"));
        let final_v2 = wf.store_for("nl").read_version_file(VersionId(2), "final.yaml").unwrap();
        assert!(String::from_utf8_lossy(&final_v2).contains("v0002/source.yaml"));

        wf.kernel.stop_active();
    }

    #[test]
    fn unsettled_or_tampered_last_good_is_not_reused_and_failure_recovery_uses_existing_version() {
        let Some((_tmp, wf)) = real_workflow("reuse-recovery") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        let body = clash_with_node("n1");
        let getter = StaticGetter { body: body.clone().into_bytes(), userinfo: None };
        assert!(wf.refresh_profile("sub", &getter, None).outcome.ok);

        // Unsettled state (active=v0002, last_good=v0001): must NOT reuse v0001
        // as settled history; apply_candidate will recover and verify.
        let store = wf.store_for("sub");
        store
            .commit_state(&aether_core::profile::store::StatePointer::new(
                VersionId(2), VersionId(1), 7,
            ))
            .unwrap();
        wf.kernel.stop_active();
        let r_unsettled = wf.refresh_profile("sub", &getter, None);
        assert!(r_unsettled.outcome.ok, "{:?}", r_unsettled.error);
        assert!(r_unsettled.outcome.gates.iter().any(|g| g.gate == "G5"));

        // Tamper with last_good's source.yaml on disk (manifest hash mismatch).
        // Integrity check must reject it so it is never reused as `last_good`.
        let current_lg = store.read_state().unwrap().last_good;
        fs::write(
            store.version_dir(current_lg).join("source.yaml"),
            b"proxies:\n  - {name: tampered, type: direct}\n",
        )
        .unwrap();
        assert!(!store.version_is_usable(current_lg));
        wf.kernel.stop_active();
        let r_tampered = wf.refresh_profile("sub", &getter, None);
        assert!(r_tampered.outcome.ok, "tampered last_good refresh failed: {:?}", r_tampered.error);
        assert_ne!(r_tampered.version.as_deref(), Some(current_lg.to_string().as_str()));
        let new_lg = store.read_state().unwrap().last_good;
        assert!(store.version_is_usable(new_lg));

        // Failure recovery: a bad override makes the next refresh fail G1, then
        // clearing the override and re-applying unchanged source must reuse the
        // intact settled last_good and pass full G1-G5.
        wf.profiles
            .write_override("sub", Some("proxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [NOPE_MISSING]\n"))
            .unwrap();
        let before_failed = store.list_versions().unwrap();
        let bad = wf.refresh_profile("sub", &getter, None);
        assert!(!bad.outcome.ok, "bad override must fail G1");
        assert_eq!(
            store.read_state().unwrap().last_good,
            new_lg,
            "failed apply must not move last_good"
        );
        wf.profiles.write_override("sub", None).unwrap();
        let recovered = wf.reapply_override("sub");
        assert!(recovered.outcome.ok, "reapply after failure failed: {:?}", recovered.error);
        assert!(store.version_is_usable(VersionId::parse(recovered.version.as_deref().unwrap()).unwrap()));
        assert!(store.read_state().unwrap().is_settled());
        assert!(
            store.list_versions().unwrap().iter().any(|v| !before_failed.contains(v))
                || recovered.version.as_deref() == Some(new_lg.to_string().as_str()),
            "retry must produce or reuse a verified version"
        );

        wf.kernel.stop_active();
    }

    #[test]
    fn local_pending_apply_is_not_short_circuited_onto_last_good() {
        let Some((_tmp, wf)) = real_workflow("pending-reuse-guard") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        // First apply a pasted Clash YAML as last_good v0001.
        let r1 = wf.import_pasted("p1", "P1", &clash_with_node("n1"), None);
        assert!(r1.outcome.ok, "{:?}", r1.error);

        // Import a local file whose content equals v0001's source (so applying
        // it would otherwise look like a same-content skip). Reapply must run
        // through write_and_apply with pending present and mark pending applied.
        let src_path = _tmp.path().join("same-local.yaml");
        fs::write(&src_path, clash_with_node("n1")).unwrap();
        let imp = wf.import_local_file("p1", "P1", src_path.to_str().unwrap());
        assert!(imp.error.is_none(), "{:?}", imp.error);
        assert_eq!(imp.version.as_deref(), Some("v0002"));
        assert!(wf.local_source_for("p1").unwrap().is_pending());

        wf.kernel.stop_active();
        let applied = wf.reapply_override("p1");
        assert!(applied.outcome.ok, "{:?}", applied.error);
        assert!(!wf.local_source_for("p1").unwrap().is_pending());
        assert_eq!(wf.local_source_for("p1").unwrap().applied_version, Some(VersionId(3)));
        assert_eq!(applied.version.as_deref(), Some("v0003"));

        wf.kernel.stop_active();
    }

    #[test]
    fn base64_and_plain_yaml_share_canonical_source_and_reuse_version() {
        fn to_b64(bytes: &[u8]) -> String {
            const TABLE: &[u8; 64] =
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
            let mut out = String::new();
            for chunk in bytes.chunks(3) {
                let b0 = u32::from(chunk[0]);
                let b1 = chunk.get(1).copied().map(u32::from).unwrap_or(0);
                let b2 = chunk.get(2).copied().map(u32::from).unwrap_or(0);
                let n = (b0 << 16) | (b1 << 8) | b2;
                out.push(TABLE[((n >> 18) & 63) as usize] as char);
                out.push(TABLE[((n >> 12) & 63) as usize] as char);
                out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 63) as usize] as char } else { '=' });
                out.push(if chunk.len() > 2 { TABLE[(n & 63) as usize] as char } else { '=' });
            }
            out
        }
        let Some((_tmp, wf)) = real_workflow("base64-reuse") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        wf.profiles.upsert(url_meta("sub", "Sub")).unwrap();
        let plain = clash_with_node("b64node");
        let b64 = to_b64(plain.as_bytes());
        let g_b64 = StaticGetter { body: b64.into_bytes(), userinfo: None };
        let g_plain = StaticGetter { body: plain.into_bytes(), userinfo: None };

        let r1 = wf.refresh_profile("sub", &g_b64, None);
        assert!(r1.outcome.ok, "{:?}", r1.error);
        assert_eq!(r1.kind, Some(SourceKind::ClashYamlBase64));
        assert_eq!(r1.version.as_deref(), Some("v0001"));

        // Plain YAML equals the canonical source.yaml of the base64 version:
        // must reuse v0001 without rendering prev_source again.
        wf.kernel.stop_active();
        let r2 = wf.refresh_profile("sub", &g_plain, None);
        assert!(r2.outcome.ok, "{:?}", r2.error);
        assert_eq!(r2.version.as_deref(), Some("v0001"));
        assert_eq!(wf.store_for("sub").list_versions().unwrap(), vec![VersionId(1)]);

        wf.kernel.stop_active();
    }

    #[test]
    fn written_version_id_mismatch_is_rejected_before_apply() {
        let v = VersionId(7);
        assert!(ensure_written_version_matches(v, v).is_ok());
        let err = ensure_written_version_matches(v, VersionId(8)).unwrap_err();
        assert!(err.contains("v0008") && err.contains("v0007"), "{err}");
    }

    #[test]
    fn failed_switch_without_prior_active_never_leaves_residue_active() {
        let (_tmp, wf) = local_workflow("switch-no-prior-active");
        let good_path = _tmp.path().join("good.yaml");
        fs::write(&good_path, b"proxies: []\n").unwrap();
        let local = wf.import_local_file("good-local", "Good", good_path.to_str().unwrap());
        assert!(local.error.is_none());

        // Empty profile (no versions, no local link, no URL): never touches
        // active even when an unadopted local pending version exists elsewhere.
        wf.save_profile_meta(ProfileMeta::new("empty-one", "Empty")).unwrap();
        let r = wf.switch_profile("empty-one");
        assert!(!r.outcome.ok);
        assert!(r.error.is_some());
        assert!(active_ids(&wf).is_empty(), "empty switch must leave no active profile");
        assert!(!wf.profiles.get("empty-one").unwrap().unwrap().active);

        // Switch to a profile with a pending local version: apply fails at G1
        // (mihomo.exe missing in local_workflow) -> pending kept, not active.
        let r2 = wf.switch_profile("good-local");
        assert!(!r2.outcome.ok);
        assert!(active_ids(&wf).is_empty());
        let link = wf.local_source_for("good-local").unwrap();
        assert_eq!(link.pending_version, Some(VersionId(1)), "failed apply keeps pending");
        assert!(link.applied_version.is_none());

        // Non-existent profile id and invalid id.
        assert!(wf.switch_profile("does-not-exist").error.is_some());
        assert!(wf.switch_profile("../evil").error.is_some());
        assert!(active_ids(&wf).is_empty());
    }

    #[test]
    fn failed_switch_with_prior_active_keeps_previous_active_and_metadata_intact() {
        let (_tmp, wf) = local_workflow("switch-prior-active");
        wf.profiles.upsert(ProfileMeta::new("p1", "One")).unwrap();
        wf.profiles.set_active("p1").unwrap();
        wf.save_profile_meta(ProfileMeta::new("p2", "Two")).unwrap();

        let r = wf.switch_profile("p2");
        assert!(!r.outcome.ok);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);

        // Rename on p1 keeps active; active flags in caller meta are ignored.
        let mut rename = ProfileMeta::new("p1", "Renamed One");
        rename.url = Some("https://sub.example.com/new?token=abc".to_string());
        wf.save_profile_meta(rename).unwrap();
        let m = wf.profiles.get("p1").unwrap().unwrap();
        assert_eq!(m.name, "Renamed One");
        assert!(m.active);
        assert_eq!(m.url.as_deref(), Some("https://sub.example.com/new?token=abc"));
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
    }

    #[test]
    fn save_profile_meta_preserves_existing_state_and_handles_url_changes() {
        use aether_core::profile::manager::SubscriptionUserinfo;
        let (_tmp, wf) = local_workflow("save-meta");
        let mut meta = ProfileMeta::new("sub", "Original Auto Name");
        meta.url = Some("https://old.example.com/sub".to_string());
        meta.user_agent = Some("UA-1".to_string());
        meta.automatic_name = Some("Original Auto Name".to_string());
        meta.userinfo = Some(SubscriptionUserinfo {
            upload: Some(10),
            download: Some(20),
            total: Some(1000),
            expire: Some(1_900_000_000),
        });
        meta.updated_at = 1_700_000_000;
        meta.last_error = Some("old error".to_string());
        wf.profiles.upsert(meta).unwrap();
        wf.profiles.set_active("sub").unwrap();

        // Simulate commands::save_profile: fresh ProfileMeta::new, same URL.
        let mut incoming = ProfileMeta::new("sub", "My Custom Name");
        incoming.url = Some("  https://old.example.com/sub  ".to_string());
        incoming.user_agent = Some(" UA-2 ".to_string());
        incoming.active = false;
        wf.save_profile_meta(incoming).unwrap();
        let m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.name, "My Custom Name");
        assert!(m.active, "rename/save must preserve active");
        assert_eq!(m.userinfo.as_ref().and_then(|u| u.download), Some(20));
        assert_eq!(m.updated_at, 1_700_000_000);
        assert_eq!(m.last_error.as_deref(), Some("old error"));
        assert_eq!(m.user_agent.as_deref(), Some("UA-2"));

        // URL change resets quota/timestamp/error; custom rename in the same
        // call stays custom (automatic_name = None).
        let mut change = ProfileMeta::new("sub", "Another Custom");
        change.url = Some("https://new.example.com/sub?token=abc".to_string());
        wf.save_profile_meta(change).unwrap();
        let m = wf.profiles.get("sub").unwrap().unwrap();
        assert!(m.active);
        assert_eq!(m.name, "Another Custom");
        assert_eq!(m.automatic_name, None);
        assert_eq!(m.userinfo, None);
        assert_eq!(m.updated_at, 0);
        assert_eq!(m.last_error, None);
        assert_eq!(m.url.as_deref(), Some("https://new.example.com/sub?token=abc"));

        // URL change while keeping a custom name preserves user ownership (automatic_name = None).
        let mut change2 = ProfileMeta::new("sub", "Another Custom");
        change2.url = Some("https://third.example.com/sub".to_string());
        wf.save_profile_meta(change2).unwrap();
        let m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.automatic_name, None);
        assert_eq!(m.name, "Another Custom");

        // URL change with blank name marks name automatic so new title applies.
        let mut change3 = ProfileMeta::new("sub", "");
        change3.url = Some("https://fourth.example.com/sub".to_string());
        wf.save_profile_meta(change3).unwrap();
        let mut m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.automatic_name.as_deref(), Some("Another Custom"));
        m.update_suggested_name(Some("Fourth Airport"));
        assert_eq!(m.name, "Fourth Airport");
        wf.profiles.upsert(m).unwrap();

        // URL change while name is already automatic keeps it automatic.
        let mut change4 = ProfileMeta::new("sub", "Fourth Airport");
        change4.url = Some("https://fifth.example.com/sub".to_string());
        wf.save_profile_meta(change4).unwrap();
        let mut m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.automatic_name.as_deref(), Some("Fourth Airport"));
        m.update_suggested_name(Some("Fifth Airport"));
        assert_eq!(m.name, "Fifth Airport");

        // Rename sending only name (url=None, user_agent=None) preserves URL and UA.
        let mut name_only = ProfileMeta::new("sub", "Another Custom");
        name_only.url = None;
        name_only.user_agent = None;
        wf.save_profile_meta(name_only).unwrap();
        let m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.url.as_deref(), Some("https://fifth.example.com/sub"));
        assert_eq!(m.user_agent.as_deref(), Some("UA-2"));
        assert_eq!(m.name, "Another Custom");
        assert!(m.active);

        // Explicit blank URL clears URL + resets URL-scoped metadata, keeps active.
        let mut clear = ProfileMeta::new("sub", "Another Custom");
        clear.url = Some("   ".to_string());
        wf.save_profile_meta(clear).unwrap();
        let m = wf.profiles.get("sub").unwrap().unwrap();
        assert_eq!(m.url, None);
        assert!(m.active);
        assert_eq!(m.userinfo, None);

        // Non-blank invalid URLs are rejected and never persisted.
        for bad in ["ftp://x", "https://?token=1", "https://host:badport/sub", "https://"] {
            let mut invalid = ProfileMeta::new("sub", "Bad");
            invalid.url = Some(bad.to_string());
            assert!(wf.save_profile_meta(invalid).is_err(), "should reject {bad:?}");
        }
        assert_eq!(wf.profiles.get("sub").unwrap().unwrap().url.as_deref(), None);
        assert_eq!(
            wf.profiles.get("sub").unwrap().unwrap().name,
            "Another Custom",
            "rejected URL change must not partially apply name either"
        );

        // New profile saved via save_profile_meta never starts out active.
        let mut fresh = ProfileMeta::new("brand-new", "New");
        fresh.active = true;
        wf.save_profile_meta(fresh).unwrap();
        assert_eq!(active_ids(&wf), vec!["sub".to_string()]);
    }

    #[cfg(windows)]
    #[test]
    fn unwritable_profiles_json_surfaces_error_and_never_touches_kernel() {
        let (_tmp, wf) = local_workflow("ro-profiles-json");
        wf.profiles.upsert(ProfileMeta::new("p1", "One")).unwrap();
        wf.profiles.set_active("p1").unwrap();
        // Give p1 a state.json with last_good so same_content_skip would skip on
        // metadata alone if it ignored kernel state.
        let path = wf.profiles.file_path();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms.clone()).unwrap();

        // Local import metadata update fails and is surfaced (not ignored).
        let src = _tmp.path().join("local.yaml");
        fs::write(&src, b"proxies:\n  - name: a\n    type: direct\n").unwrap();
        let imp = wf.import_local_file("new-local", "NewLocal", src.to_str().unwrap());
        assert!(imp.error.is_some(), "local import upsert error must not be swallowed");
        assert!(wf.profiles.get("new-local").unwrap().is_none());

        // Switch to p2 fails fast before apply while profiles.json is read-only.
        perms.set_readonly(false);
        fs::set_permissions(&path, perms.clone()).unwrap();
        wf.profiles.upsert(ProfileMeta::new("p2", "Two")).unwrap();
        wf.profiles.set_active("p1").unwrap();
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&path, perms).unwrap();

        let sw = wf.switch_profile("p2");
        assert!(!sw.outcome.ok);
        assert!(sw.error.is_some());
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);

        // restore permissions so TempDir cleanup and further reads succeed
        let mut perms = fs::metadata(&path).unwrap().permissions();
        perms.set_readonly(false);
        fs::set_permissions(&path, perms).unwrap();
    }

    #[test]
    fn corrupt_profiles_json_is_surfaced_not_swallowed() {
        let (_tmp, wf) = local_workflow("corrupt-profiles");
        wf.profiles.upsert(ProfileMeta::new("p1", "One")).unwrap();
        fs::write(wf.profiles.file_path(), b"{ broken json").unwrap();
        assert!(wf.save_profile_meta(ProfileMeta::new("p1", "X")).is_err());
        assert!(!wf.switch_profile("p1").outcome.ok);
        assert!(wf.remove_profile("p1").is_err());
    }

    #[test]
    fn save_override_validates_before_writing_and_rejects_bad_override() {
        let (_tmp, wf) = local_workflow("ov-validate");
        let mut meta = ProfileMeta::new("p1", "One");
        meta.url = Some("https://example.com/sub".to_string());
        wf.profiles.upsert(meta).unwrap();
        wf.profiles.write_override("p1", Some("log-level: info\n")).unwrap();

        for bad in [
            "mode: [unclosed",
            "- item1\n- item2\n",
            "just-a-scalar\n",
            "true\n",
            "null\n", // null is valid (no-op override) -> reaches kernel apply -> fails with missing mihomo
        ] {
            let r = wf.save_override("p1", Some(bad));
            assert!(!r.outcome.ok);
            assert_eq!(
                wf.profiles.read_override("p1").unwrap().as_deref(),
                Some("log-level: info\n"),
                "override {bad:?} must NOT be persisted when apply fails"
            );
            assert!(active_ids(&wf).is_empty(), "failed override must not set active");
        }
        // Above loop persisted null only after apply succeeded, which didn't happen:
        assert_eq!(
            wf.profiles.read_override("p1").unwrap().as_deref(),
            Some("log-level: info\n")
        );

        // Invalid YAML never persists even when profile has no history.
        let r2 = wf.save_override("p1", Some("proxies: ["));
        assert!(!r2.outcome.ok);
        assert_eq!(
            wf.profiles.read_override("p1").unwrap().as_deref(),
            Some("log-level: info\n")
        );
    }

    #[test]
    fn override_yaml_unwritable_fails_before_pending_is_marked_applied() {
        let (_tmp, wf) = local_workflow("ov-readonly-pending");
        let src = _tmp.path().join("cfg.yaml");
        fs::write(&src, b"proxies: []\n").unwrap();
        wf.import_local_file("loc", "Loc", src.to_str().unwrap());
        let ov_path = wf.profiles.override_path("loc");
        fs::write(&ov_path, b"log-level: warning\n").unwrap();
        let mut perms = fs::metadata(&ov_path).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&ov_path, perms).unwrap();

        let r = wf.save_override("loc", Some("log-level: debug\n"));
        assert!(!r.outcome.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("not writable"), "{:?}", r.error);
        let link = wf.local_source_for("loc").unwrap();
        assert_eq!(link.pending_version, Some(VersionId(1)), "pending untouched");

        let mut perms = fs::metadata(&ov_path).unwrap().permissions();
        perms.set_readonly(false);
        fs::set_permissions(&ov_path, perms).unwrap();
    }

    #[test]
    fn local_pending_retry_and_corruption_heal_consistently() {
        let (_tmp, wf) = local_workflow("pending-heal");
        let src = _tmp.path().join("cfg.yaml");
        let body1 = b"proxies:\n  - name: one\n    type: direct\n";
        fs::write(&src, body1).unwrap();
        assert!(wf.import_local_file("loc", "Loc", src.to_str().unwrap()).error.is_none());

        // Same content re-sync with intact pending -> unchanged, same version.
        let again = wf.sync_local_file("loc");
        assert!(again.error.is_none());
        assert!(!again.changed);
        assert_eq!(again.version.as_deref(), Some("v0001"));

        // Delete/corrupt the pending version directory: unchanged-digest sync
        // must NOT return changed:false with a broken pending; it writes a new
        // usable pending version.
        fs::remove_dir_all(wf.store_for("loc").version_dir(VersionId(1))).unwrap();
        let healed = wf.sync_local_file("loc");
        assert!(healed.error.is_none(), "{:?}", healed.error);
        assert!(healed.changed);
        assert!(healed.pending);
        let healed_v = healed.version.as_deref().unwrap();
        let healed_id = VersionId::parse(healed_v).unwrap();
        assert!(wf.store_for("loc").version_is_usable(healed_id));
        assert_eq!(wf.local_source_for("loc").unwrap().pending_version, Some(healed_id));

        // Corrupt (rather than delete) the pending version directory so it still
        // occupies its slot: next_version_id allocates a fresh id and link moves on.
        let healed_dir = wf.store_for("loc").version_dir(healed_id);
        fs::write(healed_dir.join("source.yaml"), b"corrupted bytes\n").unwrap();
        let healed2 = wf.sync_local_file("loc");
        assert!(healed2.error.is_none(), "{:?}", healed2.error);
        assert!(healed2.changed);
        assert_ne!(healed2.version.as_deref(), Some(healed_v));
        let healed2_id = VersionId::parse(healed2.version.as_deref().unwrap()).unwrap();
        assert!(wf.store_for("loc").version_is_usable(healed2_id));

        // Corrupt local_source.json -> surfaced in reapply and sync, not ignored.
        let link_path = wf.profiles.profile_dir("loc").join("local_source.json");
        let saved = fs::read(&link_path).unwrap();
        fs::write(&link_path, b"{ not json").unwrap();
        let r = wf.reapply_override("loc");
        assert!(!r.outcome.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("local source link"), "{:?}", r.error);
        assert!(wf.sync_local_file("loc").error.is_some());
        assert!(wf.import_local_file("loc", "Loc", src.to_str().unwrap()).error.is_some());
        assert!(active_ids(&wf).is_empty());
        fs::write(&link_path, saved).unwrap();
    }

    #[test]
    fn pending_version_missing_blocks_reapply_with_clear_error_instead_of_stale_fallback() {
        let (_tmp, wf) = local_workflow("pending-missing");
        let src = _tmp.path().join("cfg.yaml");
        fs::write(&src, b"proxies:\n  - name: v2\n    type: direct\n").unwrap();
        // Simulate a profile that already has last_good v1, then gets pending v2.
        let store = wf.store_for("p1");
        store
            .write_new_version(&[("source.yaml", b"proxies: []\n"), ("final.yaml", b"proxies: []\n")])
            .unwrap();
        store
            .commit_state(&aether_core::profile::store::StatePointer::new(VersionId(1), VersionId(1), 1))
            .unwrap();
        wf.profiles.upsert(ProfileMeta::new("p1", "P1")).unwrap();
        let mut link = LocalSourceLink::default();
        link.source_path = src.to_string_lossy().to_string();
        link.mark_synced(src.to_string_lossy().to_string(), sha256_hex(b"proxies:\n  - name: v2\n    type: direct\n"), Some(VersionId(2)), 123);
        write_local_source_link(&wf.profiles.profile_dir("p1"), &link).unwrap();

        // Pending v2 doesn't exist on disk: must fail with explicit pending error,
        // not silently apply stale last_good and claim success.
        let r = wf.reapply_override("p1");
        assert!(!r.outcome.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("pending local version"), "{:?}", r.error);
        assert_eq!(wf.local_source_for("p1").unwrap().pending_version, Some(VersionId(2)));
    }

    #[test]
    fn import_pasted_failed_brand_new_profile_leaves_no_ghost_card() {
        let (_tmp, wf) = local_workflow("paste-ghost");
        let r = wf.import_pasted("brand-new", "Brand New", &clash_with_node("n1"), None);
        assert!(!r.outcome.ok);
        assert!(wf.profiles.get("brand-new").unwrap().is_none(), "failed new paste must clean up profile entry");
        assert!(active_ids(&wf).is_empty());

        // Re-importing into an existing profile keeps the existing profile.
        wf.save_profile_meta(ProfileMeta::new("existing", "Existing")).unwrap();
        let r2 = wf.import_pasted("existing", "Existing", &clash_with_node("n1"), None);
        assert!(!r2.outcome.ok);
        assert!(wf.profiles.get("existing").unwrap().is_some());
    }

    #[test]
    fn public_mutations_block_for_entire_commit_lock_hold_without_disconnect() {
        use std::sync::mpsc::channel;
        use std::time::Duration;

        let (_tmp, wf) = local_workflow("lock-continuity");
        let wf = Arc::new(wf);
        wf.save_profile_meta(ProfileMeta::new("p1", "One")).unwrap();

        // Pre-fill override.yaml with known good content.
        wf.profiles.write_override("p1", Some("log-level: info\n")).unwrap();

        // Hold the commit lock on this thread and prove NO public entry point
        // can complete while it is held (they all acquire self.lock() first and
        // never drop it mid-operation).
        let guard = wf.lock();
        let (done_tx, done_rx) = channel();
        let wf_clone = Arc::clone(&wf);
        let worker = std::thread::spawn(move || {
            let mut results = Vec::new();
            results.push(wf_clone.switch_profile("p1").outcome.ok);
            results.push(wf_clone.save_override("p1", Some("log-level: debug\n")).outcome.ok);
            results.push(wf_clone.reapply_override("p1").outcome.ok);
            results.push(
                wf_clone
                    .save_profile_meta(ProfileMeta::new("p1", "WhileLocked"))
                    .is_ok(),
            );
            done_tx.send(results).unwrap();
        });

        // All four calls must still be queued behind commit_lock.
        assert!(
            done_rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "public mutations completed while commit_lock was held by another operation"
        );
        // Override on disk must still be the original untouched value.
        assert_eq!(
            wf.profiles.read_override("p1").unwrap().as_deref(),
            Some("log-level: info\n")
        );

        drop(guard);
        let results = done_rx.recv_timeout(Duration::from_secs(15)).unwrap();
        // local_workflow has no mihomo binary, so applies fail cleanly; metadata
        // write succeeds and override is still never overwritten by failed apply.
        assert_eq!(results, vec![false, false, false, true]);
        worker.join().unwrap();
        assert_eq!(
            wf.profiles.read_override("p1").unwrap().as_deref(),
            Some("log-level: info\n")
        );
        assert_eq!(wf.profiles.get("p1").unwrap().unwrap().name, "WhileLocked");
        assert!(active_ids(&wf).is_empty());
    }

    #[test]
    fn retry_after_first_apply_failure_uses_recorded_source_and_verifies() {
        let Some((_tmp, wf)) = real_workflow("retry-first-failure") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        // Seed a syntactically valid YAML mapping override that mihomo rejects
        // on merge (nonexistent group member), simulating a bad saved override.
        wf.profiles
            .write_override("retry-p", Some("proxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [NOPE]\n"))
            .unwrap();
        // Save metadata only (not via save_override which would fail) to emulate
        // a legacy install that already had a bad override persisted on disk.
        wf.save_profile_meta(ProfileMeta::new("retry-p", "Retry")).unwrap();

        // First import_pasted writes v0001 source+final, but apply fails G1, so
        // no state.json / last_good and active is not set.
        let r1 = wf.import_pasted("retry-p", "Retry", &clash_with_node("n1"), None);
        assert!(!r1.outcome.ok);
        assert!(wf.store_for("retry-p").read_state().is_err(), "no last_good committed on failed G1");
        assert!(wf.store_for("retry-p").version_is_usable(VersionId(1)), "complete v0001 source exists");
        assert!(active_ids(&wf).is_empty());

        // Fix override on disk by removing override.yaml externally (legacy bad
        // override cleanup), then call reapply_override WITHOUT re-pasting.
        wf.profiles.write_override("retry-p", None).unwrap();
        let r2 = wf.reapply_override("retry-p");
        assert!(r2.outcome.ok, "reapply retry after first failure should succeed: {:?}", r2.error);
        assert_eq!(active_ids(&wf), vec!["retry-p".to_string()]);
        assert_eq!(wf.kernel.running_target().0.as_deref(), Some("retry-p"));
        assert!(wf.store_for("retry-p").read_state().unwrap().is_settled());

        wf.kernel.stop_active();
    }

    #[test]
    fn real_mihomo_concurrent_override_switch_rename_keep_disk_and_runtime_consistent() {
        let Some((_tmp, wf)) = real_workflow("real-concurrency") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        let r0 = wf.import_pasted("p1", "P1", &clash_with_node("n1"), None);
        assert!(r0.outcome.ok, "{:?}", r0.error);
        wf.save_profile_meta(ProfileMeta::new("empty", "Empty")).unwrap();

        let wf = Arc::new(wf);
        let mut handles = Vec::new();
        for tid in 0..4 {
            let wf = Arc::clone(&wf);
            handles.push(std::thread::spawn(move || {
                for round in 0..2 {
                    match tid {
                        0 => {
                            // Valid overrides.
                            let lvl = if round % 2 == 0 { "debug" } else { "warning" };
                            let ov = format!("log-level: {lvl}\n");
                            let r = wf.save_override("p1", Some(&ov));
                            assert!(r.outcome.ok, "valid override failed concurrently: {:?}", r.error);
                            assert!(r.error.is_none());
                        }
                        1 => {
                            // Invalid overrides (syntax, non-mapping, mihomo G1 failure).
                            let bads = [
                                "mode: [unclosed",
                                "- not\n- mapping\n",
                                "proxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [GHOST_NODE]\n",
                            ];
                            for b in bads {
                                let r = wf.save_override("p1", Some(b));
                                assert!(!r.outcome.ok, "bad override unexpectedly applied: {b}");
                                assert!(r.error.is_some() && r.outcome.error.is_some());
                            }
                        }
                        2 => {
                            // Switch to empty profile always fails and must never
                            // leave active pointing at it or disturb concurrent applies.
                            let r = wf.switch_profile("empty");
                            assert!(!r.outcome.ok);
                            // Reapply current active profile concurrently.
                            let rr = wf.reapply_override("p1");
                            assert!(rr.outcome.ok, "reapply failed: {:?}", rr.error);
                        }
                        _ => {
                            // Rename via save_profile_meta (ProfileMeta::new).
                            let mut m = ProfileMeta::new("p1", format!("P1-{tid}-{round}"));
                            m.url = None;
                            wf.save_profile_meta(m).unwrap();
                        }
                    }
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }

        assert_eq!(active_ids(&wf), vec!["p1".to_string()], "p1 must remain sole active profile");
        assert_eq!(wf.kernel.running_target().0.as_deref(), Some("p1"));
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::Sidecar);

        // Persisted override must be one of the valid overrides (never a failed
        // candidate), and the running kernel's last_good final.yaml must carry
        // the same log-level (no kernel/disk divergence from lock disconnect).
        let stored_ov = wf.profiles.read_override("p1").unwrap().unwrap_or_default();
        let ov_doc: serde_yaml::Value = serde_yaml::from_str(&stored_ov).unwrap();
        let disk_lvl = ov_doc.get("log-level").and_then(|v| v.as_str());
        assert!(matches!(disk_lvl, Some("debug") | Some("warning") | None), "unexpected override persisted: {stored_ov:?}");

        let state = wf.store_for("p1").read_state().unwrap();
        assert!(state.is_settled(), "state.json active != last_good after concurrent ops");
        let final_bytes = wf.store_for("p1").read_version_file(state.last_good, "final.yaml").unwrap();
        let final_doc: serde_yaml::Value = serde_yaml::from_slice(&final_bytes).unwrap();
        assert_eq!(
            final_doc.get("log-level").and_then(|v| v.as_str()),
            disk_lvl,
            "running last_good final.yaml log-level diverged from persisted override.yaml"
        );

        wf.kernel.stop_active();
    }

    #[test]
    fn remove_profile_on_missing_or_inactive_leaves_other_profiles_alone() {
        let (_tmp, wf) = local_workflow("remove-basic");
        wf.profiles.upsert(ProfileMeta::new("a", "A")).unwrap();
        wf.profiles.set_active("a").unwrap();
        wf.remove_profile("not-there").unwrap();
        assert_eq!(active_ids(&wf), vec!["a".to_string()]);
        assert!(wf.remove_profile("../bad").is_err());
    }

    #[test]
    fn real_mihomo_switch_empty_profile_and_failed_overrides_keep_active_consistent() {
        let Some((_tmp, wf)) = real_workflow("real-switch") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        let r = wf.import_pasted("p1", "One", &clash_with_node("n1"), None);
        assert!(r.outcome.ok, "initial apply p1 failed: {:?}", r.error);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert!(wf.profiles.list().unwrap().iter().all(|p| p.active == (p.id == "p1")));

        // Switch to an empty profile (the exact case the parent reproduced).
        wf.save_profile_meta(ProfileMeta::new("empty", "Empty")).unwrap();
        let sw = wf.switch_profile("empty");
        assert!(!sw.outcome.ok, "switching to empty profile must fail");
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert_eq!(wf.kernel.running_target().0.as_deref(), Some("p1"));
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::Sidecar);

        // Switch to a local pending profile with a broken proxy cipher (fails G1).
        let src = _tmp.path().join("bad-local.yaml");
        fs::write(&src, clash_with_node("n2").replace("aes-256-gcm", "invalid-cipher")).unwrap();
        let imp = wf.import_local_file("bad-local", "BadLocal", src.to_str().unwrap());
        assert!(imp.error.is_none(), "{:?}", imp.error);
        let sw2 = wf.switch_profile("bad-local");
        assert!(!sw2.outcome.ok);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert_eq!(wf.kernel.running_target().0.as_deref(), Some("p1"));
        assert_eq!(wf.local_source_for("bad-local").unwrap().pending_version, Some(VersionId(1)));

        // save_override: syntactically valid YAML that mihomo rejects after merge.
        let bad_ov = "proxy-groups:\n  - name: Proxy\n    type: select\n    proxies: [NO_SUCH_NODE]\n";
        let r_ov = wf.save_override("p1", Some(bad_ov));
        assert!(!r_ov.outcome.ok, "mihomo must reject nonexistent group member");
        assert_eq!(wf.profiles.read_override("p1").unwrap(), None, "bad override must not be persisted");
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert_eq!(wf.kernel.running_target().0.as_deref(), Some("p1"));

        // Invalid YAML override must not touch kernel or override.yaml.
        let r_bad_yaml = wf.save_override("p1", Some("- list\n- not-map\n"));
        assert!(!r_bad_yaml.outcome.ok);
        assert_eq!(wf.profiles.read_override("p1").unwrap(), None);

        // Valid override applies and persists.
        let r_good = wf.save_override("p1", Some("log-level: info\n"));
        assert!(r_good.outcome.ok, "good override failed: {:?}", r_good.error);
        assert_eq!(
            wf.profiles.read_override("p1").unwrap().as_deref(),
            Some("log-level: info\n")
        );
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);

        // Reapply after failed override works and keeps override.
        let r_re = wf.reapply_override("p1");
        assert!(r_re.outcome.ok, "{:?}", r_re.error);
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);

        // Rename via save_profile_meta (ProfileMeta::new as in commands.rs) keeps active.
        let rename = ProfileMeta::new("p1", "Renamed P1");
        wf.save_profile_meta(rename).unwrap();
        assert_eq!(active_ids(&wf), vec!["p1".to_string()]);
        assert_eq!(wf.profiles.get("p1").unwrap().unwrap().name, "Renamed P1");

        // Delete inactive p1 while... p1 IS active: deleting active p1 stops its kernel and removes dir.
        assert!(wf.remove_profile("p1").is_ok());
        assert!(wf.profiles.get("p1").unwrap().is_none());
        assert!(!wf.profiles.profile_dir("p1").exists());
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);
        assert!(active_ids(&wf).is_empty());

        wf.kernel.stop_active();
    }

    #[test]
    fn real_mihomo_switch_first_time_with_no_prior_active_leaves_none_on_failure() {
        let Some((_tmp, wf)) = real_workflow("real-no-prior") else {
            eprintln!("skipping: mihomo.exe not found");
            return;
        };
        // Fresh profile with pending local config, no prior active profile, kernel stopped.
        let src = _tmp.path().join("c1.yaml");
        fs::write(&src, clash_with_node("n1")).unwrap();
        assert!(wf.import_local_file("loc", "Loc", src.to_str().unwrap()).error.is_none());

        // Switch fails while override candidate is invalid -> none active, kernel not serving target.
        wf.save_profile_meta(ProfileMeta::new("loc", "Loc")).unwrap();
        // Put an invalid override.yaml directly on disk (simulating external corruption)
        // to force render failure inside switch_profile.
        wf.profiles.write_override("loc", Some("- broken\n")).unwrap();
        let r = wf.switch_profile("loc");
        assert!(!r.outcome.ok);
        assert!(active_ids(&wf).is_empty(), "failed switch with no prior active must clear/leave active empty");
        assert_eq!(wf.kernel.active_kernel(), ActiveKernel::None);

        // Remove corrupt override and retry: succeeds, pending cleared, active set.
        wf.profiles.write_override("loc", None).unwrap();
        let r2 = wf.switch_profile("loc");
        assert!(r2.outcome.ok, "retry failed: {:?}", r2.error);
        assert_eq!(active_ids(&wf), vec!["loc".to_string()]);
        assert_eq!(wf.local_source_for("loc").unwrap().pending_version, None);

        // Switch to empty profile when none was active beforehand and kernel is stopped.
        wf.kernel.stop_active();
        wf.profiles.clear_active().unwrap();
        wf.save_profile_meta(ProfileMeta::new("empty2", "Empty2")).unwrap();
        let r3 = wf.switch_profile("empty2");
        assert!(!r3.outcome.ok);
        assert!(active_ids(&wf).is_empty());

        wf.kernel.stop_active();
    }

    #[test]
    fn refresh_url_change_mid_fetch_never_applies_old_subscription_bytes() {
        use std::sync::atomic::AtomicBool;
        struct ChangingGetter<'a> {
            wf: &'a Workflow,
            changed: AtomicBool,
        }
        impl<'a> HttpGetter for ChangingGetter<'a> {
            fn get(
                &self,
                _url: &str,
                _headers: &[(String, String)],
                _timeout_ms: u32,
            ) -> Result<aether_core::profile::fetch::HttpGetResponse, String> {
                self.changed.store(true, Ordering::SeqCst);
                let mut meta = ProfileMeta::new("sub", "Sub");
                meta.url = Some("https://new.example.com/sub".to_string());
                self.wf.save_profile_meta(meta).unwrap();
                Ok(aether_core::profile::fetch::HttpGetResponse {
                    status: 200,
                    headers: vec![],
                    body: b"proxies: []\n".to_vec(),
                })
            }
        }
        let (_tmp, wf) = local_workflow("url-change-mid-fetch");
        let mut m = ProfileMeta::new("sub", "Sub");
        m.url = Some("https://old.example.com/sub".to_string());
        wf.save_profile_meta(m).unwrap();
        let getter = ChangingGetter { wf: &wf, changed: AtomicBool::new(false) };
        let r = wf.refresh_profile("sub", &getter, None);
        assert!(getter.changed.load(Ordering::SeqCst));
        assert!(!r.outcome.ok);
        assert!(r.error.as_deref().unwrap_or("").contains("url changed"), "{:?}", r.error);
        assert!(wf.store_for("sub").list_versions().unwrap().is_empty(), "old URL bytes must not be applied to new URL");
    }

    #[test]
    fn has_usable_profile_for_autostart_ignores_empty_and_unadopted_discoveries() {
        let (tmp, wf) = local_workflow("autostart-usable");
        assert!(!wf.has_usable_profile_for_autostart());

        let src = tmp.path().join("discovered.yaml");
        fs::write(&src, clash_with_node("n1")).unwrap();
        let imp = wf.import_local_file("disc", "Discovered", src.to_str().unwrap());
        assert!(imp.error.is_none(), "{imp:?}");
        assert!(
            !wf.has_usable_profile_for_autostart(),
            "unadopted local discovery must not trigger launch auto-start"
        );

        wf.adopt_local_profile("disc").unwrap();
        assert!(
            wf.has_usable_profile_for_autostart(),
            "adopted profile with usable source should allow launch auto-start"
        );
    }

    #[test]
    fn local_source_metadata_backfills_url_and_userinfo_across_paths() {
        let (tmp, wf) = local_workflow("backfill-meta");
        let client_dir = tmp.path().join("verge");
        let profiles_dir = client_dir.join("profiles");
        fs::create_dir_all(&profiles_dir).unwrap();
        let src_yaml = profiles_dir.join("item123.yaml");
        fs::write(&src_yaml, clash_with_node("n1")).unwrap();
        fs::write(
            client_dir.join("profiles.yaml"),
            r#"items:
  - uid: item123
    name: 示例机场
    file: item123.yaml
    url: https://sub.example.com/api/v1?token=abc
    updated: 1800000000
    extra:
      upload: 100
      download: 200
      total: 1000
      expire: 0
"#,
        )
        .unwrap();

        let imp = wf.import_local_file("p-local", "VPN item123", src_yaml.to_str().unwrap());
        assert!(imp.error.is_none(), "{imp:?}");
        assert_eq!(wf.profiles.get("p-local").unwrap().unwrap().url, None);

        // 1. Backfill recovers URL, name (marked user-owned), and userinfo (with expire=0 normalized to None).
        assert_eq!(wf.backfill_local_source_metadata(), 1);
        let meta = wf.profiles.get("p-local").unwrap().unwrap();
        assert_eq!(meta.name, "示例机场");
        assert_eq!(meta.automatic_name, None);
        assert_eq!(meta.url.as_deref(), Some("https://sub.example.com/api/v1?token=abc"));
        let ui = meta.userinfo.expect("userinfo backfilled");
        assert_eq!((ui.upload, ui.download, ui.total, ui.expire), (Some(100), Some(200), Some(1000), None));

        // 2. sync_local_file updates newer userinfo even when YAML bytes are unchanged.
        fs::write(
            client_dir.join("profiles.yaml"),
            r#"items:
  - uid: item123
    name: 示例机场
    file: item123.yaml
    url: https://sub.example.com/api/v1?token=abc
    updated: 1800000100
    extra:
      upload: 300
      download: 400
      total: 1000
      expire: 1900000000
"#,
        )
        .unwrap();
        let sync = wf.sync_local_file("p-local");
        assert!(sync.error.is_none() && !sync.changed);
        let meta2 = wf.profiles.get("p-local").unwrap().unwrap();
        let ui2 = meta2.userinfo.as_ref().expect("userinfo updated on unchanged yaml");
        assert_eq!((ui2.upload, ui2.download, ui2.expire), (Some(300), Some(400), Some(1_900_000_000)));

        // 3. refresh_profile_metadata backfills URL automatically if cleared.
        let mut cleared = meta2.clone();
        cleared.url = None;
        wf.profiles.upsert(cleared).unwrap();
        let getter = StaticGetter {
            body: clash_with_node("n1").into_bytes(),
            userinfo: Some("upload=500; download=600; total=2000; expire=0"),
        };
        assert!(wf.refresh_profile_metadata("p-local", &getter).unwrap());
        let meta3 = wf.profiles.get("p-local").unwrap().unwrap();
        assert_eq!(meta3.name, "示例机场");
        assert_eq!(meta3.url.as_deref(), Some("https://sub.example.com/api/v1?token=abc"));
        assert_eq!(meta3.userinfo.as_ref().and_then(|u| u.total), Some(2000));
        assert_eq!(meta3.userinfo.as_ref().and_then(|u| u.expire), None);

        // 4. refresh_profile preserves existing userinfo and user-owned name when server omits headers.
        let no_hdr_getter = StaticGetter {
            body: clash_with_node("n1").into_bytes(),
            userinfo: None,
        };
        let _ = wf.refresh_profile("p-local", &no_hdr_getter, None);
        let meta4 = wf.profiles.get("p-local").unwrap().unwrap();
        assert_eq!(meta4.name, "示例机场");
        assert_eq!(meta4.userinfo.as_ref().and_then(|u| u.total), Some(2000));
    }

    #[test]
    fn source_client_name_heals_clobbered_host_fallback_and_resists_refreshes() {
        struct HeaderGetter {
            body: Vec<u8>,
            headers: Vec<(String, String)>,
        }
        impl HttpGetter for HeaderGetter {
            fn get(
                &self,
                _url: &str,
                _headers: &[(String, String)],
                _timeout_ms: u32,
            ) -> Result<aether_core::profile::fetch::HttpGetResponse, String> {
                Ok(aether_core::profile::fetch::HttpGetResponse {
                    status: 200,
                    headers: self.headers.clone(),
                    body: self.body.clone(),
                })
            }
        }

        let (tmp, wf) = local_workflow("heal-source-name");
        let client_dir = tmp.path().join("verge");
        let profiles_dir = client_dir.join("profiles");
        fs::create_dir_all(&profiles_dir).unwrap();
        let src_yaml = profiles_dir.join("item123.yaml");
        fs::write(&src_yaml, clash_with_node("n1")).unwrap();
        fs::write(
            client_dir.join("profiles.yaml"),
            r#"items:
  - uid: item123
    name: 我的本地订阅
    file: item123.yaml
    url: https://host.example.com/sub
    updated: 1800000000
"#,
        )
        .unwrap();

        let imp = wf.import_local_file("p-heal", "host.example.com", src_yaml.to_str().unwrap());
        assert!(imp.error.is_none(), "{imp:?}");
        let mut seeded = wf.profiles.get("p-heal").unwrap().unwrap();
        seeded.url = Some("https://host.example.com/sub".to_string());
        seeded.automatic_name = Some("host.example.com".to_string());
        wf.profiles.upsert(seeded).unwrap();

        // 1. Backfill heals the clobbered host fallback back to the source client's name and marks it user-owned.
        assert_eq!(wf.backfill_local_source_metadata(), 1);
        let healed = wf.profiles.get("p-heal").unwrap().unwrap();
        assert_eq!(healed.name, "我的本地订阅");
        assert_eq!(healed.automatic_name, None);

        // 2. Subsequent metadata/content refreshes without headers (host fallback) or with profile-title never overwrite it.
        let no_title = HeaderGetter {
            body: clash_with_node("n1").into_bytes(),
            headers: vec![],
        };
        assert!(wf.refresh_profile_metadata("p-heal", &no_title).unwrap());
        assert_eq!(wf.profiles.get("p-heal").unwrap().unwrap().name, "我的本地订阅");

        let _ = wf.refresh_profile("p-heal", &no_title, None);
        assert_eq!(wf.profiles.get("p-heal").unwrap().unwrap().name, "我的本地订阅");

        let with_title = HeaderGetter {
            body: clash_with_node("n1").into_bytes(),
            headers: vec![("profile-title".to_string(), "服务端标题".to_string())],
        };
        assert!(wf.refresh_profile_metadata("p-heal", &with_title).unwrap());
        assert_eq!(wf.profiles.get("p-heal").unwrap().unwrap().name, "我的本地订阅");

        let _ = wf.refresh_profile("p-heal", &with_title, None);
        assert_eq!(wf.profiles.get("p-heal").unwrap().unwrap().name, "我的本地订阅");

        // 3. Startup placeholder sweep skips already-named profiles.
        assert_eq!(wf.refresh_subscription_metadata(true), 0);

        // 4. Blank-name URL import adopts server title first, and never downgrades to URL host fallback later.
        let mut auto = ProfileMeta::new("p-auto", "");
        auto.url = Some("https://fallback.example.com/sub".to_string());
        wf.save_profile_meta(auto).unwrap();
        let _ = wf.refresh_profile("p-auto", &with_title, None);
        assert_eq!(wf.profiles.get("p-auto").unwrap().unwrap().name, "服务端标题");

        let _ = wf.refresh_profile("p-auto", &no_title, None);
        assert_eq!(wf.profiles.get("p-auto").unwrap().unwrap().name, "服务端标题");
        assert!(wf.refresh_profile_metadata("p-auto", &no_title).unwrap());
        assert_eq!(wf.profiles.get("p-auto").unwrap().unwrap().name, "服务端标题");
    }

}
