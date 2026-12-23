//! Subscription workflow: fetch / import → render → write immutable version →
//! apply through the kernel manager (G1–G5 with staging + rollback).
//!
//! All mutable entry points run under a single commit lock so manual refresh,
//! scheduled refresh, override edits and profile switches are serialised.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aether_core::profile::fetch::{fetch_subscription, HttpGetter, DEFAULT_USER_AGENT};
use aether_core::profile::manager::{now_epoch_secs, ProfileManager, ProfileMeta};
use aether_core::profile::render::{detect_kind, render, RenderInput, RuntimeSettings, SourceKind};
use aether_core::profile::staging::StagingPorts;
use aether_core::profile::store::{VersionId, VersionStore};
use serde::Serialize;

use crate::kernel::{cleanup_runtime, local_files_of, pick_mixed_port, ApplyOutcome, KernelManager};

/// Outcome of an import/refresh/apply round-trip, surfaced to the UI.
#[derive(Debug, Clone, Serialize)]
pub struct UpdateReport {
    pub profile_id: String,
    pub version: Option<String>,
    pub kind: Option<SourceKind>,
    pub outcome: ApplyOutcome,
    pub error: Option<String>,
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
        let staging_ports = match (free_port(), free_port()) {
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
