use std::collections::{BTreeMap, HashMap};
use std::io::Read;
use std::path::Path;

use aether_core::profile::render::{render, try_base64_decode, RenderInput, RuntimeSettings};
use aether_core::profile::{ProfileManager, MAX_LOCAL_CONFIG_BYTES};
use serde::Serialize;
use serde_yaml::Value;

use crate::workflow::Workflow;

#[derive(Serialize)]
pub struct ProxyPreview {
    pub version: String,
    pub proxies: BTreeMap<String, Entry>,
    pub missing_providers: bool,
}

#[derive(Serialize)]
pub struct Entry {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    all: Option<Vec<String>>,
}

pub fn load(workflow: &Workflow, id: &str) -> Result<ProxyPreview, String> {
    let (version, config) = load_config(workflow, id)?;
    let mut preview = build_preview(&config, &workflow.data_root);
    preview.version = version;
    Ok(preview)
}

fn load_config(workflow: &Workflow, id: &str) -> Result<(String, Value), String> {
    ProfileManager::validate_id(id).map_err(|error| error.to_string())?;
    let store = workflow.store_for(id);
    let pending = workflow.queued_version(id)
        .or_else(|| workflow.local_source_for(id).and_then(|link| link.pending_version));
    let saved = store.read_state().or_else(|_| store.read_state_bak()).ok();
    let candidates = pending.into_iter().chain(saved.map(|state| state.last_good));
    let source = candidates
        .chain(store.list_versions().unwrap_or_default().into_iter().rev())
        .find_map(|version| {
            store.version_is_usable(version).then(|| {
                store.read_version_file(version, "source.yaml").ok().map(|source| (version, source))
            }).flatten()
        });
    let Some((version, source)) = source else {
        return Ok((String::new(), Value::Null));
    };
    let overlay = workflow.profiles.read_override(id).map_err(|_| "无法读取配置覆写")?;
    let rendered = render(&RenderInput {
        profile_id: id,
        version_dir: &version.dir_name(),
        source: &source,
        override_yaml: overlay.as_deref(),
        runtime: &RuntimeSettings::default(),
    }).map_err(|_| "无法解析已保存的订阅配置")?;
    let mut config: Value = serde_yaml::from_slice(&rendered.final_yaml)
        .map_err(|_| "无法解析已保存的订阅配置")?;
    config.apply_merge().map_err(|_| "无法展开订阅中的 YAML 合并字段")?;
    Ok((version.to_string(), config))
}

pub fn measure(workflow: &Workflow, id: &str, version: &str, names: Vec<String>) -> Result<BTreeMap<String, i64>, String> {
    static PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _guard = PROBE.lock().unwrap_or_else(|error| error.into_inner());
    let (current, config) = load_config(workflow, id)?;
    if current.is_empty() || current != version {
        return Err("订阅已变化，请刷新后重新测速".into());
    }
    let preview = build_preview(&config, &workflow.data_root);
    let mut seen = std::collections::HashSet::new();
    let targets: Vec<_> = names.into_iter().filter(|name| {
        preview.proxies.get(name).is_some_and(|entry| entry.all.is_none()
            && !matches!(name.as_str(), "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS" | "PASS-RULE" | "COMPATIBLE" | "DNS"))
            && seen.insert(name.clone())
    }).collect();
    if targets.is_empty() {
        return Err("当前没有可测速的节点".into());
    }
    workflow.kernel.preview_delays(&config, &targets, "https://www.gstatic.com/generate_204")
}


fn strings(value: Option<&Value>) -> impl Iterator<Item = &str> {
    value.and_then(Value::as_sequence).into_iter().flatten().filter_map(Value::as_str)
}

fn nodes(config: &Value) -> Vec<(String, String)> {
    config.get("proxies").and_then(Value::as_sequence).into_iter().flatten()
        .filter_map(|node| Some((
            node.get("name")?.as_str()?.to_owned(),
            node.get("type")?.as_str()?.to_owned(),
        )))
        .collect()
}

pub(crate) fn provider_bytes(root: Option<&Path>, provider: &Value) -> Option<Vec<u8>> {
    let root = root?;
    let path = provider.get("path")?.as_str()?;
    let resolved = root.join(path).canonicalize().ok()?;
    if !resolved.starts_with(root) || !resolved.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(resolved).ok()?.take(MAX_LOCAL_CONFIG_BYTES + 1)
        .read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_LOCAL_CONFIG_BYTES {
        return None;
    }
    Some(bytes)
}

fn cached_provider(root: Option<&Path>, provider: &Value) -> Option<Vec<(String, String)>> {
    let bytes = provider_bytes(root, provider)?;
    if let Ok(mut yaml) = serde_yaml::from_slice::<Value>(&bytes) {
        if yaml.get("proxies").and_then(Value::as_sequence).is_some() {
            yaml.apply_merge().ok()?;
            return Some(nodes(&yaml));
        }
    }
    let content = std::str::from_utf8(&bytes).ok()?;
    let decoded = (!content.contains("://")).then(|| try_base64_decode(content)).flatten();
    let content = decoded.as_deref().and_then(|data| std::str::from_utf8(data).ok()).unwrap_or(content);
    let mut result = Vec::new();
    for line in content.lines() {
        let Some((scheme, address)) = line.trim().split_once("://") else { continue };
        if !matches!(scheme, "ss" | "ssr" | "vmess" | "vless" | "trojan" | "hysteria" | "hysteria2" | "hy2" | "tuic" | "socks5" | "wireguard" | "anytls") {
            continue;
        }
        let name = address.rsplit_once('#').map(|(_, name)| decode_name(name))
            .or_else(|| {
                if scheme != "vmess" { return None; }
                let json: serde_json::Value = serde_json::from_slice(&try_base64_decode(address)?).ok()?;
                json.get("ps")?.as_str().map(str::to_owned)
            })
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| format!("{} 节点 {}", scheme, result.len() + 1));
        result.push((name, scheme.to_owned()));
    }
    (!result.is_empty()).then_some(result)
}

fn decode_name(name: &str) -> String {
    let mut decoded = Vec::new();
    let mut bytes = name.as_bytes();
    while let Some((&first, rest)) = bytes.split_first() {
        if first == b'%' && rest.len() >= 2 {
            if let Some(value) = std::str::from_utf8(&rest[..2]).ok().and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                decoded.push(value);
                bytes = &rest[2..];
                continue;
            }
        }
        decoded.push(first);
        bytes = rest;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

fn build_preview(config: &Value, data_root: &Path) -> ProxyPreview {
    let mut proxies = BTreeMap::new();
    let mut missing_providers = false;
    let root = data_root.canonicalize().ok();
    let inline = nodes(config);
    let inline_names: Vec<_> = inline.iter().map(|(name, _)| name.clone()).collect();
    let mut providers = HashMap::new();
    let mut all_nodes = inline;
    if let Some(sources) = config.get("proxy-providers").and_then(Value::as_mapping) {
        for (key, provider) in sources {
            let Some(name) = key.as_str() else { continue };
            let cached = cached_provider(root.as_deref(), provider).or_else(|| {
                let payload = provider.get("payload")?.as_sequence()?;
                Some(payload.iter().filter_map(|node| Some((
                    node.get("name")?.as_str()?.to_owned(),
                    node.get("type")?.as_str()?.to_owned(),
                ))).collect())
            });
            match cached {
                Some(entries) => {
                    providers.insert(name, entries.iter().map(|(name, _)| name.clone()).collect::<Vec<_>>());
                    all_nodes.extend(entries);
                }
                None => missing_providers = true,
            }
        }
    }
    for (name, kind) in all_nodes {
        proxies.entry(name).or_insert(Entry { kind, all: None });
    }
    for (name, kind) in [
        ("DIRECT", "Direct"),
        ("REJECT", "Reject"),
        ("REJECT-DROP", "RejectDrop"),
        ("PASS", "Pass"),
        ("PASS-RULE", "PassRule"),
        ("COMPATIBLE", "Compatible"),
    ] {
        proxies.insert(name.to_owned(), Entry { kind: kind.to_owned(), all: None });
    }
    // Mihomo builds GLOBAL from its `default` compatible provider, whose order
    // follows `proxyList`: DIRECT, REJECT, top-level `proxies` names, then group
    // names in config order.
    let mut global = vec!["DIRECT".to_owned(), "REJECT".to_owned()];
    global.extend(inline_names.iter().cloned());
    let mut group_names = Vec::new();
    for group in config.get("proxy-groups").and_then(Value::as_sequence).into_iter().flatten() {
        let Some(name) = group.get("name").and_then(Value::as_str) else { continue };
        if group.get("type").and_then(Value::as_str) != Some("pass") {
            group_names.push(name.to_owned());
        }
        let mut members: Vec<_> = strings(group.get("proxies")).map(str::to_owned).collect();
        let include_all = group.get("include-all").and_then(Value::as_bool).unwrap_or(false);
        if include_all || group.get("include-all-proxies").and_then(Value::as_bool) == Some(true) {
            // Mihomo passes AllProxies after slices.Sort into ParseProxyGroup.
            let mut sorted_proxies = inline_names.clone();
            sorted_proxies.sort();
            members.extend(sorted_proxies);
        }
        if include_all || group.get("include-all-providers").and_then(Value::as_bool) == Some(true) {
            // Mihomo sorts AllProviders and `getProviders` preserves that order.
            let mut provider_names: Vec<_> = providers.keys().copied().collect();
            provider_names.sort_unstable();
            for provider in provider_names {
                members.extend(providers[provider].iter().cloned());
            }
        } else {
            for provider in strings(group.get("use")) {
                if let Some(names) = providers.get(provider) {
                    members.extend(names.iter().cloned());
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        members.retain(|name| seen.insert(name.clone()));
        let kind = match group.get("type").and_then(Value::as_str) {
            Some("select") => "Selector",
            Some("url-test") => "URLTest",
            Some("fallback") => "Fallback",
            Some("load-balance") => "LoadBalance",
            Some("relay") => "Relay",
            Some(other) => other,
            None => "Group",
        };
        proxies.insert(name.to_owned(), Entry { kind: kind.to_owned(), all: Some(members) });
    }
    global.extend(group_names);
    let mut seen = std::collections::HashSet::new();
    global.retain(|name| seen.insert(name.clone()));
    // An explicit `GLOBAL` group from `proxy-groups` is a real group and must
    // not be overwritten by Mihomo's implicit GLOBAL selector.
    proxies.entry("GLOBAL".into()).or_insert_with(|| Entry { kind: "Selector".into(), all: Some(global) });
    ProxyPreview { version: String::new(), proxies, missing_providers }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_exposes_nodes_groups_and_global_without_runtime_selections() {
        let config: Value = serde_yaml::from_str(
            "proxies:\n  - {name: node-a, type: ss, password: hidden}\nproxy-groups:\n  - {name: airport, type: select, proxies: [node-a, DIRECT]}\n",
        ).unwrap();
        let result = build_preview(&config, Path::new("missing-root"));
        assert_eq!(result.proxies["airport"].all.as_ref().unwrap(), &vec!["node-a", "DIRECT"]);
        assert!(result.proxies["GLOBAL"].all.as_ref().unwrap().contains(&"airport".to_string()));
        assert!(result.proxies.contains_key("node-a"));
        assert!(!result.missing_providers);
        let json = serde_json::to_string(&result).unwrap();
        assert!(!json.contains("password"));
        assert!(!json.contains("hidden"));
        assert!(!json.contains("now"));
    }

    #[test]
    fn pending_subscription_can_be_previewed_without_a_kernel_or_state_pointer() {
        let root = std::env::temp_dir().join(format!("aether-preview-{}", std::process::id()));
        let kernel = crate::kernel::KernelManager::new(root.clone(), root.join("absent.exe"));
        let workflow = Workflow::new(root.clone(), kernel);
        let source = root.join("test.yaml");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&source, b"proxies:\n  - {name: node-a, type: direct}\n").unwrap();
        let imported = workflow.import_local_file("test-preview", "Test", source.to_str().unwrap());
        assert!(imported.error.is_none());
        let preview = load(&workflow, "test-preview").unwrap();
        assert!(preview.proxies.contains_key("node-a"));
        assert!(preview.proxies.contains_key("GLOBAL"));
        assert_eq!(workflow.kernel.active_kernel(), crate::kernel::ActiveKernel::None);
        assert!(workflow.store_for("test-preview").read_state().is_err());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn include_all_proxies_is_sorted_and_builtin_entries_match_mihomo() {
        let config: Value = serde_yaml::from_str(
            r#"
proxies:
  - {name: node-b, type: ss}
  - {name: node-a, type: ss}
proxy-groups:
  - {name: all-proxies, type: select, include-all-proxies: true}
"#,
        )
        .unwrap();
        let preview = build_preview(&config, Path::new("missing-root"));
        assert_eq!(
            preview.proxies["all-proxies"].all.as_deref().unwrap(),
            &["node-a", "node-b"]
        );
        assert!(!preview.proxies.contains_key("DNS"));
        assert_eq!(
            preview.proxies["GLOBAL"].all.as_deref().unwrap(),
            &["DIRECT", "REJECT", "node-b", "node-a", "all-proxies"]
        );
    }

    #[test]
    fn implicit_global_includes_groups_and_nodes_and_keeps_explicit_global() {
        let config: Value = serde_yaml::from_str(
            r#"
proxies:
  - {name: node-b, type: ss}
  - {name: node-a, type: ss}
proxy-groups:
  - {name: z-group, type: select, proxies: [node-b, DIRECT]}
  - {name: a-group, type: url-test, proxies: [node-a]}
"#,
        )
        .unwrap();
        let preview = build_preview(&config, Path::new("missing-root"));
        assert_eq!(
            preview.proxies["GLOBAL"].all.as_deref().unwrap(),
            &["DIRECT", "REJECT", "node-b", "node-a", "z-group", "a-group"]
        );

        let explicit: Value = serde_yaml::from_str(
            r#"
proxies:
  - {name: node-a, type: ss}
proxy-groups:
  - {name: GLOBAL, type: select, proxies: [node-a, DIRECT]}
"#,
        )
        .unwrap();
        let preview = build_preview(&explicit, Path::new("missing-root"));
        assert_eq!(preview.proxies["GLOBAL"].kind, "Selector");
        assert_eq!(
            preview.proxies["GLOBAL"].all.as_deref().unwrap(),
            &["node-a", "DIRECT"]
        );
    }
}
