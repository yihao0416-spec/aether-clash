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
        // A full config that has no `proxy-groups` (some airports ship only a
        // `proxies:` list) still needs a selectable group: build one from the
        // real proxy names, with an auto-select group in front of them.
        if !map.contains_key(&Yaml::String("proxy-groups".into())) {
            let proxy_names: Vec<String> = map
                .get(&Yaml::String("proxies".into()))
                .and_then(|v| v.as_sequence())
                .map(|seq| {
                    seq.iter()
                        .filter_map(|p| {
                            p.get("name").and_then(|n| n.as_str()).map(|s| s.to_string())
                        })
                        .collect()
                })
                .unwrap_or_default();

            let mut groups: Vec<Yaml> = Vec::new();
            let mut select_members: Vec<Yaml> = Vec::new();
            if !proxy_names.is_empty() {
                // ⚡ 自动选择 (url-test over the real nodes)
                let mut auto = serde_yaml::Mapping::new();
                auto.insert(Yaml::String("name".into()), Yaml::String("⚡ 自动选择".into()));
                auto.insert(Yaml::String("type".into()), Yaml::String("url-test".into()));
                auto.insert(
                    Yaml::String("proxies".into()),
                    Yaml::Sequence(
                        proxy_names
                            .iter()
                            .map(|n| Yaml::String(n.clone()))
                            .collect(),
                    ),
                );
                auto.insert(
                    Yaml::String("url".into()),
                    Yaml::String("https://www.gstatic.com/generate_204".into()),
                );
                auto.insert(Yaml::String("interval".into()), Yaml::Number(300u64.into()));
                groups.push(Yaml::Mapping(auto));
                select_members.push(Yaml::String("⚡ 自动选择".into()));
                select_members.extend(proxy_names.iter().map(|n| Yaml::String(n.clone())));
            }
            select_members.push(Yaml::String("DIRECT".into()));

            let mut select = serde_yaml::Mapping::new();
            select.insert(Yaml::String("name".into()), Yaml::String("🚀 节点选择".into()));
            select.insert(Yaml::String("type".into()), Yaml::String("select".into()));
            select.insert(
                Yaml::String("proxies".into()),
                Yaml::Sequence(select_members),
            );
            groups.insert(0, Yaml::Mapping(select));

            map.insert(
                Yaml::String("proxy-groups".into()),
                Yaml::Sequence(groups),
            );
            if !map.contains_key(&Yaml::String("rules".into())) {
                map.insert(
                    Yaml::String("rules".into()),
                    Yaml::Sequence(vec![Yaml::String("MATCH,🚀 节点选择".into())]),
                );
            }
        }
    }

    if let Some(override_text) = input.override_yaml {
        if !override_text.trim().is_empty() {
            let overlay: Yaml = serde_yaml::from_str(override_text)
                .map_err(|e| CoreError::InvalidInput(format!("invalid override.yaml: {e}")))?;
            deep_merge(&mut doc, &overlay);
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
        let source = "proxies: []\nrules:\n  - \"MATCH,DIRECT\"\n";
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
        assert_eq!(groups.len(), 1);
        let members: Vec<&str> = groups[0]["proxies"]
            .as_sequence()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(members, vec!["DIRECT"]);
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
