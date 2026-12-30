//! HTTPS subscription download via WinHTTP (Windows built-in, no TLS crate).
//!
//! All FFI for WinHTTP lives here. `aether-core::profile::fetch::HttpGetter` is
//! implemented by [`WinHttpGet`]; on non-Windows targets a stub returns an error.

/// Default body cap for subscription-style responses.
pub const MAX_SUBSCRIPTION_BODY: usize = 32 * 1024 * 1024;

/// Validate that `url` is a syntactically valid `http://` or `https://` URL
/// without leaking userinfo/query in error text.
pub fn validate_http_url(url: &str) -> Result<(), String> {
    split_url(url).map(|_| ())
}

/// Deterministic incompressible 64 KiB buffer for upload bandwidth tests.
#[cfg(windows)]
fn random_chunk_64k() -> &'static [u8] {
    static CHUNK: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    CHUNK
        .get_or_init(|| {
            let mut state: u64 = 0x9e37_79b9_7f4a_7c15;
            let mut buf = vec![0u8; 64 * 1024];
            for chunk in buf.chunks_exact_mut(8) {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                chunk.copy_from_slice(&state.to_le_bytes());
            }
            buf
        })
        .as_slice()
}

/// Split `http(s)://[userinfo@]host[:port][/path][?query][#fragment]` into
/// `(scheme_secure, connect_host, port, object_name)`.
///
/// - `connect_host` is suitable for `WinHttpConnect` (IPv6 literals keep their
///   square brackets, which WinHTTP requires to format the `Host` header).
/// - `object_name` always starts with `/`, keeps the query string when present
///   (even when there is no path, e.g. `http://host:8080?key=...`), and never
///   includes the `#fragment` (fragments are client-side only and must not be
///   sent to the server).
/// - Error messages never include the URL, userinfo, or query so credentials
///   cannot leak into logs or UI error banners.
fn split_url(url: &str) -> Result<(bool, String, u16, String), String> {
    let url = url.trim();
    if url.is_empty() {
        return Err("URL must not be empty".to_string());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("URL must not contain whitespace or control characters".to_string());
    }
    let (scheme, rest) = url
        .split_once(':')
        .ok_or_else(|| "URL must use the scheme://host form".to_string())?;
    let (secure, default_port) = if scheme.eq_ignore_ascii_case("http") {
        (false, 80)
    } else if scheme.eq_ignore_ascii_case("https") {
        (true, 443)
    } else {
        return Err("unsupported URL scheme (expected http or https)".to_string());
    };
    let after_slashes = rest
        .strip_prefix("//")
        .ok_or_else(|| "URL must use the scheme://host form".to_string())?;
    // Strip fragment before splitting authority/path so a '#fragment' without a
    // path is not mistaken for part of the host or port.
    let without_fragment = after_slashes
        .split_once('#')
        .map(|(before, _)| before)
        .unwrap_or(after_slashes);
    let auth_end = without_fragment
        .find(['/', '?'])
        .unwrap_or(without_fragment.len());
    let authority = &without_fragment[..auth_end];
    let tail = &without_fragment[auth_end..];
    let object_name = if tail.is_empty() {
        "/".to_string()
    } else if tail.starts_with('?') {
        format!("/{tail}")
    } else {
        tail.to_string()
    };

    // Ignore optional userinfo (user:pass@host); credentials belong in headers,
    // never in the host passed to WinHttpConnect.
    let host_port = match authority.rsplit_once('@') {
        Some((_, hp)) => hp,
        None => authority,
    };
    if host_port.is_empty() {
        return Err("missing host in URL".to_string());
    }

    let parse_port = |p: &str| -> Result<u16, String> {
        if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) {
            return Err("invalid port in URL (expected 1-65535)".to_string());
        }
        match p.parse::<u32>() {
            Ok(n) if (1..=65535).contains(&n) => Ok(n as u16),
            _ => Err("invalid port in URL (expected 1-65535)".to_string()),
        }
    };

    let (connect_host, port) = if let Some(bracket_rest) = host_port.strip_prefix('[') {
        let close = bracket_rest
            .find(']')
            .ok_or_else(|| "unterminated IPv6 literal in URL host".to_string())?;
        let inner = &bracket_rest[..close];
        inner
            .parse::<std::net::Ipv6Addr>()
            .map_err(|_| "invalid IPv6 address in URL host".to_string())?;
        let after = &bracket_rest[close + 1..];
        let port = if after.is_empty() {
            default_port
        } else if let Some(p) = after.strip_prefix(':') {
            parse_port(p)?
        } else {
            return Err("unexpected characters after IPv6 host in URL".to_string());
        };
        (format!("[{inner}]"), port)
    } else {
        if host_port.contains('[') || host_port.contains(']') {
            return Err("invalid bracket in URL host".to_string());
        }
        let (h, port) = match host_port.rsplit_once(':') {
            Some((h, p)) => {
                if h.contains(':') {
                    return Err("IPv6 addresses in URLs must be enclosed in brackets".to_string());
                }
                (h, parse_port(p)?)
            }
            None => (host_port, default_port),
        };
        if h.is_empty()
            || h.chars().any(|c| {
                c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '?' | '#' | '@')
            })
        {
            return Err("missing or invalid host in URL".to_string());
        }
        (h.to_string(), port)
    };

    Ok((secure, connect_host, port, object_name))
}

/// HTTP status, response headers, and body.
pub type HttpResult = Result<(u16, Vec<(String, String)>, Vec<u8>), String>;

#[derive(Clone, Copy)]
enum ProxyAccess<'a> {
    Automatic,
    Direct,
    Named(&'a str),
}

#[cfg(windows)]
mod imp {
    use super::{HttpResult, ProxyAccess};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;

    type HINTERNET = *mut core::ffi::c_void;
    type DWORD = u32;
    type BOOL = i32;
    type LPCWSTR = *const u16;

    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: DWORD = 4;
    const WINHTTP_ACCESS_TYPE_NO_PROXY: DWORD = 1;
    const WINHTTP_ACCESS_TYPE_NAMED_PROXY: DWORD = 3;
    const WINHTTP_FLAG_SECURE: DWORD = 0x0080_0000;
    const WINHTTP_QUERY_STATUS_CODE: DWORD = 19;
    const WINHTTP_QUERY_FLAG_NUMBER: DWORD = 0x2000_0000;
    const WINHTTP_QUERY_RAW_HEADERS_CRLF: DWORD = 22;
    const WINHTTP_OPTION_RESOLVE_TIMEOUT: DWORD = 2;
    const WINHTTP_OPTION_CONNECT_TIMEOUT: DWORD = 3;
    const WINHTTP_OPTION_RECEIVE_TIMEOUT: DWORD = 6;
    const WINHTTP_OPTION_SEND_TIMEOUT: DWORD = 5;

    #[link(name = "winhttp")]
    extern "system" {
        fn WinHttpOpen(
            agent: LPCWSTR,
            access_type: DWORD,
            proxy_name: LPCWSTR,
            proxy_bypass: LPCWSTR,
            flags: DWORD,
        ) -> HINTERNET;
        fn WinHttpConnect(
            session: HINTERNET,
            server_name: LPCWSTR,
            server_port: u16,
            reserved: DWORD,
        ) -> HINTERNET;
        fn WinHttpOpenRequest(
            connect: HINTERNET,
            verb: LPCWSTR,
            object_name: LPCWSTR,
            version: LPCWSTR,
            referrer: LPCWSTR,
            accept_types: *const LPCWSTR,
            flags: DWORD,
        ) -> HINTERNET;
        fn WinHttpSetOption(
            handle: HINTERNET,
            option: DWORD,
            buffer: *mut core::ffi::c_void,
            buffer_length: DWORD,
        ) -> BOOL;
        fn WinHttpAddRequestHeaders(
            request: HINTERNET,
            headers: LPCWSTR,
            headers_length: DWORD,
            modifiers: DWORD,
        ) -> BOOL;
        fn WinHttpSendRequest(
            request: HINTERNET,
            headers: LPCWSTR,
            headers_length: DWORD,
            optional: *mut core::ffi::c_void,
            optional_length: DWORD,
            total_length: DWORD,
            context: usize,
        ) -> BOOL;
        fn WinHttpReceiveResponse(request: HINTERNET, reserved: *mut core::ffi::c_void) -> BOOL;
        fn WinHttpQueryHeaders(
            request: HINTERNET,
            info_level: DWORD,
            name: LPCWSTR,
            buffer: *mut core::ffi::c_void,
            buffer_length: *mut DWORD,
            index: *mut DWORD,
        ) -> BOOL;
        fn WinHttpReadData(
            request: HINTERNET,
            buffer: *mut core::ffi::c_void,
            to_read: DWORD,
            read: *mut DWORD,
        ) -> BOOL;
        fn WinHttpWriteData(
            request: HINTERNET,
            buffer: *const core::ffi::c_void,
            to_write: DWORD,
            written: *mut DWORD,
        ) -> BOOL;
        fn WinHttpCloseHandle(handle: HINTERNET) -> BOOL;
        fn GetLastError() -> DWORD;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    pub(super) fn get(
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
        access: ProxyAccess<'_>,
        mut on_progress: Option<&mut dyn FnMut(u64, u64) -> bool>,
    ) -> HttpResult {
        let (secure, host, port, path) = super::split_url(url)?;
        let agent = wide("AetherClash/0.1");
        let session = match access {
            ProxyAccess::Named(p) => {
                let proxy_w = wide(p);
                unsafe {
                    WinHttpOpen(
                        agent.as_ptr(),
                        WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                        proxy_w.as_ptr(),
                        ptr::null(),
                        0,
                    )
                }
            }
            ProxyAccess::Automatic => unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            },
            ProxyAccess::Direct => unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            },
        };
        let session = if session.is_null() && matches!(access, ProxyAccess::Automatic) {
            // Fall back to direct connection when automatic proxy is unavailable.
            unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            }
        } else {
            session
        };
        if session.is_null() {
            return Err(format!("WinHttpOpen failed ({})", unsafe {
                GetLastError()
            }));
        }

        let result = (|| -> HttpResult {
            let t = timeout_ms;
            unsafe {
                WinHttpSetOption(
                    session,
                    WINHTTP_OPTION_RESOLVE_TIMEOUT,
                    (&t as *const u32) as *mut _,
                    4,
                );
                WinHttpSetOption(
                    session,
                    WINHTTP_OPTION_CONNECT_TIMEOUT,
                    (&t as *const u32) as *mut _,
                    4,
                );
                WinHttpSetOption(
                    session,
                    WINHTTP_OPTION_SEND_TIMEOUT,
                    (&t as *const u32) as *mut _,
                    4,
                );
                WinHttpSetOption(
                    session,
                    WINHTTP_OPTION_RECEIVE_TIMEOUT,
                    (&t as *const u32) as *mut _,
                    4,
                );
            }
            let host_w = wide(&host);
            let connect = unsafe { WinHttpConnect(session, host_w.as_ptr(), port, 0) };
            if connect.is_null() {
                return Err(format!("WinHttpConnect failed ({})", unsafe {
                    GetLastError()
                }));
            }
            let verb = wide("GET");
            let object = wide(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
            let request = unsafe {
                WinHttpOpenRequest(
                    connect,
                    verb.as_ptr(),
                    object.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                )
            };
            if request.is_null() {
                unsafe { WinHttpCloseHandle(connect) };
                return Err(format!("WinHttpOpenRequest failed ({})", unsafe {
                    GetLastError()
                }));
            }
            // Build the header block.
            let mut header_block = String::new();
            for (k, v) in headers {
                header_block.push_str(&format!("{k}: {v}\r\n"));
            }
            if !header_block.is_empty() {
                let hw = wide(&header_block);
                unsafe {
                    WinHttpAddRequestHeaders(
                        request,
                        hw.as_ptr(),
                        (hw.len() - 1) as DWORD,
                        0x2000_0000, // WINHTTP_ADDREQ_FLAG_ADD | REPLACE
                    );
                }
            }
            let sent =
                unsafe { WinHttpSendRequest(request, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) };
            if sent == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpSendRequest failed ({err})"));
            }
            let received = unsafe { WinHttpReceiveResponse(request, ptr::null_mut()) };
            if received == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpReceiveResponse failed ({err})"));
            }
            // Status code.
            let mut status: DWORD = 0;
            let mut status_len: DWORD = 4;
            unsafe {
                WinHttpQueryHeaders(
                    request,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    ptr::null(),
                    (&mut status as *mut DWORD).cast(),
                    &mut status_len,
                    ptr::null_mut(),
                );
            }
            // Raw headers (UTF-16 or UTF-8 depending on the response; WinHTTP
            // returns them as a NUL-terminated wide string).
            let mut headers_out: Vec<(String, String)> = Vec::new();
            let mut raw_len: DWORD = 0;
            unsafe {
                WinHttpQueryHeaders(
                    request,
                    WINHTTP_QUERY_RAW_HEADERS_CRLF,
                    ptr::null(),
                    ptr::null_mut(),
                    &mut raw_len,
                    ptr::null_mut(),
                );
            }
            if raw_len > 0 {
                let mut raw_buf = vec![0u8; raw_len as usize];
                let mut raw_len2 = raw_len;
                let ok = unsafe {
                    WinHttpQueryHeaders(
                        request,
                        WINHTTP_QUERY_RAW_HEADERS_CRLF,
                        ptr::null(),
                        raw_buf.as_mut_ptr().cast(),
                        &mut raw_len2,
                        ptr::null_mut(),
                    )
                };
                if ok != 0 {
                    let u16s: Vec<u16> = raw_buf
                        .chunks_exact(2)
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let text = String::from_utf16_lossy(&u16s);
                    for line in text.split("\r\n").skip(1) {
                        if let Some((k, v)) = line.split_once(':') {
                            headers_out.push((k.trim().to_string(), v.trim().to_string()));
                        }
                    }
                }
            }
            let total_bytes: u64 = headers_out
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                .and_then(|(_, v)| v.trim().parse::<u64>().ok())
                .unwrap_or(0);
            if let Some(cb) = on_progress.as_deref_mut() {
                if !cb(0, total_bytes) {
                    unsafe {
                        WinHttpCloseHandle(request);
                        WinHttpCloseHandle(connect);
                    }
                    return Err("download cancelled".to_string());
                }
            }
            // Body. Read errors and the size cap are hard errors: a truncated
            // subscription must never be reported as a successful download.
            let body_cap = max_body;
            let mut body = Vec::new();
            loop {
                let mut chunk = [0u8; 8192];
                let mut read: DWORD = 0;
                let ok = unsafe {
                    WinHttpReadData(
                        request,
                        chunk.as_mut_ptr().cast(),
                        chunk.len() as DWORD,
                        &mut read,
                    )
                };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    unsafe {
                        WinHttpCloseHandle(request);
                        WinHttpCloseHandle(connect);
                    }
                    return Err(format!("WinHttpReadData failed ({err})"));
                }
                if read == 0 {
                    break; // clean end of body
                }
                if body.len() + read as usize > body_cap {
                    unsafe {
                        WinHttpCloseHandle(request);
                        WinHttpCloseHandle(connect);
                    }
                    return Err(format!(
                        "response body exceeds the {body_cap} byte limit (download aborted)"
                    ));
                }
                body.extend_from_slice(&chunk[..read as usize]);
                if let Some(cb) = on_progress.as_deref_mut() {
                    if !cb(body.len() as u64, total_bytes) {
                        unsafe {
                            WinHttpCloseHandle(request);
                            WinHttpCloseHandle(connect);
                        }
                        return Err("download cancelled".to_string());
                    }
                }
            }
            unsafe {
                WinHttpCloseHandle(request);
                WinHttpCloseHandle(connect);
            }
            Ok((status as u16, headers_out, body))
        })();

        unsafe { WinHttpCloseHandle(session) };
        result
    }

    fn open_session(timeout_ms: u32, access: ProxyAccess<'_>) -> Result<HINTERNET, String> {
        let agent = wide("AetherClash/0.1");
        let session = match access {
            ProxyAccess::Named(p) => {
                let proxy_w = wide(p);
                unsafe {
                    WinHttpOpen(
                        agent.as_ptr(),
                        WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                        proxy_w.as_ptr(),
                        ptr::null(),
                        0,
                    )
                }
            }
            ProxyAccess::Automatic => unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            },
            ProxyAccess::Direct => unsafe {
                WinHttpOpen(
                    agent.as_ptr(),
                    WINHTTP_ACCESS_TYPE_NO_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            },
        };
        if session.is_null() {
            return Err(format!("WinHttpOpen failed ({})", unsafe {
                GetLastError()
            }));
        }
        let t = timeout_ms;
        unsafe {
            WinHttpSetOption(
                session,
                WINHTTP_OPTION_RESOLVE_TIMEOUT,
                (&t as *const u32) as *mut _,
                4,
            );
            WinHttpSetOption(
                session,
                WINHTTP_OPTION_CONNECT_TIMEOUT,
                (&t as *const u32) as *mut _,
                4,
            );
            WinHttpSetOption(
                session,
                WINHTTP_OPTION_SEND_TIMEOUT,
                (&t as *const u32) as *mut _,
                4,
            );
            WinHttpSetOption(
                session,
                WINHTTP_OPTION_RECEIVE_TIMEOUT,
                (&t as *const u32) as *mut _,
                4,
            );
        }
        Ok(session)
    }

    pub(super) fn stream_download_discard(
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_bytes: u64,
        access: ProxyAccess<'_>,
        cancel: &std::sync::atomic::AtomicBool,
        on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        use std::sync::atomic::Ordering;
        let (secure, host, port, path) = super::split_url(url)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok((0, 0));
        }
        let session = open_session(timeout_ms, access)?;
        let result = (|| -> Result<(u16, u64), String> {
            let host_w = wide(&host);
            let connect = unsafe { WinHttpConnect(session, host_w.as_ptr(), port, 0) };
            if connect.is_null() {
                return Err(format!("WinHttpConnect failed ({})", unsafe {
                    GetLastError()
                }));
            }
            let verb = wide("GET");
            let object = wide(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
            let request = unsafe {
                WinHttpOpenRequest(
                    connect,
                    verb.as_ptr(),
                    object.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                )
            };
            if request.is_null() {
                unsafe { WinHttpCloseHandle(connect) };
                return Err(format!("WinHttpOpenRequest failed ({})", unsafe {
                    GetLastError()
                }));
            }
            let mut header_block = String::new();
            for (k, v) in headers {
                header_block.push_str(&format!("{k}: {v}\r\n"));
            }
            if !header_block.is_empty() {
                let hw = wide(&header_block);
                unsafe {
                    WinHttpAddRequestHeaders(
                        request,
                        hw.as_ptr(),
                        (hw.len() - 1) as DWORD,
                        0x2000_0000,
                    );
                }
            }
            if cancel.load(Ordering::Relaxed) {
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Ok((0, 0));
            }
            let sent =
                unsafe { WinHttpSendRequest(request, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) };
            if sent == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpSendRequest failed ({err})"));
            }
            if cancel.load(Ordering::Relaxed) {
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Ok((0, 0));
            }
            let received = unsafe { WinHttpReceiveResponse(request, ptr::null_mut()) };
            if received == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpReceiveResponse failed ({err})"));
            }
            let mut status: DWORD = 0;
            let mut status_len: DWORD = 4;
            unsafe {
                WinHttpQueryHeaders(
                    request,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    ptr::null(),
                    (&mut status as *mut DWORD).cast(),
                    &mut status_len,
                    ptr::null_mut(),
                );
            }
            let mut buf = vec![0u8; 64 * 1024];
            let mut total_read: u64 = 0;
            while total_read < max_bytes {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let remaining = (max_bytes - total_read).min(buf.len() as u64) as DWORD;
                let mut read: DWORD = 0;
                let ok = unsafe {
                    WinHttpReadData(request, buf.as_mut_ptr().cast(), remaining, &mut read)
                };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    unsafe {
                        WinHttpCloseHandle(request);
                        WinHttpCloseHandle(connect);
                    }
                    if total_read > 0 && cancel.load(Ordering::Relaxed) {
                        return Ok((status as u16, total_read));
                    }
                    return Err(format!("WinHttpReadData failed ({err})"));
                }
                if read == 0 {
                    break;
                }
                total_read += u64::from(read);
                if !on_chunk(u64::from(read)) {
                    break;
                }
            }
            unsafe {
                WinHttpCloseHandle(request);
                WinHttpCloseHandle(connect);
            }
            Ok((status as u16, total_read))
        })();
        unsafe { WinHttpCloseHandle(session) };
        result
    }

    pub(super) fn stream_upload_random(
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        payload_bytes: u32,
        access: ProxyAccess<'_>,
        cancel: &std::sync::atomic::AtomicBool,
        on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        use std::sync::atomic::Ordering;
        let (secure, host, port, path) = super::split_url(url)?;
        if cancel.load(Ordering::Relaxed) {
            return Ok((0, 0));
        }
        let session = open_session(timeout_ms, access)?;
        let result = (|| -> Result<(u16, u64), String> {
            let host_w = wide(&host);
            let connect = unsafe { WinHttpConnect(session, host_w.as_ptr(), port, 0) };
            if connect.is_null() {
                return Err(format!("WinHttpConnect failed ({})", unsafe {
                    GetLastError()
                }));
            }
            let verb = wide("POST");
            let object = wide(&path);
            let flags = if secure { WINHTTP_FLAG_SECURE } else { 0 };
            let request = unsafe {
                WinHttpOpenRequest(
                    connect,
                    verb.as_ptr(),
                    object.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    flags,
                )
            };
            if request.is_null() {
                unsafe { WinHttpCloseHandle(connect) };
                return Err(format!("WinHttpOpenRequest failed ({})", unsafe {
                    GetLastError()
                }));
            }
            let mut has_ct = false;
            let mut header_block = String::new();
            for (k, v) in headers {
                if k.eq_ignore_ascii_case("content-type") {
                    has_ct = true;
                }
                header_block.push_str(&format!("{k}: {v}\r\n"));
            }
            if !has_ct {
                header_block.push_str("Content-Type: application/octet-stream\r\n");
            }
            let hw = wide(&header_block);
            unsafe {
                WinHttpAddRequestHeaders(
                    request,
                    hw.as_ptr(),
                    (hw.len() - 1) as DWORD,
                    0x2000_0000,
                );
            }
            if cancel.load(Ordering::Relaxed) {
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Ok((0, 0));
            }
            let sent_req = unsafe {
                WinHttpSendRequest(request, ptr::null(), 0, ptr::null_mut(), 0, payload_bytes, 0)
            };
            if sent_req == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpSendRequest failed ({err})"));
            }
            let chunk = super::random_chunk_64k();
            let mut total_sent: u64 = 0;
            let target = u64::from(payload_bytes);
            let mut aborted = false;
            while total_sent < target {
                if cancel.load(Ordering::Relaxed) {
                    aborted = true;
                    break;
                }
                let to_write = (target - total_sent).min(chunk.len() as u64) as DWORD;
                let mut written: DWORD = 0;
                let ok = unsafe {
                    WinHttpWriteData(
                        request,
                        chunk.as_ptr().cast(),
                        to_write,
                        &mut written,
                    )
                };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    unsafe {
                        WinHttpCloseHandle(request);
                        WinHttpCloseHandle(connect);
                    }
                    if total_sent > 0 && cancel.load(Ordering::Relaxed) {
                        return Ok((0, total_sent));
                    }
                    return Err(format!("WinHttpWriteData failed ({err})"));
                }
                if written == 0 {
                    break;
                }
                total_sent += u64::from(written);
                if !on_chunk(u64::from(written)) {
                    aborted = true;
                    break;
                }
            }
            if aborted || cancel.load(Ordering::Relaxed) || total_sent < target {
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Ok((0, total_sent));
            }
            let received = unsafe { WinHttpReceiveResponse(request, ptr::null_mut()) };
            if received == 0 {
                let err = unsafe { GetLastError() };
                unsafe {
                    WinHttpCloseHandle(request);
                    WinHttpCloseHandle(connect);
                }
                return Err(format!("WinHttpReceiveResponse failed ({err})"));
            }
            let mut status: DWORD = 0;
            let mut status_len: DWORD = 4;
            unsafe {
                WinHttpQueryHeaders(
                    request,
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    ptr::null(),
                    (&mut status as *mut DWORD).cast(),
                    &mut status_len,
                    ptr::null_mut(),
                );
            }
            // Drain up to 4 KiB of response so keep-alive/server closes cleanly.
            let mut drain = [0u8; 4096];
            let mut read: DWORD = 0;
            let _ = unsafe {
                WinHttpReadData(
                    request,
                    drain.as_mut_ptr().cast(),
                    drain.len() as DWORD,
                    &mut read,
                )
            };
            unsafe {
                WinHttpCloseHandle(request);
                WinHttpCloseHandle(connect);
            }
            Ok((status as u16, total_sent))
        })();
        unsafe { WinHttpCloseHandle(session) };
        result
    }
}

#[cfg(not(windows))]
mod imp {
    use super::{HttpResult, ProxyAccess};

    pub(super) fn get(
        _url: &str,
        _headers: &[(String, String)],
        _timeout_ms: u32,
        _max_body: usize,
        _access: ProxyAccess<'_>,
        _on_progress: Option<&mut dyn FnMut(u64, u64) -> bool>,
    ) -> HttpResult {
        Err(crate::SysError::Unsupported("HTTP getter (WinHTTP)").to_string())
    }

    pub(super) fn stream_download_discard(
        _url: &str,
        _headers: &[(String, String)],
        _timeout_ms: u32,
        _max_bytes: u64,
        _access: ProxyAccess<'_>,
        _cancel: &std::sync::atomic::AtomicBool,
        _on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        Err(crate::SysError::Unsupported("HTTP streaming download (WinHTTP)").to_string())
    }

    pub(super) fn stream_upload_random(
        _url: &str,
        _headers: &[(String, String)],
        _timeout_ms: u32,
        _payload_bytes: u32,
        _access: ProxyAccess<'_>,
        _cancel: &std::sync::atomic::AtomicBool,
        _on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        Err(crate::SysError::Unsupported("HTTP streaming upload (WinHTTP)").to_string())
    }
}

/// WinHTTP-backed `HttpGetter` (see `aether-core::profile::fetch`).
pub struct WinHttpGet;

impl WinHttpGet {
    pub fn get_raw(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
    ) -> HttpResult {
        self.get_raw_capped(url, headers, timeout_ms, MAX_SUBSCRIPTION_BODY)
    }

    /// Like [`Self::get_raw`] with an explicit response-body cap (kernel
    /// release archives are larger than the 32 MiB subscription limit).
    pub fn get_raw_capped(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
    ) -> HttpResult {
        self.get_raw_capped_via(url, headers, timeout_ms, max_body, None)
    }

    /// Like [`Self::get_raw_capped`], bypassing the system proxy (`NO_PROXY`).
    pub fn get_raw_direct_capped(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
    ) -> HttpResult {
        imp::get(url, headers, timeout_ms, max_body, ProxyAccess::Direct, None)
    }

    /// Like [`Self::get_raw_capped`], but through an explicit HTTP proxy
    /// (`host:port`). `None` behaves exactly like [`Self::get_raw_capped`].
    pub fn get_raw_capped_via(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
        proxy: Option<&str>,
    ) -> HttpResult {
        let access = proxy.map_or(ProxyAccess::Automatic, ProxyAccess::Named);
        imp::get(url, headers, timeout_ms, max_body, access, None)
    }

    /// Streaming download with chunk-level progress callback. Returning `false`
    /// from `on_progress` cancels the download.
    pub fn get_raw_with_progress(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_body: usize,
        proxy: Option<&str>,
        on_progress: &mut dyn FnMut(u64, u64) -> bool,
    ) -> HttpResult {
        let access = proxy.map_or(ProxyAccess::Automatic, ProxyAccess::Named);
        imp::get(url, headers, timeout_ms, max_body, access, Some(on_progress))
    }

    /// Streaming download that discards every chunk immediately (zero body
    /// allocation in RAM) for bandwidth tests. Uses explicit `proxy` when
    /// provided, otherwise connects directly (never inherits system proxy).
    pub fn stream_download_discard(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        max_bytes: u64,
        proxy: Option<&str>,
        cancel: &std::sync::atomic::AtomicBool,
        on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        let access = proxy.map_or(ProxyAccess::Direct, ProxyAccess::Named);
        imp::stream_download_discard(url, headers, timeout_ms, max_bytes, access, cancel, on_chunk)
    }

    /// Streaming `POST` upload of incompressible pseudo-random bytes for
    /// upload bandwidth tests. Uses explicit `proxy` when provided, otherwise
    /// connects directly (never inherits system proxy).
    pub fn stream_upload_random(
        &self,
        url: &str,
        headers: &[(String, String)],
        timeout_ms: u32,
        payload_bytes: u32,
        proxy: Option<&str>,
        cancel: &std::sync::atomic::AtomicBool,
        on_chunk: &mut dyn FnMut(u64) -> bool,
    ) -> Result<(u16, u64), String> {
        let access = proxy.map_or(ProxyAccess::Direct, ProxyAccess::Named);
        imp::stream_upload_random(
            url,
            headers,
            timeout_ms,
            payload_bytes,
            access,
            cancel,
            on_chunk,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::split_url;

    #[test]
    fn split_url_handles_query_without_path_and_strips_fragment() {
        let (secure, host, port, obj) =
            split_url("http://localhost:8080?key=topsecret1#frag?x=1").unwrap();
        assert!(!secure);
        assert_eq!(host, "localhost");
        assert_eq!(port, 8080);
        assert_eq!(obj, "/?key=topsecret1");

        let (_, host, port, obj) = split_url("HTTPS://Example.COM?token=abc#sec").unwrap();
        assert_eq!(host, "Example.COM");
        assert_eq!(port, 443);
        assert_eq!(obj, "/?token=abc");

        let (secure, host, port, obj) = split_url("http://example.com#frag").unwrap();
        assert!(!secure);
        assert_eq!(host, "example.com");
        assert_eq!(port, 80);
        assert_eq!(obj, "/");

        let (_, _, _, obj) = split_url("http://example.com/sub/path?q=1#top").unwrap();
        assert_eq!(obj, "/sub/path?q=1");
    }

    #[test]
    fn split_url_handles_ipv6_with_and_without_port() {
        let (secure, host, port, obj) = split_url("http://[::1]?key=v#frag").unwrap();
        assert!(!secure);
        assert_eq!(host, "[::1]");
        assert_eq!(port, 80);
        assert_eq!(obj, "/?key=v");

        let (secure, host, port, obj) = split_url("https://[2001:db8::1]:8443/a?b=c#d").unwrap();
        assert!(secure);
        assert_eq!(host, "[2001:db8::1]");
        assert_eq!(port, 8443);
        assert_eq!(obj, "/a?b=c");

        let (_, host, port, _) = split_url("https://[::ffff:127.0.0.1]").unwrap();
        assert_eq!(host, "[::ffff:127.0.0.1]");
        assert_eq!(port, 443);
    }

    #[test]
    fn split_url_strips_userinfo_and_rejects_bad_ports_and_brackets() {
        let (_, host, port, _) = split_url("http://user:pw12345@localhost:8080/x").unwrap();
        assert_eq!(host, "localhost");
        assert_eq!(port, 8080);

        for bad in [
            "http://localhost:0/",
            "http://localhost:65536/",
            "http://localhost:abc/",
            "http://localhost:/",
            "http://localhost:+80/",
            "http://localhost:80:90/",
            "http://[::1",
            "http://[not-ip]/",
            "http://[::1]extra/",
            "http://[::1]:/",
            "http://::1/",
            "http://a[b]/",
            "ftp://localhost:21/",
            "file:///C:/x",
            "http:///nohost",
            "http://user@/",
            "http://exa mple.com/",
            "not a url",
            "",
        ] {
            assert!(split_url(bad).is_err(), "expected error for {bad}");
        }
    }

    #[test]
    fn split_url_errors_never_leak_url_credentials_or_query() {
        for bad in [
            "ftp://user:pw12345@localhost:badport/sub?token=topsecret",
            "http://localhost:99999/?key=topsecret&token=abc",
            "http://[bad::zz]:8080/?token=topsecret",
            "http://user:pw12345@/?token=topsecret",
            "gopher://pw12345-host/",
        ] {
            let err = split_url(bad).unwrap_err();
            for needle in ["pw12345", "topsecret", "token=", "key="] {
                assert!(!err.contains(needle), "error leaked '{needle}': {err}");
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn winhttp_loopback_sends_query_without_fragment_over_ipv4_and_ipv6() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::thread;
        use std::time::Duration;

        fn serve_once(listener: TcpListener) -> mpsc::Receiver<String> {
            let (tx, rx) = mpsc::channel();
            thread::spawn(move || {
                if let Ok((mut stream, _)) = listener.accept() {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut buf = [0u8; 4096];
                    let mut req = Vec::new();
                    loop {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                req.extend_from_slice(&buf[..n]);
                                if req.windows(4).any(|w| w == b"\r\n\r\n") {
                                    break;
                                }
                            }
                        }
                    }
                    let first_line = String::from_utf8_lossy(&req)
                        .lines()
                        .next()
                        .unwrap_or("")
                        .to_string();
                    let _ = tx.send(first_line);
                    let body = b"pong";
                    let head = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes());
                    let _ = stream.write_all(body);
                }
            });
            rx
        }

        let getter = crate::WinHttpGet;

        let v4 = TcpListener::bind("127.0.0.1:0").unwrap();
        let p4 = v4.local_addr().unwrap().port();
        let rx4 = serve_once(v4);
        let (status, _, body) = getter
            .get_raw_direct_capped(
                &format!("http://127.0.0.1:{p4}?key=tok_abc123#frag"),
                &[],
                5_000,
                1024,
            )
            .unwrap();
        assert_eq!(status, 200);
        assert_eq!(body, b"pong");
        let line4 = rx4.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(line4, "GET /?key=tok_abc123 HTTP/1.1");

        if let Ok(v6) = TcpListener::bind("[::1]:0") {
            let p6 = v6.local_addr().unwrap().port();
            let rx6 = serve_once(v6);
            let (status, _, body) = getter
                .get_raw_direct_capped(
                    &format!("http://[::1]:{p6}/sub?token=t1#frag"),
                    &[],
                    5_000,
                    1024,
                )
                .unwrap();
            assert_eq!(status, 200);
            assert_eq!(body, b"pong");
            let line6 = rx6.recv_timeout(Duration::from_secs(5)).unwrap();
            assert_eq!(line6, "GET /sub?token=t1 HTTP/1.1");
        }

        let v4b = TcpListener::bind("127.0.0.1:0").unwrap();
        let p4b = v4b.local_addr().unwrap().port();
        let rx4b = serve_once(v4b);
        let (_, _, _) = getter
            .get_raw_direct_capped(
                &format!("http://127.0.0.1:{p4b}#onlyfrag"),
                &[],
                5_000,
                1024,
            )
            .unwrap();
        assert_eq!(
            rx4b.recv_timeout(Duration::from_secs(5)).unwrap(),
            "GET / HTTP/1.1"
        );
    }

    #[cfg(windows)]
    #[test]
    fn winhttp_loopback_stream_download_and_upload() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;
        use std::time::Duration;

        let getter = crate::WinHttpGet;
        let cancel = AtomicBool::new(false);

        // 1) Streaming download capped by max_bytes.
        let dl_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let dl_port = dl_listener.local_addr().unwrap().port();
        let dl_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = dl_listener.accept() {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
                let mut req = [0u8; 1024];
                let _ = stream.read(&mut req);
                let payload = vec![b'A'; 128 * 1024];
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(&payload);
            }
        });
        let mut dl_seen = 0u64;
        let (status, got) = getter
            .stream_download_discard(
                &format!("http://127.0.0.1:{dl_port}/__down"),
                &[],
                5_000,
                96 * 1024,
                None,
                &cancel,
                &mut |n| {
                    dl_seen += n;
                    true
                },
            )
            .unwrap();
        let _ = dl_handle.join();
        assert_eq!(status, 200);
        assert_eq!(got, 96 * 1024);
        assert_eq!(dl_seen, got);

        // 2) Streaming upload of incompressible random bytes.
        let ul_listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let ul_port = ul_listener.local_addr().unwrap().port();
        let expected_ul = 150 * 1024usize;
        let ul_handle = std::thread::spawn(move || -> (usize, usize) {
            let (mut stream, _) = ul_listener.accept().unwrap();
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut data = Vec::new();
            let mut buf = [0u8; 8192];
            let mut header_end = None;
            let mut content_len = 0usize;
            loop {
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                data.extend_from_slice(&buf[..n]);
                if header_end.is_none() {
                    if let Some(pos) = data.windows(4).position(|w| w == b"\r\n\r\n") {
                        header_end = Some(pos + 4);
                        let head = String::from_utf8_lossy(&data[..pos]);
                        for line in head.lines() {
                            if let Some((k, v)) = line.split_once(':') {
                                if k.eq_ignore_ascii_case("content-length") {
                                    content_len = v.trim().parse().unwrap_or(0);
                                }
                            }
                        }
                    }
                }
                if let Some(start) = header_end {
                    if data.len() - start >= content_len {
                        break;
                    }
                }
            }
            let start = header_end.unwrap_or(data.len());
            let body = &data[start..];
            let nonzero = body.iter().filter(|&&b| b != 0).count();
            let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok");
            (body.len(), nonzero)
        });
        let mut ul_seen = 0u64;
        let (status, sent) = getter
            .stream_upload_random(
                &format!("http://127.0.0.1:{ul_port}/__up"),
                &[],
                5_000,
                expected_ul as u32,
                None,
                &cancel,
                &mut |n| {
                    ul_seen += n;
                    true
                },
            )
            .unwrap();
        let (recv_len, nonzero) = ul_handle.join().unwrap();
        assert_eq!(status, 200);
        assert_eq!(sent, expected_ul as u64);
        assert_eq!(ul_seen, sent);
        assert_eq!(recv_len, expected_ul);
        assert!(nonzero > expected_ul / 2, "upload payload must be incompressible random data");
    }
}
