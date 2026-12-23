//! Staging mirror plan, derived staging config and whitelisted structural diff.
//!
//! Architecture (proposal §3.5 ①⑦): the candidate `final.yaml` is never started
//! as-is. Instead the staging kernel runs with
//! `-d <data_root>/runtime/staging-<id>` and:
//!
//! 1. every local file referenced by the candidate (the subscription source and
//!    all local `rule-providers`) is **mirrored at the same relative path**
//!    inside the staging root, each copy SHA-256-verified against the source;
//! 2. a derived `config.yaml` is produced by rewriting **only whitelisted
//!    fields** (all listener ports, the controller port + a fresh secret,
//!    `tun.enable: false`, removing `dns.listen`, tightening `log-level`);
//! 3. a structural diff between the derived config and the candidate must stay
//!    inside the whitelist — provider / rule-provider paths are *never* allowed
//!    to change (the mirror already makes them resolve identically).

use serde::{Deserialize, Serialize};
use serde_yaml::{Mapping, Value as Yaml};

use crate::error::{CoreError, CoreResult};

pub const STAGING_PREFIX: &str = "runtime/staging-";

/// Fields (YAML paths, dot-separated) that the staging derivation may change.
/// Everything else must be structurally identical between candidate and staging.
pub const STAGING_WHITELIST: &[&str] = &[
    "mixed-port",
    "port",
    "socks-port",
    "redir-port",
    "tproxy-port",
    "listeners",
    "external-controller",
    "secret",
    "tun",
    "dns.listen",
    "log-level",
];

/// Ports assigned to the staging kernel (all freshly allocated by the caller).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagingPorts {
    pub mixed_port: u16,
    pub controller_port: u16,
}

/// One file to mirror into the staging root.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirrorFile {
    /// Path relative to the data root (e.g. `./profiles/p1/versions/v0001/source.yaml`).
    pub rel_path: String,
    /// SHA-256 the mirrored copy must match.
    pub sha256: String,
}

/// What to copy into `runtime/staging-<id>/` before starting the staging kernel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StagingPlan {
    /// Staging root relative to the data root: `runtime/staging-<id>`.
    pub staging_dir_rel: String,
    /// Files to mirror, keeping their relative path under the staging root.
    pub files: Vec<MirrorFile>,
}

fn strip_dot_slash(p: &str) -> &str {
    p.strip_prefix("./").unwrap_or(p)
}

/// Normalise a relative path (forward slashes, no leading `./`).
fn normalize_rel(p: &str) -> CoreResult<String> {
    let p = p.trim().replace('\\', "/");
    let p = strip_dot_slash(&p).trim_start_matches('/').to_string();
    if p.is_empty() || p.split('/').any(|seg| seg == ".." || seg.is_empty()) {
        return Err(CoreError::InvalidInput(format!(
            "invalid relative path: {p:?}"
        )));
    }
    Ok(p)
}

/// Build the staging mirror plan from the candidate's local file references.
///
/// `hash_of(rel_path)` returns the SHA-256 of the existing file at that path
/// (relative to the data root) — or an error if it does not exist.
pub fn build_plan(
    staging_id: &str,
    local_files: &[String],
    hash_of: impl Fn(&str) -> CoreResult<String>,
) -> CoreResult<StagingPlan> {
    if staging_id.is_empty()
        || !staging_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(CoreError::InvalidInput(format!(
            "invalid staging id: {staging_id:?}"
        )));
    }
    let mut files = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw in local_files {
        let rel = normalize_rel(raw)?;
        if !seen.insert(rel.clone()) {
            continue;
        }
        let sha = hash_of(&rel)?;
        files.push(MirrorFile {
            rel_path: format!("./{rel}"),
            sha256: sha,
        });
    }
    Ok(StagingPlan {
        staging_dir_rel: format!("{STAGING_PREFIX}{staging_id}"),
        files,
    })
}

/// Derive the staging config from a candidate `final.yaml` document.
///
/// Only whitelisted fields are touched:
/// * `mixed-port` → `ports.mixed_port`; other listener ports removed;
/// * `external-controller` → `127.0.0.1:<ports.controller_port>`; `secret` → the
///   staging secret;
/// * `tun.enable` → `false` (kept as a `tun` mapping so the whitelist diff
///   matches);
/// * `dns.listen` removed when present;
/// * `log-level` → `warning`.
///
/// Provider / rule-provider paths are left untouched (the mirror handles them).
pub fn derive_staging_config(
    candidate: &Yaml,
    ports: StagingPorts,
    staging_secret: &str,
) -> CoreResult<Yaml> {
    let mut doc = candidate.clone();
    let Yaml::Mapping(map) = &mut doc else {
        return Err(CoreError::InvalidInput(
            "candidate config is not a YAML mapping".to_string(),
        ));
    };
    let s = |v: &str| Yaml::String(v.to_string());

    for key in ["port", "socks-port", "redir-port", "tproxy-port", "listeners"] {
        map.remove(&Yaml::String(key.to_string()));
    }
    map.insert(
        Yaml::String("mixed-port".into()),
        Yaml::Number(u64::from(ports.mixed_port).into()),
    );
    map.insert(
        Yaml::String("external-controller".into()),
        s(&format!("127.0.0.1:{}", ports.controller_port)),
    );
    map.insert(Yaml::String("secret".into()), s(staging_secret));
    map.insert(Yaml::String("log-level".into()), s("warning"));

    // tun.enable = false (keep the mapping so the diff is inside the whitelist).
    match map.get_mut(&Yaml::String("tun".into())) {
        Some(Yaml::Mapping(tun)) => {
            tun.insert(Yaml::String("enable".into()), Yaml::Bool(false));
        }
        Some(other) => {
            let mut tun = Mapping::new();
            tun.insert(Yaml::String("enable".into()), Yaml::Bool(false));
            *other = Yaml::Mapping(tun);
        }
        None => {
            let mut tun = Mapping::new();
            tun.insert(Yaml::String("enable".into()), Yaml::Bool(false));
            map.insert(Yaml::String("tun".into()), Yaml::Mapping(tun));
        }
    }

    // dns.listen conflicts with the main instance → remove (whitelisted path).
    if let Some(Yaml::Mapping(dns)) = map.get_mut(&Yaml::String("dns".into())) {
        dns.remove(&Yaml::String("listen".into()));
    }

    Ok(doc)
}

/// Return `true` if `path` is inside the staging whitelist (exact or nested
/// under a whitelisted prefix).
pub fn is_whitelisted(path: &str) -> bool {
    STAGING_WHITELIST
        .iter()
        .any(|w| path == *w || path.starts_with(&format!("{w}.")))
}

/// Collect the leaf/structural diff paths between `candidate` and `derived`.
///
/// Mappings recurse; scalars/sequences compare by equality (a sequence counts as
/// one leaf so `listeners` / `dns-hijack` are reported as `listeners` / `tun`).
pub fn diff_paths(candidate: &Yaml, derived: &Yaml) -> Vec<String> {
    let mut out = Vec::new();
    diff_into("", candidate, derived, &mut out);
    out.sort();
    out.dedup();
    out
}

fn diff_into(prefix: &str, a: &Yaml, b: &Yaml, out: &mut Vec<String>) {
    match (a, b) {
        (Yaml::Mapping(ma), Yaml::Mapping(mb)) => {
            let mut keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
            for (k, _) in ma {
                if let Some(ks) = k.as_str() {
                    keys.insert(ks.to_string());
                }
            }
            for (k, _) in mb {
                if let Some(ks) = k.as_str() {
                    keys.insert(ks.to_string());
                }
            }
            for key in keys {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                let ka = Yaml::String(key.clone());
                match (ma.get(&ka), mb.get(&ka)) {
                    (Some(va), Some(vb)) => diff_into(&path, va, vb, out),
                    _ => out.push(path),
                }
            }
        }
        (a, b) => {
            if a != b {
                out.push(if prefix.is_empty() {
                    "<root>".to_string()
                } else {
                    prefix.to_string()
                });
            }
        }
    }
}

/// Validate a derived staging config against the whitelist: every diff path
/// must be whitelisted. Returns the offending paths when the check fails.
pub fn validate_whitelist(candidate: &Yaml, derived: &Yaml) -> CoreResult<Vec<String>> {
    let paths = diff_paths(candidate, derived);
    let offending: Vec<String> = paths
        .into_iter()
        .filter(|p| !is_whitelisted(p))
        .collect();
    if offending.is_empty() {
        Ok(Vec::new())
    } else {
        Err(CoreError::InvalidInput(format!(
            "staging derivation changed non-whitelisted paths: {}",
            offending.join(", ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate() -> Yaml {
        serde_yaml::from_str(
            r#"
mixed-port: 7890
port: 7891
socks-port: 7892
allow-lan: false
mode: rule
log-level: info
external-controller: 127.0.0.1:9090
secret: main-secret
dns:
  enable: true
  listen: 0.0.0.0:1053
  nameserver: ["1.1.1.1"]
tun:
  enable: true
  stack: system
  auto-route: true
proxy-providers:
  p1:
    type: file
    path: ./profiles/p1/versions/v0001/source.yaml
rule-providers:
  r1:
    type: file
    behavior: classical
    path: ./resource/rule-templates/x.yaml
proxy-groups:
  - name: Proxy
    type: select
    proxies: [DIRECT]
rules:
  - MATCH,DIRECT
"#,
        )
        .unwrap()
    }

    #[test]
    fn derive_rewrites_only_whitelisted_fields_and_keeps_paths() {
        let cand = candidate();
        let ports = StagingPorts {
            mixed_port: 17890,
            controller_port: 19091,
        };
        let derived = derive_staging_config(&cand, ports, "stage-secret").unwrap();

        assert_eq!(derived["mixed-port"], Yaml::Number(17890u64.into()));
        assert!(derived.get("port").is_none());
        assert!(derived.get("socks-port").is_none());
        assert_eq!(
            derived["external-controller"].as_str(),
            Some("127.0.0.1:19091")
        );
        assert_eq!(derived["secret"].as_str(), Some("stage-secret"));
        assert_eq!(derived["log-level"].as_str(), Some("warning"));
        assert_eq!(derived["tun"]["enable"], Yaml::Bool(false));
        assert!(derived["dns"].get("listen").is_none());
        // Untouched fields:
        assert_eq!(derived["allow-lan"], Yaml::Bool(false));
        assert_eq!(derived["mode"].as_str(), Some("rule"));
        assert_eq!(derived["dns"]["nameserver"][0].as_str(), Some("1.1.1.1"));
        assert_eq!(
            derived["proxy-providers"]["p1"]["path"].as_str(),
            Some("./profiles/p1/versions/v0001/source.yaml")
        );
        assert_eq!(
            derived["rule-providers"]["r1"]["path"].as_str(),
            Some("./resource/rule-templates/x.yaml")
        );
        // Whitelist validation must pass.
        assert!(validate_whitelist(&cand, &derived).unwrap().is_empty());
    }

    #[test]
    fn whitelist_validation_rejects_changed_provider_paths() {
        let cand = candidate();
        let mut derived = cand.clone();
        derived["proxy-providers"]["p1"]["path"] =
            Yaml::String("./runtime/staging-x/providers/p1/source.yaml".into());
        let err = validate_whitelist(&cand, &derived).unwrap_err();
        assert!(err.to_string().contains("proxy-providers.p1.path"));
    }

    #[test]
    fn whitelist_validation_rejects_rule_changes() {
        let cand = candidate();
        let mut derived = cand.clone();
        derived["rules"] = Yaml::Sequence(vec![Yaml::String("MATCH,Proxy".into())]);
        let err = validate_whitelist(&cand, &derived).unwrap_err();
        assert!(err.to_string().contains("rules"));
    }

    #[test]
    fn diff_paths_reports_nested_and_structural_changes() {
        let a: Yaml = serde_yaml::from_str("a: {x: 1, y: 2}\nb: [1,2]\nc: 3\n").unwrap();
        let b: Yaml = serde_yaml::from_str("a: {x: 1, y: 9}\nb: [1,2,3]\nd: 4\n").unwrap();
        let mut paths = diff_paths(&a, &b);
        paths.sort();
        assert_eq!(
            paths,
            vec!["a.y".to_string(), "b".to_string(), "c".to_string(), "d".to_string()]
        );
    }

    #[test]
    fn whitelist_matching() {
        assert!(is_whitelisted("mixed-port"));
        assert!(is_whitelisted("tun"));
        assert!(is_whitelisted("tun.enable"));
        assert!(is_whitelisted("dns.listen"));
        assert!(!is_whitelisted("dns"));
        assert!(!is_whitelisted("dns.nameserver"));
        assert!(!is_whitelisted("proxy-providers.p1.path"));
        assert!(!is_whitelisted("mixed-port-extra"));
    }

    #[test]
    fn plan_normalises_paths_and_dedupes() {
        let plan = build_plan(
            "abc123",
            &[
                "./profiles/p1/versions/v0001/source.yaml".to_string(),
                "profiles/p1/versions/v0001/source.yaml".to_string(),
                "./resource/rule-templates/x.yaml".to_string(),
            ],
            |rel| Ok(format!("sha-of-{rel}")),
        )
        .unwrap();
        assert_eq!(plan.staging_dir_rel, "runtime/staging-abc123");
        assert_eq!(plan.files.len(), 2);
        assert_eq!(
            plan.files[0].rel_path,
            "./profiles/p1/versions/v0001/source.yaml"
        );
        assert_eq!(plan.files[0].sha256, "sha-of-profiles/p1/versions/v0001/source.yaml");
        assert_eq!(plan.files[1].rel_path, "./resource/rule-templates/x.yaml");
    }

    #[test]
    fn plan_rejects_bad_ids_and_traversal() {
        assert!(build_plan("bad/id", &[], |_| Ok("x".into())).is_err());
        assert!(build_plan("ok", &["./../evil.yaml".to_string()], |_| Ok("x".into())).is_err());
        // Missing source file surfaces as an error from hash_of.
        let res = build_plan("ok", &["./missing.yaml".to_string()], |_| {
            Err(CoreError::InvalidInput("missing".into()))
        });
        assert!(res.is_err());
    }

    #[test]
    fn derived_config_roundtrips_through_yaml_text() {
        let cand = candidate();
        let ports = StagingPorts {
            mixed_port: 18080,
            controller_port: 18081,
        };
        let derived = derive_staging_config(&cand, ports, "stg").unwrap();
        let text = serde_yaml::to_string(&derived).unwrap();
        let reparsed: Yaml = serde_yaml::from_str(&text).unwrap();
        assert!(validate_whitelist(&cand, &reparsed).unwrap().is_empty());
        assert_eq!(reparsed["mixed-port"], Yaml::Number(18080u64.into()));
    }
}
