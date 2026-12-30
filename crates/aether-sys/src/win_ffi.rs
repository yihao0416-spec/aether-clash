//! Minimal Win32 FFI used by `aether-sys` on Windows.
//!
//! **All `unsafe` in this crate lives here** (and only for these thin wrappers).
//! Everything is hand-declared with `#[link]` to avoid pulling in a large
//! bindings crate and to keep the executable small.
//!
//! Covered APIs:
//! * Registry (`advapi32`): open/create/query/set/delete values, close key.
//! * WinINet (`wininet`): `InternetSetOptionW` (`SETTINGS_CHANGED`, `REFRESH`).
//! * Kernel (`kernel32`): named-pipe client (`CreateFileW`/`ReadFile`/`WriteFile`
//!   /`WaitNamedPipeW`), `CloseHandle`, `OpenProcess`/`TerminateProcess`,
//!   `GetLastError`.
//! * Clipboard (`user32` + `kernel32`): `CF_UNICODETEXT` for "复制代理地址".
//!
//! The Service Control Manager calls (`CreateServiceW` / `ChangeServiceConfigW`
//! / …) deliberately do **not** live here: registering the privileged helper is
//! `aether-service`'s own job, in its own `platform` module.

#![allow(non_snake_case, non_camel_case_types, dead_code)]

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

pub type HKEY = *mut core::ffi::c_void;
pub type HANDLE = *mut core::ffi::c_void;
pub type DWORD = u32;
pub type BOOL = i32;
pub type LONG = i32;
pub type LPCWSTR = *const u16;

pub const HKEY_CURRENT_USER: HKEY = 0x8000_0001u32 as usize as HKEY;

pub const KEY_READ: DWORD = 0x20019;
pub const KEY_WRITE: DWORD = 0x20006;

pub const REG_SZ: DWORD = 1;
pub const REG_DWORD: DWORD = 4;

pub const ERROR_SUCCESS: LONG = 0;
pub const ERROR_FILE_NOT_FOUND: LONG = 2;
pub const ERROR_MORE_DATA: LONG = 234;

pub const INTERNET_OPTION_REFRESH: DWORD = 37;
pub const INTERNET_OPTION_SETTINGS_CHANGED: DWORD = 39;

pub const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;

pub const GENERIC_READ: DWORD = 0x8000_0000;
pub const GENERIC_WRITE: DWORD = 0x4000_0000;
pub const OPEN_EXISTING: DWORD = 3;
pub const FILE_ATTRIBUTE_NORMAL: DWORD = 0x80;
pub const PROCESS_TERMINATE: DWORD = 0x0001;

#[link(name = "advapi32")]
extern "system" {
    pub fn RegOpenKeyExW(
        hkey: HKEY,
        sub_key: LPCWSTR,
        options: DWORD,
        sam_desired: DWORD,
        result: *mut HKEY,
    ) -> LONG;
    pub fn RegCreateKeyExW(
        hkey: HKEY,
        sub_key: LPCWSTR,
        reserved: DWORD,
        class: LPCWSTR,
        options: DWORD,
        sam_desired: DWORD,
        security_attributes: *mut core::ffi::c_void,
        result: *mut HKEY,
        disposition: *mut DWORD,
    ) -> LONG;
    pub fn RegQueryValueExW(
        hkey: HKEY,
        value_name: LPCWSTR,
        reserved: *mut DWORD,
        value_type: *mut DWORD,
        data: *mut u8,
        data_size: *mut DWORD,
    ) -> LONG;
    pub fn RegSetValueExW(
        hkey: HKEY,
        value_name: LPCWSTR,
        reserved: DWORD,
        value_type: DWORD,
        data: *const u8,
        data_size: DWORD,
    ) -> LONG;
    pub fn RegDeleteValueW(hkey: HKEY, value_name: LPCWSTR) -> LONG;
    pub fn RegCloseKey(hkey: HKEY) -> LONG;
}

#[link(name = "wininet")]
extern "system" {
    pub fn InternetSetOptionW(
        h_internet: *mut core::ffi::c_void,
        option: DWORD,
        buffer: *mut core::ffi::c_void,
        buffer_length: DWORD,
    ) -> BOOL;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GetLastError() -> DWORD;
    pub fn CloseHandle(h_object: HANDLE) -> BOOL;
    pub fn CreateFileW(
        file_name: LPCWSTR,
        desired_access: DWORD,
        share_mode: DWORD,
        security_attributes: *mut core::ffi::c_void,
        creation_disposition: DWORD,
        flags_and_attributes: DWORD,
        template_file: HANDLE,
    ) -> HANDLE;
    pub fn ReadFile(
        file: HANDLE,
        buffer: *mut u8,
        bytes_to_read: DWORD,
        bytes_read: *mut DWORD,
        overlapped: *mut core::ffi::c_void,
    ) -> BOOL;
    pub fn WriteFile(
        file: HANDLE,
        buffer: *const u8,
        bytes_to_write: DWORD,
        bytes_written: *mut DWORD,
        overlapped: *mut core::ffi::c_void,
    ) -> BOOL;
    pub fn WaitNamedPipeW(named_pipe_name: LPCWSTR, timeout: DWORD) -> BOOL;
    pub fn OpenProcess(
        desired_access: DWORD,
        inherit_handle: BOOL,
        process_id: DWORD,
    ) -> HANDLE;
    pub fn TerminateProcess(h_process: HANDLE, exit_code: u32) -> BOOL;
    pub fn WaitForSingleObject(h_handle: HANDLE, milliseconds: DWORD) -> DWORD;
    pub fn GetCurrentProcessId() -> DWORD;
    pub fn QueryFullProcessImageNameW(process: HANDLE, flags: DWORD, name: *mut u16, size: *mut DWORD) -> BOOL;
    pub fn GetCurrentProcess() -> HANDLE;
    pub fn GetExitCodeProcess(h_process: HANDLE, exit_code: *mut DWORD) -> BOOL;
    pub fn LocalFree(ptr: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    pub fn K32GetProcessMemoryInfo(
        process: HANDLE,
        counters: *mut PROCESS_MEMORY_COUNTERS,
        cb: DWORD,
    ) -> BOOL;
    pub fn GetLocalTime(lp_system_time: *mut SYSTEMTIME);
}

// ---------------------------------------------------------------------------
// Clipboard (user32 / kernel32) — "复制代理地址" from the tray menu.
// ---------------------------------------------------------------------------

pub const CF_UNICODETEXT: DWORD = 13;
pub const GMEM_MOVEABLE: DWORD = 0x0002;

#[link(name = "user32")]
extern "system" {
    pub fn OpenClipboard(hwnd: *mut core::ffi::c_void) -> BOOL;
    pub fn CloseClipboard() -> BOOL;
    pub fn EmptyClipboard() -> BOOL;
    pub fn SetClipboardData(format: DWORD, data: HANDLE) -> HANDLE;
    pub fn EnumWindows(
        callback: Option<unsafe extern "system" fn(HANDLE, isize) -> BOOL>,
        lparam: isize,
    ) -> BOOL;
    pub fn GetWindowThreadProcessId(hwnd: HANDLE, process_id: *mut DWORD) -> DWORD;
    pub fn IsWindowVisible(hwnd: HANDLE) -> BOOL;
    pub fn GetDesktopWindow() -> HANDLE;
}

#[link(name = "kernel32")]
extern "system" {
    pub fn GlobalAlloc(flags: DWORD, bytes: usize) -> HANDLE;
    pub fn GlobalLock(mem: HANDLE) -> *mut core::ffi::c_void;
    pub fn GlobalUnlock(mem: HANDLE) -> BOOL;
    pub fn GlobalFree(mem: HANDLE) -> HANDLE;
}

/// Windows of this process found by [`own_window_handle`].
struct OwnWindows {
    visible: HANDLE,
    any: HANDLE,
}

impl OwnWindows {
    // Raw pointers have no `Default`, so "no window found yet" is spelled out.
    fn empty() -> Self {
        OwnWindows {
            visible: std::ptr::null_mut(),
            any: std::ptr::null_mut(),
        }
    }
}

unsafe extern "system" fn collect_own_window(hwnd: HANDLE, lparam: isize) -> BOOL {
    let found = lparam as *mut OwnWindows;
    if found.is_null() {
        return 0;
    }
    // The crate denies `unsafe_op_in_unsafe_fn`: every unsafe operation has to
    // sit in its own block, even inside an `unsafe fn`.
    unsafe {
        let mut pid: DWORD = 0;
        GetWindowThreadProcessId(hwnd, &mut pid);
        if pid != GetCurrentProcessId() {
            return 1; // another process: keep looking
        }
        let found = &mut *found;
        if found.any.is_null() {
            found.any = hwnd;
        }
        if IsWindowVisible(hwnd) != 0 {
            found.visible = hwnd;
            return 0; // a visible window of ours is the best owner: stop
        }
    }
    1
}

/// A window handle to open the clipboard with.
///
/// `OpenClipboard(NULL)` makes `EmptyClipboard` leave the clipboard **without
/// an owner**, and `SetClipboardData` then fails — so the handle has to be a
/// real window. This runs on a worker thread (tray action), which owns no
/// window of its own: take one of this process' top-level windows (visible
/// first), and only fall back to the desktop window when there is none.
pub fn own_window_handle() -> HANDLE {
    let mut found = OwnWindows::empty();
    unsafe {
        EnumWindows(Some(collect_own_window), &mut found as *mut OwnWindows as isize);
        if !found.visible.is_null() {
            return found.visible;
        }
        if !found.any.is_null() {
            return found.any;
        }
        GetDesktopWindow()
    }
}

/// Replace the clipboard contents with `text` (UTF-16, `CF_UNICODETEXT`).
///
/// The buffer is `GMEM_MOVEABLE`, which is what the clipboard expects: once
/// `SetClipboardData` succeeds the OS owns it and it must **not** be freed.
pub fn set_clipboard_text(text: &str) -> Result<(), String> {
    let wide: Vec<u16> = OsStr::new(text).encode_wide().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * std::mem::size_of::<u16>();
    unsafe {
        let owner = own_window_handle();
        if owner.is_null() {
            return Err("no window handle to open the clipboard with".to_string());
        }
        // Retry briefly: another process can hold the clipboard open for a
        // moment (clipboard managers do this constantly).
        let mut opened = false;
        for _ in 0..10 {
            if OpenClipboard(owner) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        if !opened {
            return Err(format!("OpenClipboard failed ({})", GetLastError()));
        }
        let result = (|| {
            if EmptyClipboard() == 0 {
                return Err(format!("EmptyClipboard failed ({})", GetLastError()));
            }
            let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
            if mem.is_null() {
                return Err(format!("GlobalAlloc failed ({})", GetLastError()));
            }
            let dst = GlobalLock(mem);
            if dst.is_null() {
                GlobalFree(mem);
                return Err(format!("GlobalLock failed ({})", GetLastError()));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst as *mut u8, bytes);
            GlobalUnlock(mem);
            if SetClipboardData(CF_UNICODETEXT, mem).is_null() {
                let err = GetLastError();
                GlobalFree(mem);
                return Err(format!("SetClipboardData failed ({err})"));
            }
            Ok(())
        })();
        CloseClipboard();
        result
    }
}

/// `SYSTEMTIME` (minwinbase.h) — local wall-clock fields, used only for the
/// "today" bucket of the traffic statistics.
#[repr(C)]
#[derive(Default, Clone, Copy)]
pub struct SYSTEMTIME {
    pub year: u16,
    pub month: u16,
    pub day_of_week: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub milliseconds: u16,
}

/// Local calendar date as `YYYY-MM-DD` (`GetLocalTime` — the traffic "today"
/// bucket must roll over at local midnight, not at UTC midnight).
pub fn local_date_string() -> String {
    let mut st = SYSTEMTIME::default();
    unsafe { GetLocalTime(&mut st) };
    format!("{:04}-{:02}-{:02}", st.year, st.month, st.day)
}

/// `PROCESS_MEMORY_COUNTERS` (psapi.h). `cb` must be set to the struct size.
#[repr(C)]
#[derive(Default)]
pub struct PROCESS_MEMORY_COUNTERS {
    pub cb: DWORD,
    pub page_fault_count: DWORD,
    pub peak_working_set_size: usize,
    pub working_set_size: usize,
    pub quota_peak_paged_pool_usage: usize,
    pub quota_paged_pool_usage: usize,
    pub quota_peak_non_paged_pool_usage: usize,
    pub quota_non_paged_pool_usage: usize,
    pub pagefile_usage: usize,
    pub peak_pagefile_usage: usize,
}

pub const PROCESS_QUERY_INFORMATION: DWORD = 0x0400;
pub const PROCESS_VM_READ: DWORD = 0x0010;

// ---------------------------------------------------------------------------
// Network adapters (iphlpapi) — used to find the real LAN IPv4 when the
// default route points at a virtual adapter (Clash/mihomo TUN fake-ip).
// ---------------------------------------------------------------------------

pub const ERROR_BUFFER_OVERFLOW: LONG = 111;

/// `IF_TYPE_ETHERNET_CSMACD` (wired) / `IF_TYPE_IEEE80211` (Wi-Fi).
pub const IF_TYPE_ETHERNET_CSMACD: u32 = 6;
pub const IF_TYPE_IEEE80211: u32 = 71;
/// `IF_TYPE_SOFTWARE_LOOPBACK`.
pub const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;

const MAX_ADAPTER_NAME_LENGTH: usize = 256;
const MAX_ADAPTER_DESCRIPTION_LENGTH: usize = 128;
const MAX_ADAPTER_ADDRESS_LENGTH: usize = 8;

/// `IP_ADDR_STRING` (iptypes.h): a NUL-terminated dotted-quad string plus the
/// link to the next address of the same adapter.
#[repr(C)]
pub struct IP_ADDR_STRING {
    pub next: *mut IP_ADDR_STRING,
    /// `IP_ADDRESS_STRING` = `char[16]`.
    pub ip_address: [u8; 16],
    /// `IP_ADDRESS_STRING` = `char[16]`.
    pub ip_mask: [u8; 16],
    /// `ULONG` (32-bit on Windows, LLP64).
    pub context: DWORD,
}

/// `IP_ADAPTER_INFO` (iptypes.h). `time_t` is 64-bit on x86_64 Windows.
#[repr(C)]
pub struct IP_ADAPTER_INFO {
    pub next: *mut IP_ADAPTER_INFO,
    pub combo_index: DWORD,
    /// `char[MAX_ADAPTER_NAME_LENGTH + 4]`.
    pub adapter_name: [u8; MAX_ADAPTER_NAME_LENGTH + 4],
    /// `char[MAX_ADAPTER_DESCRIPTION_LENGTH + 4]`.
    pub description: [u8; MAX_ADAPTER_DESCRIPTION_LENGTH + 4],
    pub address_length: u32,
    /// `BYTE[MAX_ADAPTER_ADDRESS_LENGTH]`.
    pub address: [u8; MAX_ADAPTER_ADDRESS_LENGTH],
    pub index: DWORD,
    /// `UINT` (`IFTYPE`).
    pub adapter_type: u32,
    /// `UINT`.
    pub dhcp_enabled: u32,
    pub current_ip_address: *mut IP_ADDR_STRING,
    pub ip_address_list: IP_ADDR_STRING,
    pub gateway_list: IP_ADDR_STRING,
    pub dhcp_server: IP_ADDR_STRING,
    /// `BOOL HaveWins` — sits between `DhcpServer` and `PrimaryWinsServer` in
    /// the SDK header; leaving it out shifts every later field by 4 bytes.
    pub have_wins: BOOL,
    pub primary_wins_server: IP_ADDR_STRING,
    pub secondary_wins_server: IP_ADDR_STRING,
    pub lease_obtained: i64,
    pub lease_expires: i64,
}

#[link(name = "iphlpapi")]
extern "system" {
    pub fn GetAdaptersInfo(adapter_info: *mut IP_ADAPTER_INFO, size_pointer: *mut DWORD) -> DWORD;
    fn ConvertInterfaceIndexToLuid(interface_index: DWORD, interface_luid: *mut u64) -> DWORD;
    fn ConvertInterfaceLuidToAlias(
        interface_luid: *const u64,
        interface_alias: *mut u16,
        length: usize,
    ) -> DWORD;
    fn GetExtendedTcpTable(
        table: *mut core::ffi::c_void,
        size: *mut DWORD,
        order: BOOL,
        address_family: DWORD,
        table_class: i32,
        reserved: DWORD,
    ) -> DWORD;
}

pub fn system_connections() -> Result<Vec<crate::SystemConnection>, String> {
    let ipv4 = established_tcp_connections(2, 6);
    let ipv6 = established_tcp_connections(23, 14);
    match (ipv4, ipv6) {
        (Ok(mut ipv4), Ok(ipv6)) => {
            ipv4.extend(ipv6);
            Ok(ipv4)
        }
        (Ok(rows), Err(_)) | (Err(_), Ok(rows)) => Ok(rows),
        (Err(ipv4), Err(ipv6)) => Err(format!("读取 Windows TCP 连接失败（IPv4 {ipv4}，IPv6 {ipv6}）")),
    }
}

fn established_tcp_connections(family: u32, row_words: usize) -> Result<Vec<crate::SystemConnection>, u32> {
    const TCP_TABLE_OWNER_PID_CONNECTIONS: i32 = 4;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let mut buffer: Vec<u32> = Vec::new();
    let mut size = 0;
    for _ in 0..4 {
        let pointer = if buffer.is_empty() { std::ptr::null_mut() } else { buffer.as_mut_ptr().cast() };
        let status = unsafe {
            GetExtendedTcpTable(pointer, &mut size, 1, family, TCP_TABLE_OWNER_PID_CONNECTIONS, 0)
        };
        match status {
            0 => {
                let Some((&count, rows)) = buffer.split_first() else { return Ok(Vec::new()) };
                return Ok(rows.chunks_exact(row_words).take(count as usize).filter_map(tcp_connection).collect());
            }
            ERROR_INSUFFICIENT_BUFFER if size <= 32 * 1024 * 1024 => {
                buffer.resize((size as usize).div_ceil(4), 0);
                size = (buffer.len() * 4) as u32;
            }
            error => return Err(error),
        }
    }
    Err(ERROR_INSUFFICIENT_BUFFER)
}

fn tcp_connection(row: &[u32]) -> Option<crate::SystemConnection> {
    use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

    const ESTABLISHED: u32 = 5;
    let port = |word| u16::from_be(word as u16);
    let ipv6 = |words: &[u32]| {
        let mut bytes = [0; 16];
        for (octets, word) in bytes.chunks_exact_mut(4).zip(words) {
            octets.copy_from_slice(&word.to_ne_bytes());
        }
        IpAddr::V6(Ipv6Addr::from(bytes))
    };
    let (local_ip, local_port, remote_ip, remote_port, process_id) = match row {
        [ESTABLISHED, local, local_port, remote, remote_port, pid] => (
            IpAddr::V4(Ipv4Addr::from(local.to_ne_bytes())), *local_port,
            IpAddr::V4(Ipv4Addr::from(remote.to_ne_bytes())), *remote_port, *pid,
        ),
        [local @ .., _remote_scope, remote_port, ESTABLISHED, pid] if row.len() == 14 => (
            ipv6(&local[..4]), local[5], ipv6(&local[6..10]), *remote_port, *pid,
        ),
        _ => return None,
    };
    Some(crate::SystemConnection {
        local_ip, local_port: port(local_port), remote_ip, remote_port: port(remote_port), process_id,
        process_name: process_name(process_id), protocol: "TCP".into(), source: "Windows TCP".into(),
    })
}

fn process_name(process_id: u32) -> Option<String> {
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, process_id) };
    if handle.is_null() { return None; }
    let mut buffer = [0u16; 1024];
    let mut length = buffer.len() as DWORD;
    let success = unsafe { QueryFullProcessImageNameW(handle, 0, buffer.as_mut_ptr(), &mut length) };
    unsafe { CloseHandle(handle) };
    if success == 0 { return None; }
    Some(String::from_utf16_lossy(&buffer[..length as usize]).rsplit(['\\', '/']).next().unwrap_or_default().to_owned())
}

#[cfg(test)]
mod connection_tests {
    use super::*;

    #[test]
    fn parses_tcp4_and_tcp6_byte_order_and_skips_closed_rows() {
        let local = u32::from_ne_bytes([127, 0, 0, 1]);
        let row = [5, local, u16::to_be(5000) as u32, local, u16::to_be(443) as u32, 123];
        let connection = tcp_connection(&row).unwrap();
        assert_eq!(connection.local_ip.to_string(), "127.0.0.1");
        assert_eq!(connection.local_port, 5000);
        assert_eq!(connection.remote_port, 443);
        let mut ipv6 = [0u32; 14];
        ipv6[3] = u32::from_ne_bytes([0, 0, 0, 1]);
        ipv6[5] = u16::to_be(6000) as u32;
        ipv6[9] = u32::from_ne_bytes([0, 0, 0, 1]);
        ipv6[11] = u16::to_be(8443) as u32;
        ipv6[12] = 5;
        ipv6[13] = 321;
        let connection = tcp_connection(&ipv6).unwrap();
        assert_eq!(connection.local_ip.to_string(), "::1");
        assert_eq!(connection.remote_ip.to_string(), "::1");
        assert_eq!(connection.local_port, 6000);
        assert_eq!(connection.remote_port, 8443);
        assert!(tcp_connection(&[2, 0, 0, 0, 0, 0]).is_none());
    }

    #[test]
    fn windows_snapshot_detects_a_real_established_loopback_connection() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = std::net::TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let (_server, _) = listener.accept().unwrap();
        let connections = system_connections().unwrap();
        assert!(connections.iter().any(|connection| connection.process_id == std::process::id()
            && connection.local_port == client.local_addr().unwrap().port()
            && connection.remote_port == listener.local_addr().unwrap().port()));
    }
}

pub fn flclash_profile_metadata(path: &std::path::Path) -> Result<Vec<crate::VpnProfileMetadata>, String> {
    type Open = unsafe extern "C" fn(*const u8, *mut *mut core::ffi::c_void, i32, *const u8) -> i32;
    type Prepare = unsafe extern "C" fn(*mut core::ffi::c_void, *const u8, i32, *mut *mut core::ffi::c_void, *mut *const u8) -> i32;
    type Step = unsafe extern "C" fn(*mut core::ffi::c_void) -> i32;
    type Text = unsafe extern "C" fn(*mut core::ffi::c_void, i32) -> *const std::ffi::c_char;
    type Release = unsafe extern "C" fn(*mut core::ffi::c_void) -> i32;
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryExW(path: *const u16, file: HANDLE, flags: u32) -> HANDLE;
        fn GetProcAddress(module: HANDLE, name: *const u8) -> *mut core::ffi::c_void;
        fn FreeLibrary(module: HANDLE) -> i32;
    }
    unsafe fn procedure(module: HANDLE, name: &[u8]) -> Result<*mut core::ffi::c_void, String> {
        let address = unsafe { GetProcAddress(module, name.as_ptr()) };
        if address.is_null() { Err("Windows SQLite 接口不可用".into()) } else { Ok(address) }
    }
    unsafe {
        let module = LoadLibraryExW(wide("winsqlite3.dll").as_ptr(), std::ptr::null_mut(), 0x800);
        if module.is_null() { return Err("无法加载 Windows SQLite 组件".into()); }
        let result = (|| {
            let open: Open = std::mem::transmute(procedure(module, b"sqlite3_open_v2\0")?);
            let prepare: Prepare = std::mem::transmute(procedure(module, b"sqlite3_prepare_v2\0")?);
            let step: Step = std::mem::transmute(procedure(module, b"sqlite3_step\0")?);
            let text: Text = std::mem::transmute(procedure(module, b"sqlite3_column_text\0")?);
            let finalize: Release = std::mem::transmute(procedure(module, b"sqlite3_finalize\0")?);
            let close: Release = std::mem::transmute(procedure(module, b"sqlite3_close\0")?);
            let path = std::ffi::CString::new(path.to_string_lossy().as_bytes()).map_err(|_| "无效数据库路径")?;
            let mut database = std::ptr::null_mut();
            let status = open(path.as_ptr().cast(), &mut database, 1, std::ptr::null());
            if status != 0 {
                if !database.is_null() { close(database); }
                return Err("无法只读打开 FlClash 配置资料".into());
            }
            let result = (|| {
                let query_with_url = b"SELECT CAST(id AS TEXT), label, CAST(last_update_date AS TEXT), subscription_info, url FROM profiles LIMIT 1024\0";
                let query_legacy = b"SELECT CAST(id AS TEXT), label, CAST(last_update_date AS TEXT), subscription_info FROM profiles LIMIT 1024\0";
                let mut statement = std::ptr::null_mut();
                let has_url_col = if prepare(database, query_with_url.as_ptr(), -1, &mut statement, std::ptr::null_mut()) == 0 {
                    true
                } else if prepare(database, query_legacy.as_ptr(), -1, &mut statement, std::ptr::null_mut()) == 0 {
                    false
                } else {
                    return Err("无法读取 FlClash 配置资料".into());
                };
                let mut rows = Vec::new();
                let result = loop {
                    match step(statement) {
                        100 => {
                            let column = |index| {
                                let value = text(statement, index);
                                if value.is_null() { None } else { Some(std::ffi::CStr::from_ptr(value).to_string_lossy().into_owned()) }
                            };
                            let mut userinfo: Option<aether_core::profile::SubscriptionUserinfo> = column(3)
                                .and_then(|json| serde_json::from_str(&json).ok());
                            if let Some(info) = &mut userinfo {
                                if info.expire == Some(0) { info.expire = None; }
                            }
                            let url = if has_url_col {
                                column(4)
                                    .map(|s| s.trim().to_string())
                                    .filter(|s| !s.is_empty())
                            } else {
                                None
                            };
                            rows.push(crate::VpnProfileMetadata {
                                id: column(0).unwrap_or_default(),
                                name: column(1).unwrap_or_default(),
                                url,
                                updated_at: column(2).and_then(|number| number.parse().ok()),
                                userinfo,
                            });
                        }
                        101 => break Ok(rows),
                        _ => break Err("读取 FlClash 配置资料时数据库忙或不可用".into()),
                    }
                };
                finalize(statement);
                result
            })();
            close(database);
            result
        })();
        FreeLibrary(module);
        result
    }
}

/// Parse a NUL-terminated ASCII dotted-quad (`char[16]`).
fn parse_ascii_ipv4(buf: &[u8; 16]) -> Option<std::net::Ipv4Addr> {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    std::str::from_utf8(&buf[..end]).ok()?.trim().parse().ok()
}

// The layout below is hand-declared FFI: pin it against the Windows SDK
// (`iptypes.h`) so a missing / misordered field cannot silently misalign the
// walk. Offsets are for 64-bit Windows (LLP64: 8-byte pointers and `time_t`).
#[cfg(all(test, target_pointer_width = "64"))]
mod layout_tests {
    use super::*;

    #[test]
    fn ip_addr_string_matches_the_sdk() {
        assert_eq!(std::mem::size_of::<IP_ADDR_STRING>(), 48);
        assert_eq!(std::mem::offset_of!(IP_ADDR_STRING, next), 0);
        assert_eq!(std::mem::offset_of!(IP_ADDR_STRING, ip_address), 8);
        assert_eq!(std::mem::offset_of!(IP_ADDR_STRING, ip_mask), 24);
        assert_eq!(std::mem::offset_of!(IP_ADDR_STRING, context), 40);
    }

    #[test]
    fn ip_adapter_info_matches_the_sdk() {
        assert_eq!(std::mem::size_of::<IP_ADAPTER_INFO>(), 704);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, adapter_name), 12);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, description), 272);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, address_length), 404);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, address), 408);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, index), 416);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, adapter_type), 420);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, dhcp_enabled), 424);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, current_ip_address), 432);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, ip_address_list), 440);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, gateway_list), 488);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, dhcp_server), 536);
        // `BOOL HaveWins` + 4 bytes of padding before the next pointer-aligned field.
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, have_wins), 584);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, primary_wins_server), 592);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, secondary_wins_server), 640);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, lease_obtained), 688);
        assert_eq!(std::mem::offset_of!(IP_ADAPTER_INFO, lease_expires), 696);
    }
}

/// One IPv4 row from `GetAdaptersInfo`, including its adapter index and
/// whether the adapter carries a non-virtual IPv4 default gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdapterInfoRow {
    pub index: u32,
    pub adapter_type: u32,
    pub ipv4: std::net::Ipv4Addr,
    pub has_real_gateway: bool,
}

fn is_virtual_gateway(ip: std::net::Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    (a == 198 && (b == 18 || b == 19))
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
}

/// Enumerate IPv4 addresses of non-loopback adapters together with their
/// interface index and default-gateway flag.
pub fn adapter_ipv4_rows() -> Vec<AdapterInfoRow> {
    let mut out: Vec<AdapterInfoRow> = Vec::new();
    let mut size: DWORD = 0;
    // First call only reports the required buffer size.
    let rc = unsafe { GetAdaptersInfo(std::ptr::null_mut(), &mut size) };
    if rc != ERROR_BUFFER_OVERFLOW as DWORD || size == 0 {
        return out;
    }
    // The struct contains pointers, so the buffer must be pointer-aligned:
    // allocate `u64` words (8-byte aligned) instead of raw bytes.
    let mut buf: Vec<u64> = vec![0u64; (size as usize).div_ceil(8)];
    let head = buf.as_mut_ptr() as *mut IP_ADAPTER_INFO;
    let rc = unsafe { GetAdaptersInfo(head, &mut size) };
    if rc != ERROR_SUCCESS as DWORD {
        return out;
    }
    // Bounded walks: the lists are kernel-owned and must never be able to
    // spin this loop forever if the layout ever surprises us.
    let mut adapter = head;
    let mut adapters = 0usize;
    while !adapter.is_null() && adapters < 64 {
        adapters += 1;
        let info = unsafe { &*adapter };
        if info.adapter_type != IF_TYPE_SOFTWARE_LOOPBACK {
            let mut has_real_gateway = false;
            let mut gw: *const IP_ADDR_STRING = &info.gateway_list;
            let mut gw_hops = 0usize;
            while !gw.is_null() && gw_hops < 16 {
                gw_hops += 1;
                let entry = unsafe { &*gw };
                if let Some(ip) = parse_ascii_ipv4(&entry.ip_address) {
                    if !ip.is_loopback() && !ip.is_unspecified() && !is_virtual_gateway(ip) {
                        has_real_gateway = true;
                        break;
                    }
                }
                gw = entry.next;
            }
            let mut node: *const IP_ADDR_STRING = &info.ip_address_list;
            let mut hops = 0usize;
            while !node.is_null() && hops < 16 {
                hops += 1;
                let entry = unsafe { &*node };
                if let Some(ip) = parse_ascii_ipv4(&entry.ip_address) {
                    out.push(AdapterInfoRow {
                        index: info.index,
                        adapter_type: info.adapter_type,
                        ipv4: ip,
                        has_real_gateway,
                    });
                }
                node = entry.next;
            }
        }
        adapter = info.next;
    }
    out
}

/// `(adapter type, IPv4)` for every address of every non-loopback adapter, in
/// adapter order. Empty when the enumeration is unavailable.
pub fn adapter_ipv4_addresses() -> Vec<(u32, std::net::Ipv4Addr)> {
    adapter_ipv4_rows()
        .into_iter()
        .map(|row| (row.adapter_type, row.ipv4))
        .collect()
}

/// Resolve a Windows network interface alias (e.g. `WLAN`, `以太网`) from its
/// `IfIndex` via `ConvertInterfaceIndexToLuid` + `ConvertInterfaceLuidToAlias`.
pub fn interface_alias_by_index(index: u32) -> Option<String> {
    let mut luid: u64 = 0;
    let rc = unsafe { ConvertInterfaceIndexToLuid(index, &mut luid) };
    if rc != ERROR_SUCCESS as DWORD {
        return None;
    }
    let mut buf = [0u16; 257];
    let rc = unsafe { ConvertInterfaceLuidToAlias(&luid, buf.as_mut_ptr(), buf.len()) };
    if rc != ERROR_SUCCESS as DWORD {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let alias = String::from_utf16_lossy(&buf[..len]);
    let trimmed = alias.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

/// Working-set (RSS) of a process in bytes. `pid = None` → the current process.
pub fn process_working_set_bytes(pid: Option<u32>) -> Option<u64> {
    unsafe {
        let handle = match pid {
            None => GetCurrentProcess(),
            Some(p) => {
                let h = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, p);
                if h.is_null() {
                    return None;
                }
                h
            }
        };
        let mut counters = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as DWORD,
            ..Default::default()
        };
        let ok = K32GetProcessMemoryInfo(handle, &mut counters, counters.cb);
        if pid.is_some() {
            CloseHandle(handle);
        }
        if ok == 0 {
            None
        } else {
            Some(counters.working_set_size as u64)
        }
    }
}

pub const PROCESS_QUERY_LIMITED_INFORMATION: DWORD = 0x1000;

// Security / token / SID (advapi32).
pub const TOKEN_QUERY: DWORD = 0x0008;
pub const TOKEN_USER_CLASS: DWORD = 1;
pub const SDDL_REVISION_1: DWORD = 1;
pub const DACL_SECURITY_INFORMATION: DWORD = 0x0000_0004;
pub const SE_FILE_OBJECT: DWORD = 1;

#[link(name = "advapi32")]
extern "system" {
    pub fn OpenProcessToken(process: HANDLE, access: DWORD, token: *mut HANDLE) -> BOOL;
    pub fn GetTokenInformation(
        token: HANDLE,
        info_class: DWORD,
        info: *mut core::ffi::c_void,
        len: DWORD,
        ret_len: *mut DWORD,
    ) -> BOOL;
    pub fn ConvertSidToStringSidW(sid: *mut core::ffi::c_void, out: *mut *mut u16) -> BOOL;
    pub fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        sddl: LPCWSTR,
        revision: DWORD,
        descriptor: *mut *mut core::ffi::c_void,
        size: *mut DWORD,
    ) -> BOOL;
    pub fn GetSecurityDescriptorDacl(
        descriptor: *mut core::ffi::c_void,
        dacl_present: *mut BOOL,
        dacl: *mut *mut core::ffi::c_void,
        dacl_defaulted: *mut BOOL,
    ) -> BOOL;
    pub fn SetNamedSecurityInfoW(
        object_name: *mut u16,
        object_type: DWORD,
        security_info: DWORD,
        sid_owner: *mut core::ffi::c_void,
        sid_group: *mut core::ffi::c_void,
        dacl: *mut core::ffi::c_void,
        sacl: *mut core::ffi::c_void,
    ) -> DWORD;
}

/// `shell32!ShellExecuteExW` — used to launch the helper elevated (UAC).
pub const SEE_MASK_NOCLOSEPROCESS: DWORD = 0x0000_0040;
pub const SEE_MASK_FLAG_NO_UI: DWORD = 0x0000_0400;
pub const SW_HIDE: i32 = 0;

#[repr(C)]
pub struct SHELLEXECUTEINFOW {
    pub cb_size: DWORD,
    pub f_mask: DWORD,
    pub hwnd: *mut core::ffi::c_void,
    pub lp_verb: LPCWSTR,
    pub lp_file: LPCWSTR,
    pub lp_parameters: LPCWSTR,
    pub lp_directory: LPCWSTR,
    pub n_show: i32,
    pub h_inst_app: *mut core::ffi::c_void,
    pub lp_id_list: *mut core::ffi::c_void,
    pub lp_class: LPCWSTR,
    pub hkey_class: HKEY,
    pub dw_hot_key: DWORD,
    pub h_icon_or_monitor: HANDLE,
    pub h_process: HANDLE,
}

#[link(name = "shell32")]
extern "system" {
    pub fn ShellExecuteExW(info: *mut SHELLEXECUTEINFOW) -> BOOL;
}

/// `bcrypt!BCryptGenRandom` — OS CSPRNG for the per-session controller secret.
pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: DWORD = 0x0000_0002;

#[link(name = "bcrypt")]
extern "system" {
    pub fn BCryptGenRandom(
        algorithm: *mut core::ffi::c_void,
        buffer: *mut u8,
        len: DWORD,
        flags: DWORD,
    ) -> LONG;
}

/// NUL-terminated UTF-16 string for Win32 `LPCWSTR` arguments.
pub fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Decode a NUL-terminated UTF-16 buffer into a Rust `String`.
pub fn from_wide_until_nul(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// 32 cryptographically random bytes from the OS CSPRNG (`BCryptGenRandom`).
/// Returns `None` if the RNG call fails (caller must not fall back to weak entropy).
pub fn random_bytes_32() -> Option<[u8; 32]> {
    let mut buf = [0u8; 32];
    let status = unsafe {
        BCryptGenRandom(
            std::ptr::null_mut(),
            buf.as_mut_ptr(),
            32,
            BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        )
    };
    if status == 0 {
        Some(buf)
    } else {
        None
    }
}

/// Current process user SID as a string (`S-1-5-21-...`).
pub fn current_user_sid_string() -> Option<String> {
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut needed: DWORD = 0;
        GetTokenInformation(token, TOKEN_USER_CLASS, std::ptr::null_mut(), 0, &mut needed);
        if needed == 0 {
            CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TOKEN_USER_CLASS,
            buf.as_mut_ptr().cast(),
            needed,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        // TOKEN_USER starts with SID_AND_ATTRIBUTES { PSID Sid; DWORD Attributes; }
        // The SID pointer is the first pointer-sized field of the buffer. The
        // buffer is only 1-byte aligned, so read the pointer unaligned.
        let sid_ptr = std::ptr::read_unaligned(buf.as_ptr() as *const *mut core::ffi::c_void);
        let mut sid_str: *mut u16 = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid_ptr, &mut sid_str) == 0 || sid_str.is_null() {
            return None;
        }
        let mut len = 0usize;
        while *sid_str.add(len) != 0 {
            len += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(sid_str, len));
        LocalFree(sid_str as *mut core::ffi::c_void);
        Some(s)
    }
}

/// Restrict a directory's DACL to SYSTEM + the given user SID (+ Administrators),
/// with inheritance disabled. `sid` must be a valid `S-1-...` string.
pub fn restrict_dir_dacl(path: &std::path::Path, sid: &str) -> Result<(), String> {
    // Protected DACL (P) — no inherited ACEs from the parent.
    let sddl = format!("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;FA;;;{sid})");
    let sddl_w = wide(&sddl);
    unsafe {
        let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl_w.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(format!(
                "ConvertStringSecurityDescriptorToSecurityDescriptorW failed ({})",
                GetLastError()
            ));
        }
        let mut present: BOOL = 0;
        let mut dacl: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut defaulted: BOOL = 0;
        let ok = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted);
        if ok == 0 || present == 0 {
            LocalFree(sd);
            return Err("GetSecurityDescriptorDacl failed".to_string());
        }
        let mut path_w: Vec<u16> = OsStr::new(path)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let rc = SetNamedSecurityInfoW(
            path_w.as_mut_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            dacl,
            std::ptr::null_mut(),
        );
        LocalFree(sd);
        if rc != 0 {
            return Err(format!("SetNamedSecurityInfoW failed ({rc})"));
        }
    }
    Ok(())
}

/// `ShellExecuteExW` with `lp_verb = "runas"` failed because the user declined
/// the UAC prompt (or the policy blocks elevation): `ERROR_CANCELLED`.
pub const ERROR_CANCELLED: DWORD = 1223;

/// Outcome of an elevated launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElevatedRun {
    /// The elevated process ran and exited with this code.
    Exited(u32),
    /// The user dismissed the UAC prompt — nothing was executed.
    Declined,
    /// The elevated process ran but did not exit within the timeout.
    TimedOut,
}

/// Run `file args...` elevated via UAC (`runas`) and wait for it to exit.
///
/// Distinguishes "the user cancelled the prompt" ([`ElevatedRun::Declined`])
/// from a real launch failure, so callers never report a cancelled
/// authorisation as a broken installation.
pub fn run_elevated_and_wait(file: &str, args: &str) -> Result<ElevatedRun, String> {
    let verb = wide("runas");
    let file_w = wide(file);
    let args_w = wide(args);
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cb_size = std::mem::size_of::<SHELLEXECUTEINFOW>() as DWORD;
    info.f_mask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_FLAG_NO_UI;
    info.lp_verb = verb.as_ptr();
    info.lp_file = file_w.as_ptr();
    info.lp_parameters = args_w.as_ptr();
    info.n_show = SW_HIDE;
    let ok = unsafe { ShellExecuteExW(&mut info) };
    if ok == 0 {
        let code = unsafe { GetLastError() };
        if code == ERROR_CANCELLED {
            return Ok(ElevatedRun::Declined);
        }
        return Err(format!("ShellExecuteExW(runas) failed ({code})"));
    }
    if info.h_process.is_null() {
        return Err("elevated process handle missing".to_string());
    }
    // `WaitForSingleObject` returns `WAIT_OBJECT_0` (0) once the process ended.
    let waited = unsafe { WaitForSingleObject(info.h_process, 60_000) };
    let mut code: DWORD = 1;
    unsafe {
        GetExitCodeProcess(info.h_process, &mut code);
        CloseHandle(info.h_process);
    }
    if waited == 0 {
        Ok(ElevatedRun::Exited(code))
    } else {
        Ok(ElevatedRun::TimedOut)
    }
}
