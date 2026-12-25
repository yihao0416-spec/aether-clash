//! Local YAML config import bookkeeping.
//!
//! A profile can be linked to a local file the user picked themselves
//! (`local_source.json` in the profile directory). Importing never applies the
//! file: it reads the bytes (bounded), validates them by rendering, writes a
//! new **pending** immutable version and records the content digest. Only the
//! explicit apply/switch path promotes that pending version to the kernel.
//!
//! Nothing here looks for other applications or their data directories; the
//! caller passes the exact file path the user chose.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::profile::store::{atomic_write, VersionId};

/// File name (inside a profile directory) holding the local-source link.
pub const LOCAL_SOURCE_FILE: &str = "local_source.json";
/// Upper bound for a locally imported config file (32 MiB).
pub const MAX_LOCAL_CONFIG_BYTES: u64 = 32 * 1024 * 1024;

/// Link between a profile and the local file the user imported it from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct LocalSourceLink {
    /// Canonical-ish absolute path of the imported file.
    #[serde(default)]
    pub source_path: String,
    /// SHA-256 (hex) of the last imported raw file bytes.
    #[serde(default)]
    pub digest: String,
    /// Version written by the last import and not yet applied (if any).
    #[serde(default)]
    pub pending_version: Option<VersionId>,
    /// Version that was applied from this source most recently.
    #[serde(default)]
    pub applied_version: Option<VersionId>,
    /// Digest of the bytes that produced `applied_version`.
    #[serde(default)]
    pub applied_digest: Option<String>,
    /// Unix seconds of the last import.
    #[serde(default)]
    pub imported_at: u64,
    /// Unix seconds of the last successful read/sync (import or re-sync).
    #[serde(default)]
    pub synced_at: u64,
    /// `true` once the user explicitly synced/adopted or applied this local
    /// profile into their own subscription list (`我的订阅`).
    #[serde(default)]
    pub adopted: bool,
}

impl LocalSourceLink {
    /// `true` when a pending version is waiting to be applied.
    pub fn is_pending(&self) -> bool {
        self.pending_version.is_some()
    }

    /// `true` when `digest` equals the last imported digest and that content is
    /// still pending and usable, or is already applied and does not differ from
    /// the last applied digest. A stale `digest` field alone (e.g. after a partial
    /// write or manual edit) never suppresses creating a fresh pending version.
    pub fn is_unchanged(&self, digest: &str) -> bool {
        if digest.is_empty() || self.digest != digest {
            return false;
        }
        self.pending_version.is_some() || self.applied_digest.as_deref() == Some(digest)
    }

    /// Record a fresh read of `source_path` and the pending version it produced.
    pub fn mark_synced(
        &mut self,
        source_path: String,
        digest: String,
        pending: Option<VersionId>,
        now: u64,
    ) {
        self.source_path = source_path;
        self.digest = digest;
        self.pending_version = pending;
        self.imported_at = now;
        self.synced_at = now;
    }

    /// Record that the user explicitly synced this local profile into `我的订阅`.
    pub fn mark_adopted(&mut self) {
        self.adopted = true;
    }

    /// Record that the pending content was applied as `version`.
    pub fn mark_applied(&mut self, version: VersionId) {
        self.applied_version = Some(version);
        self.applied_digest = Some(self.digest.clone());
        self.pending_version = None;
        self.adopted = true;
    }
}

/// Normalise a canonical path for display: strip the Windows verbatim prefix
/// (`\\?\C:\...` → `C:\...`).
pub(super) fn display_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    #[cfg(windows)]
    if let Some(rest) = s.strip_prefix(r"\\?\") {
        if rest.as_bytes().get(1) == Some(&b':') {
            return rest.to_string();
        }
    }
    s.into_owned()
}

/// Stable comparison key for a local source path. Windows paths are
/// case-insensitive and accept either separator, so comparisons normalise both.
pub fn source_path_key(path: &str) -> String {
    let mut key = path.trim().replace('/', "\\");
    while key.len() > 3 && key.ends_with('\\') {
        key.pop();
    }
    if cfg!(windows) {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

/// Read a user-selected local config file.
///
/// Returns the resolved path to remember plus the raw bytes. Rejects missing
/// paths, directories, empty files and files over [`MAX_LOCAL_CONFIG_BYTES`].
pub fn read_local_config(path: &Path) -> CoreResult<(String, Vec<u8>)> {
    if path.as_os_str().is_empty() {
        return Err(CoreError::InvalidInput(
            "local config path is empty".to_string(),
        ));
    }
    let canonical: PathBuf = fs::canonicalize(path).map_err(|e| {
        CoreError::InvalidInput(format!(
            "cannot resolve local config path {}: {e}",
            path.display()
        ))
    })?;
    let meta = fs::metadata(&canonical)?;
    if !meta.is_file() {
        return Err(CoreError::InvalidInput(format!(
            "local config is not a regular file: {}",
            canonical.display()
        )));
    }
    if meta.len() > MAX_LOCAL_CONFIG_BYTES {
        return Err(CoreError::InvalidInput(format!(
            "local config is too large ({} bytes > {} bytes)",
            meta.len(),
            MAX_LOCAL_CONFIG_BYTES
        )));
    }
    let bytes = fs::read(&canonical)?;
    if bytes.is_empty() {
        return Err(CoreError::InvalidInput(
            "local config file is empty".to_string(),
        ));
    }
    if bytes.len() as u64 > MAX_LOCAL_CONFIG_BYTES {
        return Err(CoreError::InvalidInput(format!(
            "local config is too large ({} bytes > {} bytes)",
            bytes.len(),
            MAX_LOCAL_CONFIG_BYTES
        )));
    }
    Ok((display_path(&canonical), bytes))
}

/// Read the local-source link of a profile, if it has one.
pub fn read_local_source_link(profile_dir: &Path) -> CoreResult<Option<LocalSourceLink>> {
    let path = profile_dir.join(LOCAL_SOURCE_FILE);
    match fs::read(&path) {
        Ok(bytes) => {
            let link: LocalSourceLink = serde_json::from_slice(&bytes)?;
            Ok(Some(link))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Atomically write a profile's local-source link.
pub fn write_local_source_link(profile_dir: &Path, link: &LocalSourceLink) -> CoreResult<()> {
    atomic_write(
        &profile_dir.join(LOCAL_SOURCE_FILE),
        &serde_json::to_vec_pretty(link)?,
    )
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
                "aether-local-import-test-{}-{}-{}",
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
    fn read_local_config_accepts_file_and_returns_bytes() {
        let tmp = TempDir::new("ok");
        let file = tmp.path().join("config.yaml");
        fs::write(&file, b"proxies: []\n").unwrap();
        let (resolved, bytes) = read_local_config(&file).unwrap();
        assert!(!resolved.is_empty());
        assert_eq!(bytes, b"proxies: []\n");
    }

    #[test]
    fn read_local_config_rejects_missing_directory_empty_and_oversized() {
        let tmp = TempDir::new("reject");

        assert!(read_local_config(&tmp.path().join("missing.yaml")).is_err());
        assert!(read_local_config(tmp.path()).is_err());

        let empty = tmp.path().join("empty.yaml");
        fs::write(&empty, b"").unwrap();
        assert!(read_local_config(&empty).is_err());

        let big = tmp.path().join("big.yaml");
        let f = fs::File::create(&big).unwrap();
        f.set_len(MAX_LOCAL_CONFIG_BYTES + 1).unwrap();
        drop(f);
        assert!(read_local_config(&big).is_err());
    }

    #[test]
    fn link_roundtrip_and_state_transitions() {
        let tmp = TempDir::new("link");
        assert!(read_local_source_link(tmp.path()).unwrap().is_none());

        let mut link = LocalSourceLink::default();
        assert!(!link.is_pending());
        link.mark_synced("C:\\cfg.yaml".into(), "abc".into(), Some(VersionId(2)), 100);
        assert!(link.is_pending());
        assert!(link.is_unchanged("abc"));
        assert!(!link.is_unchanged("def"));

        write_local_source_link(tmp.path(), &link).unwrap();
        let mut loaded = read_local_source_link(tmp.path()).unwrap().unwrap();
        assert_eq!(loaded, link);

        loaded.mark_applied(VersionId(3));
        assert!(!loaded.is_pending());
        assert_eq!(loaded.applied_version, Some(VersionId(3)));
        assert_eq!(loaded.applied_digest.as_deref(), Some("abc"));
        assert!(loaded.is_unchanged("abc"));

        // A changed digest is never "unchanged", even after a previous apply.
        assert!(!loaded.is_unchanged("xyz"));

        // New digest with a failed apply path (pending cleared) must not count
        // as already applied.
        loaded.digest = "xyz".into();
        assert!(!loaded.is_unchanged("xyz"));
        loaded.mark_synced("C:\\cfg.yaml".into(), "xyz".into(), Some(VersionId(4)), 200);
        assert!(loaded.is_unchanged("xyz"));
    }

    #[test]
    fn corrupt_link_is_an_error_not_silently_dropped() {
        let tmp = TempDir::new("corrupt");
        fs::write(tmp.path().join(LOCAL_SOURCE_FILE), b"{ not json").unwrap();
        assert!(read_local_source_link(tmp.path()).is_err());
    }
}
