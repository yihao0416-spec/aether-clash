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
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, CoreResult};
use crate::profile::store::atomic_write;

pub const PROFILES_FILE: &str = "profiles.json";
pub const OVERRIDE_FILE: &str = "override.yaml";

static REMOVE_SEQ: AtomicU64 = AtomicU64::new(0);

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
        let parse_byte_count = |raw: &str| -> Option<u64> {
            if let Ok(n) = raw.parse::<u64>() {
                return Some(n);
            }
            let f = raw.parse::<f64>().ok()?;
            if f.is_finite() && f >= 0.0 && f <= (u64::MAX as f64) {
                Some(f.round() as u64)
            } else {
                None
            }
        };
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
            let Some(n) = parse_byte_count(value) else {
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
                    if n == 0 {
                        info.expire = None;
                    } else {
                        info.expire = Some(n);
                        any = true;
                    }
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

    /// True when the current display name is unset or a generated placeholder.
    pub fn has_placeholder_name(&self) -> bool {
        let trimmed = self.name.trim();
        trimmed.is_empty() || trimmed == self.id || is_placeholder_name(trimmed)
    }

    /// True when `name` is currently controlled by an automatic/suggested source.
    pub fn has_automatic_name(&self) -> bool {
        self.automatic_name.as_deref() == Some(self.name.as_str())
    }

    pub fn update_suggested_name(&mut self, suggested: Option<&str>) {
        self.apply_suggested_name(suggested, false);
    }

    /// Apply a server-suggested name or low-priority URL host fallback:
    /// - Explicit user-owned names (`!has_automatic_name() && !has_placeholder_name()`)
    ///   are never overwritten.
    /// - A host fallback (`is_fallback == true`) only replaces an empty/id/placeholder
    ///   name and never downgrades an existing readable name (even an automatic one).
    pub fn apply_suggested_name(&mut self, suggested: Option<&str>, is_fallback: bool) {
        let Some(suggested) = suggested.and_then(clean_profile_name) else {
            return;
        };
        let placeholder = self.has_placeholder_name();
        let can_replace = if is_fallback {
            placeholder
        } else {
            placeholder || self.has_automatic_name()
        };
        if can_replace {
            self.name = suggested.clone();
            self.automatic_name = Some(suggested);
        }
    }

    /// Adopt a real user-chosen profile name from an installed VPN client
    /// (FlClash / Clash Verge / Mihomo Party / Clash Nyanpasu / CFW).
    /// Marks the name as user-owned (`automatic_name = None`) so later HTTP
    /// refreshes never overwrite it; preserves any existing explicit Aether Clash
    /// rename (`automatic_name == None` and non-placeholder).
    pub fn adopt_source_client_name(&mut self, source_name: Option<&str>) {
        let Some(clean) = source_name.and_then(clean_profile_name) else {
            return;
        };
        if is_placeholder_name(&clean) {
            return;
        }
        if self.has_placeholder_name() || self.has_automatic_name() {
            self.name = clean;
            self.automatic_name = None;
        }
    }
}

pub fn clean_profile_name(name: &str) -> Option<String> {
    let name = name.trim().trim_matches('"');
    // Cut query/fragment suffixes before stripping directories: handles both
    // '.../sub?token=secret' and 'https://host?token=secret' (no '/' before '?'),
    // which must never expose the query token in a display name.
    let name = name.split(['?', '#']).next().unwrap_or(name);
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
    if name.is_empty()
        || ["sub", "订阅", "本地配置", "VPN 配置", "FlClash 配置"].contains(&name)
        || ["sub-", "VPN 配置 ", "FlClash 配置 "].iter().any(|prefix| {
            name.strip_prefix(prefix)
                .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric()))
        })
    {
        return true;
    }
    if let Some(rest) = name.strip_prefix("VPN ") {
        let is_token = !rest.is_empty()
            && rest
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
        let has_digit_uid = rest.len() >= 6 && rest.chars().any(|c| c.is_ascii_digit());
        let is_verge_uid = rest.len() == 12
            && rest.starts_with('R')
            && rest.chars().all(|c| c.is_ascii_alphanumeric())
            && rest.chars().any(|c| c.is_ascii_lowercase())
            && rest.chars().any(|c| c.is_ascii_uppercase());
        if is_token && (has_digit_uid || is_verge_uid) {
            return true;
        }
    }
    false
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
    /// Setting `meta.active = true` clears the flag on all other profiles.
    pub fn upsert(&self, meta: ProfileMeta) -> CoreResult<()> {
        Self::validate_id(&meta.id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        fs::create_dir_all(self.profile_dir(&meta.id))?;
        if meta.active {
            for p in &mut doc.profiles {
                p.active = false;
            }
        }
        match doc.profiles.iter_mut().find(|p| p.id == meta.id) {
            Some(existing) => *existing = meta,
            None => doc.profiles.push(meta),
        }
        self.save(&doc)
    }

    /// Remove a profile and its directory (`versions/`, `state.json`, override).
    ///
    /// The profile directory is first renamed to a sibling staging name outside
    /// `profiles/`, then `profiles.json` is atomically updated. If saving the
    /// metadata fails, the rename is rolled back so the profile remains intact
    /// and retryable. A directory still held open by another process therefore
    /// fails the rename *before* `profiles.json` claims the profile is gone.
    pub fn remove(&self, id: &str) -> CoreResult<()> {
        Self::validate_id(id)?;
        let _guard = self.lock();
        let mut doc = self.load()?;
        let listed = doc.profiles.iter().any(|p| p.id == id);
        let dir = self.profile_dir(id);
        if !listed && !dir.exists() {
            return Ok(());
        }
        let mut staged_dir: Option<PathBuf> = None;
        if dir.exists() {
            let parent = self.root.parent().unwrap_or(&self.root);
            let n = REMOVE_SEQ.fetch_add(1, Ordering::Relaxed);
            let staging = parent.join(format!(
                ".profile-removing-{}-{}-{}",
                std::process::id(),
                n,
                id
            ));
            fs::rename(&dir, &staging)?;
            staged_dir = Some(staging);
        }
        doc.profiles.retain(|p| p.id != id);
        if let Err(err) = self.save(&doc) {
            if let Some(staging) = &staged_dir {
                if let Err(restore_err) = fs::rename(staging, &dir) {
                    return Err(CoreError::Io(std::io::Error::new(
                        ErrorKind::Other,
                        format!("{err}; restoring profile directory failed: {restore_err}"),
                    )));
                }
            }
            return Err(err);
        }
        if let Some(staging) = staged_dir {
            if let Err(e) = fs::remove_dir_all(&staging) {
                eprintln!(
                    "profile remove warning: metadata removed but {} could not be deleted: {e}",
                    staging.display()
                );
            }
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
        self.set_active_id(Some(id))
    }

    /// Clear `active` on every profile (used when a switch with no previously
    /// active profile fails, or when the active profile is removed).
    pub fn clear_active(&self) -> CoreResult<()> {
        self.set_active_id(None)
    }

    fn set_active_id(&self, active_id: Option<&str>) -> CoreResult<()> {
        let _guard = self.lock();
        let mut doc = self.load()?;
        if let Some(id) = active_id {
            if !doc.profiles.iter().any(|p| p.id == id) {
                return Err(CoreError::InvalidInput(format!(
                    "profile {id:?} does not exist"
                )));
            }
        }
        if doc
            .profiles
            .iter()
            .all(|p| p.active == active_id.is_some_and(|id| p.id == id))
        {
            return Ok(());
        }
        for p in &mut doc.profiles {
            p.active = active_id.is_some_and(|id| p.id == id);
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
    use crate::temp_dir::TempDir;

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
        assert_eq!(clean_profile_name("https://host/sub.yaml?token=abc#x").as_deref(), Some("sub"));
        assert_eq!(clean_profile_name("example.com?token=abc").as_deref(), Some("example.com"));
        assert_eq!(clean_profile_name("?token=only"), None);
    }

    #[test]
    fn fallback_never_downgrades_names_and_source_client_name_is_user_owned() {
        // Fallback fills genuine placeholders including Clash Verge UID names.
        for placeholder in ["sub-4azf", "订阅", "VPN RP3Icw4PpvYe", "VPN RhAGtJRABjwV", "VPN item123"] {
            let mut p = ProfileMeta::new("p1", placeholder);
            assert!(p.has_placeholder_name(), "expected placeholder: {placeholder}");
            p.apply_suggested_name(Some("fallback.example.com"), true);
            assert_eq!(p.name, "fallback.example.com");
            assert_eq!(p.automatic_name.as_deref(), Some("fallback.example.com"));
        }

        // Human names with "VPN " prefix are NOT placeholders.
        for real in ["VPN US", "VPN Home", "VPN Airport"] {
            let p = ProfileMeta::new("p2", real);
            assert!(!p.has_placeholder_name(), "must not treat as placeholder: {real}");
        }

        // Fallback never downgrades an existing readable automatic name.
        let mut auto_named = ProfileMeta::new("sub-abc", "示例机场");
        auto_named.automatic_name = Some("示例机场".into());
        auto_named.apply_suggested_name(Some("random.example.com"), true);
        assert_eq!(auto_named.name, "示例机场");
        assert_eq!(auto_named.automatic_name.as_deref(), Some("示例机场"));

        // Source-client name heals an auto-clobbered host name and marks it user-owned.
        let mut clobbered = ProfileMeta::new("vpn-1", "random.example.com");
        clobbered.automatic_name = Some("random.example.com".into());
        clobbered.adopt_source_client_name(Some("我的机场"));
        assert_eq!(clobbered.name, "我的机场");
        assert_eq!(clobbered.automatic_name, None);

        // Neither host fallback nor explicit server title overwrites it afterwards.
        clobbered.apply_suggested_name(Some("other.example.com"), true);
        clobbered.apply_suggested_name(Some("服务端名称"), false);
        assert_eq!(clobbered.name, "我的机场");
        assert_eq!(clobbered.automatic_name, None);

        // Explicit Aether Clash rename is preserved when source-client sync runs.
        let mut renamed = ProfileMeta::new("vpn-2", "我的自命名");
        renamed.adopt_source_client_name(Some("源客户端名称"));
        assert_eq!(renamed.name, "我的自命名");
        assert_eq!(renamed.automatic_name, None);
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

    #[test]
    fn clear_active_and_active_upsert_keep_single_active_invariant() {
        let tmp = TempDir::new("active-invariants");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        mgr.upsert(ProfileMeta::new("p1", "One")).unwrap();
        mgr.upsert(ProfileMeta::new("p2", "Two")).unwrap();
        mgr.set_active("p1").unwrap();

        let mut replacement = ProfileMeta::new("p2", "Two updated");
        replacement.active = true;
        mgr.upsert(replacement).unwrap();
        let active: Vec<_> = mgr
            .list()
            .unwrap()
            .into_iter()
            .filter(|p| p.active)
            .map(|p| p.id)
            .collect();
        assert_eq!(active, vec!["p2".to_string()]);

        mgr.clear_active().unwrap();
        assert!(mgr.list().unwrap().iter().all(|p| !p.active));
        mgr.set_active("p1").unwrap();
        mgr.clear_active().unwrap();
        assert!(mgr.list().unwrap().iter().all(|p| !p.active));
    }

    #[cfg(windows)]
    #[test]
    fn remove_restores_profile_directory_when_metadata_save_fails() {
        let tmp = TempDir::new("remove-rollback");
        let mgr = ProfileManager::open(tmp.path()).unwrap();
        mgr.upsert(ProfileMeta::new("p1", "One")).unwrap();
        fs::write(mgr.profile_dir("p1").join("marker"), b"keep").unwrap();

        let mut perms = fs::metadata(mgr.file_path()).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(mgr.file_path(), perms).unwrap();

        let result = mgr.remove("p1");

        let mut perms = fs::metadata(mgr.file_path()).unwrap().permissions();
        perms.set_readonly(false);
        fs::set_permissions(mgr.file_path(), perms).unwrap();

        assert!(result.is_err());
        assert!(mgr.get("p1").unwrap().is_some());
        assert_eq!(
            fs::read(mgr.profile_dir("p1").join("marker")).unwrap(),
            b"keep"
        );
    }

    #[test]
    fn userinfo_parse_normalizes_zero_expire_and_scientific_notation() {
        let parsed = SubscriptionUserinfo::parse("upload=1.5e6; download=250.4; total=1.073741824e11; expire=0")
            .expect("valid userinfo");
        assert_eq!(parsed.upload, Some(1_500_000));
        assert_eq!(parsed.download, Some(250));
        assert_eq!(parsed.total, Some(107_374_182_400));
        assert_eq!(parsed.expire, None);

        assert_eq!(SubscriptionUserinfo::parse("expire=0"), None);
    }
}
