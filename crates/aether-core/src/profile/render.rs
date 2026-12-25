//! Config rendering engine.
//!
//! Responsibilities:
//!
//! * **Classify** the downloaded payload ([`detect_kind`]):
//!   - `ClashYaml` — a full Clash config (has `proxies` / `proxy-providers` /
//!     `proxy-groups`);
//!   - `ClashYamlBase64` — the same, but base64-encoded (decoded deterministically
//!     into `source.yaml`);
//!   - `NodeList` — a base64 or plain URI list (kept verbatim; referenced via a
//!     `proxy-providers: { type: file }` entry so mihomo parses it natively).
//! * **Render** `final.yaml` ([`render`]): inject the runtime keys
//!   (`mixed-port`, `allow-lan: false`, `mode`, `log-level`,
//!   `external-controller`, `secret`, `tun`) and, for node lists, a skeleton
//!   with `🚀 节点选择` / `⚡ 自动选择` groups and conservative direct rules.
//! * **Merge** the user's `override.yaml` on top of the rendered document
//!   ([`deep_merge`]).
//!
//! Provider / rule-provider paths in `final.yaml` are **relative to the data
//! root** (`./profiles/<id>/versions/<vNNNN>/source.yaml`) so that the main
//! kernel runs with `-d <data_root>` and staging can mirror the same relative
//! layout (see [`super::staging`]).

use base64::Engine;
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Yaml;
use std::collections::HashSet;

use crate::error::{CoreError, CoreResult};

/// How the downloaded payload was classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    ClashYaml,
    ClashYamlBase64,
    NodeList,
}

/// Runtime settings injected into `final.yaml` (all decided *before* rendering;
/// the mixed port is also the port written into the system proxy snapshot).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSettings {
    pub mixed_port: u16,
    pub controller_port: u16,
    pub secret: String,
    /// `rule` | `global` | `direct`.
    pub mode: String,
    pub log_level: String,
    pub tun_enable: bool,
}

impl Default for RuntimeSettings {
    fn default() -> Self {
        RuntimeSettings {
            mixed_port: 7890,
            controller_port: 0,
            secret: String::new(),
            mode: "rule".to_string(),
            log_level: "warning".to_string(),
            tun_enable: false,
        }
    }
}

/// Input of [`render`].
#[derive(Debug, Clone)]
pub struct RenderInput<'a> {
    pub profile_id: &'a str,
    /// Version directory name, e.g. `v0001`.
    pub version_dir: &'a str,
    /// Downloaded payload (immutable).
    pub source: &'a [u8],
    /// Optional user override YAML (deep-merged last).
    pub override_yaml: Option<&'a str>,
    pub runtime: &'a RuntimeSettings,
}

/// Output of [`render`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rendered {
    /// The `final.yaml` bytes to write into the version directory.
    pub final_yaml: Vec<u8>,
    /// The `source.yaml` bytes to write into the version directory. Equal to
    /// the downloaded payload except for `ClashYamlBase64`, where it is the
    /// decoded YAML.
    pub source_yaml: Vec<u8>,
    pub kind: SourceKind,
    /// Relative (to the data root) paths of local files referenced by
    /// `final.yaml` that must exist in the version directory / data root.
    pub local_files: Vec<String>,
}

pub fn try_base64_decode(input: &str) -> Option<Vec<u8>> {
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return None;
    }
    let engine = base64::engine::general_purpose::STANDARD;
    engine
        .decode(&cleaned)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(&cleaned))
        .ok()
}

fn yaml_mapping_has_clash_keys(map: &serde_yaml::Mapping) -> bool {
    ["proxies", "proxy-providers", "proxy-groups"]
        .iter()
        .any(|k| map.contains_key(&Yaml::String((*k).to_string())))
}

/// Classify a payload. Never fails: anything unrecognised is a `NodeList`.
pub fn detect_kind(source: &[u8]) -> SourceKind {
    if let Ok(text) = std::str::from_utf8(source) {
        if let Ok(Yaml::Mapping(map)) = serde_yaml::from_str::<Yaml>(text) {
            if yaml_mapping_has_clash_keys(&map) {
                return SourceKind::ClashYaml;
            }
        }
        if let Some(decoded) = try_base64_decode(text) {
            if let Ok(decoded_text) = std::str::from_utf8(&decoded) {
                if let Ok(Yaml::Mapping(map)) = serde_yaml::from_str::<Yaml>(decoded_text) {
                    if yaml_mapping_has_clash_keys(&map) {
                        return SourceKind::ClashYamlBase64;
                    }
                }
            }
        }
    }
    SourceKind::NodeList
}

/// Deep-merge YAML values: mappings merge recursively; everything else
/// (scalars, sequences) is replaced by `overlay`.
pub fn deep_merge(base: &mut Yaml, overlay: &Yaml) {
    match (base, overlay) {
        (Yaml::Mapping(b), Yaml::Mapping(o)) => {
            for (k, v) in o {
                match b.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        b.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (b, o) => *b = o.clone(),
    }
}

/// Read the local `type: file` paths referenced by a config document
/// (`proxy-providers[*].path`, `rule-providers[*].path`).
pub fn local_file_paths(doc: &Yaml) -> Vec<String> {
    let mut out = Vec::new();
    let Some(map) = doc.as_mapping() else {
        return out;
    };
    for section in ["proxy-providers", "rule-providers"] {
        let Some(providers) = map
            .get(&Yaml::String(section.to_string()))
            .and_then(|v| v.as_mapping())
        else {
            continue;
        };
        for (_name, provider) in providers {
            let Some(pmap) = provider.as_mapping() else {
                continue;
            };
            let is_file = pmap
                .get(&Yaml::String("type".to_string()))
                .and_then(|v| v.as_str())
                .map(|s| s == "file")
                .unwrap_or(false);
            if !is_file {
                continue;
            }
            if let Some(path) = pmap
                .get(&Yaml::String("path".to_string()))
                .and_then(|v| v.as_str())
            {
                out.push(path.to_string());
            }
        }
    }
    out
}

fn rel_source_path(profile_id: &str, version_dir: &str) -> String {
    format!("./profiles/{profile_id}/versions/{version_dir}/source.yaml")
}

fn inject_runtime(map: &mut serde_yaml::Mapping, runtime: &RuntimeSettings) {
    let s = |v: &str| Yaml::String(v.to_string());
    // Remove airport-supplied listener ports that would conflict with mixed-port.
    for key in ["port", "socks-port", "redir-port", "tproxy-port"] {
        map.remove(&Yaml::String(key.to_string()));
    }
    map.insert(
        Yaml::String("mixed-port".into()),
        Yaml::Number(u64::from(runtime.mixed_port).into()),
    );
    map.insert(Yaml::String("allow-lan".into()), Yaml::Bool(false));
    map.insert(Yaml::String("mode".into()), s(&runtime.mode));
    map.insert(Yaml::String("log-level".into()), s(&runtime.log_level));
    map.insert(
        Yaml::String("external-controller".into()),
        s(&format!("127.0.0.1:{}", runtime.controller_port)),
    );
    if !runtime.secret.is_empty() {
        map.insert(Yaml::String("secret".into()), s(&runtime.secret));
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

    let mut tun = serde_yaml::Mapping::new();
    tun.insert(Yaml::String("enable".into()), Yaml::Bool(runtime.tun_enable));
    if runtime.tun_enable {
        tun.insert(Yaml::String("stack".into()), s("system"));
        tun.insert(Yaml::String("auto-route".into()), Yaml::Bool(true));
        tun.insert(Yaml::String("auto-detect-interface".into()), Yaml::Bool(true));
        tun.insert(
            Yaml::String("dns-hijack".into()),
            Yaml::Sequence(vec![s("any:53")]),
        );
    }
    map.insert(Yaml::String("tun".into()), Yaml::Mapping(tun));
}

fn node_list_skeleton(profile_id: &str, version_dir: &str, runtime: &RuntimeSettings) -> serde_yaml::Mapping {
    let s = |v: &str| Yaml::String(v.to_string());
    let mut root = serde_yaml::Mapping::new();

    // proxy-providers: one file provider pointing at the immutable source.
    let mut provider = serde_yaml::Mapping::new();
    provider.insert(Yaml::String("type".into()), s("file"));
    provider.insert(
        Yaml::String("path".into()),
        s(&rel_source_path(profile_id, version_dir)),
    );
    let mut hc = serde_yaml::Mapping::new();
    hc.insert(Yaml::String("enable".into()), Yaml::Bool(true));
    hc.insert(
        Yaml::String("url".into()),
        s("https://www.gstatic.com/generate_204"),
    );
    hc.insert(Yaml::String("interval".into()), Yaml::Number(300u64.into()));
    provider.insert(Yaml::String("health-check".into()), Yaml::Mapping(hc));

    let mut providers = serde_yaml::Mapping::new();
    providers.insert(Yaml::String(profile_id.to_string()), Yaml::Mapping(provider));
    root.insert(Yaml::String("proxy-providers".into()), Yaml::Mapping(providers));

    // proxy-groups: 🚀 节点选择 (select) + ⚡ 自动选择 (url-test).
    let mut auto = serde_yaml::Mapping::new();
    auto.insert(Yaml::String("name".into()), s("⚡ 自动选择"));
    auto.insert(Yaml::String("type".into()), s("url-test"));
    auto.insert(
        Yaml::String("use".into()),
        Yaml::Sequence(vec![s(profile_id)]),
    );
    auto.insert(
        Yaml::String("url".into()),
        s("https://www.gstatic.com/generate_204"),
    );
    auto.insert(Yaml::String("interval".into()), Yaml::Number(300u64.into()));

    let mut select = serde_yaml::Mapping::new();
    select.insert(Yaml::String("name".into()), s("🚀 节点选择"));
    select.insert(Yaml::String("type".into()), s("select"));
    select.insert(
        Yaml::String("proxies".into()),
        Yaml::Sequence(vec![s("⚡ 自动选择"), s("DIRECT")]),
    );
    select.insert(
        Yaml::String("use".into()),
        Yaml::Sequence(vec![s(profile_id)]),
    );

    root.insert(
        Yaml::String("proxy-groups".into()),
        Yaml::Sequence(vec![Yaml::Mapping(select), Yaml::Mapping(auto)]),
    );

    // Conservative rules that do not depend on external geo databases.
    let rules = vec![
        "DOMAIN-SUFFIX,local,DIRECT",
        "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
        "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
        "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
        "MATCH,🚀 节点选择",
    ]
    .into_iter()
    .map(s)
    .collect();
    root.insert(Yaml::String("rules".into()), Yaml::Sequence(rules));

    inject_runtime(&mut root, runtime);
    root
}

fn yaml_key(key: &str) -> Yaml {
    Yaml::String(key.to_string())
}

/// Non-empty, de-duplicated inline proxy names in declared order.
fn inline_proxy_names(map: &serde_yaml::Mapping) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    if let Some(seq) = map.get(&yaml_key("proxies")).and_then(Yaml::as_sequence) {
        for proxy in seq {
            if let Some(name) = proxy.get("name").and_then(Yaml::as_str) {
                if !name.is_empty() && seen.insert(name.to_string()) {
                    out.push(name.to_string());
                }
            }
        }
    }
    out
}

/// Provider keys that mihomo can reference through a group's `use` list.
///
/// `default` is reserved by mihomo and only `file`/`http`/`inline` vehicles
/// exist; skipping malformed entries keeps `use` clean.
fn eligible_provider_names(map: &serde_yaml::Mapping) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(providers) = map
        .get(&yaml_key("proxy-providers"))
        .and_then(Yaml::as_mapping)
    {
        for (key, value) in providers {
            let Some(name) = key.as_str() else { continue };
            if name.is_empty() || name == "default" || value.as_mapping().is_none() {
                continue;
            }
            let vehicle = value
                .get(&yaml_key("type"))
                .and_then(Yaml::as_str)
                .unwrap_or("");
            if matches!(vehicle, "file" | "http" | "inline") {
                out.push(name.to_string());
            }
        }
    }
    out
}

/// Pick a group name that does not clash with inline nodes, provider keys,
/// built-in outbounds or an already-chosen generated group name.
fn unique_group_name(base: &str, occupied: &mut HashSet<String>) -> String {
    if !occupied.contains(base) {
        occupied.insert(base.to_string());
        return base.to_string();
    }
    for n in 1u32.. {
        let candidate = format!("{base} {n}");
        if !occupied.contains(&candidate) {
            occupied.insert(candidate.clone());
            return candidate;
        }
    }
    unreachable!()
}

fn build_default_groups(
    proxy_names: &[String],
    provider_names: &[String],
    occupied: &mut HashSet<String>,
) -> Vec<Yaml> {
    let s = |v: &str| Yaml::String(v.to_string());

    if proxy_names.is_empty() && provider_names.is_empty() {
        let select_name = unique_group_name("🚀 节点选择", occupied);
        let mut select = serde_yaml::Mapping::new();
        select.insert(yaml_key("name"), s(&select_name));
        select.insert(yaml_key("type"), s("select"));
        select.insert(yaml_key("proxies"), Yaml::Sequence(vec![s("DIRECT")]));
        return vec![Yaml::Mapping(select)];
    }

    let auto_name = unique_group_name("⚡ 自动选择", occupied);
    let select_name = unique_group_name("🚀 节点选择", occupied);
    let use_seq = || Yaml::Sequence(provider_names.iter().map(|n| s(n)).collect());

    // Inline nodes are referenced by name in `proxies`, providers via mihomo's
    // `use` list. mihomo prepends `proxies` before `use` providers, so both
    // inline nodes and provider nodes end up in both groups.
    let mut auto = serde_yaml::Mapping::new();
    auto.insert(yaml_key("name"), s(&auto_name));
    auto.insert(yaml_key("type"), s("url-test"));
    if !proxy_names.is_empty() {
        auto.insert(
            yaml_key("proxies"),
            Yaml::Sequence(proxy_names.iter().map(|n| s(n)).collect()),
        );
    }
    if !provider_names.is_empty() {
        auto.insert(yaml_key("use"), use_seq());
    }
    auto.insert(
        yaml_key("url"),
        s("https://www.gstatic.com/generate_204"),
    );
    auto.insert(yaml_key("interval"), Yaml::Number(300u64.into()));

    let mut select_members: Vec<Yaml> = Vec::new();
    select_members.push(s(&auto_name));
    for name in proxy_names {
        if name != "DIRECT" {
            select_members.push(s(name));
        }
    }
    select_members.push(s("DIRECT"));

    let mut select = serde_yaml::Mapping::new();
    select.insert(yaml_key("name"), s(&select_name));
    select.insert(yaml_key("type"), s("select"));
    select.insert(yaml_key("proxies"), Yaml::Sequence(select_members));
    if !provider_names.is_empty() {
        select.insert(yaml_key("use"), use_seq());
    }

    vec![Yaml::Mapping(select), Yaml::Mapping(auto)]
}

/// Choose a sensible existing group for a default `MATCH` rule when the
/// subscription omitted rules (or left them empty): prefer `🚀 节点选择`, then
/// root `select` groups (not referenced by other groups), then any `select`,
/// then other proxy groups.
fn default_rule_group(groups: &serde_yaml::Sequence) -> Option<&str> {
    let mut referenced = HashSet::new();
    let mut candidates: Vec<(&str, bool)> = Vec::new();
    for group in groups {
        let Some(map) = group.as_mapping() else { continue };
        let Some(name) = map.get(&yaml_key("name")).and_then(Yaml::as_str) else {
            continue;
        };
        if name.is_empty() || name.contains(',') {
            continue;
        }
        let kind = map
            .get(&yaml_key("type"))
            .and_then(Yaml::as_str)
            .unwrap_or("");
        if let Some(proxies) = map.get(&yaml_key("proxies")).and_then(Yaml::as_sequence) {
            for member in proxies.iter().filter_map(Yaml::as_str) {
                referenced.insert(member);
            }
        }
        if matches!(kind, "select" | "url-test" | "fallback" | "load-balance") {
            candidates.push((name, kind == "select"));
        }
    }

    candidates
        .iter()
        .find(|(name, is_select)| *is_select && *name == "🚀 节点选择" && !referenced.contains(name))
        .or_else(|| {
            candidates
                .iter()
                .find(|(name, is_select)| *is_select && !referenced.contains(name))
        })
        .or_else(|| candidates.iter().find(|(_, is_select)| *is_select))
        .or_else(|| candidates.first())
        .map(|(name, _)| *name)
}

fn needs_default_rules(map: &serde_yaml::Mapping) -> bool {
    match map.get(&yaml_key("rules")) {
        None | Some(Yaml::Null) => true,
        Some(Yaml::Sequence(seq)) => seq.is_empty(),
        _ => false,
    }
}

/// Build default groups from the *final* effective `proxies` and
/// `proxy-providers` in a Clash YAML document that has no usable groups.
fn fill_default_clash_groups(map: &mut serde_yaml::Mapping) {
    let groups_key = yaml_key("proxy-groups");
    let proxy_names = inline_proxy_names(map);
    let provider_names = eligible_provider_names(map);
    let mut occupied: HashSet<String> =
        ["GLOBAL", "DIRECT", "REJECT", "REJECT-DROP", "COMPATIBLE", "PASS", "PASS-RULE"]
            .into_iter()
            .map(str::to_string)
            .collect();
    occupied.extend(proxy_names.iter().cloned());
    occupied.extend(provider_names.iter().cloned());
    if let Some(providers) = map
        .get(&yaml_key("proxy-providers"))
        .and_then(Yaml::as_mapping)
    {
        for provider in providers.values() {
            if let Some(payload) = provider.get("payload").and_then(Yaml::as_sequence) {
                for node in payload {
                    if let Some(name) = node.get("name").and_then(Yaml::as_str) {
                        occupied.insert(name.to_string());
                    }
                }
            }
        }
    }

    let groups = build_default_groups(&proxy_names, &provider_names, &mut occupied);
    map.insert(groups_key, Yaml::Sequence(groups));
}

/// Render `final.yaml` (and the normalised `source.yaml`) for one candidate.
pub fn render(input: &RenderInput<'_>) -> CoreResult<Rendered> {
    if input.profile_id.is_empty() || input.version_dir.is_empty() {
        return Err(CoreError::InvalidInput(
            "profile_id and version_dir must not be empty".to_string(),
        ));
    }
    let kind = detect_kind(input.source);

    let (mut doc, source_yaml): (Yaml, Vec<u8>) = match kind {
        SourceKind::ClashYaml => {
            let text = std::str::from_utf8(input.source)
                .map_err(|_| CoreError::InvalidInput("source is not UTF-8".into()))?;
            let doc: Yaml = serde_yaml::from_str(text)?;
            (doc, input.source.to_vec())
        }
        SourceKind::ClashYamlBase64 => {
            let text = std::str::from_utf8(input.source)
                .map_err(|_| CoreError::InvalidInput("source is not UTF-8".into()))?;
            let decoded = try_base64_decode(text)
                .ok_or_else(|| CoreError::InvalidInput("base64 decode failed".into()))?;
            let decoded_text = std::str::from_utf8(&decoded)
                .map_err(|_| CoreError::InvalidInput("decoded source is not UTF-8".into()))?;
            let doc: Yaml = serde_yaml::from_str(decoded_text)?;
            (doc, decoded)
        }
        SourceKind::NodeList => (
            Yaml::Mapping(node_list_skeleton(
                input.profile_id,
                input.version_dir,
                input.runtime,
            )),
            input.source.to_vec(),
        ),
    };

    let Yaml::Mapping(map) = &mut doc else {
        return Err(CoreError::InvalidInput(
            "rendered document is not a YAML mapping".to_string(),
        ));
    };

    if matches!(kind, SourceKind::ClashYaml | SourceKind::ClashYamlBase64) {
        inject_runtime(map, input.runtime);
    }

    let mut override_sets_groups = false;
    let mut override_sets_rules = false;
    if let Some(override_text) = input.override_yaml {
        if let Some(overlay) = parse_override(override_text)? {
            if let Some(overlay_map) = overlay.as_mapping() {
                override_sets_groups = overlay_map.contains_key(&yaml_key("proxy-groups"));
                override_sets_rules = overlay_map.contains_key(&yaml_key("rules"));
            }
            deep_merge(&mut doc, &overlay);
        }
    }

    // Derive all defaults from the *final* document (after `override.yaml`),
    // respecting explicit groups (including override `proxy-groups: []`) and
    // explicit `rules` overrides.
    let map = doc
        .as_mapping_mut()
        .expect("document mapping checked before override merge");
    match kind {
        SourceKind::ClashYaml | SourceKind::ClashYamlBase64 => {
            if !override_sets_groups {
                let groups_missing_or_empty = match map.get(&yaml_key("proxy-groups")) {
                    None | Some(Yaml::Null) => true,
                    Some(Yaml::Sequence(seq)) => seq.is_empty(),
                    _ => false,
                };
                if groups_missing_or_empty {
                    fill_default_clash_groups(map);
                }
            }

            if !override_sets_rules && needs_default_rules(map) {
                let target = map
                    .get(&yaml_key("proxy-groups"))
                    .and_then(Yaml::as_sequence)
                    .and_then(default_rule_group)
                    .unwrap_or("DIRECT");
                map.insert(
                    yaml_key("rules"),
                    Yaml::Sequence(vec![Yaml::String(format!("MATCH,{target}"))]),
                );
            }
        }
        SourceKind::NodeList => {
            // Skeleton rules end with `MATCH,🚀 节点选择`. When override replaces
            // `proxy-groups` without providing its own `rules`, repoint that last
            // automatic MATCH at the final effective group and keep the other
            // conservative DIRECT rules untouched. Without overrides nothing is
            // touched, so `final.yaml` stays byte-for-byte identical.
            if !override_sets_rules && override_sets_groups {
                let target = map
                    .get(&yaml_key("proxy-groups"))
                    .and_then(Yaml::as_sequence)
                    .and_then(default_rule_group)
                    .unwrap_or("DIRECT")
                    .to_string();
                if let Some(Yaml::Sequence(rules)) = map.get_mut(&yaml_key("rules")) {
                    if let Some(last @ Yaml::String(_)) = rules.last_mut() {
                        if last.as_str().is_some_and(|s| s.starts_with("MATCH,")) {
                            *last = Yaml::String(format!("MATCH,{target}"));
                        }
                    }
                }
            }
        }
    }

    let local_files = local_file_paths(&doc);
    let final_yaml = serde_yaml::to_string(&doc)?.into_bytes();
    Ok(Rendered {
        final_yaml,
        source_yaml,
        kind,
        local_files,
    })
}

/// Validate an override document without applying it.
///
/// Accepts `None`/blank/comment-only documents (treated as no override) and YAML
/// mappings; rejects sequences, scalars and malformed YAML so an invalid
/// override can never replace the rendered config root or be persisted first.
pub fn validate_override(override_text: Option<&str>) -> CoreResult<()> {
    parse_override(override_text.unwrap_or("")).map(|_| ())
}

fn parse_override(override_text: &str) -> CoreResult<Option<Yaml>> {
    if override_text.trim().is_empty() {
        return Ok(None);
    }
    let overlay: Yaml = serde_yaml::from_str(override_text)
        .map_err(|e| CoreError::InvalidInput(format!("invalid override.yaml: {e}")))?;
    if overlay.is_null() {
        return Ok(None);
    }
    if !overlay.is_mapping() {
        return Err(CoreError::InvalidInput(
            "invalid override.yaml: expected a YAML mapping".to_string(),
        ));
    }
    Ok(Some(overlay))
}

/// Convenience wrapper used by tests and callers that already hold a rendered
/// YAML document: apply a single runtime override (`mode`, `log-level`, …) and
/// re-serialise.
pub fn apply_runtime(doc: &Yaml, runtime: &RuntimeSettings) -> CoreResult<Vec<u8>> {
    let mut cloned = doc.clone();
    let Yaml::Mapping(map) = &mut cloned else {
        return Err(CoreError::InvalidInput("document is not a mapping".into()));
    };
    inject_runtime(map, runtime);
    Ok(serde_yaml::to_string(&cloned)?.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime() -> RuntimeSettings {
        RuntimeSettings {
            mixed_port: 7890,
            controller_port: 19090,
            secret: "s3cr3t".into(),
            mode: "rule".into(),
            log_level: "warning".into(),
            tun_enable: false,
        }
    }

    fn clash_yaml() -> &'static str {
        r#"
port: 7891
socks-port: 7892
mixed-port: 7893
proxies:
  - { name: "HK-01", type: ss, server: hk.example.com, port: 443, cipher: aes-256-gcm, password: "pw" }
proxy-groups:
  - { name: "Proxy", type: select, proxies: ["HK-01", DIRECT] }
rules:
  - "DOMAIN-SUFFIX,example.com,Proxy"
  - "MATCH,DIRECT"
"#
    }

    #[test]
    fn detects_full_clash_yaml() {
        assert_eq!(detect_kind(clash_yaml().as_bytes()), SourceKind::ClashYaml);
    }

    #[test]
    fn detects_base64_clash_yaml() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(clash_yaml());
        assert_eq!(detect_kind(b64.as_bytes()), SourceKind::ClashYamlBase64);
    }

    #[test]
    fn detects_node_list_and_base64_node_list() {
        let uris = "ss://YWVzLTI1Ni1nY206cHc@hk.example.com:443#HK-01\nvmess://eyJhZGQiOiJ4In0=\n";
        assert_eq!(detect_kind(uris.as_bytes()), SourceKind::NodeList);
        let b64 = base64::engine::general_purpose::STANDARD.encode(uris);
        assert_eq!(detect_kind(b64.as_bytes()), SourceKind::NodeList);
        assert_eq!(detect_kind(b"not yaml at all {["), SourceKind::NodeList);
    }

    #[test]
    fn clash_yaml_keeps_airport_rules_and_injects_runtime() {
        let rt = runtime();
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: clash_yaml().as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        assert_eq!(out.kind, SourceKind::ClashYaml);
        assert_eq!(out.source_yaml, clash_yaml().as_bytes());

        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let map = doc.as_mapping().unwrap();
        let get = |k: &str| map.get(&Yaml::String(k.to_string())).cloned();
        assert_eq!(get("mixed-port"), Some(Yaml::Number(7890u64.into())));
        // conflicting airport listeners removed
        assert!(get("port").is_none());
        assert!(get("socks-port").is_none());
        assert_eq!(get("allow-lan"), Some(Yaml::Bool(false)));
        assert_eq!(get("mode"), Some(Yaml::String("rule".into())));
        assert_eq!(get("log-level"), Some(Yaml::String("warning".into())));
        assert_eq!(
            get("external-controller"),
            Some(Yaml::String("127.0.0.1:19090".into()))
        );
        assert_eq!(get("secret"), Some(Yaml::String("s3cr3t".into())));
        // airport groups/rules/proxies survive
        let groups = get("proxy-groups").unwrap();
        assert_eq!(groups.as_sequence().unwrap()[0]["name"].as_str(), Some("Proxy"));
        assert_eq!(
            get("rules").unwrap().as_sequence().unwrap().len(),
            2,
            "airport rules preserved"
        );
        assert_eq!(get("proxies").unwrap().as_sequence().unwrap().len(), 1);
        // tun disabled by default
        let tun = get("tun").unwrap();
        assert_eq!(tun["enable"], Yaml::Bool(false));
        // no local file references in this case
        assert!(out.local_files.is_empty());
    }

    #[test]
    fn tun_enable_emits_auto_route_and_dns_hijack() {
        let mut rt = runtime();
        rt.tun_enable = true;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: clash_yaml().as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let tun = &doc["tun"];
        assert_eq!(tun["enable"], Yaml::Bool(true));
        assert_eq!(tun["auto-route"], Yaml::Bool(true));
        assert_eq!(tun["auto-detect-interface"], Yaml::Bool(true));
        assert_eq!(tun["dns-hijack"][0].as_str(), Some("any:53"));
    }

    #[test]
    fn base64_clash_yaml_is_decoded_into_source_yaml() {
        let b64 = base64::engine::general_purpose::STANDARD.encode(clash_yaml());
        let rt = runtime();
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0002",
            source: b64.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        assert_eq!(out.kind, SourceKind::ClashYamlBase64);
        assert_eq!(std::str::from_utf8(&out.source_yaml).unwrap(), clash_yaml());
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert!(doc["proxies"].as_sequence().is_some());
    }

    #[test]
    fn node_list_gets_skeleton_with_file_provider_and_groups() {
        let uris = "ss://YWVzLTI1Ni1nY206cHc@hk.example.com:443#HK-01\n";
        let rt = runtime();
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0003",
            source: uris.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        assert_eq!(out.kind, SourceKind::NodeList);
        assert_eq!(out.source_yaml, uris.as_bytes(), "node list kept verbatim");

        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let provider = &doc["proxy-providers"]["p1"];
        assert_eq!(provider["type"].as_str(), Some("file"));
        assert_eq!(
            provider["path"].as_str(),
            Some("./profiles/p1/versions/v0003/source.yaml")
        );
        assert_eq!(
            out.local_files,
            vec!["./profiles/p1/versions/v0003/source.yaml".to_string()]
        );

        let groups = doc["proxy-groups"].as_sequence().unwrap();
        let names: Vec<&str> = groups
            .iter()
            .map(|g| g["name"].as_str().unwrap())
            .collect();
        assert_eq!(names, vec!["🚀 节点选择", "⚡ 自动选择"]);
        assert_eq!(groups[0]["type"].as_str(), Some("select"));
        assert_eq!(groups[1]["type"].as_str(), Some("url-test"));
        let rules = doc["rules"].as_sequence().unwrap();
        assert_eq!(
            rules.last().unwrap().as_str(),
            Some("MATCH,🚀 节点选择")
        );
        // No GEOIP rules (no external geo database needed).
        assert!(!rules.iter().any(|r| r.as_str().unwrap().contains("GEOIP")));
        assert_eq!(doc["mixed-port"], Yaml::Number(7890u64.into()));
    }

    #[test]
    fn override_is_deep_merged_last() {
        let rt = runtime();
        let override_yaml = r#"
mode: global
dns:
  enable: true
  nameserver: ["1.1.1.1"]
rules:
  - "MATCH,DIRECT"
"#;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: clash_yaml().as_bytes(),
            override_yaml: Some(override_yaml),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert_eq!(doc["mode"].as_str(), Some("global"));
        assert_eq!(doc["dns"]["enable"], Yaml::Bool(true));
        assert_eq!(doc["dns"]["nameserver"][0].as_str(), Some("1.1.1.1"));
        // sequences are replaced, not concatenated
        assert_eq!(doc["rules"].as_sequence().unwrap().len(), 1);
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,DIRECT"));
    }

    #[test]
    fn invalid_override_is_rejected() {
        let rt = runtime();
        let err = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: clash_yaml().as_bytes(),
            override_yaml: Some("mode: [unclosed"),
            runtime: &rt,
        });
        assert!(err.is_err());
    }

    #[test]
    fn null_or_comment_only_override_is_ignored_and_scalar_override_rejected() {
        let rt = runtime();
        for override_yaml in ["# just a comment\n", "   ", "---\n", "null\n"] {
            let out = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: clash_yaml().as_bytes(),
                override_yaml: Some(override_yaml),
                runtime: &rt,
            })
            .unwrap();
            let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
            assert!(doc.is_mapping(), "override {override_yaml:?} wiped config: {doc:?}");
            assert_eq!(doc["proxies"].as_sequence().unwrap().len(), 1);
        }
        for bad in ["- a\n- b\n", "just-a-string\n", "42\n", "true\n"] {
            let err = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: clash_yaml().as_bytes(),
                override_yaml: Some(bad),
                runtime: &rt,
            });
            assert!(err.is_err(), "non-mapping override {bad:?} should be rejected");
        }
    }

    #[test]
    fn full_yaml_without_groups_gets_groups_from_real_nodes() {
        let rt = runtime();
        let source = r#"
proxies:
  - { name: "HK-01", type: ss, server: hk.example.com, port: 443, cipher: aes-256-gcm, password: "pw" }
  - { name: "US-01", type: ss, server: us.example.com, port: 443, cipher: aes-256-gcm, password: "pw" }
rules:
  - "MATCH,DIRECT"
"#;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let groups = doc["proxy-groups"].as_sequence().unwrap();
        assert_eq!(groups.len(), 2, "select + url-test");
        let names: Vec<&str> = groups.iter().map(|g| g["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["🚀 节点选择", "⚡ 自动选择"]);
        // Auto group lists the real nodes.
        let auto_members: Vec<&str> = groups[1]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(auto_members, vec!["HK-01", "US-01"]);
        // Select group offers auto + the real nodes + DIRECT.
        let select_members: Vec<&str> = groups[0]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(
            select_members,
            vec!["⚡ 自动选择", "HK-01", "US-01", "DIRECT"]
        );
        // Airport rules survive.
        assert_eq!(doc["rules"].as_sequence().unwrap().len(), 1);
        // No local file references for an inline full config.
        assert!(out.local_files.is_empty());
    }

    #[test]
    fn full_yaml_without_groups_and_without_proxies_falls_back_to_direct() {
        let rt = runtime();
        for source in [
            "proxies: []\nrules:\n  - \"MATCH,DIRECT\"\n",
            "proxies: []\n",
            "proxies: []\nproxy-groups: []\nrules: []\n",
            "proxies: []\nproxy-groups: []\n",
        ] {
            let out = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: source.as_bytes(),
                override_yaml: None,
                runtime: &rt,
            })
            .unwrap();
            let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
            let groups = doc["proxy-groups"].as_sequence().unwrap();
            assert_eq!(groups.len(), 1, "source: {source}");
            assert_eq!(groups[0]["name"].as_str(), Some("🚀 节点选择"));
            let members: Vec<&str> = groups[0]["proxies"]
                .as_sequence()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(members, vec!["DIRECT"], "source: {source}");
        }
    }

    #[test]
    fn provider_only_yaml_uses_providers_in_groups_and_default_match() {
        let rt = runtime();
        for extra in ["", "proxy-groups: []\nrules: []\n", "proxy-groups: []\n"] {
            let source = format!(
                "proxy-providers:\n  p-a:\n    type: http\n    url: \"https://provider-a.example/sub\"\n  p-b:\n    type: inline\n    payload:\n      - {{ name: \"In-P\", type: ss, server: b.example.com, port: 443, cipher: aes-256-gcm, password: pw }}\n{extra}"
            );
            let out = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: source.as_bytes(),
                override_yaml: None,
                runtime: &rt,
            })
            .unwrap();
            let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
            let groups = doc["proxy-groups"].as_sequence().unwrap();
            assert_eq!(groups.len(), 2);
            assert_eq!(groups[0]["name"].as_str(), Some("🚀 节点选择"));
            assert_eq!(groups[1]["name"].as_str(), Some("⚡ 自动选择"));
            assert_eq!(groups[1]["use"][0].as_str(), Some("p-a"));
            assert_eq!(groups[1]["use"][1].as_str(), Some("p-b"));
            assert_eq!(groups[0]["use"][0].as_str(), Some("p-a"));
            assert_eq!(groups[0]["use"][1].as_str(), Some("p-b"));
            assert_eq!(groups[0]["proxies"][0].as_str(), Some("⚡ 自动选择"));
            assert_eq!(
                doc["rules"].as_sequence().unwrap().last().unwrap().as_str(),
                Some("MATCH,🚀 节点选择")
            );
        }
    }

    #[test]
    fn mixed_inline_proxies_and_providers_are_both_kept() {
        let rt = runtime();
        let source = r#"
proxies:
  - { name: "Inline-1", type: ss, server: a.example.com, port: 443, cipher: aes-256-gcm, password: pw }
proxy-providers:
  prov1: { type: inline, payload: [{ name: "Prov-1", type: direct }] }
rules: ["MATCH,DIRECT"]
"#;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let groups = doc["proxy-groups"].as_sequence().unwrap();
        assert_eq!(groups[0]["use"][0].as_str(), Some("prov1"));
        assert_eq!(groups[1]["use"][0].as_str(), Some("prov1"));
        let auto_proxies: Vec<&str> = groups[1]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(auto_proxies, vec!["Inline-1"]);
        let select_proxies: Vec<&str> = groups[0]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(select_proxies, vec!["⚡ 自动选择", "Inline-1", "DIRECT"]);
        // Explicit rules are respected untouched.
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,DIRECT"));
    }

    #[test]
    fn missing_or_empty_rules_route_to_existing_select_group() {
        let rt = runtime();
        for rules in ["", "rules: []\n"] {
            let source = format!(
                "proxies:\n  - {{ name: \"n1\", type: direct }}\nproxy-groups:\n  - {{ name: \"MySel\", type: select, proxies: [n1, DIRECT] }}\n{rules}"
            );
            let out = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: source.as_bytes(),
                override_yaml: None,
                runtime: &rt,
            })
            .unwrap();
            let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
            assert_eq!(doc["rules"][0].as_str(), Some("MATCH,MySel"));
            // Existing groups were not replaced.
            assert_eq!(doc["proxy-groups"].as_sequence().unwrap().len(), 1);
            assert_eq!(doc["proxy-groups"][0]["name"].as_str(), Some("MySel"));
        }
    }

    #[test]
    fn default_rules_follow_override_groups_and_explicit_override_rules_win() {
        let rt = runtime();
        let source = "proxies:\n  - { name: \"n1\", type: direct }\nproxy-groups:\n  - { name: \"OldSel\", type: select, proxies: [n1] }\n";

        // Override replaces proxy-groups without touching rules: the default
        // MATCH must point at the *final* group, not the replaced OldSel.
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: Some("proxy-groups:\n  - { name: \"NewSel\", type: select, proxies: [n1, DIRECT] }\n"),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert_eq!(doc["proxy-groups"][0]["name"].as_str(), Some("NewSel"));
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,NewSel"));

        // Explicit rules in override keep their priority (even `rules: []`).
        for (rules_override, expected_len) in [("rules: [\"MATCH,DIRECT\"]\n", 1), ("rules: []\n", 0)] {
            let ov = format!(
                "proxy-groups:\n  - {{ name: \"NewSel\", type: select, proxies: [n1, DIRECT] }}\n{rules_override}"
            );
            let out = render(&RenderInput {
                profile_id: "p1",
                version_dir: "v0001",
                source: source.as_bytes(),
                override_yaml: Some(&ov),
                runtime: &rt,
            })
            .unwrap();
            let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
            let rules = doc["rules"].as_sequence().unwrap();
            assert_eq!(rules.len(), expected_len, "override: {ov}");
            if expected_len == 1 {
                assert_eq!(rules[0].as_str(), Some("MATCH,DIRECT"));
            }
        }

        // Override clearing all groups falls back to MATCH,DIRECT.
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: Some("proxy-groups: []\n"),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,DIRECT"));
    }

    #[test]
    fn override_replacing_proxies_builds_default_groups_from_final_nodes() {
        let rt = runtime();
        let source = r#"
proxies:
  - { name: "Old-Node", type: ss, server: old.example.com, port: 443, cipher: aes-256-gcm, password: pw }
"#;
        let override_yaml = r#"
proxies:
  - { name: "New-Node", type: ss, server: new.example.com, port: 443, cipher: aes-256-gcm, password: pw }
"#;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: Some(override_yaml),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let groups = doc["proxy-groups"].as_sequence().unwrap();
        assert_eq!(groups.len(), 2);
        let auto_proxies: Vec<&str> = groups[1]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(auto_proxies, vec!["New-Node"]);
        let select_proxies: Vec<&str> = groups[0]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(select_proxies, vec!["⚡ 自动选择", "New-Node", "DIRECT"]);
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,🚀 节点选择"));

        // Explicit override `proxy-groups: []` is respected even though the
        // source omitted groups.
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: Some("proxy-groups: []\n"),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert_eq!(doc["proxy-groups"].as_sequence().unwrap().len(), 0);
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,DIRECT"));
    }

    #[test]
    fn node_list_override_groups_repoint_last_match_and_keep_direct_rules() {
        let rt = runtime();
        let uris = "ss://YWVzLTI1Ni1nY206cHc@hk.example.com:443#HK-01\n";

        // No override: byte-for-byte identical to rendering with None.
        let base = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0003",
            source: uris.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        let blank_ov = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0003",
            source: uris.as_bytes(),
            override_yaml: Some("# nothing\n"),
            runtime: &rt,
        })
        .unwrap();
        assert_eq!(base.final_yaml, blank_ov.final_yaml);

        // Override replaces groups only: keep DIRECT rules, repoint last MATCH.
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0003",
            source: uris.as_bytes(),
            override_yaml: Some(
                "proxy-groups:\n  - name: ValidListGroup\n    type: select\n    use: [p1]\n",
            ),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let rules: Vec<&str> = doc["rules"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|r| r.as_str().unwrap())
            .collect();
        assert_eq!(
            rules,
            vec![
                "DOMAIN-SUFFIX,local,DIRECT",
                "IP-CIDR,127.0.0.0/8,DIRECT,no-resolve",
                "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
                "IP-CIDR,172.16.0.0/12,DIRECT,no-resolve",
                "IP-CIDR,192.168.0.0/16,DIRECT,no-resolve",
                "MATCH,ValidListGroup",
            ]
        );

        // Explicit override rules win untouched.
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0003",
            source: uris.as_bytes(),
            override_yaml: Some(
                "proxy-groups:\n  - name: ValidListGroup\n    type: select\n    use: [p1]\nrules: [\"MATCH,DIRECT\"]\n",
            ),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        assert_eq!(doc["rules"].as_sequence().unwrap().len(), 1);
        assert_eq!(doc["rules"][0].as_str(), Some("MATCH,DIRECT"));
    }

    #[test]
    fn generated_group_names_avoid_collisions_and_override_wins() {
        let rt = runtime();
        let source = r#"
proxies:
  - { name: "🚀 节点选择", type: direct }
  - { name: "⚡ 自动选择", type: direct }
proxy-providers:
  p1: { type: inline, payload: [{ name: "P", type: direct }] }
"#;
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: Some("rules: [\"MATCH,DIRECT\"]\n"),
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let names: Vec<&str> = doc["proxy-groups"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|g| g["name"].as_str().unwrap())
            .collect();
        assert_ne!(names[0], "🚀 节点选择");
        assert_ne!(names[1], "⚡ 自动选择");
        assert_ne!(names[0], names[1]);
        assert_eq!(
            doc["rules"][0].as_str(),
            Some("MATCH,DIRECT"),
            "override rules win"
        );
        let out = render(&RenderInput {
            profile_id: "p1",
            version_dir: "v0001",
            source: source.as_bytes(),
            override_yaml: None,
            runtime: &rt,
        })
        .unwrap();
        let doc: Yaml = serde_yaml::from_slice(&out.final_yaml).unwrap();
        let groups = doc["proxy-groups"].as_sequence().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(doc["rules"][0].as_str(), groups[0]["name"].as_str().map(|n| format!("MATCH,{n}")).as_deref());
    }

    #[test]
    fn deep_merge_nested_mappings() {
        let mut base: Yaml = serde_yaml::from_str("a: {x: 1, y: 2}\nb: 3\n").unwrap();
        let overlay: Yaml = serde_yaml::from_str("a: {y: 9, z: 10}\n").unwrap();
        deep_merge(&mut base, &overlay);
        assert_eq!(base["a"]["x"], Yaml::Number(1u64.into()));
        assert_eq!(base["a"]["y"], Yaml::Number(9u64.into()));
        assert_eq!(base["a"]["z"], Yaml::Number(10u64.into()));
        assert_eq!(base["b"], Yaml::Number(3u64.into()));
    }

    #[test]
    fn local_file_paths_reads_file_providers_only() {
        let doc: Yaml = serde_yaml::from_str(
            r#"
proxy-providers:
  a: { type: file, path: ./profiles/p1/versions/v0001/source.yaml }
  b: { type: http, url: "https://x", path: ./ignored }
rule-providers:
  r1: { type: file, behavior: classical, path: ./resource/rule-templates/x.yaml }
  r2: { type: http, url: "https://y", path: ./ignored2 }
"#,
        )
        .unwrap();
        let mut paths = local_file_paths(&doc);
        paths.sort();
        assert_eq!(
            paths,
            vec![
                "./profiles/p1/versions/v0001/source.yaml".to_string(),
                "./resource/rule-templates/x.yaml".to_string(),
            ]
        );
    }

    #[test]
    fn apply_runtime_rewrites_listener_fields() {
        let doc: Yaml = serde_yaml::from_str(clash_yaml()).unwrap();
        let mut rt = runtime();
        rt.mixed_port = 17890;
        rt.controller_port = 19999;
        let bytes = apply_runtime(&doc, &rt).unwrap();
        let out: Yaml = serde_yaml::from_slice(&bytes).unwrap();
        assert_eq!(out["mixed-port"], Yaml::Number(17890u64.into()));
        assert_eq!(
            out["external-controller"].as_str(),
            Some("127.0.0.1:19999")
        );
    }

    #[test]
    fn inject_runtime_enables_profile_store_selected() {
        let doc: Yaml = serde_yaml::from_str(clash_yaml()).unwrap();
        let bytes = apply_runtime(&doc, &runtime()).unwrap();
        let out: Yaml = serde_yaml::from_slice(&bytes).unwrap();
        assert_eq!(out["profile"]["store-selected"], Yaml::Bool(true));
    }
}
