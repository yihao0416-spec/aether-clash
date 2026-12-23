//! Version store, single-pointer state and startup consistency recovery.
//!
//! Design references (architecture proposal v1.1):
//!
//! * **Immutable versions** — every candidate lives in its own directory
//!   `versions/vNNNN/`; files are written once and never overwritten in place
//!   (mihomo v1.19.35 watches `proxy-providers: type: file`, so an in-place
//!   overwrite would let an unverified subscription reach the kernel).
//! * **Single pointer** — `state.json` = `{"active":"vNNNN","last_good":"vMMMM","seq":N}`.
//!   One atomic write moves both fields; `seq` is the confirmed commit sequence
//!   used by the mobile request protocol (optional on desktop, defaults to 0).
//! * **Two-step commits** — a switch writes `{active: new, last_good: old}`;
//!   after the main kernel re-verification (G5) a second write sets
//!   `{active: new, last_good: new}`. Whatever moment the process is killed,
//!   only two legal combinations can be observed on disk:
//!   `active == last_good` (confirmed) or `active != last_good` (unconfirmed).
//! * **Startup consistency recovery** — `active != last_good` falls back to
//!   `last_good`; a corrupt `state.json` falls back to `state.bak.json`; if both
//!   are unusable (or the `last_good` version directory is missing/empty) the
//!   store reports `NoUsableHistory` and the app must not start any kernel.
//! * **Atomic writes** — `tmp → fsync (sync_all) → rename` in the same directory.

use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::{CoreError, CoreResult};
use crate::hash::sha256_hex;

pub const STATE_FILE: &str = "state.json";
pub const STATE_BAK_FILE: &str = "state.bak.json";
pub const VERSIONS_DIR: &str = "versions";
/// Manifest listing every file of an immutable version together with its
/// SHA-256 and byte length. Written last by [`VersionStore::write_new_version`]
/// and required by the integrity check in [`VersionStore::version_is_usable`].
pub const META_FILE: &str = "meta.json";

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Monotonic version identifier. On disk a version lives in `versions/v0001/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct VersionId(pub u32);

impl VersionId {
    pub fn new(n: u32) -> Self {
        VersionId(n)
    }

    /// Directory name, e.g. `v0001`.
    pub fn dir_name(self) -> String {
        format!("v{:04}", self.0)
    }

    /// Parse `v0001` (leading `v`, then ASCII digits, at least one).
    pub fn parse(s: &str) -> CoreResult<Self> {
        let digits = s
            .strip_prefix('v')
            .ok_or_else(|| CoreError::InvalidVersionId(s.to_string()))?;
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(CoreError::InvalidVersionId(s.to_string()));
        }
        let n: u32 = digits
            .parse()
            .map_err(|_| CoreError::InvalidVersionId(s.to_string()))?;
        if n == 0 {
            return Err(CoreError::InvalidVersionId(s.to_string()));
        }
        Ok(VersionId(n))
    }
}

impl fmt::Display for VersionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "v{:04}", self.0)
    }
}

impl Serialize for VersionId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for VersionId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        VersionId::parse(&s).map_err(D::Error::custom)
    }
}

/// The single pointer record: `{active, last_good, seq}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatePointer {
    pub active: VersionId,
    pub last_good: VersionId,
    /// Last confirmed commit sequence number. Optional on disk (desktop writes
    /// `{active,last_good}` and `seq` defaults to 0); the mobile request protocol
    /// (`requests/<seq>.json`) uses it to reject stale requests.
    #[serde(default)]
    pub seq: u64,
}

impl StatePointer {
    pub fn new(active: VersionId, last_good: VersionId, seq: u64) -> Self {
        StatePointer { active, last_good, seq }
    }

    /// `true` if a request with `request_seq` is newer than the confirmed one.
    /// Stale requests (`<=`) must be ignored (mobile protocol rule 1).
    pub fn accepts_seq(&self, request_seq: u64) -> bool {
        request_seq > self.seq
    }

    /// `true` when both pointers agree (confirmed state).
    pub fn is_settled(&self) -> bool {
        self.active == self.last_good
    }
}

/// One file entry of the immutable version manifest (`meta.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionFileEntry {
    pub name: String,
    pub sha256: String,
    pub bytes: u64,
}

/// `meta.json` written last into every version directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionManifest {
    pub schema: u32,
    pub files: Vec<VersionFileEntry>,
}

/// Outcome of a successful [`VersionStore::commit_state`].
///
/// **Success boundary**: the primary `state.json` write succeeded (that is the
/// commit point and the single source of truth). The backup refresh is
/// best-effort: if writing `state.bak.json` fails after the primary landed, the
/// commit still stands and is reported as `Ok(CommitReport { backup_updated:
/// false, .. })` — never as an error, so callers cannot wrongly believe the
/// state did not change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommitReport {
    /// `true` when `state.json` was atomically replaced (the commit point).
    pub primary_updated: bool,
    /// `true` when `state.bak.json` was also refreshed.
    pub backup_updated: bool,
    /// Warning text when the backup could not be refreshed (primary is committed).
    pub backup_warning: Option<String>,
}

/// Where the state that recovery used came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StateSource {
    Primary,
    Backup,
    None,
}

/// Why no usable history exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NoHistoryReason {
    /// Neither `state.json` nor `state.bak.json` exists (first run).
    StateMissing,
    /// `state.json` and `state.bak.json` both exist but neither can be parsed.
    StateCorruptBoth,
    /// State is parseable but the `last_good` version directory is missing/empty.
    LastGoodVersionMissing,
}

/// Decision produced by [`VersionStore::recover_on_startup`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartupDecision {
    /// `active == last_good` and the version exists → start it.
    RunActive(VersionId),
    /// `active != last_good` → fall back to `last_good` (pointer was reset on disk).
    FellBackToLastGood { from: VersionId, to: VersionId },
    /// Nothing usable → do NOT start a kernel, do NOT touch the system proxy.
    NoUsableHistory(NoHistoryReason),
}

/// Result of startup recovery (decision + provenance for logging/UI).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartupOutcome {
    pub decision: StartupDecision,
    /// Effective pointer when a state was usable.
    pub state: Option<StatePointer>,
    pub source: StateSource,
    /// `true` when `state.json` was unusable and `state.bak.json` was used
    /// (the primary file has been restored from the backup).
    pub recovered_from_backup: bool,
}

/// Atomic file write: sibling temp file → write → `sync_all` (fsync) → rename.
///
/// Rename replaces an existing destination on both Unix and Windows
/// (`std::fs::rename` uses `MoveFileExW(..., MOVEFILE_REPLACE_EXISTING)`).
pub fn atomic_write(path: &Path, bytes: &[u8]) -> CoreResult<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let tmp = tmp_sibling_path(path);
    {
        let mut file = File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(err.into());
    }
    sync_parent_dir(path);
    Ok(())
}

fn tmp_sibling_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let pid = std::process::id();
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(".{name}.tmp-{pid}-{n}"))
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {
    // Directory handles cannot be fsynced with std on Windows; file contents are
    // already flushed by `sync_all` before the atomic rename.
}

/// Read and parse a state file (used for both `state.json` and `state.bak.json`).
pub fn read_state_file(path: &Path) -> CoreResult<StatePointer> {
    let bytes = fs::read(path)?;
    let state: StatePointer = serde_json::from_slice(&bytes)?;
    Ok(state)
}

/// Handle to one profile's on-disk storage (`<data_root>/profiles/<id>/`).
///
/// Clones share the same in-process commit lock (`Arc<Mutex<()>>`), so a single
/// store instance handed out as clones serialises `commit_state_checked`
/// (read-seq → compare → write) across threads. Use one store per profile.
#[derive(Debug, Clone)]
pub struct VersionStore {
    root: PathBuf,
    commit_lock: Arc<Mutex<()>>,
}

impl VersionStore {
    /// Create a handle without touching the filesystem.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        VersionStore {
            root: root.into(),
            commit_lock: Arc::new(Mutex::new(())),
        }
    }

    /// Create a handle and ensure the base directories exist.
    pub fn open(root: impl Into<PathBuf>) -> CoreResult<Self> {
        let store = Self::new(root);
        fs::create_dir_all(store.versions_dir())?;
        Ok(store)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn versions_dir(&self) -> PathBuf {
        self.root.join(VERSIONS_DIR)
    }

    pub fn version_dir(&self, id: VersionId) -> PathBuf {
        self.versions_dir().join(id.dir_name())
    }

    pub fn state_path(&self) -> PathBuf {
        self.root.join(STATE_FILE)
    }

    pub fn state_bak_path(&self) -> PathBuf {
        self.root.join(STATE_BAK_FILE)
    }

    /// Sorted list of valid `vNNNN` directories; non-version entries are ignored.
    pub fn list_versions(&self) -> CoreResult<Vec<VersionId>> {
        let mut out = Vec::new();
        let dir = self.versions_dir();
        let rd = match fs::read_dir(&dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(out),
            Err(e) => return Err(e.into()),
        };
        for entry in rd {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if let Ok(id) = VersionId::parse(&name) {
                out.push(id);
            }
        }
        out.sort();
        Ok(out)
    }

    /// Next free version id (`max + 1`, starting at `v0001`).
    pub fn next_version_id(&self) -> CoreResult<VersionId> {
        let versions = self.list_versions()?;
        let next = versions.iter().map(|v| v.0).max().unwrap_or(0) + 1;
        Ok(VersionId(next))
    }

    /// A version directory is usable only if it passes the **integrity check**:
    ///
    /// 1. the directory exists and contains a readable `meta.json` manifest;
    /// 2. every file listed in the manifest exists, its byte length and SHA-256
    ///    match the manifest;
    /// 3. no unexpected visible file exists besides the manifest and the listed
    ///    files (hidden temp files are ignored, but must not be present).
    ///
    /// Anything else (missing directory, empty directory, missing/corrupt
    /// manifest, tampered or missing file, stray visible file) = not usable.
    pub fn version_is_usable(&self, id: VersionId) -> bool {
        self.verify_version(id).is_ok()
    }

    /// Detailed variant of [`Self::version_is_usable`] returning the reason.
    pub fn verify_version(&self, id: VersionId) -> CoreResult<VersionManifest> {
        let dir = self.version_dir(id);
        if !dir.is_dir() {
            return Err(CoreError::InvalidInput(format!(
                "version {id} directory is missing"
            )));
        }
        let manifest_bytes = fs::read(dir.join(META_FILE)).map_err(|_| {
            CoreError::InvalidInput(format!("version {id} has no readable {META_FILE}"))
        })?;
        let manifest: VersionManifest = serde_json::from_slice(&manifest_bytes).map_err(|_| {
            CoreError::InvalidInput(format!("version {id} has a corrupt {META_FILE}"))
        })?;
        if manifest.schema != 1 || manifest.files.is_empty() {
            return Err(CoreError::InvalidInput(format!(
                "version {id} manifest is unsupported or lists no files"
            )));
        }
        let mut listed = std::collections::BTreeSet::new();
        for entry in &manifest.files {
            if !listed.insert(entry.name.as_str()) {
                return Err(CoreError::InvalidInput(format!(
                    "version {id} manifest lists {:?} twice",
                    entry.name
                )));
            }
            let path = dir.join(&entry.name);
            let bytes = fs::read(&path).map_err(|_| {
                CoreError::InvalidInput(format!("version {id} is missing file {:?}", entry.name))
            })?;
            if bytes.len() as u64 != entry.bytes {
                return Err(CoreError::InvalidInput(format!(
                    "version {id} file {:?} has wrong length",
                    entry.name
                )));
            }
            if sha256_hex(&bytes) != entry.sha256 {
                return Err(CoreError::InvalidInput(format!(
                    "version {id} file {:?} fails its SHA-256 check",
                    entry.name
                )));
            }
        }
        // No stray visible files (or leftover temp files) allowed.
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name == META_FILE || listed.contains(name.as_str()) {
                continue;
            }
            return Err(CoreError::InvalidInput(format!(
                "version {id} contains an unexpected entry: {name:?}"
            )));
        }
        Ok(manifest)
    }

    /// Write a **new** immutable version directory from `(file_name, bytes)` pairs.
    ///
    /// `fs::create_dir` (not `create_dir_all`) is used so an existing directory
    /// can never be reused/overwritten. Duplicate file names and the reserved
    /// manifest name (`meta.json`) are rejected before anything is written. The
    /// manifest (`meta.json`) is written **last**, so a crash before it completes
    /// leaves a directory that fails the integrity check (never half-valid).
    /// On any error the new directory is removed.
    /// Returns the new id and `(file_name, sha256_hex)` for every written file.
    pub fn write_new_version(
        &self,
        files: &[(&str, &[u8])],
    ) -> CoreResult<(VersionId, Vec<(String, String)>)> {
        if files.is_empty() {
            return Err(CoreError::InvalidInput(
                "a version must contain at least one file".to_string(),
            ));
        }
        let mut seen = std::collections::BTreeSet::new();
        for (name, _) in files {
            if name.is_empty()
                || name.starts_with('.')
                || name.contains('/')
                || name.contains('\\')
                || name.contains("..")
                || *name == META_FILE
            {
                return Err(CoreError::InvalidInput(format!(
                    "invalid version file name: {name:?} (flat, visible, not reserved, no separators allowed in M1.1)"
                )));
            }
            if !seen.insert(*name) {
                return Err(CoreError::InvalidInput(format!(
                    "duplicate version file name: {name:?}"
                )));
            }
        }
        fs::create_dir_all(self.versions_dir())?;
        let id = self.next_version_id()?;
        let dir = self.version_dir(id);
        fs::create_dir(&dir)?; // fails if it already exists → immutability guard
        let mut hashes: Vec<(String, String)> = Vec::with_capacity(files.len());
        let mut entries: Vec<VersionFileEntry> = Vec::with_capacity(files.len());
        for (name, bytes) in files {
            if let Err(err) = atomic_write(&dir.join(name), bytes) {
                let _ = fs::remove_dir_all(&dir);
                return Err(err);
            }
            let digest = sha256_hex(bytes);
            hashes.push(((*name).to_string(), digest.clone()));
            entries.push(VersionFileEntry {
                name: (*name).to_string(),
                sha256: digest,
                bytes: bytes.len() as u64,
            });
        }
        let manifest = VersionManifest {
            schema: 1,
            files: entries,
        };
        if let Err(err) = atomic_write(&dir.join(META_FILE), &serde_json::to_vec_pretty(&manifest)?)
        {
            let _ = fs::remove_dir_all(&dir);
            return Err(err);
        }
        Ok((id, hashes))
    }

    /// Read a file from an immutable version directory.
    pub fn read_version_file(&self, id: VersionId, name: &str) -> CoreResult<Vec<u8>> {
        if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(CoreError::InvalidInput(format!("invalid version file name: {name:?}")));
        }
        let path = self.version_dir(id).join(name);
        Ok(fs::read(path)?)
    }

    /// Read `state.json` (primary only).
    pub fn read_state(&self) -> CoreResult<StatePointer> {
        read_state_file(&self.state_path())
    }

    /// Read `state.bak.json` (backup only).
    pub fn read_state_bak(&self) -> CoreResult<StatePointer> {
        read_state_file(&self.state_bak_path())
    }

    /// Commit a state pointer (thread-safe; holds the store commit lock).
    ///
    /// Writes `state.json` atomically first — **this is the commit point** —
    /// then refreshes `state.bak.json` with the previous primary value (or a
    /// copy of the new state on the very first commit, so the backup always
    /// exists once a commit has succeeded).
    ///
    /// If the primary write fails, nothing changed and `Err` is returned.
    /// If the backup write fails after the primary landed, the function returns
    /// `Ok(CommitReport { backup_updated: false, .. })` — it never reports an
    /// error for a state that is already committed.
    pub fn commit_state(&self, next: &StatePointer) -> CoreResult<CommitReport> {
        let _guard = self.lock_commit();
        self.commit_state_locked(next)
    }

    fn lock_commit(&self) -> std::sync::MutexGuard<'_, ()> {
        self.commit_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn commit_state_locked(&self, next: &StatePointer) -> CoreResult<CommitReport> {
        let previous: Option<StatePointer> = match fs::read(self.state_path()) {
            Ok(bytes) => serde_json::from_slice::<StatePointer>(&bytes).ok(),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        atomic_write(&self.state_path(), &serde_json::to_vec_pretty(next)?)?;
        let backup = previous.unwrap_or_else(|| next.clone());
        match serde_json::to_vec_pretty(&backup)
            .map_err(CoreError::from)
            .and_then(|bytes| atomic_write(&self.state_bak_path(), &bytes))
        {
            Ok(()) => Ok(CommitReport {
                primary_updated: true,
                backup_updated: true,
                backup_warning: None,
            }),
            Err(err) => Ok(CommitReport {
                primary_updated: true,
                backup_updated: false,
                backup_warning: Some(format!(
                    "state.json committed but state.bak.json could not be refreshed: {err}"
                )),
            }),
        }
    }

    /// Commit guarded by the confirmed `seq` (mobile request protocol):
    /// rejects stale requests (`request_seq <= confirmed`) with
    /// [`CoreError::StaleSeq`] without touching the files, otherwise commits
    /// with `seq = request_seq`.
    ///
    /// The read-compare-write sequence runs under the store commit lock, so
    /// concurrent callers cannot let an older `seq` overwrite a newer one (all
    /// clones of one [`VersionStore`] share the lock; use one store per profile).
    pub fn commit_state_checked(
        &self,
        mut next: StatePointer,
        request_seq: u64,
    ) -> CoreResult<StatePointer> {
        let _guard = self.lock_commit();
        let current = match self.read_state() {
            Ok(s) => s,
            Err(_) => match self.read_state_bak() {
                Ok(s) => s,
                Err(_) => {
                    return Err(CoreError::CorruptState(
                        "neither state.json nor state.bak.json is readable".to_string(),
                    ))
                }
            },
        };
        if !current.accepts_seq(request_seq) {
            return Err(CoreError::StaleSeq {
                got: request_seq,
                confirmed: current.seq,
            });
        }
        next.seq = request_seq;
        let report = self.commit_state_locked(&next)?;
        if let Some(warning) = report.backup_warning {
            eprintln!("aether-core: {warning}");
        }
        Ok(next)
    }

    /// Startup consistency recovery (proposal §3.5 ① "启动一致性恢复").
    ///
    /// Order of checks:
    /// 1. parse `state.json`; if unreadable/corrupt → try `state.bak.json`
    ///    (and restore `state.json` from it);
    /// 2. if neither is usable → `NoUsableHistory` (`StateMissing` /
    ///    `StateCorruptBoth`);
    /// 3. if the `last_good` version directory is missing/empty →
    ///    `NoUsableHistory(LastGoodVersionMissing)`;
    /// 4. if `active != last_good` → reset `active = last_good`, commit, report
    ///    `FellBackToLastGood`;
    /// 5. otherwise → `RunActive(last_good)`.
    ///
    /// The whole read-check-write sequence runs under the store commit lock
    /// (using `commit_state_locked` internally to avoid re-locking), so a
    /// concurrent `commit_state_checked` can never have a freshly committed
    /// `seq` clobbered by a stale recovery write.
    pub fn recover_on_startup(&self) -> CoreResult<StartupOutcome> {
        let _guard = self.lock_commit();
        let primary = self.read_state();
        let (mut state, source, recovered_from_backup) = match primary {
            Ok(s) => (s, StateSource::Primary, false),
            Err(primary_err) => match self.read_state_bak() {
                Ok(s) => {
                    // Restore the primary file from the valid backup.
                    atomic_write(&self.state_path(), &serde_json::to_vec_pretty(&s)?)?;
                    (s, StateSource::Backup, true)
                }
                Err(_) => {
                    let reason = match primary_err {
                        CoreError::Io(ref io) if io.kind() == ErrorKind::NotFound => {
                            NoHistoryReason::StateMissing
                        }
                        _ => NoHistoryReason::StateCorruptBoth,
                    };
                    return Ok(StartupOutcome {
                        decision: StartupDecision::NoUsableHistory(reason),
                        state: None,
                        source: StateSource::None,
                        recovered_from_backup: false,
                    });
                }
            },
        };

        if !self.version_is_usable(state.last_good) {
            return Ok(StartupOutcome {
                decision: StartupDecision::NoUsableHistory(NoHistoryReason::LastGoodVersionMissing),
                state: Some(state),
                source,
                recovered_from_backup,
            });
        }

        if state.active != state.last_good {
            let from = state.active;
            let to = state.last_good;
            state.active = to;
            let _report = self.commit_state_locked(&state)?;
            return Ok(StartupOutcome {
                decision: StartupDecision::FellBackToLastGood { from, to },
                state: Some(state),
                source,
                recovered_from_backup,
            });
        }

        let version = state.last_good;
        Ok(StartupOutcome {
            decision: StartupDecision::RunActive(version),
            state: Some(state),
            source,
            recovered_from_backup,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    static TEST_SEQ: AtomicU32 = AtomicU32::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let n = TEST_SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "aether-core-test-{}-{}-{}",
                std::process::id(),
                tag,
                n
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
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
    fn version_id_parsing_and_formatting() {
        assert_eq!(VersionId::new(1).dir_name(), "v0001");
        assert_eq!(VersionId::new(42).to_string(), "v0042");
        assert_eq!(VersionId::parse("v0007").unwrap(), VersionId(7));
        assert!(VersionId::parse("v0").is_err());
        assert!(VersionId::parse("0007").is_err());
        assert!(VersionId::parse("vabc").is_err());
        assert!(VersionId::parse("v").is_err());
        assert!(VersionId::parse("v0001x").is_err());
    }

    #[test]
    fn state_pointer_json_format_and_seq_default() {
        let s = StatePointer::new(VersionId(2), VersionId(1), 5);
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(json, r#"{"active":"v0002","last_good":"v0001","seq":5}"#);

        // Desktop-compatible document without seq → defaults to 0.
        let legacy: StatePointer = serde_json::from_str(r#"{"active":"v0001","last_good":"v0001"}"#).unwrap();
        assert_eq!(legacy.seq, 0);
        assert!(legacy.is_settled());

        assert!(!s.is_settled());
        assert!(s.accepts_seq(6));
        assert!(!s.accepts_seq(5));
        assert!(!s.accepts_seq(4));
    }

    #[test]
    fn write_new_version_is_immutable_and_sequential() {
        let tmp = TempDir::new("versions");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, hashes) = store.write_new_version(&[("source.yaml", b"alpha")]).unwrap();
        assert_eq!(v1, VersionId(1));
        assert_eq!(hashes[0].0, "source.yaml");
        assert_eq!(hashes[0].1.len(), 64);

        let (v2, _) = store.write_new_version(&[("source.yaml", b"beta")]).unwrap();
        assert_eq!(v2, VersionId(2));
        assert_eq!(store.read_version_file(v1, "source.yaml").unwrap(), b"alpha");
        assert_eq!(store.read_version_file(v2, "source.yaml").unwrap(), b"beta");
        assert_eq!(store.list_versions().unwrap(), vec![v1, v2]);
        assert!(store.version_is_usable(v1));
        assert!(!store.version_is_usable(VersionId(9)));

        // No temp files are left behind in a version directory.
        let leftovers: Vec<_> = fs::read_dir(store.version_dir(v1))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(leftovers.is_empty(), "unexpected temp files: {leftovers:?}");
    }

    #[test]
    fn write_new_version_rejects_bad_input_without_leftovers() {
        let tmp = TempDir::new("versions-bad");
        let store = VersionStore::open(tmp.path()).unwrap();
        assert!(store.write_new_version(&[]).is_err());
        for bad in ["../evil.yaml", "sub/dir.yaml", ".hidden", ""] {
            let err = store.write_new_version(&[(bad, b"x")]);
            assert!(err.is_err(), "expected rejection for {bad:?}");
        }
        // No version directory was created by any rejected call.
        assert!(store.list_versions().unwrap().is_empty());
        // Name validation also applies to reads.
        assert!(store.read_version_file(VersionId(1), "../state.json").is_err());
    }

    #[test]
    fn next_version_id_skips_foreign_entries() {
        let tmp = TempDir::new("next-id");
        let store = VersionStore::open(tmp.path()).unwrap();
        store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        fs::create_dir_all(store.versions_dir().join("not-a-version")).unwrap();
        fs::create_dir_all(store.versions_dir().join("v0")).unwrap();
        assert_eq!(store.list_versions().unwrap(), vec![VersionId(1), VersionId(2)]);
        assert_eq!(store.next_version_id().unwrap(), VersionId(3));
    }

    #[test]
    fn startup_normal_run_active() {
        let tmp = TempDir::new("startup-normal");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        store
            .commit_state(&StatePointer::new(v1, v1, 1))
            .unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(out.decision, StartupDecision::RunActive(v1));
        assert_eq!(out.source, StateSource::Primary);
        assert!(!out.recovered_from_backup);
        assert_eq!(out.state.unwrap().active, v1);
    }

    #[test]
    fn startup_active_not_last_good_falls_back_to_last_good() {
        let tmp = TempDir::new("startup-fallback");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        // Simulate "switched, then killed before G5 confirmation".
        store.commit_state(&StatePointer::new(v2, v1, 2)).unwrap();
        assert_eq!(store.read_state().unwrap().active, v2);

        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::FellBackToLastGood { from: v2, to: v1 }
        );
        // Pointer on disk was reset to last_good; seq is preserved.
        let after = store.read_state().unwrap();
        assert_eq!(after.active, v1);
        assert_eq!(after.last_good, v1);
        assert_eq!(after.seq, 2);
        // A second startup is a plain RunActive(v1).
        let out2 = store.recover_on_startup().unwrap();
        assert_eq!(out2.decision, StartupDecision::RunActive(v1));
    }

    #[test]
    fn startup_corrupt_primary_recovers_from_backup() {
        let tmp = TempDir::new("startup-backup");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        store.commit_state(&StatePointer::new(v1, v1, 1)).unwrap();
        // Second commit makes state.bak.json hold the v1 state.
        store.commit_state(&StatePointer::new(v2, v2, 2)).unwrap();
        let bak = store.read_state_bak().unwrap();
        assert_eq!(bak.active, v1);

        // Corrupt the primary.
        fs::write(store.state_path(), b"{ this is not json").unwrap();

        let out = store.recover_on_startup().unwrap();
        assert_eq!(out.source, StateSource::Backup);
        assert!(out.recovered_from_backup);
        assert_eq!(out.decision, StartupDecision::RunActive(v1));
        // Primary was restored from the backup.
        assert_eq!(store.read_state().unwrap(), bak);
    }

    #[test]
    fn startup_backup_also_needs_consistency_fallback() {
        let tmp = TempDir::new("startup-backup-fallback");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        store.commit_state(&StatePointer::new(v1, v1, 1)).unwrap();
        // Backup that itself carries an unconfirmed switch {active: v2, last_good: v1}.
        fs::write(store.state_bak_path(), br#"{"active":"v0002","last_good":"v0001","seq":2}"#).unwrap();
        fs::write(store.state_path(), b"garbage").unwrap();

        let out = store.recover_on_startup().unwrap();
        assert_eq!(out.source, StateSource::Backup);
        assert_eq!(
            out.decision,
            StartupDecision::FellBackToLastGood { from: v2, to: v1 }
        );
        assert_eq!(store.read_state().unwrap().active, v1);
    }

    #[test]
    fn startup_missing_state_is_no_history() {
        let tmp = TempDir::new("startup-missing");
        let store = VersionStore::open(tmp.path()).unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::NoUsableHistory(NoHistoryReason::StateMissing)
        );
        assert_eq!(out.source, StateSource::None);
    }

    #[test]
    fn startup_both_corrupt_is_no_history() {
        let tmp = TempDir::new("startup-corrupt-both");
        let store = VersionStore::open(tmp.path()).unwrap();
        fs::write(store.state_path(), b"not json").unwrap();
        fs::write(store.state_bak_path(), b"also not json").unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::NoUsableHistory(NoHistoryReason::StateCorruptBoth)
        );
        assert!(out.state.is_none());
    }

    #[test]
    fn startup_missing_last_good_version_is_no_history() {
        let tmp = TempDir::new("startup-missing-version");
        let store = VersionStore::open(tmp.path()).unwrap();
        // State points to v0009 which was never written.
        store
            .commit_state(&StatePointer::new(VersionId(9), VersionId(9), 3))
            .unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::NoUsableHistory(NoHistoryReason::LastGoodVersionMissing)
        );
        // The pointer is untouched so the user/UI can still show what was expected.
        assert_eq!(store.read_state().unwrap().last_good, VersionId(9));
    }

    #[test]
    fn startup_empty_version_dir_is_not_usable() {
        let tmp = TempDir::new("startup-empty-version");
        let store = VersionStore::open(tmp.path()).unwrap();
        fs::create_dir_all(store.version_dir(VersionId(1))).unwrap();
        store
            .commit_state(&StatePointer::new(VersionId(1), VersionId(1), 1))
            .unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::NoUsableHistory(NoHistoryReason::LastGoodVersionMissing)
        );
    }

    #[test]
    fn commit_state_keeps_previous_as_backup() {
        let tmp = TempDir::new("commit-backup");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();

        let s1 = StatePointer::new(v1, v1, 1);
        store.commit_state(&s1).unwrap();
        // First commit: backup mirrors the committed state.
        assert_eq!(store.read_state_bak().unwrap(), s1);

        let s2 = StatePointer::new(v2, v2, 2);
        store.commit_state(&s2).unwrap();
        assert_eq!(store.read_state().unwrap(), s2);
        assert_eq!(store.read_state_bak().unwrap(), s1);
    }

    #[test]
    fn stale_seq_request_is_rejected_without_writing() {
        let tmp = TempDir::new("seq-stale");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        let base = StatePointer::new(v1, v1, 5);
        store.commit_state(&base).unwrap();
        let before = fs::read(store.state_path()).unwrap();

        for stale in [5u64, 4, 0] {
            let err = store
                .commit_state_checked(StatePointer::new(v2, v1, 0), stale)
                .unwrap_err();
            match err {
                CoreError::StaleSeq { got, confirmed } => {
                    assert_eq!(got, stale);
                    assert_eq!(confirmed, 5);
                }
                other => panic!("expected StaleSeq, got {other:?}"),
            }
        }
        // Nothing changed on disk.
        assert_eq!(fs::read(store.state_path()).unwrap(), before);

        // A newer request is accepted and its seq becomes the confirmed seq.
        let committed = store
            .commit_state_checked(StatePointer::new(v2, v1, 0), 6)
            .unwrap();
        assert_eq!(committed.seq, 6);
        assert_eq!(store.read_state().unwrap().seq, 6);

        // Replaying seq 6 (late duplicate) is rejected.
        assert!(store
            .commit_state_checked(StatePointer::new(v2, v2, 0), 6)
            .is_err());
    }

    #[test]
    fn commit_state_checked_without_any_state_is_corrupt() {
        let tmp = TempDir::new("seq-nostate");
        let store = VersionStore::open(tmp.path()).unwrap();
        let err = store
            .commit_state_checked(StatePointer::new(VersionId(1), VersionId(1), 0), 1)
            .unwrap_err();
        assert!(matches!(err, CoreError::CorruptState(_)));
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let tmp = TempDir::new("atomic");
        let path = tmp.path().join("state.json");
        atomic_write(&path, b"one").unwrap();
        atomic_write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let leftovers: Vec<_> = fs::read_dir(tmp.path())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "unexpected temp files: {leftovers:?}");
    }

    #[test]
    fn write_new_version_rejects_duplicates_and_reserved_names() {
        let tmp = TempDir::new("dup-names");
        let store = VersionStore::open(tmp.path()).unwrap();

        let dup = store.write_new_version(&[("a.yaml", b"1"), ("a.yaml", b"2")]);
        assert!(matches!(dup, Err(CoreError::InvalidInput(_))));
        assert!(store.list_versions().unwrap().is_empty());

        let reserved = store.write_new_version(&[(META_FILE, b"{}")]);
        assert!(matches!(reserved, Err(CoreError::InvalidInput(_))));
        assert!(store.list_versions().unwrap().is_empty());
    }

    #[test]
    fn integrity_check_detects_tampering_missing_meta_missing_file_and_stray_entries() {
        let tmp = TempDir::new("integrity");
        let store = VersionStore::open(tmp.path()).unwrap();

        // Valid version passes and carries a manifest listing the file.
        let (v1, hashes) = store.write_new_version(&[("source.yaml", b"v1")]).unwrap();
        assert!(store.version_is_usable(v1));
        let manifest = store.verify_version(v1).unwrap();
        assert_eq!(manifest.schema, 1);
        assert_eq!(manifest.files.len(), 1);
        assert_eq!(manifest.files[0].name, "source.yaml");
        assert_eq!(manifest.files[0].sha256, hashes[0].1);
        assert_eq!(manifest.files[0].bytes, 2);

        // Tampered content (same length, different bytes) fails the SHA-256 check.
        fs::write(store.version_dir(v1).join("source.yaml"), b"EV").unwrap();
        assert!(!store.version_is_usable(v1));

        // Stray visible file.
        let (v2, _) = store.write_new_version(&[("source.yaml", b"v2")]).unwrap();
        assert!(store.version_is_usable(v2));
        fs::write(store.version_dir(v2).join("unexpected.txt"), b"x").unwrap();
        assert!(!store.version_is_usable(v2));

        // Missing listed file.
        let (v3, _) = store.write_new_version(&[("source.yaml", b"v3")]).unwrap();
        fs::remove_file(store.version_dir(v3).join("source.yaml")).unwrap();
        assert!(!store.version_is_usable(v3));

        // Missing manifest.
        let (v4, _) = store.write_new_version(&[("source.yaml", b"v4")]).unwrap();
        fs::remove_file(store.version_dir(v4).join(META_FILE)).unwrap();
        assert!(!store.version_is_usable(v4));

        // Startup recovery refuses a tampered last_good version.
        let (v5, _) = store.write_new_version(&[("source.yaml", b"v5")]).unwrap();
        store.commit_state(&StatePointer::new(v5, v5, 1)).unwrap();
        fs::write(store.version_dir(v5).join("source.yaml"), b"XX").unwrap();
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::NoUsableHistory(NoHistoryReason::LastGoodVersionMissing)
        );
    }

    #[test]
    fn backup_write_failure_does_not_turn_a_committed_state_into_an_error() {
        let tmp = TempDir::new("commit-bak-fail");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();

        // Make the backup path un-writable (a directory where a file is expected).
        fs::create_dir(store.state_bak_path()).unwrap();

        // First commit: primary is the commit point; backup fails and is reported.
        let report = store.commit_state(&StatePointer::new(v1, v1, 1)).unwrap();
        assert!(report.primary_updated);
        assert!(!report.backup_updated);
        assert!(report.backup_warning.is_some());
        assert_eq!(store.read_state().unwrap().active, v1);

        // Checked commit: still succeeds (primary landed), stale seq still rejected.
        let committed = store
            .commit_state_checked(StatePointer::new(v2, v1, 0), 2)
            .unwrap();
        assert_eq!(committed.seq, 2);
        assert_eq!(store.read_state().unwrap().seq, 2);
        let stale = store.commit_state_checked(StatePointer::new(v2, v1, 0), 2);
        assert!(matches!(stale, Err(CoreError::StaleSeq { .. })));

        // Recovery still works from the primary (the backup path is invalid).
        let out = store.recover_on_startup().unwrap();
        assert_eq!(
            out.decision,
            StartupDecision::FellBackToLastGood { from: v2, to: v1 }
        );
        assert_eq!(out.source, StateSource::Primary);
    }

    #[test]
    fn concurrent_checked_commits_never_let_older_seq_win() {
        use std::sync::{Arc, Barrier};

        let tmp = TempDir::new("concurrent-seq");
        let store = VersionStore::open(tmp.path()).unwrap();
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();
        store.commit_state(&StatePointer::new(v1, v1, 0)).unwrap();

        let store = Arc::new(store);
        let barrier = Arc::new(Barrier::new(8));
        let mut handles = Vec::new();
        for i in 0..8u64 {
            let store = Arc::clone(&store);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                // A permutation of seq 1..=8 so every value is attempted once.
                let seq = ((i * 5) % 8) + 1;
                let target = if seq % 2 == 0 { v2 } else { v1 };
                barrier.wait();
                store
                    .commit_state_checked(StatePointer::new(target, v1, 0), seq)
                    .is_ok()
            }));
        }
        let successes: usize = handles
            .into_iter()
            .map(|h| h.join().unwrap() as usize)
            .sum();
        assert!((1..=8).contains(&successes), "unexpected success count {successes}");

        // The highest seq always succeeds (it beats any previously committed seq
        // once it acquires the lock), and nothing older can overwrite it.
        let final_state = store.read_state().unwrap();
        assert_eq!(final_state.seq, 8, "the highest seq must be the final committed state");
        // A late replay of any older seq is rejected.
        for late in 1..=8u64 {
            let res = store.commit_state_checked(StatePointer::new(v1, v1, 0), late);
            assert!(matches!(res, Err(CoreError::StaleSeq { .. })));
        }
        assert_eq!(store.read_state().unwrap().seq, 8);
    }

    #[test]
    fn recovery_interleaves_safely_with_concurrent_checked_commit() {
        use std::sync::{Arc, Barrier};

        let tmp = TempDir::new("recover-race");
        let store = Arc::new(VersionStore::open(tmp.path()).unwrap());
        let (v1, _) = store.write_new_version(&[("source.yaml", b"a")]).unwrap();
        let (v2, _) = store.write_new_version(&[("source.yaml", b"b")]).unwrap();

        for _ in 0..40 {
            // Unconfirmed switch state: active != last_good, confirmed seq = 5.
            store.commit_state(&StatePointer::new(v2, v1, 5)).unwrap();

            let barrier = Arc::new(Barrier::new(2));
            let s1 = Arc::clone(&store);
            let b1 = Arc::clone(&barrier);
            let recover = std::thread::spawn(move || {
                b1.wait();
                s1.recover_on_startup().unwrap()
            });
            let s2 = Arc::clone(&store);
            let b2 = Arc::clone(&barrier);
            let commit = std::thread::spawn(move || {
                b2.wait();
                // Newer confirmed state (v2 confirmed, seq 6).
                s2.commit_state_checked(StatePointer::new(v2, v2, 0), 6)
            });

            let recovery_outcome = recover.join().unwrap();
            // Both orderings are valid:
            //  - recovery first: FellBackToLastGood(v2 -> v1), then the commit re-confirms v2;
            //  - commit first: recovery sees active == last_good == v2 and runs it.
            match recovery_outcome.decision {
                StartupDecision::FellBackToLastGood { from, to } => {
                    assert_eq!((from, to), (v2, v1));
                }
                StartupDecision::RunActive(v) => assert_eq!(v, v2),
                other => panic!("unexpected recovery decision: {other:?}"),
            }
            commit.join().unwrap().unwrap();

            // The crucial assertion: a stale recovery write must never clobber
            // the newer committed state (recovery runs under the same commit lock).
            let final_state = store.read_state().unwrap();
            assert_eq!(final_state.seq, 6);
            assert_eq!(final_state.active, v2);
            assert_eq!(final_state.last_good, v2);
        }
    }
}
