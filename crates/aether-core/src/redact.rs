//! Diagnostic redaction + log sanitisation engine (architecture proposal v1.1
//! §3.5 ⑤, "诊断包导出" 与 "日志（自由文本）" 规则).
//!
//! Design rules enforced here (no regex is used anywhere — deliberately, see
//! `self_check` notes):
//!
//! 1. **Structured whitelist rebuild** — a diagnostic bundle is rebuilt from
//!    parsed JSON. Credential fields become `<redacted len=N>` (byte length);
//!    host fields become `<host:HASH8>`; subscription URLs become
//!    `<subscription#ID>`; hash fields (`*_sha256`, `version`, …) pass through;
//!    known scalar fields are kept verbatim; unknown scalar fields are dropped.
//! 2. **Field-level self-check** — instead of a whole-bundle high-entropy regex
//!    (which would false-positive on SHA-256 values and on legal placeholders),
//!    [`self_check`] walks the output and validates that every credential / host
//!    / subscription field matches its anchored placeholder pattern, and that
//!    every log line is already a fixpoint of [`redact_log_line`].
//! 3. **URLs go through a parser** (not a regex): `scheme://host` is kept as
//!    `scheme://<host:HASH8>`; userinfo, path, query (token/key/sign…) and
//!    fragment are dropped entirely. Already-redacted URLs are recognised so the
//!    transform is idempotent.
//! 4. **Logs: two hard rules** —
//!    - a line that parses into `key=value` / `key: value` fields is handled
//!      **per full field value** (sensitive key → the whole value is replaced;
//!      a value containing URLs → URLs are redacted via the parser);
//!    - a line whose field boundaries cannot be reliably parsed is **replaced
//!      as a whole** with the terminal placeholder
//!      `<redacted:log len=N sha256:HASH8>`.
//!    We never match just the key (`password: `) and leave the value in place.
//! 5. **Terminal placeholders** — a whole line exactly matching the
//!    `<redacted:log …>` pattern is returned byte-for-byte unchanged (digest is
//!    NOT recomputed), and legal field placeholders are not re-redacted.
//!    Therefore `redact(redact(x)) == redact(x)`.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::hash::{sha256_hex_str, short8};

/// Byte length used in `<redacted len=N>` / `<redacted:log len=N …>`.
fn byte_len(s: &str) -> usize {
    s.len()
}

// ---------------------------------------------------------------------------
// Key classification
// ---------------------------------------------------------------------------

fn normalize_key(k: &str) -> String {
    k.trim().to_ascii_lowercase().replace('-', "_")
}

const CREDENTIAL_KEYS: &[&str] = &[
    "password",
    "passwd",
    "pwd",
    "uuid",
    "private_key",
    "pre_shared_key",
    "public_key",
    "short_id",
    "secret",
    "token",
    "auth",
    "authorization",
    "cookie",
    "psk",
];

const CREDENTIAL_SUFFIXES: &[&str] = &["_password", "_passwd", "_secret", "_token", "_uuid", "_key", "_psk"];

const HOST_KEYS: &[&str] = &["server", "servername", "server_name", "host", "hostname"];

const SUBSCRIPTION_KEYS: &[&str] = &[
    "subscription_url",
    "subscription",
    "subscribe_url",
    "sub_url",
    "subscription_link",
];

/// Known non-sensitive scalar fields that are kept verbatim in a rebuilt bundle.
const PASSTHROUGH_SCALAR_KEYS: &[&str] = &[
    "app_version",
    "core_version",
    "kernel",
    "kernel_version",
    "version",
    "os",
    "platform",
    "arch",
    "mode",
    "kernel_state",
    "update_state",
    "stage",
    "result",
    "reason_code",
    "proxy_allowed",
    "last_good_valid",
    "active_version",
    "last_good_version",
    "nodes_count",
    "rules_count",
    "gates_passed",
    "upload",
    "download",
    "total",
    "expire",
    "profile_id",
    "name",
    "type",
    "protocol",
    "udp",
    "tfo",
    "mptcp",
    "sni",
    "seq",
    "gate",
    "request_id",
];

pub fn is_credential_key(k: &str) -> bool {
    let n = normalize_key(k);
    CREDENTIAL_KEYS.contains(&n.as_str())
        || CREDENTIAL_SUFFIXES.iter().any(|suffix| n.ends_with(suffix))
}

pub fn is_host_key(k: &str) -> bool {
    let n = normalize_key(k);
    HOST_KEYS.contains(&n.as_str())
}

pub fn is_subscription_url_key(k: &str) -> bool {
    let n = normalize_key(k);
    SUBSCRIPTION_KEYS.contains(&n.as_str())
}

pub fn is_allowed_hash_key(k: &str) -> bool {
    let n = normalize_key(k);
    n.ends_with("_sha256") || n == "version" || n == "kernel_version"
}

fn is_passthrough_scalar_key(k: &str) -> bool {
    let n = normalize_key(k);
    PASSTHROUGH_SCALAR_KEYS.contains(&n.as_str())
}

// ---------------------------------------------------------------------------
// Placeholders
// ---------------------------------------------------------------------------

pub fn redacted_placeholder(len: usize) -> String {
    format!("<redacted len={len}>")
}

/// `<redacted len=N>` — anchored, whole-value check.
pub fn is_redacted_placeholder(v: &str) -> bool {
    match v.strip_prefix("<redacted len=").and_then(|r| r.strip_suffix('>')) {
        Some(inner) => !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// `<host:hhhhhhhh>` — exactly 8 lower-case hex digits.
pub fn is_host_placeholder(v: &str) -> bool {
    match v.strip_prefix("<host:").and_then(|r| r.strip_suffix('>')) {
        Some(inner) => {
            inner.len() == 8
                && inner
                    .chars()
                    .all(|c| c.is_ascii_digit() || (c.is_ascii_lowercase() && c.is_ascii_hexdigit()))
        }
        None => false,
    }
}

/// `<subscription#N>` — digits only.
pub fn is_subscription_placeholder(v: &str) -> bool {
    match v.strip_prefix("<subscription#").and_then(|r| r.strip_suffix('>')) {
        Some(inner) => !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// `<truncated:N>` — part of the v1.1 placeholder whitelist.
pub fn is_truncated_placeholder(v: &str) -> bool {
    match v.strip_prefix("<truncated:").and_then(|r| r.strip_suffix('>')) {
        Some(inner) => !inner.is_empty() && inner.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Whole-line terminal placeholder: `<redacted:log len=N sha256:hhhhhhhh>`.
pub fn is_log_line_placeholder(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("<redacted:log len=") else {
        return false;
    };
    let Some((len_part, rest)) = rest.split_once(" sha256:") else {
        return false;
    };
    let Some(hash) = rest.strip_suffix('>') else {
        return false;
    };
    let len_ok = !len_part.is_empty() && len_part.chars().all(|c| c.is_ascii_digit());
    let hash_ok = hash.len() == 8
        && hash
            .chars()
            .all(|c| c.is_ascii_digit() || (c.is_ascii_lowercase() && c.is_ascii_hexdigit()));
    len_ok && hash_ok
}

pub fn host_placeholder(host: &str) -> String {
    format!("<host:{}>", short8(&sha256_hex_str(host)))
}

pub fn subscription_placeholder(url: &str) -> String {
    let digest = sha256_hex_str(url);
    let n = u32::from_str_radix(&digest[..8], 16).unwrap_or(0) % 1_000_000;
    format!("<subscription#{n}>")
}

pub fn log_line_placeholder(line: &str) -> String {
    format!(
        "<redacted:log len={} sha256:{}>",
        byte_len(line),
        short8(&sha256_hex_str(line))
    )
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct RedactStats {
    /// Credential fields whose value was redacted in this pass.
    pub credential_fields: usize,
    /// Host fields whose value was redacted in this pass.
    pub host_fields: usize,
    /// Subscription URL fields whose value was redacted in this pass.
    pub subscription_fields: usize,
    /// URL tokens rewritten via the URL parser in this pass.
    pub url_redactions: usize,
    /// Log lines replaced by the whole-line terminal placeholder.
    pub log_lines_redacted: usize,
    /// Log fields whose value was redacted (key=value / key: value style).
    pub log_fields_redacted: usize,
    /// Unknown scalar fields dropped by the whitelist rebuild.
    pub dropped_fields: usize,
    /// Values/lines that were already legal placeholders and left untouched.
    pub already_placeholders: usize,
}

// ---------------------------------------------------------------------------
// URL parser (no regex)
// ---------------------------------------------------------------------------

/// True if `token` is exactly `scheme://<host:hhhhhhhh>` (produced by us).
fn is_redacted_url_token(token: &str) -> bool {
    let Some(idx) = token.find("://") else {
        return false;
    };
    let scheme = &token[..idx];
    if scheme.is_empty()
        || !scheme.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return false;
    }
    is_host_placeholder(&token[idx + 3..])
}

/// Parse an absolute URL and reduce it to `scheme://<host:HASH8>`.
///
/// Userinfo (`user:pass@`), port, path, query (`?token=…`) and fragment are
/// all dropped — only the scheme and a hash of the host survive. Returns `None`
/// when the string is not a parsable absolute URL.
pub fn redact_url(url: &str) -> Option<String> {
    let idx = url.find("://")?;
    let scheme = &url[..idx];
    if scheme.is_empty()
        || !scheme.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        return None;
    }
    let rest = &url[idx + 3..];
    let authority_end = rest.find(|c| c == '/' || c == '?' || c == '#').unwrap_or(rest.len());
    let authority = &rest[..authority_end];

    // Strip optional userinfo (`user[:pass]@`).
    let hostport = match authority.rsplit_once('@') {
        Some((_userinfo, hp)) => hp,
        None => authority,
    };

    // Host without port; support bracketed IPv6 literals.
    let host = if let Some(stripped) = hostport.strip_prefix('[') {
        stripped.split(']').next().unwrap_or(hostport)
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    if host.is_empty() {
        return None;
    }
    Some(format!("{scheme}://{}", host_placeholder(host)))
}

fn split_trailing_punct(token: &str) -> (&str, &str) {
    let mut end = token.len();
    while end > 0 {
        let Some(ch) = token[..end].chars().next_back() else {
            break;
        };
        if matches!(ch, ',' | ';' | ')' | ']' | '}' | '"' | '\'' | '.') {
            end -= ch.len_utf8();
        } else {
            break;
        }
    }
    (&token[..end], &token[end..])
}

fn redact_url_token(token: &str, stats: &mut RedactStats) -> String {
    if !token.contains("://") {
        return token.to_string();
    }
    let (core, suffix) = split_trailing_punct(token);
    if core.is_empty() {
        return token.to_string();
    }
    if is_redacted_url_token(core) {
        stats.already_placeholders += 1;
        return token.to_string();
    }
    match redact_url(core) {
        Some(redacted) => {
            stats.url_redactions += 1;
            format!("{redacted}{suffix}")
        }
        None => token.to_string(),
    }
}

/// Replace every URL token inside a free-text string with `scheme://<host:HASH8>`.
pub fn strip_urls_in_text(text: &str, stats: &mut RedactStats) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        // Whitespace run.
        let ws_start = i;
        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        out.push_str(&text[ws_start..i]);

        // Token run.
        let tok_start = i;
        while i < text.len() {
            let ch = text[i..].chars().next().unwrap();
            if ch.is_whitespace() {
                break;
            }
            i += ch.len_utf8();
        }
        if tok_start == i {
            break;
        }
        let token = &text[tok_start..i];
        out.push_str(&redact_url_token(token, stats));
    }
    out
}

// ---------------------------------------------------------------------------
// Log line sanitisation
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
struct Field {
    key: String,
    value: String,
}

fn is_key_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')
}

fn is_valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false)
        && key.chars().all(is_key_char)
}

/// `key=value` pairs (values may be double-quoted with `\\` / `\"` escapes).
/// The whole input must be consumed; otherwise `None`.
fn parse_kv_pairs(input: &str) -> Option<Vec<Field>> {
    let chars: Vec<char> = input.chars().collect();
    let n = chars.len();
    let mut i = 0usize;
    let mut fields = Vec::new();
    loop {
        while i < n && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= n {
            break;
        }
        let key_start = i;
        while i < n && is_key_char(chars[i]) {
            i += 1;
        }
        if i == key_start || i >= n || chars[i] != '=' {
            return None;
        }
        let key: String = chars[key_start..i].iter().collect();
        if !is_valid_key(&key) {
            return None;
        }
        i += 1; // skip '='
        let mut value = String::new();
        if i < n && chars[i] == '"' {
            i += 1;
            let mut closed = false;
            while i < n {
                let c = chars[i];
                if c == '\\' && i + 1 < n {
                    value.push(chars[i + 1]);
                    i += 2;
                    continue;
                }
                if c == '"' {
                    closed = true;
                    i += 1;
                    break;
                }
                value.push(c);
                i += 1;
            }
            if !closed {
                return None;
            }
        } else {
            while i < n && !chars[i].is_whitespace() {
                value.push(chars[i]);
                i += 1;
            }
            if value.is_empty() {
                return None;
            }
        }
        fields.push(Field { key, value });
    }
    if fields.is_empty() {
        None
    } else {
        Some(fields)
    }
}

/// Single `key: value` line (e.g. `password: SAMPLE`, `Authorization: Bearer xyz`).
/// The whole remainder of the line is the value, so plaintext after a forged
/// placeholder is still covered by the replacement.
fn parse_single_colon(input: &str) -> Option<Vec<Field>> {
    let idx = input.find(':')?;
    if input[idx + 1..].starts_with("//") {
        return None; // this is a URL scheme, not a key
    }
    let key = &input[..idx];
    if !is_valid_key(key) {
        return None;
    }
    let value = input[idx + 1..].trim_start();
    if value.is_empty() {
        return None;
    }
    Some(vec![Field {
        key: key.to_string(),
        value: value.to_string(),
    }])
}

fn format_field(key: &str, value: &str) -> String {
    if value.is_empty() || value.contains(char::is_whitespace) || value.contains('"') {
        let escaped = value.replace('\\', "\\\\").replace('"', "\\\"");
        format!("{key}=\"{escaped}\"")
    } else {
        format!("{key}={value}")
    }
}

fn redact_log_field(key: &str, value: &str, stats: &mut RedactStats) -> String {
    if is_credential_key(key) {
        if is_redacted_placeholder(value) {
            stats.already_placeholders += 1;
            return value.to_string();
        }
        stats.log_fields_redacted += 1;
        return redacted_placeholder(byte_len(value));
    }
    if is_host_key(key) {
        if is_host_placeholder(value) {
            stats.already_placeholders += 1;
            return value.to_string();
        }
        stats.log_fields_redacted += 1;
        return host_placeholder(value);
    }
    if is_subscription_url_key(key) {
        if is_subscription_placeholder(value) {
            stats.already_placeholders += 1;
            return value.to_string();
        }
        stats.log_fields_redacted += 1;
        return subscription_placeholder(value);
    }
    // Any other field: only embedded URLs are rewritten (full-value semantics).
    strip_urls_in_text(value, stats)
}

/// Sanitise one log line (see module docs for the two hard rules).
pub fn redact_log_line(line: &str, stats: &mut RedactStats) -> String {
    // Rule: a whole-line terminal placeholder is returned byte-for-byte unchanged.
    if is_log_line_placeholder(line) {
        stats.already_placeholders += 1;
        return line.to_string();
    }

    let fields = parse_kv_pairs(line).or_else(|| parse_single_colon(line));
    match fields {
        Some(fields) if !fields.is_empty() => {
            let parts: Vec<String> = fields
                .iter()
                .map(|f| {
                    let v = redact_log_field(&f.key, &f.value, stats);
                    format_field(&f.key, &v)
                })
                .collect();
            parts.join(" ")
        }
        _ => {
            // Boundaries cannot be parsed reliably → replace the WHOLE line.
            stats.log_lines_redacted += 1;
            log_line_placeholder(line)
        }
    }
}

/// A log line is considered sanitised when it is a fixpoint of [`redact_log_line`].
pub fn log_line_is_sanitized(line: &str) -> bool {
    if is_log_line_placeholder(line) {
        return true;
    }
    let mut scratch = RedactStats::default();
    redact_log_line(line, &mut scratch) == line
}

// ---------------------------------------------------------------------------
// Structured whitelist rebuild
// ---------------------------------------------------------------------------

fn sanitize_credential(val: &Value, stats: &mut RedactStats) -> Value {
    match val {
        Value::String(s) if is_redacted_placeholder(s) => {
            stats.already_placeholders += 1;
            Value::String(s.clone())
        }
        Value::String(s) => {
            stats.credential_fields += 1;
            Value::String(redacted_placeholder(byte_len(s)))
        }
        other => {
            stats.credential_fields += 1;
            let rendered = other.to_string();
            Value::String(redacted_placeholder(byte_len(&rendered)))
        }
    }
}

fn sanitize_host(val: &Value, stats: &mut RedactStats) -> Value {
    match val {
        Value::String(s) if is_host_placeholder(s) => {
            stats.already_placeholders += 1;
            Value::String(s.clone())
        }
        Value::String(s) => {
            stats.host_fields += 1;
            Value::String(host_placeholder(s))
        }
        other => {
            stats.host_fields += 1;
            Value::String(host_placeholder(&other.to_string()))
        }
    }
}

fn sanitize_subscription(val: &Value, stats: &mut RedactStats) -> Value {
    match val {
        Value::String(s) if is_subscription_placeholder(s) => {
            stats.already_placeholders += 1;
            Value::String(s.clone())
        }
        Value::String(s) => {
            stats.subscription_fields += 1;
            Value::String(subscription_placeholder(s))
        }
        other => {
            stats.subscription_fields += 1;
            Value::String(subscription_placeholder(&other.to_string()))
        }
    }
}

fn sanitize_logs(val: &Value, stats: &mut RedactStats) -> Value {
    match val {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| match item {
                    Value::String(s) => Value::String(redact_log_line(s, stats)),
                    // Non-string log entries are never passed through: the whole
                    // entry is replaced with a terminal placeholder.
                    other => {
                        stats.log_lines_redacted += 1;
                        Value::String(log_line_placeholder(&other.to_string()))
                    }
                })
                .collect(),
        ),
        Value::String(s) => Value::String(redact_log_line(s, stats)),
        // `logs` given as an object/number/bool/null is not a log list we can
        // sanitise line by line → replace the whole value with a placeholder.
        other => {
            stats.log_lines_redacted += 1;
            Value::String(log_line_placeholder(&other.to_string()))
        }
    }
}

fn sanitize_node(node: &Value, stats: &mut RedactStats) -> Value {
    match node {
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map {
                let norm = normalize_key(key);
                if norm == "logs" {
                    out.insert(key.clone(), sanitize_logs(val, stats));
                    continue;
                }
                if is_credential_key(key) {
                    out.insert(key.clone(), sanitize_credential(val, stats));
                    continue;
                }
                if is_host_key(key) {
                    out.insert(key.clone(), sanitize_host(val, stats));
                    continue;
                }
                if is_subscription_url_key(key) {
                    out.insert(key.clone(), sanitize_subscription(val, stats));
                    continue;
                }
                if is_allowed_hash_key(key) {
                    out.insert(key.clone(), val.clone());
                    continue;
                }
                match val {
                    Value::Object(_) | Value::Array(_) => {
                        out.insert(key.clone(), sanitize_node(val, stats));
                    }
                    Value::String(s) => {
                        if is_passthrough_scalar_key(key) {
                            out.insert(key.clone(), Value::String(s.clone()));
                        } else {
                            // Whitelist rebuild: unknown scalar fields are dropped.
                            stats.dropped_fields += 1;
                        }
                    }
                    other => {
                        if is_passthrough_scalar_key(key) {
                            out.insert(key.clone(), other.clone());
                        } else {
                            stats.dropped_fields += 1;
                        }
                    }
                }
            }
            Value::Object(out)
        }
        // Arrays are kept as containers only: nested objects/arrays are
        // sanitised recursively, raw scalar elements are dropped (whitelist
        // rebuild — an array of bare scalars could otherwise smuggle secrets
        // past the key-based rules).
        Value::Array(items) => Value::Array(
            items
                .iter()
                .filter_map(|item| match item {
                    Value::Object(_) | Value::Array(_) => Some(sanitize_node(item, stats)),
                    _ => {
                        stats.dropped_fields += 1;
                        None
                    }
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Rebuild a diagnostic bundle with all sensitive content redacted.
///
/// The bundle root must be a JSON **object**. Any other root (top-level
/// string / number / bool / array) is not a diagnostic bundle: a scalar root is
/// replaced by a whole-value terminal placeholder (so no free text can escape)
/// and counted as a dropped field; the result is flagged by [`self_check`]
/// (`root-not-object`), so [`sanitize_and_verify`] returns `Err`.
pub fn sanitize_diagnostic(input: &Value) -> (Value, RedactStats) {
    let mut stats = RedactStats::default();
    match input {
        Value::Object(_) => {
            let out = sanitize_node(input, &mut stats);
            (out, stats)
        }
        other => {
            stats.dropped_fields += 1;
            (
                Value::String(log_line_placeholder(&other.to_string())),
                stats,
            )
        }
    }
}

// ---------------------------------------------------------------------------
// Field-level self-check (no high-entropy regex anywhere)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelfCheckViolation {
    pub path: String,
    pub rule: &'static str,
    pub detail: String,
}

enum PathSeg {
    Key(String),
    Index(usize),
}

fn render_path(segs: &[PathSeg]) -> String {
    let mut out = String::new();
    for seg in segs {
        match seg {
            PathSeg::Key(k) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(k);
            }
            PathSeg::Index(i) => {
                out.push('[');
                out.push_str(&i.to_string());
                out.push(']');
            }
        }
    }
    out
}

fn violation(segs: &[PathSeg], rule: &'static str, detail: String) -> SelfCheckViolation {
    SelfCheckViolation {
        path: render_path(segs),
        rule,
        detail,
    }
}

fn check_logs(segs: &mut Vec<PathSeg>, val: &Value, out: &mut Vec<SelfCheckViolation>) {
    match val {
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                segs.push(PathSeg::Index(i));
                match item {
                    Value::String(s) => {
                        if !log_line_is_sanitized(s) {
                            out.push(violation(
                                segs,
                                "log-line-not-sanitized",
                                "log line is not a redaction fixpoint".to_string(),
                            ));
                        }
                    }
                    _ => out.push(violation(
                        segs,
                        "log-entry-not-string",
                        "log entries must be sanitised strings".to_string(),
                    )),
                }
                segs.pop();
            }
        }
        Value::String(s) => {
            if !log_line_is_sanitized(s) {
                out.push(violation(
                    segs,
                    "log-line-not-sanitized",
                    "log line is not a redaction fixpoint".to_string(),
                ));
            }
        }
        _ => out.push(violation(
            segs,
            "logs-not-array",
            "logs must be a sanitised string or an array of them".to_string(),
        )),
    }
}

fn check_node(segs: &mut Vec<PathSeg>, node: &Value, out: &mut Vec<SelfCheckViolation>) {
    match node {
        Value::Object(map) => {
            for (key, val) in map {
                segs.push(PathSeg::Key(key.clone()));
                let norm = normalize_key(key);
                if norm == "logs" {
                    check_logs(segs, val, out);
                } else if is_credential_key(key) {
                    let ok = matches!(val, Value::String(s) if is_redacted_placeholder(s));
                    if !ok {
                        // NOTE: violation details never echo the offending value —
                        // they may end up in logs or exported error reports.
                        out.push(violation(
                            segs,
                            "credential-not-redacted",
                            "credential field must be a <redacted len=N> placeholder".to_string(),
                        ));
                    }
                } else if is_host_key(key) {
                    let ok = matches!(val, Value::String(s) if is_host_placeholder(s));
                    if !ok {
                        out.push(violation(
                            segs,
                            "host-not-redacted",
                            "host field must be a <host:hhhhhhhh> placeholder".to_string(),
                        ));
                    }
                } else if is_subscription_url_key(key) {
                    let ok = matches!(val, Value::String(s) if is_subscription_placeholder(s));
                    if !ok {
                        out.push(violation(
                            segs,
                            "subscription-not-redacted",
                            "subscription field must be a <subscription#N> placeholder".to_string(),
                        ));
                    }
                } else if val.is_object() || val.is_array() {
                    check_node(segs, val, out);
                } else if !is_allowed_hash_key(key) && !is_passthrough_scalar_key(key) {
                    // The whitelist rebuild drops unknown scalar fields; finding
                    // one here means the bundle did not go through the rebuild.
                    out.push(violation(
                        segs,
                        "unexpected-scalar-field",
                        "scalar field is not on the diagnostic whitelist".to_string(),
                    ));
                }
                // Allowed hash fields and whitelisted scalars are not subjected
                // to any high-entropy scan: SHA-256 hex is legitimate output here.
                segs.pop();
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                segs.push(PathSeg::Index(i));
                match item {
                    Value::Object(_) | Value::Array(_) => check_node(segs, item, out),
                    // Structurally enforced by `sanitize_node`: raw scalars inside
                    // arrays are dropped by the whitelist rebuild, so finding one
                    // here means the bundle did not go through the rebuild.
                    _ => out.push(violation(
                        segs,
                        "raw-scalar-in-array",
                        "array elements must be objects or arrays; raw scalars are not allowed in exported bundles".to_string(),
                    )),
                }
                segs.pop();
            }
        }
        _ => {}
    }
}

/// Validate a sanitised bundle **field by field**. An empty vector means the
/// bundle is safe to export.
///
/// The bundle root must be a JSON object; anything else (including top-level
/// free text) is reported as `root-not-object`. Inside objects every scalar
/// key must be a whitelisted field, an allowed hash field, or one of the
/// redacted categories; arrays may only contain objects/arrays (or sanitised
/// strings for `logs`).
pub fn self_check(value: &Value) -> Vec<SelfCheckViolation> {
    let mut out = Vec::new();
    let mut segs = Vec::new();
    if !value.is_object() {
        out.push(violation(
            &segs,
            "root-not-object",
            "diagnostic bundle root must be a JSON object".to_string(),
        ));
        return out;
    }
    check_node(&mut segs, value, &mut out);
    out
}

/// Convenience: sanitize, then run [`self_check`]; returns `Err` with the
/// violations when the result is not safe to export.
pub fn sanitize_and_verify(input: &Value) -> Result<(Value, RedactStats), Vec<SelfCheckViolation>> {
    let (out, stats) = sanitize_diagnostic(input);
    let violations = self_check(&out);
    if violations.is_empty() {
        Ok((out, stats))
    } else {
        Err(violations)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(value: &Value) -> String {
        serde_json::to_string(value).unwrap()
    }

    fn assert_no_leak(value: &Value, secrets: &[&str]) {
        let s = text(value);
        for secret in secrets {
            assert!(
                !s.contains(secret),
                "secret {secret:?} leaked in output: {s}"
            );
        }
    }

    // ---- Sample A: already-sanitised bundle → 0 false positives -----------

    fn sample_a() -> Value {
        json!({
            "app_version": "0.1.0",
            "core_version": "0.1.0",
            "kernel": "mihomo",
            "kernel_version": "v1.19.35",
            "platform": "windows",
            "mode": "system_proxy",
            "kernel_state": "running",
            "active_version": "v0002",
            "last_good_version": "v0002",
            "proxy_allowed": true,
            "last_good_valid": true,
            "source_sha256": "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
            "final_sha256": "2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae",
            "nodes_count": 2,
            "nodes": [
                {
                    "name": "HK-01",
                    "type": "ss",
                    "udp": true,
                    "tfo": false,
                    "sni": "example.com",
                    "server": "<host:1a2b3c4d>",
                    "password": "<redacted len=12>",
                    "uuid": "<redacted len=36>"
                }
            ],
            "subscription_url": "<subscription#3>",
            "logs": [
                "level=info msg=hello",
                "<redacted:log len=19 sha256:abcd1234>"
            ]
        })
    }

    #[test]
    fn sample_a_self_check_has_zero_violations() {
        let violations = self_check(&sample_a());
        assert!(violations.is_empty(), "unexpected violations: {violations:?}");
    }

    #[test]
    fn sample_a_sanitize_is_noop_and_reports_no_new_redactions() {
        let a = sample_a();
        let (out, stats) = sanitize_diagnostic(&a);
        assert_eq!(out, a, "already-sanitised bundle must round-trip unchanged");
        assert_eq!(stats.credential_fields, 0);
        assert_eq!(stats.host_fields, 0);
        assert_eq!(stats.subscription_fields, 0);
        assert_eq!(stats.url_redactions, 0);
        assert_eq!(stats.log_lines_redacted, 0);
        assert_eq!(stats.log_fields_redacted, 0);
        assert_eq!(stats.dropped_fields, 0);
        assert!(stats.already_placeholders > 0, "known placeholders were recognised");
        assert!(sanitize_and_verify(&a).is_ok());
    }

    // ---- Sample B: plaintext secrets must be fully removed ----------------

    fn sample_b() -> Value {
        json!({
            "app_version": "0.1.0",
            "platform": "windows",
            "nodes": [
                {
                    "name": "HK-01",
                    "type": "ss",
                    "server": "hk.example.com",
                    "password": "SAMPLE",
                    "uuid": "11111111-2222-3333-4444-555555555555"
                }
            ],
            "subscription_url": "https://sub.example.com/link?token=abc123",
            "logs": [
                "level=info msg=\"proxy failed: http://alice:hunter2@host.example/path?token=abc123\"",
                "password: SAMPLE",
                "uuid=11111111-2222-3333-4444-555555555555",
                "Authorization: Bearer xyz",
                "raw freeform line with sensitive looking tokens"
            ]
        })
    }

    #[test]
    fn sample_b_plaintext_is_fully_redacted() {
        let b = sample_b();
        let (out, stats) = sanitize_and_verify(&b).expect("sanitized bundle must pass self-check");
        assert_no_leak(
            &out,
            &[
                "SAMPLE",
                "abc123",
                "hunter2",
                "ehf2kpix",
                "PASSWORD",
                "xyz",
                "11111111-2222-3333-4444-555555555555",
                "hk.example.com",
                "sub.example.com",
                "raw freeform line",
            ],
        );
        assert_eq!(stats.credential_fields, 2);
        assert_eq!(stats.host_fields, 1);
        assert_eq!(stats.subscription_fields, 1);
        assert!(stats.log_fields_redacted >= 3);
        assert_eq!(stats.log_lines_redacted, 1, "unparseable line replaced as a whole");

        let rendered = text(&out);
        assert!(rendered.contains("<redacted len=6>"), "SAMPLE → len=6: {rendered}");
        assert!(rendered.contains("<redacted len=36>"), "uuid len=36: {rendered}");
        assert!(rendered.contains("<redacted:log len="), "whole-line placeholder: {rendered}");
        assert!(rendered.contains("<host:"), "server / subscription hosts hashed");
        assert!(rendered.contains("<subscription#"), "subscription placeholder");
    }

    #[test]
    fn sample_b_url_inside_log_message_keeps_only_scheme_and_host_hash() {
        let line = "level=info msg=\"proxy failed: http://alice:hunter2@host.example/path?token=abc123\"";
        let mut stats = RedactStats::default();
        let out = redact_log_line(line, &mut stats);
        assert_eq!(stats.url_redactions, 1);
        assert!(!out.contains("hunter2"));
        assert!(!out.contains("ehf2kpix"));
        assert!(!out.contains("PASSWORD"));
        assert!(!out.contains("alice"));
        assert!(!out.contains("abc123"));
        assert!(!out.contains("host.example"));
        assert!(out.starts_with("level=info msg=\"proxy failed: http://<host:"));
        assert!(is_host_placeholder(
            out.split("http://").nth(1).unwrap().split('"').next().unwrap()
        ));
    }

    // ---- Sample C: idempotency (byte-for-byte) ----------------------------

    #[test]
    fn sample_c_second_pass_is_byte_identical() {
        let b = sample_b();
        let (once, _) = sanitize_diagnostic(&b);
        let first = text(&once);

        let (twice, stats2) = sanitize_diagnostic(&once);
        let second = text(&twice);
        assert_eq!(first, second, "redact(redact(x)) must equal redact(x)");

        // No new redactions on the second pass.
        assert_eq!(stats2.credential_fields, 0);
        assert_eq!(stats2.host_fields, 0);
        assert_eq!(stats2.subscription_fields, 0);
        assert_eq!(stats2.url_redactions, 0);
        assert_eq!(stats2.log_lines_redacted, 0);
        assert_eq!(stats2.log_fields_redacted, 0);
        assert_eq!(stats2.dropped_fields, 0);
        assert!(self_check(&twice).is_empty());
    }

    #[test]
    fn whole_line_placeholder_is_terminal_and_not_rehashed() {
        let line = "<redacted:log len=19 sha256:abcd1234>";
        let mut stats = RedactStats::default();
        let out = redact_log_line(line, &mut stats);
        assert_eq!(out, line);
        assert_eq!(stats.log_lines_redacted, 0);
        assert_eq!(stats.already_placeholders, 1);
        assert!(is_log_line_placeholder(line));
        assert!(log_line_is_sanitized(line));
    }

    // ---- Sample D: forged / malformed placeholders must not pass ----------

    #[test]
    fn sample_d_forged_placeholder_is_redacted_again() {
        // Structured value: placeholder prefix followed by plaintext suffix.
        let forged = json!({
            "nodes": [{
                "name": "HK-01",
                "type": "ss",
                "password": "<redacted len=12> followed by plaintext"
            }]
        });
        let (out, stats) = sanitize_diagnostic(&forged);
        assert_eq!(stats.credential_fields, 1);
        assert_no_leak(&out, &["plaintext"]);
        assert!(self_check(&out).is_empty());

        // Log line: same forgery in `key: value` form.
        let mut log_stats = RedactStats::default();
        let line = "password: <redacted len=12> 但其实后面还有明文";
        let redacted = redact_log_line(line, &mut log_stats);
        assert!(!redacted.contains("明文"));
        assert!(!redacted.contains("<redacted len=12>"));
        assert_eq!(log_stats.log_fields_redacted, 1);
        assert!(log_line_is_sanitized(&redacted));

        // Malformed placeholder shapes are rejected by the anchored validators.
        assert!(!is_redacted_placeholder("<redacted len=12> extra"));
        assert!(!is_redacted_placeholder("<redacted len=>"));
        assert!(!is_redacted_placeholder("<redacted len=12"));
        assert!(!is_host_placeholder("<host:1A2B3C4D>")); // upper-case not allowed
        assert!(!is_host_placeholder("<host:1a2b3c>"));
        assert!(!is_log_line_placeholder("<redacted:log len=19 sha256:ABCD1234>"));
        assert!(!is_log_line_placeholder("<redacted:log len=19>"));
    }

    #[test]
    fn valid_placeholder_in_colon_log_line_is_kept_and_not_counted() {
        let mut stats = RedactStats::default();
        let line = "password: <redacted len=12>";
        let out = redact_log_line(line, &mut stats);
        assert_eq!(out, "password=\"<redacted len=12>\"");
        assert_eq!(stats.log_fields_redacted, 0);
        assert_eq!(stats.log_lines_redacted, 0);
        assert_eq!(stats.already_placeholders, 1);
        // And it is a fixpoint from there on.
        let mut stats2 = RedactStats::default();
        assert_eq!(redact_log_line(&out, &mut stats2), out);
        assert_eq!(stats2.log_fields_redacted, 0);
    }

    // ---- Log rule details --------------------------------------------------

    #[test]
    fn unparseable_lines_become_whole_line_placeholders() {
        let mut stats = RedactStats::default();
        let line = "something happened password=whatever";
        // key=whatever is not a well-formed full-line field list → whole line.
        let out = redact_log_line(line, &mut stats);
        assert!(is_log_line_placeholder(&out));
        assert_eq!(stats.log_lines_redacted, 1);
        assert!(!out.contains("whatever"));

        // Placeholder format: len is byte length, digest is 8 lower-case hex.
        let expected = log_line_placeholder(line);
        assert_eq!(out, expected);
        let digest = short8(&sha256_hex_str(line));
        assert!(out.contains(&format!("sha256:{digest}>")));
        assert!(out.contains(&format!("len={} ", line.len())));
    }

    #[test]
    fn key_value_log_line_redacts_full_field_values() {
        let mut stats = RedactStats::default();
        let line = "time=2025-01-01T00:00:00Z level=info msg=started password=hunter2 uuid=1111-2222";
        let out = redact_log_line(line, &mut stats);
        assert!(!out.contains("hunter2"));
        assert!(!out.contains("1111-2222"));
        assert!(out.starts_with("time=2025-01-01T00:00:00Z level=info msg=started "));
        // Serialisation convention: a value containing whitespace (all
        // placeholders do: `<redacted len=N>`) is double-quoted in `key="value"`
        // output. The second pass parses the quoted value back and is a fixpoint.
        assert!(out.contains("password=\"<redacted len=7>\""));
        assert!(out.contains("uuid=\"<redacted len=9>\""));
        let mut stats2 = RedactStats::default();
        let out2 = redact_log_line(&out, &mut stats2);
        assert_eq!(out2, out, "redact_log_line must be idempotent");
        assert_eq!(stats2.log_fields_redacted, 0);
        assert_eq!(stats2.log_lines_redacted, 0);
        assert_eq!(stats.log_fields_redacted, 2);
        assert_eq!(stats.log_lines_redacted, 0);
        assert!(log_line_is_sanitized(&out));
    }

    #[test]
    fn colon_line_with_sensitive_key_redacts_whole_rest_of_line() {
        let mut stats = RedactStats::default();
        let out = redact_log_line("Authorization: Bearer topsecret-token", &mut stats);
        let expected = format!("Authorization=\"<redacted len={}>\"", "Bearer topsecret-token".len());
        assert_eq!(out, expected);
        assert!(!out.contains("topsecret"));
        assert_eq!(stats.log_fields_redacted, 1);
    }

    #[test]
    fn quoted_values_with_escapes_roundtrip() {
        let mut stats = RedactStats::default();
        let line = r#"level=warn msg="say \"hi\" password=not-a-field" host=example.org"#;
        let out = redact_log_line(line, &mut stats);
        // `msg` is not sensitive → quote escapes are normalised but content kept.
        assert!(out.contains("msg=\"say \\\"hi\\\" password=not-a-field\""));
        // `host` is a host key → hashed.
        assert!(out.contains("host=<host:"));
        assert!(!out.contains("example.org"));
        assert_eq!(stats.log_fields_redacted, 1);
        assert_eq!(stats.log_lines_redacted, 0);
        // Fixpoint.
        let mut s2 = RedactStats::default();
        assert_eq!(redact_log_line(&out, &mut s2), out);
        assert_eq!(s2.log_fields_redacted, 0);
    }

    // ---- URL parser --------------------------------------------------------

    #[test]
    fn url_redaction_drops_userinfo_path_query_and_fragment() {
        let url = "https://user:pass@sub.example.com:8443/path?token=abc&x=1#frag";
        let out = redact_url(url).unwrap();
        assert!(out.starts_with("https://<host:"));
        assert!(is_host_placeholder(out.strip_prefix("https://").unwrap()));
        assert!(!out.contains("6fdjsxpl"));
        assert!(!out.contains("25us5utc"));
        assert!(!out.contains("PASSWORD"));
        assert!(!out.contains("SECRET"));
        assert!(!out.contains("pass"));
        assert!(!out.contains("abc"));
        assert!(!out.contains("example.com"));
        assert!(!out.contains("8443"));
        assert!(!out.contains("token"));
        assert!(!out.contains("path"));
        assert!(is_redacted_url_token(&out), "output must be recognised as already redacted");
        // Not a URL.
        assert!(redact_url("not a url").is_none());
        assert!(redact_url("://no-scheme").is_none());
        assert!(redact_url("http://").is_none());
    }

    #[test]
    fn strip_urls_preserves_trailing_punctuation_and_is_idempotent() {
        let mut stats = RedactStats::default();
        let text_in = "failed to fetch http://alice:hunter2@host.example/path?token=abc123, retrying";
        let out = strip_urls_in_text(text_in, &mut stats);
        assert_eq!(stats.url_redactions, 1);
        assert!(out.starts_with("failed to fetch http://<host:"));
        assert!(out.ends_with(">, retrying"));
        assert!(!out.contains("hunter2"));
        assert!(!out.contains("ehf2kpix"));
        assert!(!out.contains("PASSWORD"));
        assert!(!out.contains("abc123"));

        // Second pass: recognised as already redacted → no change, no new hit.
        let mut stats2 = RedactStats::default();
        let out2 = strip_urls_in_text(&out, &mut stats2);
        assert_eq!(out2, out);
        assert_eq!(stats2.url_redactions, 0);
        assert_eq!(stats2.already_placeholders, 1);
    }

    // ---- Whitelist rebuild -------------------------------------------------

    #[test]
    fn unknown_scalar_fields_are_dropped_and_counted() {
        let raw = json!({
            "app_version": "0.1.0",
            "some_internal_note": "do not export me",
            "nested": { "mode": "direct", "unlisted_field": 42 }
        });
        let (out, stats) = sanitize_diagnostic(&raw);
        assert_eq!(stats.dropped_fields, 2);
        let rendered = text(&out);
        assert!(!rendered.contains("some_internal_note"));
        assert!(!rendered.contains("do not export me"));
        assert!(!rendered.contains("unlisted_field"));
        assert!(rendered.contains("app_version"));
        assert!(rendered.contains("direct"));
    }

    #[test]
    fn self_check_reports_violations_with_field_path() {
        let bad = json!({
            "profiles": [{
                "nodes": [
                    { "name": "A" },
                    { "name": "B" },
                    { "name": "C", "password": "plaintext" }
                ]
            }],
            "logs": ["password=hunter2"]
        });
        let violations = self_check(&bad);
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations
            .iter()
            .any(|v| v.rule == "credential-not-redacted"
                && v.path == "profiles[0].nodes[2].password"));
        assert!(violations
            .iter()
            .any(|v| v.rule == "log-line-not-sanitized" && v.path == "logs[0]"));

        // sanitize_and_verify on the raw bundle succeeds and clears all violations.
        let (clean, _) = sanitize_and_verify(&bad).expect("sanitized bundle must pass");
        assert_no_leak(&clean, &["plaintext", "hunter2"]);
    }

    #[test]
    fn self_check_does_not_flag_sha256_values() {
        // A 64-char hex hash is legitimate output; a whole-bundle high-entropy
        // regex would have false-positived here — this engine must not.
        let ok = json!({
            "source_sha256": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            "final_sha256": "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            "nodes": [{ "name": "aGVsbG8td29ybGQtdGhpcy1pcy1hLW5vZGUtaWQ", "type": "ss" }]
        });
        assert!(self_check(&ok).is_empty());
    }

    #[test]
    fn non_string_credential_value_is_redacted_and_checked() {
        let raw = json!({ "token": 12345, "nodes": [{ "name": "n", "password": ["a", "b"] }] });
        let (out, stats) = sanitize_diagnostic(&raw);
        assert_eq!(stats.credential_fields, 2);
        assert!(self_check(&out).is_empty());
        assert_no_leak(&out, &["12345", "\"a\""]);
    }

    #[test]
    fn scalar_arrays_and_non_string_logs_are_not_passed_through() {
        let raw = json!({
            "tags": ["secret-tag", 7, true],
            "logs": ["level=info msg=ok", 42],
            "nested": { "vals": ["leak-me"] }
        });

        let (out, stats) = sanitize_diagnostic(&raw);
        assert_no_leak(&out, &["secret-tag", "leak-me"]);
        assert_eq!(stats.dropped_fields, 4, "3 in tags + 1 in nested.vals");
        assert_eq!(stats.log_lines_redacted, 1, "numeric log entry replaced");
        assert_eq!(out["tags"], json!([]));
        assert_eq!(out["nested"]["vals"], json!([]));
        assert!(out["logs"][0].as_str().unwrap().contains("level=info"));
        assert!(is_log_line_placeholder(out["logs"][1].as_str().unwrap()));
        assert!(self_check(&out).is_empty());
        assert!(sanitize_and_verify(&raw).is_ok());

        // The raw bundle itself is flagged: scalar arrays and non-string log entries.
        let violations = self_check(&raw);
        assert!(violations.iter().any(|v| v.rule == "raw-scalar-in-array"));
        assert!(violations.iter().any(|v| v.rule == "log-entry-not-string"));
        for v in &violations {
            assert!(!v.detail.contains("secret-tag"));
            assert!(!v.detail.contains("leak-me"));
        }
    }

    #[test]
    fn logs_as_object_is_replaced_wholesale() {
        let raw = json!({ "logs": { "a": "plaintext-log-value" } });
        let (out, stats) = sanitize_diagnostic(&raw);
        assert_eq!(stats.log_lines_redacted, 1);
        assert_no_leak(&out, &["plaintext-log-value"]);
        assert!(is_log_line_placeholder(out["logs"].as_str().unwrap()));
        assert!(self_check(&out).is_empty());

        let violations = self_check(&raw);
        assert!(violations.iter().any(|v| v.rule == "logs-not-array"));
    }

    #[test]
    fn self_check_details_never_echo_plaintext() {
        let raw = json!({
            "nodes": [{ "password": "SUPERSECRETVALUE", "server": "hidden.host.example" }]
        });
        let violations = self_check(&raw);
        assert!(!violations.is_empty());
        for v in &violations {
            assert!(!v.detail.contains("SUPERSECRETVALUE"));
            assert!(!v.detail.contains("hidden.host.example"));
        }
        assert!(violations.iter().any(|v| v.path == "nodes[0].password"));
        assert!(violations.iter().any(|v| v.path == "nodes[0].server"));
    }

    #[test]
    fn top_level_scalars_and_arrays_are_rejected() {
        // Scalar root: never passed through; whole value becomes a placeholder.
        let secret_root = json!("top-level freeform text with secret");
        let (out, stats) = sanitize_diagnostic(&secret_root);
        assert_eq!(stats.dropped_fields, 1);
        let placeholder = out.as_str().expect("placeholder string");
        assert!(is_log_line_placeholder(placeholder));
        assert!(!text(&out).contains("top-level freeform text with secret"));
        assert!(!text(&out).contains("freeform"));

        // Self-check flags any non-object root.
        let violations = self_check(&secret_root);
        assert_eq!(violations.len(), 1);
        assert_eq!(violations[0].rule, "root-not-object");
        assert_eq!(violations[0].path, "");
        assert!(!violations[0].detail.contains("freeform"));
        assert!(sanitize_and_verify(&secret_root).is_err());

        // Arrays at the root are rejected too: the whole value is replaced by a
        // terminal placeholder and the self-check flags the non-object root.
        let array_root = json!([1, "two", { "name": "n" }]);
        let (out2, stats2) = sanitize_diagnostic(&array_root);
        assert_eq!(stats2.dropped_fields, 1);
        let placeholder2 = out2.as_str().expect("placeholder string");
        assert!(is_log_line_placeholder(placeholder2));
        assert!(!text(&out2).contains("two"));
        let violations2 = self_check(&out2);
        assert_eq!(violations2.len(), 1);
        assert_eq!(violations2[0].rule, "root-not-object");
        assert!(sanitize_and_verify(&array_root).is_err());

        // The placeholder produced for a scalar root is itself not exportable.
        assert!(sanitize_and_verify(&out).is_err());
    }

    #[test]
    fn unknown_scalar_fields_are_flagged_by_self_check() {
        let raw = json!({
            "app_version": "0.1.0",
            "custom_field": "plain-scalar-text",
            "nested": { "other_unknown": 7 }
        });
        let violations = self_check(&raw);
        assert_eq!(violations.len(), 2, "{violations:?}");
        assert!(violations.iter().all(|v| v.rule == "unexpected-scalar-field"));
        assert!(violations.iter().any(|v| v.path == "custom_field"));
        assert!(violations.iter().any(|v| v.path == "nested.other_unknown"));
        for v in &violations {
            assert!(!v.detail.contains("plain-scalar-text"));
        }

        // After the whitelist rebuild both unknown fields are dropped.
        let (out, stats) = sanitize_diagnostic(&raw);
        assert_eq!(stats.dropped_fields, 2);
        assert!(self_check(&out).is_empty());
        assert!(sanitize_and_verify(&raw).is_ok());
    }
}
