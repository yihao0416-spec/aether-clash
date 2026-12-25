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
    /// Name suggested by `Content-Disposition`.
    pub suggested_name: Option<String>,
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
    let url = url.trim();
    if url.is_empty() {
        return Err(CoreError::InvalidInput("subscription url is empty".into()));
    }
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(CoreError::InvalidInput(
            "subscription url must start with http:// or https://".into(),
        ));
    }
    let headers = vec![
        ("User-Agent".to_string(), user_agent.to_string()),
        ("Accept".to_string(), "*/*".to_string()),
    ];
    let resp = getter
        .get(url, &headers, 12_000)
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
    let suggested_name = resp.header("profile-title").and_then(|title| {
        if let Some(encoded) = title.strip_prefix("base64:") {
            String::from_utf8(crate::profile::render::try_base64_decode(encoded)?).ok()
        } else {
            Some(title.to_owned())
        }
    }).and_then(|name| clean_profile_name(&name))
        .or_else(|| resp.header("content-disposition").and_then(parse_content_disposition_name)
            .and_then(|name| clean_profile_name(&name)))
        .or_else(|| url.split_once("://").and_then(|(_, rest)| rest.split('/').next())
            .and_then(|authority| authority.rsplit('@').next())
            .filter(|host| !host.is_empty()).map(str::to_owned));
    let etag = resp.header("etag").map(|s| s.to_string());
    Ok(FetchOutcome {
        body: resp.body,
        userinfo,
        suggested_name,
        etag,
    })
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
        let getter = MockGetter { headers: vec![], ..getter };
        let result = fetch_subscription(&getter, "https://example.com/private-token", DEFAULT_USER_AGENT).unwrap();
        assert_eq!(result.suggested_name.as_deref(), Some("example.com"));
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
        assert!(fetch_subscription(&g, "  https://x/sub  ", DEFAULT_USER_AGENT).is_ok());
    }
}
