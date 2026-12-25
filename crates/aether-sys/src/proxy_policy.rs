//! Pure (platform-independent) system-proxy snapshot policy.
//!
//! Implements the v1.1 rules from proposal §3.5 ④:
//!
//! * Only the fields in `snapshot.fields` are ever touched (e.g. `AutoConfigURL`
//!   is never written or restored).
//! * Restoration **ignores `phase`** and compares the *current* value of each
//!   field with `original` / `written`:
//!   - `current == original` → unchanged (not written);
//!   - `current` is a value this app wrote (`written` or a carried-forward
//!     `previous_written` from an earlier un-restored session) → restore
//!     `original` (set, or delete when the field did not exist before);
//!   - anything else → taken over by the user/another program → left alone.
//! * This covers "killed after writing the registry but before `phase=written`
//!   was persisted": an `intent` snapshot is handled exactly like a `written`
//!   one, because the decision only looks at the values.
//! * A user change to a single field after the app wrote it only affects that
//!   field; the other fields are still restored.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ProxySnapshot;

pub const FIELD_PROXY_ENABLE: &str = "ProxyEnable";
pub const FIELD_PROXY_SERVER: &str = "ProxyServer";
pub const FIELD_PROXY_OVERRIDE: &str = "ProxyOverride";

/// The three registry fields the Windows bridge manages.
pub fn managed_fields() -> Vec<String> {
    vec![
        FIELD_PROXY_ENABLE.to_string(),
        FIELD_PROXY_SERVER.to_string(),
        FIELD_PROXY_OVERRIDE.to_string(),
    ]
}

/// Loopback + LAN bypass list written into `ProxyOverride`.
pub fn bypass_list() -> String {
    "<local>;127.0.0.1;::1;192.168.0.0/16;10.0.0.0/8;172.16.0.0/12".to_string()
}

/// Target values the app writes for a given loopback port.
pub fn desired_written(port: u16) -> Vec<(String, String)> {
    vec![
        (FIELD_PROXY_ENABLE.to_string(), "1".to_string()),
        (
            FIELD_PROXY_SERVER.to_string(),
            format!("127.0.0.1:{port}"),
        ),
        (FIELD_PROXY_OVERRIDE.to_string(), bypass_list()),
    ]
}

/// Current registry values keyed by field name (`None` = the value is absent).
pub type FieldMap = BTreeMap<String, Option<String>>;

/// What a restore pass should do (computed from current values + snapshot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RestorePlan {
    /// Fields to write back (`None` → delete the value).
    pub writes: Vec<(String, Option<String>)>,
    /// Fields whose current value differs from both `original` and `written`.
    pub taken_over: Vec<String>,
    /// Fields already equal to `original`.
    pub unchanged: Vec<String>,
}

impl RestorePlan {
    pub fn is_noop(&self) -> bool {
        self.writes.is_empty() && self.taken_over.is_empty()
    }
}

impl ProxySnapshot {
    /// Original value of `field` (outer `None` = field not tracked).
    pub fn original_of(&self, field: &str) -> Option<Option<&str>> {
        self.original
            .iter()
            .find(|(f, _)| f == field)
            .map(|(_, v)| v.as_deref())
    }

    /// Value the app wrote for `field` (if recorded).
    pub fn written_of(&self, field: &str) -> Option<&str> {
        self.written
            .iter()
            .find(|(f, _)| f == field)
            .map(|(_, v)| v.as_str())
    }

    /// True when `value` is a value this app wrote for `field` — either the
    /// current snapshot's `written` entry or a carried-forward value from an
    /// earlier un-restored snapshot of ours.
    pub fn is_app_written(&self, field: &str, value: Option<&str>) -> bool {
        let Some(value) = value else {
            return false;
        };
        self.written_of(field) == Some(value)
            || self
                .previous_written
                .iter()
                .any(|(f, v)| f == field && v == value)
    }
}

fn current_of<'a>(current: &'a FieldMap, field: &str) -> Option<&'a str> {
    current.get(field).and_then(|v| v.as_deref())
}

/// Decide how to restore the fields recorded in `snapshot`.
///
/// `phase` is deliberately ignored (see module docs).
pub fn plan_restore(current: &FieldMap, snapshot: &ProxySnapshot) -> RestorePlan {
    let mut plan = RestorePlan::default();
    for field in &snapshot.fields {
        let Some(original) = snapshot.original_of(field) else {
            // A field without a recorded original cannot be restored safely.
            continue;
        };
        let Some(written) = snapshot.written_of(field) else {
            continue;
        };
        let cur = current_of(current, field);
        if cur == original {
            plan.unchanged.push(field.clone());
        } else if cur == Some(written) || snapshot.is_app_written(field, cur) {
            plan.writes
                .push((field.clone(), original.map(|s| s.to_string())));
        } else {
            plan.taken_over.push(field.clone());
        }
    }
    plan
}

/// Decide which fields still need to be written to reach the snapshot's
/// `written` values (used by `apply` when an earlier attempt was interrupted).
pub fn plan_apply(current: &FieldMap, written: &[(String, String)]) -> Vec<(String, String)> {
    written
        .iter()
        .filter(|(field, target)| current_of(current, field) != Some(target.as_str()))
        .cloned()
        .collect()
}

/// Build a fresh `intent` snapshot from the current values and a target port.
pub fn build_intent_snapshot(
    current: &FieldMap,
    port: u16,
    session_id: &str,
) -> ProxySnapshot {
    let written = desired_written(port);
    let fields: Vec<String> = written.iter().map(|(f, _)| f.clone()).collect();
    let original: Vec<(String, Option<String>)> = fields
        .iter()
        .map(|f| (f.clone(), current.get(f).cloned().flatten()))
        .collect();
    ProxySnapshot {
        phase: "intent".to_string(),
        fields,
        original,
        written,
        previous_written: Vec::new(),
        port: Some(port),
        session_id: Some(session_id.to_string()),
    }
}

/// Outcome of a restore/recovery pass (reported to the UI and diagnostics).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct RestoreOutcome {
    /// Fields written back to their original value.
    pub restored: Vec<String>,
    /// Fields left untouched because the current value is not ours.
    pub taken_over: Vec<String>,
    /// Fields that were already at their original value.
    pub unchanged: Vec<String>,
    /// `true` when a snapshot file existed and was removed/cleared.
    pub snapshot_cleared: bool,
}

impl RestoreOutcome {
    pub fn from_plan(plan: &RestorePlan, snapshot_cleared: bool) -> Self {
        RestoreOutcome {
            restored: plan.writes.iter().map(|(f, _)| f.clone()).collect(),
            taken_over: plan.taken_over.clone(),
            unchanged: plan.unchanged.clone(),
            snapshot_cleared,
        }
    }

    /// True when the caller should tell the user that another program owns the
    /// system proxy now.
    pub fn has_external_owner(&self) -> bool {
        !self.taken_over.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(port: u16) -> ProxySnapshot {
        let current: FieldMap = [
            (FIELD_PROXY_ENABLE.to_string(), Some("0".to_string())),
            (
                FIELD_PROXY_SERVER.to_string(),
                Some("10.0.0.1:8080".to_string()),
            ),
            (FIELD_PROXY_OVERRIDE.to_string(), None),
        ]
        .into_iter()
        .collect();
        build_intent_snapshot(&current, port, "s1")
    }

    fn current_from(snap: &ProxySnapshot, which: &[&str]) -> FieldMap {
        // `which` selects per field: "o" = original, "w" = written, "x" = other.
        let mut map = FieldMap::new();
        for (field, sel) in snap.fields.iter().zip(which.iter()) {
            let v = match *sel {
                "o" => snap.original_of(field).unwrap().map(|s| s.to_string()),
                "w" => snap.written_of(field).map(|s| s.to_string()),
                _ => Some("changed-by-user".to_string()),
            };
            map.insert(field.clone(), v);
        }
        map
    }

    #[test]
    fn intent_snapshot_records_original_and_written() {
        let snap = snapshot(7890);
        assert_eq!(snap.phase, "intent");
        assert_eq!(snap.fields, managed_fields());
        assert_eq!(snap.port, Some(7890));
        assert_eq!(snap.original_of(FIELD_PROXY_ENABLE), Some(Some("0")));
        assert_eq!(snap.original_of(FIELD_PROXY_SERVER), Some(Some("10.0.0.1:8080")));
        assert_eq!(snap.original_of(FIELD_PROXY_OVERRIDE), Some(None));
        assert_eq!(snap.written_of(FIELD_PROXY_ENABLE), Some("1"));
        assert_eq!(snap.written_of(FIELD_PROXY_SERVER), Some("127.0.0.1:7890"));
        assert_eq!(snap.written_of(FIELD_PROXY_OVERRIDE), Some(bypass_list().as_str()));
    }

    #[test]
    fn restore_writes_back_all_three_fields_when_all_written() {
        let snap = snapshot(7890);
        let cur = current_from(&snap, &["w", "w", "w"]);
        let plan = plan_restore(&cur, &snap);
        assert!(plan.taken_over.is_empty());
        assert!(plan.unchanged.is_empty());
        assert_eq!(plan.writes.len(), 3);
        assert_eq!(plan.writes[0], (FIELD_PROXY_ENABLE.to_string(), Some("0".to_string())));
        assert_eq!(
            plan.writes[1],
            (FIELD_PROXY_SERVER.to_string(), Some("10.0.0.1:8080".to_string()))
        );
        // Override did not exist before → deleted on restore.
        assert_eq!(plan.writes[2], (FIELD_PROXY_OVERRIDE.to_string(), None));
    }

    #[test]
    fn interrupted_write_with_zero_fields_written_is_noop() {
        // Killed after persisting `intent`, before any registry write.
        let snap = snapshot(7890);
        let cur = current_from(&snap, &["o", "o", "o"]);
        let plan = plan_restore(&cur, &snap);
        assert!(plan.writes.is_empty());
        assert_eq!(plan.unchanged.len(), 3);
        assert!(plan.is_noop());
    }

    #[test]
    fn interrupted_write_with_one_field_written_restores_only_that_field() {
        let snap = snapshot(7890);
        let cur = current_from(&snap, &["w", "o", "o"]);
        let plan = plan_restore(&cur, &snap);
        assert_eq!(plan.writes.len(), 1);
        assert_eq!(plan.writes[0].0, FIELD_PROXY_ENABLE);
        assert_eq!(plan.unchanged, vec![FIELD_PROXY_SERVER.to_string(), FIELD_PROXY_OVERRIDE.to_string()]);
    }

    #[test]
    fn interrupted_write_with_two_fields_written_restores_only_those_two() {
        let snap = snapshot(7890);
        let cur = current_from(&snap, &["w", "w", "o"]);
        let plan = plan_restore(&cur, &snap);
        assert_eq!(plan.writes.len(), 2);
        assert_eq!(plan.writes[0].0, FIELD_PROXY_ENABLE);
        assert_eq!(plan.writes[1].0, FIELD_PROXY_SERVER);
        assert_eq!(plan.unchanged, vec![FIELD_PROXY_OVERRIDE.to_string()]);
    }

    #[test]
    fn user_change_to_single_field_is_preserved_others_restored() {
        let snap = snapshot(7890);
        // User changed ProxyServer by hand after the app wrote all three.
        let cur = current_from(&snap, &["w", "x", "w"]);
        let plan = plan_restore(&cur, &snap);
        assert_eq!(plan.taken_over, vec![FIELD_PROXY_SERVER.to_string()]);
        assert_eq!(plan.writes.len(), 2);
        assert!(plan.writes.iter().all(|(f, _)| f != FIELD_PROXY_SERVER));

        // Changing ProxyEnable only.
        let cur = current_from(&snap, &["x", "w", "w"]);
        let plan = plan_restore(&cur, &snap);
        assert_eq!(plan.taken_over, vec![FIELD_PROXY_ENABLE.to_string()]);
        assert_eq!(plan.writes.len(), 2);

        // Changing ProxyOverride only.
        let cur = current_from(&snap, &["w", "w", "x"]);
        let plan = plan_restore(&cur, &snap);
        assert_eq!(plan.taken_over, vec![FIELD_PROXY_OVERRIDE.to_string()]);
        assert_eq!(plan.writes.len(), 2);
    }

    #[test]
    fn all_fields_taken_over_means_nothing_is_written() {
        let snap = snapshot(7890);
        let cur = current_from(&snap, &["x", "x", "x"]);
        let plan = plan_restore(&cur, &snap);
        assert!(plan.writes.is_empty());
        assert_eq!(plan.taken_over.len(), 3);
        assert!(!plan.is_noop());
        let outcome = RestoreOutcome::from_plan(&plan, true);
        assert!(outcome.has_external_owner());
        assert!(outcome.restored.is_empty());
    }

    #[test]
    fn phase_is_ignored_for_restore_decisions() {
        let mut snap = snapshot(7890);
        let cur = current_from(&snap, &["w", "w", "w"]);
        let p_intent = plan_restore(&cur, &snap);
        snap.phase = "written".to_string();
        let p_written = plan_restore(&cur, &snap);
        assert_eq!(p_intent, p_written);
    }

    #[test]
    fn untracked_fields_are_never_touched() {
        let snap = snapshot(7890);
        let mut cur = current_from(&snap, &["w", "w", "w"]);
        cur.insert("AutoConfigURL".to_string(), Some("http://pac/x.pac".to_string()));
        let plan = plan_restore(&cur, &snap);
        assert!(plan.writes.iter().all(|(f, _)| f != "AutoConfigURL"));
        assert!(plan.taken_over.iter().all(|f| f != "AutoConfigURL"));
    }

    #[test]
    fn plan_apply_only_returns_fields_not_yet_at_target() {
        let written = desired_written(7890);
        let mut cur = FieldMap::new();
        cur.insert(FIELD_PROXY_ENABLE.to_string(), Some("1".to_string()));
        cur.insert(FIELD_PROXY_SERVER.to_string(), Some("127.0.0.1:7890".to_string()));
        let pending = plan_apply(&cur, &written);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].0, FIELD_PROXY_OVERRIDE);
        let empty = plan_apply(
            &written
                .iter()
                .map(|(f, v)| (f.clone(), Some(v.clone())))
                .collect(),
            &written,
        );
        assert!(empty.is_empty());
    }

    #[test]
    fn carried_forward_previous_port_is_recognised_as_ours() {
        let mut snap = snapshot(7891);
        snap.original = snapshot(7890).original;
        snap.previous_written = vec![(FIELD_PROXY_SERVER.to_string(), "127.0.0.1:7890".to_string())];
        // Registry still holds the old session's port 7890; restoring a snapshot
        // that targets 7891 must revert to the true original, not treat 7890 as
        // a third-party takeover.
        let mut cur = current_from(&snap, &["w", "w", "w"]);
        cur.insert(FIELD_PROXY_SERVER.to_string(), Some("127.0.0.1:7890".to_string()));
        let plan = plan_restore(&cur, &snap);
        assert!(plan.taken_over.is_empty());
        assert!(plan.writes.contains(&(
            FIELD_PROXY_SERVER.to_string(),
            Some("10.0.0.1:8080".to_string()),
        )));
    }
}
