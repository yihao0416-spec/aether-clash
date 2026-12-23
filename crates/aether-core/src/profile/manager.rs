//! Profile metadata management: `profiles.json` (atomic writes), subscription
//! response-header parsing (`Subscription-Userinfo`, `Content-Disposition`) and
//! override file handling.
//!
//! The manager stores *metadata only*: immutable subscription payloads live in
//! [`super::store::VersionStore`] directories (`profiles/<id>/versions/vNNN/`).

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::profile::store::atomic_write;

pub const PROFILES_FILE: &str = "profiles.json";
pub const OVERRIDE_FILE: &str = "override.yaml";

/// Current unix time in seconds (0 if the clock is before the epoch).
pub fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Traffic / expiry information parsed from the `Subscription-Userinfo` header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct SubscriptionUserinfo {
    /// Bytes uploaded.
    pub upload: Option<u64>,
    /// Bytes downloaded.
    pub download: Option<u64>,
    /// Total bytes allowed by the plan.
    pub total: Option<u64>,
    /// Unix timestamp (seconds) when the plan expires.
    pub expire: Option<u64>,
}

impl SubscriptionUserinfo {
    /// Parse a `Subscription-Userinfo` header value such as
    /// `upload=123; download=456; total=1000; expire=1700000000`.
    /// Unknown keys and unparsable numbers are ignored; an empty result
    /// yields `None`.
    pub fn parse(header: &str) -> Option<Self> {
        let mut info = SubscriptionUserinfo::default();
        let mut any = false;
        for part in header.split(';') {
            let part = part.trim();
            if part.is_empty() {
                continue;
            }
            let Some((key, value)) = part.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let value = value.trim();
            let Ok(n) = value.parse::<u64>() else {
                continue;
            };
            match key.as_str() {
                "upload" => {
                    info.upload = Some(n);
                    any = true;
                }
                "download" => {
                    info.download = Some(n);
                    any = true;
                }
                "total" => {
                    info.total = Some(n);
                    any = true;
                }
                "expire" => {
                    info.expire = Some(n);
                    any = true;
                }
                _ => {}
            }
        }
        if any {
            Some(info)
        } else {
            None
        }
    }
}

/// Parse the profile name from a `Content-Disposition` header
/// (`attachment; filename="My Airport"` or `filename*=UTF-8''...`).
pub fn parse_content_disposition_name(header: &str) -> Option<String> {
    // filename*=<charset>'<lang>'<percent-encoded-value> takes precedence.
    for part in header.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("filename*") {
            let value = value.trim();
            if let Some((_charset, rest)) = value.split_once('\'') {
                if let Some((_lang, encoded)) = rest.split_once('\'') {
                    if let Some(decoded) = percent_decode(encoded) {
                        let trimmed = decoded.trim().trim_matches('"').trim().to_string();
                        if !trimmed.is_empty() {
                            return Some(trimmed);
                        }
                    }
                }
            }
        }
    }
    for part in header.split(';') {
        let part = part.trim();
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("filename") {
            let trimmed = value.trim().trim_matches('"').trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Percent-decode a header token (UTF-8). Returns `None` on invalid escapes.
fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Metadata for one subscription profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileMeta {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub automatic_name: Option<String>,
    /// Subscription URL (`None` for pasted/local content).
    #[serde(default)]
    pub url: Option<String>,
    /// User-Agent sent when fetching.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// `updated_at` (unix seconds) of the last successful download/import.
    #[serde(default)]
    pub updated_at: u64,
    /// Traffic / expiry parsed from the last fetch.
    #[serde(default)]
    pub userinfo: Option<SubscriptionUserinfo>,
    /// Whether this profile is the active one (desktop uses one active profile).
    #[serde(default)]
    pub active: bool,
    /// Last recorded update error (cleared on success).
    #[serde(default)]
    pub last_error: Option<String>,
}

impl ProfileMeta {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        ProfileMeta {
            id: id.into(),
            name: name.into(),
            automatic_name: None,
            url: None,
            user_agent: None,
            updated_at: 0,
            userinfo: None,
            active: false,
            last_error: None,
        }
    }

    pub fn update_suggested_name(&mut self, suggested: Option<&str>) {
        let Some(suggested) = suggested.and_then(clean_profile_name) else { return };
        if self.automatic_name.as_deref() == Some(self.name.as_str())
            || self.name == self.id || is_placeholder_name(&self.name)
        {
            self.name = suggested.clone();
            self.automatic_name = Some(suggested);
        }
    }
}

pub fn clean_profile_name(name: &str) -> Option<String> {
    let name = name.trim().trim_matches('"');
    let name = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let name = [".yaml", ".yml"].iter().find_map(|suffix| {
        name.to_ascii_lowercase().ends_with(suffix).then(|| &name[..name.len() - suffix.len()])
    }).unwrap_or(name);
    let cleaned: String = name.chars().filter(|character| !character.is_control()).take(160).collect();
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_placeholder_name(name: &str) -> bool {
    let name = name.trim();
    name.is_empty()
        || ["sub", "本地配置", "VPN 配置", "FlClash 配置"].contains(&name)
        || ["sub-", "VPN 配置 ", "FlClash 配置 "].iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
        })
}

/// Whole-file document `profiles.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ProfilesFile {
    #[serde(default = "schema_version")]
    pub schema: u32,
    #[serde(default)]
    pub profiles: Vec<ProfileMeta>,
}

fn schema_version() -> u32 {
    1
}

/// Handle to the profile root (`<data_root>/profiles/`), with an in-process lock
/// serialising all `profiles.json` mutations (clones share the lock).
#[derive(Debug, Clone)]
pub struct ProfileManager {
    root: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl ProfileManager {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        ProfileManager {
            root: root.into(),
            lock: Arc::new(Mutex::new(())),
        }
    }

    pub fn open(root: impl Into<PathBuf>) -> CoreResult<Self> {
        let mgr = Self::new(root);
        fs::create_dir_all(&mgr.root)?;
        Ok(mgr)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn file_path(&self) -> PathBuf {
        self.root.join(PROFILES_FILE)
    }

    pub fn profile_dir(&self, id: &str) -> PathBuf {
        self.root.join(id)
    }

    pub fn override_path(&self, id: &str) -> PathBuf {
        self.profile_dir(id).join(OVERRIDE_FILE)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, ()> {
        self.lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Validate a profile id: non-empty, ASCII alphanumeric / `-` / `_` only,
    /// at most 64 chars (it becomes a directory name).
    pub fn validate_id(id: &str) -> CoreResult<()> {
        if id.is_empty()
            || id.len() > 64
            || !id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err(CoreError::InvalidInput(format!(
                "invalid profile id: {id:?} (ASCII alphanumerics, '-' and '_' only)"
            )));
        }
        Ok(())
    }

    /// Load `profiles.json`. A missing file yields an empty document; a corrupt
    /// file is an error (callers should surface it rather than silently wiping).
    pub fn load(&self) -> CoreResult<ProfilesFile> {
        match fs::read(self.file_path()) {
            Ok(bytes) => {
                let mut doc: ProfilesFile = serde_json::from_slice(&bytes)?;
                if doc.schema == 0 {
                    doc.schema = 1;
                }
                Ok(doc)
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(ProfilesFile {
                schema: 1,
                profiles: Vec::new(),
            }),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, doc: &ProfilesFile) -> CoreResult<()> {
        atomic_write(&self.file_path(), &serde_json::to_vec_pretty(doc)?)
    }

    /// Add or replace a profile's metadata (atomic `profiles.json` write).
    pub fn upsert(&self, meta: ProfileMeta) -> CoreResult<()> {
        Self::validate_id(&meta.id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        fs::create_dir_all(self.profile_dir(&meta.id))?;
        match doc.profiles.iter_mut().find(|p| p.id == meta.id) {
            Some(existing) => *existing = meta,
            None => doc.profiles.push(meta),
        }
        self.save(&doc)
    }

    /// Remove a profile and its directory (`versions/`, `state.json`, override).
    /// The directory is removed recursively; a missing directory is fine.
    pub fn remove(&self, id: &str) -> CoreResult<()> {
        Self::validate_id(id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        doc.profiles.retain(|p| p.id != id);
        self.save(&doc)?;
        let dir = self.profile_dir(id);
        if dir.exists() {
            fs::remove_dir_all(&dir)?;
        }
        Ok(())
    }

    /// List all profiles.
    pub fn list(&self) -> CoreResult<Vec<ProfileMeta>> {
        Ok(self.load()?.profiles)
    }

    /// Find one profile by id.
    pub fn get(&self, id: &str) -> CoreResult<Option<ProfileMeta>> {
        Self::validate_id(id)?;
        Ok(self.load()?.profiles.into_iter().find(|p| p.id == id))
    }

    /// Mark `id` as the single active profile (clears the flag on others).
    pub fn set_active(&self, id: &str) -> CoreResult<()> {
        Self::validate_id(id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        if !doc.profiles.iter().any(|p| p.id == id) {
            return Err(CoreError::InvalidInput(format!(
                "profile {id:?} does not exist"
            )));
        }
        for p in &mut doc.profiles {
            p.active = p.id == id;
        }
        self.save(&doc)
    }

    /// Record a successful update (timestamp + userinfo, clears `last_error`).
    pub fn record_success(
        &self,
        id: &str,
        userinfo: Option<SubscriptionUserinfo>,
        now: u64,
    ) -> CoreResult<()> {
        self.mutate(id, |p| {
            p.updated_at = now;
            p.userinfo = userinfo;
            p.last_error = None;
        })
    }

    /// Record a failed update (keeps `updated_at`/`userinfo` untouched).
    pub fn record_error(&self, id: &str, message: impl Into<String>) -> CoreResult<()> {
        self.mutate(id, |p| {
            p.last_error = Some(message.into());
        })
    }

    fn mutate(&self, id: &str, f: impl FnOnce(&mut ProfileMeta)) -> CoreResult<()> {
        Self::validate_id(id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        let Some(meta) = doc.profiles.iter_mut().find(|p| p.id == id) else {
            return Err(CoreError::InvalidInput(format!(
                "profile {id:?} does not exist"
            )));
        };
        f(meta);
        self.save(&doc)
    }

    /// Read the user override YAML (`override.yaml`) for a profile, if present.
    pub fn read_override(&self, id: &str) -> CoreResult<Option<String>> {
        Self::validate_id(id)?;
        let path = self.override_path(id);
        match fs::read_to_string(&path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Write (or delete, when `text` is `None`/blank) the override YAML.
    pub fn write_override(&self, id: &str, text: Option<&str>) -> CoreResult<()> {
        Self::validate_id(id)?;
        let path = self.override_path(id);
        match text {
            Some(t) if !t.trim().is_empty() => {
                fs::create_dir_all(self.profile_dir(id))?;
                atomic_write(&path, t.as_bytes())
            }
            _ => match fs::remove_file(&path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(e.into()),
            },
        }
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
                "aether-mgr-test-{}-{}-{}",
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
    fn suggested_names_replace_legacy_placeholders_and_preserve_custom_names() {
        let mut link = ProfileMeta::new("sub-4azf", "sub-4azf");
        link.update_suggested_name(Some("示例节点™"));
        assert_eq!(link.name, "示例节点™");
        assert_eq!(link.automatic_name.as_deref(), Some("示例节点™"));
        link.update_suggested_name(Some("新机场名"));
        assert_eq!(link.name, "新机场名");
        link.name = "我的备用订阅".into();
        link.update_suggested_name(Some("服务端名称"));
        assert_eq!(link.name, "我的备用订阅");

        let mut local = ProfileMeta::new("vpn-123", "VPN 配置 48014592");
        local.update_suggested_name(Some("🐶"));
        assert_eq!(local.name, "🐶");
        assert_eq!(clean_profile_name("C:/file/机场.yaml").as_deref(), Some("机场"));
    }

    #[test]
    fn userinfo_header_parsing() {
        let info = SubscriptionUserinfo::parse(
            "upload=1024; download=2048; total=10737418240; expire=1767225600",
        )
        .unwrap();
        assert_eq!(info.upload, Some(1024));
        assert_eq!(info.download, Some(2048));
        assert_eq!(info.total, Some(10737418240));
        assert_eq!(info.expire, Some(1767225600));

        // Unknown keys / bad numbers are ignored; partial results survive.
        let partial = SubscriptionUserinfo::parse("upload=10; bogus; total=abc; expire=99").unwrap();
        assert_eq!(partial.upload, Some(10));
        assert_eq!(partial.total, None);
        assert_eq!(partial.expire, Some(99));

        assert!(SubscriptionUserinfo::parse("").is_none());
        assert!(SubscriptionUserinfo::parse("nothing=here").is_none());
    }

    #[test]
    fn content_disposition_name_parsing() {
        assert_eq!(
            parse_content_disposition_name("attachment; filename=\"My Airport\""),
            Some("My Airport".to_string())
        );
        assert_eq!(
            parse_content_disposition_name("attachment; filename=plain.txt"),
            Some("plain.txt".to_string())
        );
        assert_eq!(
            parse_content_disposition_name("attachment; filename*=UTF-8''%E6%9C%BA%E5%9C%BA"),
            Some("机场".to_string())
        );
        // filename* wins over filename when both are present.
        assert_eq!(
            parse_content_disposition_name(
                "attachment; filename=\"fallback\"; filename*=UTF-8''%E6%9C%BA%E5%9C%BA"
            ),
            Some("机场".to_string())
        );
        assert_eq!(parse_content_disposition_name("inline"), None);
    }

    #[test]
    fn profile_crud_and_persistence() {
        let tmp = TempDir::new("crud");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        assert!(mgr.list().unwrap().is_empty());

        let mut meta = ProfileMeta::new("p1", "Airport A");
        meta.url = Some("https://example.com/sub".into());
        mgr.upsert(meta.clone()).unwrap();
        assert_eq!(mgr.list().unwrap().len(), 1);
        assert!(mgr.profile_dir("p1").is_dir());

        // Upsert replaces in place.
        let mut meta2 = meta.clone();
        meta2.name = "Airport A2".into();
        mgr.upsert(meta2).unwrap();
        assert_eq!(mgr.list().unwrap().len(), 1);
        assert_eq!(mgr.get("p1").unwrap().unwrap().name, "Airport A2");

        // Second profile + active switching.
        mgr.upsert(ProfileMeta::new("p2", "Airport B")).unwrap();
        mgr.set_active("p1").unwrap();
        let list = mgr.list().unwrap();
        assert!(list.iter().find(|p| p.id == "p1").unwrap().active);
        assert!(!list.iter().find(|p| p.id == "p2").unwrap().active);
        mgr.set_active("p2").unwrap();
        let list = mgr.list().unwrap();
        assert!(!list.iter().find(|p| p.id == "p1").unwrap().active);
        assert!(list.iter().find(|p| p.id == "p2").unwrap().active);
        assert!(mgr.set_active("nope").is_err());

        // Reload from disk with a fresh manager.
        let mgr2 = ProfileManager::open(tmp.path()).unwrap();
        assert_eq!(mgr2.list().unwrap().len(), 2);

        // Remove deletes metadata and the directory.
        mgr.remove("p1").unwrap();
        assert_eq!(mgr.list().unwrap().len(), 1);
        assert!(!mgr.profile_dir("p1").exists());
        mgr.remove("p1").unwrap(); // idempotent
    }

    #[test]
    fn invalid_profile_ids_are_rejected() {
        let tmp = TempDir::new("ids");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        let too_long = "x".repeat(65);
        let bad_ids: Vec<&str> = vec!["", "../x", "a/b", "a\\b", "has space", too_long.as_str()];
        for bad in bad_ids {
            assert!(
                mgr.upsert(ProfileMeta::new(bad, "bad")).is_err(),
                "expected rejection for {bad:?}"
            );
        }
        assert!(ProfileManager::validate_id("ok-id_1").is_ok());
    }

    #[test]
    fn success_and_error_records() {
        let tmp = TempDir::new("records");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        mgr.upsert(ProfileMeta::new("p1", "A")).unwrap();

        mgr.record_error("p1", "dns failure").unwrap();
        let m = mgr.get("p1").unwrap().unwrap();
        assert_eq!(m.last_error.as_deref(), Some("dns failure"));
        assert_eq!(m.updated_at, 0);

        let ui = SubscriptionUserinfo {
            upload: Some(1),
            download: Some(2),
            total: Some(3),
            expire: Some(4),
        };
        mgr.record_success("p1", Some(ui.clone()), 1234).unwrap();
        let m = mgr.get("p1").unwrap().unwrap();
        assert_eq!(m.updated_at, 1234);
        assert_eq!(m.userinfo, Some(ui));
        assert!(m.last_error.is_none());

        assert!(mgr.record_success("missing", None, 1).is_err());
    }

    #[test]
    fn override_read_write_delete() {
        let tmp = TempDir::new("override");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        mgr.upsert(ProfileMeta::new("p1", "A")).unwrap();
        assert!(mgr.read_override("p1").unwrap().is_none());

        mgr.write_override("p1", Some("dns:\n  enable: true\n")).unwrap();
        assert_eq!(
            mgr.read_override("p1").unwrap().as_deref(),
            Some("dns:\n  enable: true\n")
        );

        // Blank override deletes the file.
        mgr.write_override("p1", Some("   ")).unwrap();
        assert!(mgr.read_override("p1").unwrap().is_none());
        mgr.write_override("p1", None).unwrap(); // idempotent delete
    }

    #[test]
    fn corrupt_profiles_file_is_an_error_not_a_wipe() {
        let tmp = TempDir::new("corrupt");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        fs::write(mgr.file_path(), b"{ not json").unwrap();
        assert!(mgr.load().is_err());
    }
}
