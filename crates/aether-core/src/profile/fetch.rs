//! Subscription fetching (pure part): the HTTP transport is abstracted behind
//! [`HttpGetter`] (implemented in `aether-sys` on Windows via WinHTTP, or by a
//! mock in tests).

use crate::error::{CoreError, CoreResult};
use crate::profile::manager::{
    clean_profile_name, parse_content_disposition_name, SubscriptionUserinfo,
};

/// Plain HTTP response returned by a [`HttpGetter`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpGetResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpGetResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k.to_ascii_lowercase() == lower)
            .map(|(_, v)| v.as_str())
    }
}

/// Synchronous HTTP GET (HTTPS handled by the implementation).
pub trait HttpGetter: Send + Sync {
    fn get(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
    ) -> Result<HttpGetResponse, String>;
}

/// Result of a successful subscription fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchOutcome {
    pub body: Vec<u8>,
    pub userinfo: Option<SubscriptionUserinfo>,
    /// Name suggested by `profile-title`, `Content-Disposition`, or URL host fallback.
    pub suggested_name: Option<String>,
    /// `true` when `suggested_name` came only from the URL host fallback rather
    /// than an explicit `profile-title` or `Content-Disposition` header.
    pub suggested_name_is_fallback: bool,
    pub etag: Option<String>,
}

/// Default User-Agent used for subscription requests (most airports expect a
/// Clash-like UA to return Clash YAML instead of a raw node list).
pub const DEFAULT_USER_AGENT: &str = "clash.meta/1.19.35 aether-clash/0.1";

/// Fetch a subscription URL through `getter`.
pub fn fetch_subscription(
    getter: &dyn HttpGetter,
    url: &str,
    user_agent: &str,
) -> CoreResult<FetchOutcome> {
    let url = validate_subscription_url(url)?;
    let headers = vec![
        ("User-Agent".to_string(), user_agent.to_string()),
        ("Accept".to_string(), "*/*".to_string()),
    ];
    let resp = getter
        .get(&url, &headers, 12_000)
        .map_err(CoreError::InvalidInput)?;
    if resp.status != 200 {
        return Err(CoreError::InvalidInput(format!(
            "subscription fetch failed: HTTP {}",
            resp.status
        )));
    }
    if resp.body.is_empty() {
        return Err(CoreError::InvalidInput(
            "subscription fetch returned an empty body".into(),
        ));
    }
    let userinfo = resp
        .header("subscription-userinfo")
        .and_then(SubscriptionUserinfo::parse);
    let explicit_name = resp
        .header("profile-title")
        .and_then(|title| {
            if let Some(encoded) = title.strip_prefix("base64:") {
                String::from_utf8(crate::profile::render::try_base64_decode(encoded)?).ok()
            } else {
                Some(title.to_owned())
            }
        })
        .and_then(|name| clean_profile_name(&name))
        .or_else(|| {
            resp.header("content-disposition")
                .and_then(parse_content_disposition_name)
                .and_then(|name| clean_profile_name(&name))
        });
    let (suggested_name, suggested_name_is_fallback) = match explicit_name {
        Some(name) => (Some(name), false),
        None => {
            let fallback = fallback_host_name(&url);
            let is_fb = fallback.is_some();
            (fallback, is_fb)
        }
    };
    let etag = resp.header("etag").map(|s| s.to_string());
    Ok(FetchOutcome {
        body: resp.body,
        userinfo,
        suggested_name,
        suggested_name_is_fallback,
        etag,
    })
}

/// Validate and normalise a subscription URL (trimmed `http://` / `https://`
/// URL with a non-empty host authority). Shared by `save_profile` (so an invalid
/// URL is never persisted into a profile that then cannot be refreshed) and
/// `fetch_subscription`.
pub fn validate_subscription_url(url: &str) -> CoreResult<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err(CoreError::InvalidInput("subscription url is empty".into()));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(CoreError::InvalidInput(
            "subscription url must not contain whitespace or control characters".into(),
        ));
    }
    let (scheme, rest) = trimmed.split_once("://").ok_or_else(|| {
        CoreError::InvalidInput("subscription url must start with http:// or https://".into())
    })?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(CoreError::InvalidInput(
            "subscription url must start with http:// or https://".into(),
        ));
    }
    let authority = authority_of(rest);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let (host, port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let (inside, tail) = after_open.split_once(']').ok_or_else(|| {
            CoreError::InvalidInput("subscription url has an unclosed IPv6 host bracket".into())
        })?;
        let port = tail.strip_prefix(':').map(str::to_string);
        if !tail.is_empty() && tail.strip_prefix(':').is_none() {
            return Err(CoreError::InvalidInput(
                "subscription url host is invalid".into(),
            ));
        }
        (inside, port)
    } else {
        match host_port.split_once(':') {
            Some((h, p)) => (h, Some(p.to_string())),
            None => (host_port, None),
        }
    };
    if host.is_empty() {
        return Err(CoreError::InvalidInput(
            "subscription url must include a valid host".into(),
        ));
    }
    if let Some(p) = port {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) || p.parse::<u16>().is_err() {
            return Err(CoreError::InvalidInput(
                "subscription url has an invalid port".into(),
            ));
        }
    }
    Ok(trimmed.to_string())
}

/// Authority part of a URL's rest (after 'scheme://'): everything before the
/// first '/', '?' or '#'.
fn authority_of(rest: &str) -> &str {
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    &rest[..end]
}

/// Extract a safe host-only fallback name from a subscription URL.
///
/// The authority ends at the first `/`, `?` or `#` — URLs like
/// `https://example.com?token=secret` must never turn `?token=secret` into the
/// profile name. Credentials before `@` and `:port` are stripped as well.
pub fn fallback_host_name(url: &str) -> Option<String> {
    let rest = url.trim().split_once("://").map(|(_, r)| r)?;
    let authority = authority_of(rest);
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = if let Some(after_open) = host_port.strip_prefix('[') {
        after_open
            .split_once(']')
            .map(|(inside, _)| inside)
            .unwrap_or(after_open)
    } else if let Some((h, port)) = host_port.rsplit_once(':') {
        if !h.contains(':') && (port.is_empty() || port.bytes().all(|b| b.is_ascii_digit())) {
            h
        } else {
            host_port
        }
    } else {
        host_port
    };
    clean_profile_name(host)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockGetter {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
    }

    impl HttpGetter for MockGetter {
        fn get(
            &self,
            _url: &str,
            _headers: &[(String, String)],
            _timeout_ms: u32,
        ) -> Result<HttpGetResponse, String> {
            Ok(HttpGetResponse {
                status: self.status,
                headers: self.headers.clone(),
                body: self.body.clone(),
            })
        }
    }

    #[test]
    fn subscription_title_decodes_base64_and_preserves_unicode() {
        use base64::Engine;
        let encoded = base64::engine::general_purpose::STANDARD.encode("示例节点™");
        let getter = MockGetter {
            status: 200,
            headers: vec![("profile-title".into(), format!("base64:{encoded}"))],
            body: b"proxies: []".to_vec(),
        };
        let result = fetch_subscription(&getter, "https://example.com/private-token", DEFAULT_USER_AGENT).unwrap();
        assert_eq!(result.suggested_name.as_deref(), Some("示例节点™"));
        assert!(!result.suggested_name_is_fallback);
        let getter = MockGetter { headers: vec![], ..getter };
        let result = fetch_subscription(&getter, "https://example.com/private-token", DEFAULT_USER_AGENT).unwrap();
        assert_eq!(result.suggested_name.as_deref(), Some("example.com"));
        assert!(result.suggested_name_is_fallback);
    }

    #[test]
    fn fetch_parses_headers_and_body() {
        let g = MockGetter {
            status: 200,
            headers: vec![
                (
                    "Subscription-Userinfo".into(),
                    "upload=1; download=2; total=3; expire=4".into(),
                ),
                ("Content-Disposition".into(), "attachment; filename=\"My Sub\"".into()),
                ("ETag".into(), "\"abc\"".into()),
            ],
            body: b"proxies: []".to_vec(),
        };
        let out = fetch_subscription(&g, "https://example.com/sub", DEFAULT_USER_AGENT).unwrap();
        assert_eq!(out.body, b"proxies: []");
        assert_eq!(out.suggested_name.as_deref(), Some("My Sub"));
        assert!(!out.suggested_name_is_fallback);
        assert_eq!(out.etag.as_deref(), Some("\"abc\""));
        let ui = out.userinfo.unwrap();
        assert_eq!(ui.upload, Some(1));
        assert_eq!(ui.expire, Some(4));
    }

    #[test]
    fn non_200_and_empty_body_are_errors() {
        let g = MockGetter {
            status: 403,
            headers: vec![],
            body: b"forbidden".to_vec(),
        };
        assert!(fetch_subscription(&g, "https://x/sub", DEFAULT_USER_AGENT)
            .unwrap_err()
            .to_string()
            .contains("403"));

        let g = MockGetter {
            status: 200,
            headers: vec![],
            body: vec![],
        };
        assert!(fetch_subscription(&g, "https://x/sub", DEFAULT_USER_AGENT).is_err());
    }

    #[test]
    fn url_validation() {
        let g = MockGetter {
            status: 200,
            headers: vec![],
            body: b"x".to_vec(),
        };
        assert!(fetch_subscription(&g, "", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "ftp://x/sub", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "https://", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "https://?token=1", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "http://:8080/sub", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "https://sub.example.com:notaport/x", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "https://[::1/sub", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "http://exa mple.com/sub", DEFAULT_USER_AGENT).is_err());
        assert!(fetch_subscription(&g, "  https://x/sub  ", DEFAULT_USER_AGENT).is_ok());
    }

    #[test]
    fn fallback_name_strips_query_fragment_port_and_credentials() {
        let g = MockGetter {
            status: 200,
            headers: vec![],
            body: b"proxies: []".to_vec(),
        };
        for (url, expected) in [
            ("https://sub.example.com?token=secret123", "sub.example.com"),
            ("https://sub.example.com#frag-token", "sub.example.com"),
            ("https://sub.example.com:8443?token=abc", "sub.example.com"),
            ("https://user:pw@sub.example.com:443/sub?x=1#y", "sub.example.com"),
            ("http://[2001:db8::1]:8080?token=x", "2001:db8::1"),
            ("  https://Sub.Example.com/path  ", "Sub.Example.com"),
        ] {
            let out = fetch_subscription(&g, url, DEFAULT_USER_AGENT).unwrap();
            assert_eq!(out.suggested_name.as_deref(), Some(expected), "url={url}");
            assert!(out.suggested_name_is_fallback, "url={url}");
        }
        assert_eq!(fallback_host_name("https://?token=only"), None);
    }
}
