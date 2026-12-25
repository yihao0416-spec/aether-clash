//! `aether-service` — privileged TUN helper for Aether Clash.
//!
//! Sub-commands:
//!
//! ```text
//! aether-service install [--owner-sid <S-1-5-...>]   (admin; registers **and starts** the service)
//! aether-service uninstall                           (requires admin; removes the service)
//! aether-service run                                 (called by the SCM; runs the service loop)
//! ```
//!
//! `install` creates (or reconfigures) the service **and starts it in the same
//! elevated process**, so the desktop app needs exactly one UAC prompt to bring
//! TUN up for the first time — never a second one for `sc start`.
//!
//! The service (LocalSystem) listens on the Named Pipe `\\.\pipe\aether-clash-tun`
//! and answers one-line requests:
//!
//! | Request | Reply |
//! | --- | --- |
//! | `STATUS` | `OK\tRUNNING\t<pid>\t<token>` or `OK\tSTOPPED\t\t<token>` |
//! | `START\t<config_path>\t<data_root>[\t<token>]` | `OK\tRUNNING\t<pid>\t<token>` or `ERR\t<msg>` |
//! | `STOP` | `OK\tSTOPPED` or `ERR\t<msg>` |
//!
//! `<token>` is the client's own identifier for a `START`, echoed back so a
//! client whose reply was lost can tell *its* kernel from one left by an
//! earlier start. `STATUS` reports the **live** process state, never a cached
//! PID, and every stop path waits until the kernel has really exited.
//!
//! `START` launches `<data_root>\cores\<ver>\mihomo.exe -d <data_root> -f <config_path>`
//! with `CREATE_NO_WINDOW`. `STOP` terminates that process.
//!
//! The pipe DACL grants access only to SYSTEM and the owner SID captured at
//! install time (passed as `--owner-sid`); if absent, only SYSTEM and
//! Administrators may connect.

#![allow(non_snake_case, non_camel_case_types)]

use std::path::{Path, PathBuf};

pub const PIPE_NAME: &str = r"\\.\pipe\aether-clash-tun";
pub const SERVICE_NAME: &str = "AetherClashTun";
pub const SERVICE_DISPLAY_NAME: &str = "Aether Clash TUN Helper";
pub const SERVICE_DESCRIPTION: &str =
    "Runs the Aether Clash TUN kernel with elevated rights on behalf of the desktop app.";

/// Sidecar file (next to this executable) holding the desktop user's SID. The
/// service builds the Named Pipe DACL from it, so it must be written **before**
/// the service is started.
pub const OWNER_SID_FILE: &str = "aether-service.owner";

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or("");
    match cmd {
        "install" => {
            let owner_sid = parse_flag(&args, "--owner-sid");
            std::process::exit(cmd_install(owner_sid.as_deref()));
        }
        "uninstall" => std::process::exit(cmd_uninstall()),
        "run" => {
            std::process::exit(platform::run_service());
        }
        "serve" => {
            // Foreground mode (development / debugging only; no SCM).
            std::process::exit(platform::serve_foreground());
        }
        _ => {
            eprintln!("usage: aether-service <install [--owner-sid SID] | uninstall | run | serve>");
            std::process::exit(2);
        }
    }
}

fn parse_flag(args: &[String], flag: &str) -> Option<String> {
    args.windows(2)
        .find(|w| w[0] == flag)
        .map(|w| w[1].clone())
}

fn exe_path() -> PathBuf {
    std::env::current_exe().unwrap_or_else(|_| PathBuf::from("aether-service.exe"))
}

/// The `lpBinaryPathName` the SCM is asked to register.
///
/// Written verbatim (as UTF-16) into the service's `BINARY_PATH_NAME`, so it
/// must be a valid Windows command line **and** must not carry a leading
/// space: `sc.exe` builds `key= value` strings that a naive argv split turns
/// into `" \"C:\...\aether-service.exe\" run"`, which the service manager then
/// rejects with error 87 ("the parameter is incorrect") and the service never
/// starts. Going through `CreateServiceW` / `ChangeServiceConfigW` avoids the
/// command-line parser entirely.
fn service_binary_path(exe: &Path) -> String {
    format!("\"{}\" run", exe.display())
}

/// Path of the owner-SID sidecar (next to this executable).
fn owner_sid_path(exe: &Path) -> PathBuf {
    exe.with_file_name(OWNER_SID_FILE)
}

/// Maximum accepted size of a single pipe request line (16 KiB).
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// Incremental line framer for the named-pipe protocol.
///
/// A single `ReadFile` may return only part of a line (or more than one line),
/// and non-ASCII paths can be split across multi-byte UTF-8 boundaries. We
/// accumulate raw bytes until `\n` and decode UTF-8 **only after** the whole
/// line has arrived, so multi-byte characters are never corrupted by
/// `from_utf8_lossy` on a partial read.
struct LineFramer {
    buf: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
enum FeedOutcome {
    Line(String),
    NeedMore,
    TooLong,
}

impl LineFramer {
    fn new() -> Self {
        Self { buf: Vec::with_capacity(256) }
    }

    fn feed(&mut self, chunk: &[u8]) -> FeedOutcome {
        if let Some(nl) = chunk.iter().position(|&b| b == b'\n') {
            if self.buf.len() + nl > MAX_REQUEST_BYTES {
                self.buf.clear();
                return FeedOutcome::TooLong;
            }
            self.buf.extend_from_slice(&chunk[..nl]);
            let line = String::from_utf8_lossy(&self.buf).trim().to_string();
            self.buf.clear();
            return FeedOutcome::Line(line);
        }
        if self.buf.len() + chunk.len() > MAX_REQUEST_BYTES {
            self.buf.clear();
            return FeedOutcome::TooLong;
        }
        self.buf.extend_from_slice(chunk);
        FeedOutcome::NeedMore
    }
}

/// Install the service through the Win32 Service Control Manager (no `sc.exe`
/// subprocess) and start it.
///
/// The service is created (or reconfigured in place when a registration from an
/// older build already exists) and started in one elevated process, so the
/// desktop app pays for at most one UAC prompt.
fn cmd_install(owner_sid: Option<&str>) -> i32 {
    let exe = exe_path();
    let binary_path = service_binary_path(&exe);

    // The service builds its Named Pipe DACL from this sidecar when it starts,
    // so it has to be on disk **before** the SCM is asked to start it.
    if let Some(sid) = owner_sid {
        if let Err(e) = std::fs::write(owner_sid_path(&exe), sid) {
            eprintln!("failed to persist owner SID: {e}");
            return 1;
        }
    }

    match platform::install_service(&binary_path) {
        Ok(()) => {
            println!("service {SERVICE_NAME} installed and started");
            0
        }
        Err(e) => {
            eprintln!("failed to install service: {e}");
            1
        }
    }
}

/// Uninstall the service through the Win32 Service Control Manager.
///
/// Stops the service if it is running, then deletes it.
fn cmd_uninstall() -> i32 {
    match platform::uninstall_service() {
        Ok(()) => {
            println!("service {SERVICE_NAME} removed");
            0
        }
        Err(e) => {
            eprintln!("failed to uninstall service: {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_are_parsed_from_the_argument_list() {
        let args = vec![
            "aether-service.exe".to_string(),
            "install".to_string(),
            "--owner-sid".to_string(),
            "S-1-5-21-1".to_string(),
        ];
        assert_eq!(parse_flag(&args, "--owner-sid").as_deref(), Some("S-1-5-21-1"));
        assert_eq!(parse_flag(&args, "--missing"), None);
    }

    #[test]
    fn binary_path_is_properly_quoted() {
        let exe = Path::new(r"E:\Program Files\Aether Clash\aether-service.exe");
        let binary_path = service_binary_path(exe);
        // Exactly what is handed to `CreateServiceW` / `ChangeServiceConfigW`
        // as `lpBinaryPathName`: quoted path, one space, `run` — and above all
        // **no leading space** (the old `sc.exe` argv produced `" \"…\" run"`,
        // which the service manager rejects with error 87).
        assert_eq!(
            binary_path,
            r#""E:\Program Files\Aether Clash\aether-service.exe" run"#
        );
        assert!(binary_path.starts_with('"'));
        assert!(!binary_path.starts_with(' '));
        assert!(binary_path.ends_with(" run"));
    }

    #[test]
    fn owner_sidecar_sits_next_to_the_executable() {
        let exe = Path::new(r"E:\app\aether-service.exe");
        assert_eq!(
            owner_sid_path(exe),
            Path::new(r"E:\app").join(OWNER_SID_FILE)
        );
    }

    #[test]
    fn line_framer_reassembles_fragmented_multibyte_utf8_and_long_paths() {
        // A path longer than the old 1024-byte single ReadFile buffer, with
        // multi-byte UTF-8 characters deliberately split across chunks.
        let long_dir = format!("C:\\配置目录\\{}", "子目录".repeat(600));
        let request = format!("START\t{long_dir}\\config.yaml\t{long_dir}\ttoken-1\r\n");
        assert!(request.len() > 1024);
        let bytes = request.as_bytes();
        for chunk_size in [1usize, 2, 3, 7, 64, 1024] {
            let mut framer = LineFramer::new();
            let mut got = None;
            for chunk in bytes.chunks(chunk_size) {
                match framer.feed(chunk) {
                    FeedOutcome::Line(line) => {
                        assert!(got.is_none(), "line emitted twice");
                        got = Some(line);
                    }
                    FeedOutcome::NeedMore => {}
                    FeedOutcome::TooLong => panic!("valid request rejected as too long"),
                }
            }
            assert_eq!(
                got.as_deref(),
                Some(format!("START\t{long_dir}\\config.yaml\t{long_dir}\ttoken-1").as_str())
            );
        }
    }

    #[test]
    fn line_framer_rejects_overlong_lines_without_buffering_forever() {
        let mut framer = LineFramer::new();
        let chunk = vec![b'a'; 4096];
        for _ in 0..(MAX_REQUEST_BYTES / 4096) {
            assert_eq!(framer.feed(&chunk), FeedOutcome::NeedMore);
        }
        assert_eq!(framer.feed(&chunk), FeedOutcome::TooLong);
        // Even a chunk whose newline arrives later after exceeding the cap is
        // rejected rather than emitting a truncated command.
        let mut framer2 = LineFramer::new();
        let over = vec![b'b'; MAX_REQUEST_BYTES + 10];
        let mut with_nl = over.clone();
        with_nl.push(b'\n');
        assert_eq!(framer2.feed(&with_nl), FeedOutcome::TooLong);
        // Framer recovers cleanly for the next connection's request.
        assert_eq!(
            framer2.feed(b"STATUS\n"),
            FeedOutcome::Line("STATUS".to_string())
        );
    }
}

// ===========================================================================
// Windows implementation
// ===========================================================================

#[cfg(windows)]
mod platform {
    use super::*;
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::ptr;
    use std::sync::Mutex;
    use std::time::Duration;

    type HANDLE = *mut core::ffi::c_void;
    type DWORD = u32;
    type BOOL = i32;
    type LPCWSTR = *const u16;

    const INVALID_HANDLE_VALUE: HANDLE = -1isize as HANDLE;
    const PIPE_ACCESS_DUPLEX: DWORD = 0x0000_0003;
    const PIPE_TYPE_BYTE: DWORD = 0x0000_0000;
    const PIPE_READMODE_BYTE: DWORD = 0x0000_0000;
    const PIPE_WAIT: DWORD = 0x0000_0000;
    const PIPE_UNLIMITED_INSTANCES: DWORD = 255;
    const GENERIC_READ: DWORD = 0x8000_0000;
    const GENERIC_WRITE: DWORD = 0x4000_0000;
    const CREATE_NO_WINDOW: DWORD = 0x0800_0000;
    const OPEN_EXISTING: DWORD = 3;
    const FILE_ATTRIBUTE_NORMAL: DWORD = 0x80;
    const PROCESS_TERMINATE: DWORD = 0x0001;
    const SDDL_REVISION_1: DWORD = 1;
    const TOKEN_QUERY: DWORD = 0x0008;
    const TOKEN_USER_CLASS: DWORD = 1;

    const SERVICE_WIN32_OWN_PROCESS: DWORD = 0x0000_0010;
    const SERVICE_START_PENDING: DWORD = 0x0000_0002;
    const SERVICE_STOP_PENDING: DWORD = 0x0000_0003;
    const SERVICE_RUNNING: DWORD = 0x0000_0004;
    const SERVICE_STOPPED: DWORD = 0x0000_0001;
    const SERVICE_ACCEPT_STOP: DWORD = 0x0000_0001;
    const SERVICE_ACCEPT_SHUTDOWN: DWORD = 0x0000_0004;

    // ---- Service Control Manager (install / uninstall) ----
    const SC_MANAGER_CONNECT: DWORD = 0x0000_0001;
    const SC_MANAGER_CREATE_SERVICE: DWORD = 0x0000_0002;
    const SERVICE_QUERY_STATUS: DWORD = 0x0000_0004;
    const SERVICE_START: DWORD = 0x0000_0010;
    const SERVICE_STOP: DWORD = 0x0000_0020;
    const SERVICE_CHANGE_CONFIG: DWORD = 0x0000_0002;
    /// Generic `DELETE` access right — `DeleteService` needs it on the handle.
    const ACCESS_DELETE: DWORD = 0x0001_0000;
    const SERVICE_AUTO_START: DWORD = 0x0000_0002;
    const SERVICE_ERROR_NORMAL: DWORD = 0x0000_0001;
    const SERVICE_NO_CHANGE: DWORD = 0xFFFF_FFFF;
    const SERVICE_CONTROL_STOP: DWORD = 0x0000_0001;
    const SERVICE_CONTROL_SHUTDOWN: DWORD = 0x0000_0005;
    const SERVICE_INFO_DESCRIPTION: DWORD = 1;

    const ERROR_SERVICE_EXISTS: DWORD = 1073;
    const ERROR_SERVICE_ALREADY_RUNNING: DWORD = 1056;
    const ERROR_SERVICE_DOES_NOT_EXIST: DWORD = 1060;
    const ERROR_SERVICE_NOT_ACTIVE: DWORD = 1062;
    const ERROR_SERVICE_MARKED_FOR_DELETE: DWORD = 1072;
    /// Marker inside `<data_root>\cores\<version>` shared with desktop
    /// `paths::KERNEL_QUARANTINE_MARKER`: a failed/in-progress update version
    /// must never be selected by the helper.
    const KERNEL_QUARANTINE_MARKER: &str = ".aether-quarantined";

    /// Access rights the installer needs on the service handle.
    const SERVICE_CONFIG_ACCESS: DWORD =
        SERVICE_START | SERVICE_STOP | SERVICE_QUERY_STATUS | SERVICE_CHANGE_CONFIG;
    /// How often to poll the SCM while waiting for a start (× 250 ms = 5 s).
    const START_WAIT_TRIES: usize = 20;
    /// How often to poll the SCM while waiting for a stop (× 250 ms = 5 s).
    const STOP_WAIT_TRIES: usize = 20;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: DWORD,
        lp_security_descriptor: *mut core::ffi::c_void,
        b_inherit_handle: BOOL,
    }

    #[repr(C)]
    struct ServiceTableEntry {
        service_name: LPCWSTR,
        // LPSERVICE_MAIN_FUNCTIONW: (DWORD, LPWSTR *argv)
        service_proc: Option<unsafe extern "system" fn(DWORD, *mut *mut u16)>,
    }

    #[repr(C)]
    struct ServiceStatus {
        service_type: DWORD,
        current_state: DWORD,
        controls_accepted: DWORD,
        win32_exit_code: DWORD,
        service_specific_exit_code: DWORD,
        check_point: DWORD,
        wait_hint: DWORD,
    }

    #[repr(C)]
    struct StartupInfoW {
        cb: DWORD,
        lp_reserved: *mut u16,
        lp_desktop: *mut u16,
        lp_title: *mut u16,
        dw_x: DWORD,
        dw_y: DWORD,
        dw_x_size: DWORD,
        dw_y_size: DWORD,
        dw_x_count_chars: DWORD,
        dw_y_count_chars: DWORD,
        dw_fill_attribute: DWORD,
        dw_flags: DWORD,
        w_show_window: u16,
        cb_reserved2: u16,
        lp_reserved2: *mut u8,
        h_std_input: HANDLE,
        h_std_output: HANDLE,
        h_std_error: HANDLE,
    }

    #[repr(C)]
    struct ProcessInformation {
        h_process: HANDLE,
        h_thread: HANDLE,
        dw_process_id: DWORD,
        dw_thread_id: DWORD,
    }

    #[repr(C)]
    struct ServiceDescriptionW {
        description: LPCWSTR,
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn StartServiceCtrlDispatcherW(table: *const ServiceTableEntry) -> BOOL;
        fn RegisterServiceCtrlHandlerExW(
            name: LPCWSTR,
            handler: unsafe extern "system" fn(DWORD, DWORD, *mut core::ffi::c_void, *mut core::ffi::c_void) -> DWORD,
            context: *mut core::ffi::c_void,
        ) -> HANDLE;
        fn SetServiceStatus(handle: HANDLE, status: *const ServiceStatus) -> BOOL;
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl: LPCWSTR,
            revision: DWORD,
            descriptor: *mut *mut core::ffi::c_void,
            size: *mut DWORD,
        ) -> BOOL;
        fn OpenProcessToken(process: HANDLE, access: DWORD, token: *mut HANDLE) -> BOOL;
        fn GetTokenInformation(
            token: HANDLE,
            info_class: DWORD,
            info: *mut core::ffi::c_void,
            len: DWORD,
            ret_len: *mut DWORD,
        ) -> BOOL;
        fn ConvertSidToStringSidW(sid: *mut core::ffi::c_void, out: *mut *mut u16) -> BOOL;
        // Service Control Manager — used by `install` / `uninstall`.
        fn OpenSCManagerW(
            machine_name: LPCWSTR,
            database_name: LPCWSTR,
            desired_access: DWORD,
        ) -> HANDLE;
        fn CreateServiceW(
            h_service_manager: HANDLE,
            service_name: LPCWSTR,
            display_name: LPCWSTR,
            desired_access: DWORD,
            service_type: DWORD,
            start_type: DWORD,
            error_control: DWORD,
            binary_path_name: LPCWSTR,
            load_order_group: LPCWSTR,
            tag_id: *mut DWORD,
            dependencies: LPCWSTR,
            service_start_name: LPCWSTR,
            password: LPCWSTR,
        ) -> HANDLE;
        fn OpenServiceW(
            h_service_manager: HANDLE,
            service_name: LPCWSTR,
            desired_access: DWORD,
        ) -> HANDLE;
        fn ChangeServiceConfigW(
            h_service: HANDLE,
            service_type: DWORD,
            start_type: DWORD,
            error_control: DWORD,
            binary_path_name: LPCWSTR,
            load_order_group: LPCWSTR,
            tag_id: *mut DWORD,
            dependencies: LPCWSTR,
            service_start_name: LPCWSTR,
            password: LPCWSTR,
            display_name: LPCWSTR,
        ) -> BOOL;
        fn ChangeServiceConfig2W(
            h_service: HANDLE,
            info_level: DWORD,
            info: *mut core::ffi::c_void,
        ) -> BOOL;
        fn StartServiceW(
            h_service: HANDLE,
            num_service_args: DWORD,
            service_arg_vectors: *mut LPCWSTR,
        ) -> BOOL;
        fn ControlService(
            h_service: HANDLE,
            control: DWORD,
            service_status: *mut ServiceStatus,
        ) -> BOOL;
        fn QueryServiceStatus(h_service: HANDLE, service_status: *mut ServiceStatus) -> BOOL;
        fn DeleteService(h_service: HANDLE) -> BOOL;
        fn CloseServiceHandle(h_service: HANDLE) -> BOOL;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetLastError() -> DWORD;
        fn CloseHandle(h: HANDLE) -> BOOL;
        fn LocalFree(ptr: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
        fn CreateFileW(
            file_name: LPCWSTR,
            desired_access: DWORD,
            share_mode: DWORD,
            security_attributes: *mut core::ffi::c_void,
            creation_disposition: DWORD,
            flags_and_attributes: DWORD,
            template_file: HANDLE,
        ) -> HANDLE;
        fn CreateNamedPipeW(
            name: LPCWSTR,
            open_mode: DWORD,
            pipe_mode: DWORD,
            max_instances: DWORD,
            out_buffer_size: DWORD,
            in_buffer_size: DWORD,
            default_timeout: DWORD,
            security_attributes: *mut SecurityAttributes,
        ) -> HANDLE;
        fn ConnectNamedPipe(pipe: HANDLE, overlapped: *mut core::ffi::c_void) -> BOOL;
        fn DisconnectNamedPipe(pipe: HANDLE) -> BOOL;
        fn ReadFile(
            file: HANDLE,
            buffer: *mut u8,
            to_read: DWORD,
            read: *mut DWORD,
            overlapped: *mut core::ffi::c_void,
        ) -> BOOL;
        fn WriteFile(
            file: HANDLE,
            buffer: *const u8,
            to_write: DWORD,
            written: *mut DWORD,
            overlapped: *mut core::ffi::c_void,
        ) -> BOOL;
        fn CreateProcessW(
            app_name: LPCWSTR,
            command_line: *mut u16,
            process_attributes: *mut core::ffi::c_void,
            thread_attributes: *mut core::ffi::c_void,
            inherit_handles: BOOL,
            creation_flags: DWORD,
            environment: *mut core::ffi::c_void,
            current_dir: LPCWSTR,
            startup_info: *mut StartupInfoW,
            process_info: *mut ProcessInformation,
        ) -> BOOL;
        fn OpenProcess(access: DWORD, inherit: BOOL, pid: DWORD) -> HANDLE;
        fn TerminateProcess(process: HANDLE, exit_code: u32) -> BOOL;
        fn WaitForSingleObject(handle: HANDLE, ms: DWORD) -> DWORD;
        fn GetCurrentProcess() -> HANDLE;
        fn GetCurrentProcessId() -> DWORD;
        fn FlushFileBuffers(file: HANDLE) -> BOOL;
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    // -----------------------------------------------------------------------
    // Service Control Manager: register / reconfigure + start, stop + delete.
    //
    // Deliberately **no `sc.exe` subprocess**: `sc create binPath= "…"` splits
    // on the space after `binPath=`, and a naive argv build turns that into a
    // leading space inside `BINARY_PATH_NAME`, which the service manager
    // rejects with error 87. The W API takes `lpBinaryPathName` as a single
    // UTF-16 string, so nothing can mangle it on the way.
    // -----------------------------------------------------------------------

    fn last_error() -> DWORD {
        unsafe { GetLastError() }
    }

    fn empty_status() -> ServiceStatus {
        ServiceStatus {
            service_type: 0,
            current_state: 0,
            controls_accepted: 0,
            win32_exit_code: 0,
            service_specific_exit_code: 0,
            check_point: 0,
            wait_hint: 0,
        }
    }

    /// Create the service, or reconfigure the registration left behind by an
    /// older build. Returns the open service handle.
    fn create_or_reconfigure(
        scm: HANDLE,
        name: &[u16],
        display_name: &[u16],
        binary_path: &[u16],
    ) -> Result<HANDLE, String> {
        let mut tag_id: DWORD = 0;
        let service = unsafe {
            CreateServiceW(
                scm,
                name.as_ptr(),
                display_name.as_ptr(),
                SERVICE_CONFIG_ACCESS,
                SERVICE_WIN32_OWN_PROCESS,
                SERVICE_AUTO_START,
                SERVICE_ERROR_NORMAL,
                binary_path.as_ptr(),
                ptr::null(),
                &mut tag_id,
                ptr::null(),
                ptr::null(),
                ptr::null(),
            )
        };
        if !service.is_null() {
            return Ok(service);
        }
        let err = last_error();
        if err != ERROR_SERVICE_EXISTS {
            return Err(format!("CreateServiceW failed ({err})"));
        }

        // Already registered: fix it in place. This is what repairs a service
        // whose `BINARY_PATH_NAME` an earlier `sc.exe`-based installer wrote
        // with a leading space — the next click on 虚拟网卡 heals it.
        let existing = unsafe { OpenServiceW(scm, name.as_ptr(), SERVICE_CONFIG_ACCESS) };
        if existing.is_null() {
            return Err(format!("OpenServiceW failed ({})", last_error()));
        }
        let ok = unsafe {
            ChangeServiceConfigW(
                existing,
                SERVICE_NO_CHANGE,
                SERVICE_AUTO_START,
                SERVICE_NO_CHANGE,
                binary_path.as_ptr(),
                ptr::null(),
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                display_name.as_ptr(),
            )
        };
        if ok == 0 {
            let e = last_error();
            unsafe {
                CloseServiceHandle(existing);
            }
            return Err(format!("ChangeServiceConfigW failed ({e})"));
        }
        Ok(existing)
    }

    /// Register (or repair) the service and start it.
    pub fn install_service(binary_path: &str) -> Result<(), String> {
        let name = wide(SERVICE_NAME);
        let display_name = wide(SERVICE_DISPLAY_NAME);
        let description = wide(SERVICE_DESCRIPTION);
        let binary = wide(binary_path);

        unsafe {
            let scm = OpenSCManagerW(
                ptr::null(),
                ptr::null(),
                SC_MANAGER_CONNECT | SC_MANAGER_CREATE_SERVICE,
            );
            if scm.is_null() {
                return Err(format!("OpenSCManagerW failed ({})", last_error()));
            }
            let service = match create_or_reconfigure(scm, &name, &display_name, &binary) {
                Ok(service) => service,
                Err(e) => {
                    CloseServiceHandle(scm);
                    return Err(e);
                }
            };

            // Description is cosmetic: a failure must not block the install.
            let mut desc = ServiceDescriptionW {
                description: description.as_ptr(),
            };
            if ChangeServiceConfig2W(
                service,
                SERVICE_INFO_DESCRIPTION,
                &mut desc as *mut ServiceDescriptionW as *mut core::ffi::c_void,
            ) == 0
            {
                eprintln!(
                    "warning: could not set the service description ({})",
                    last_error()
                );
            }

            let started = StartServiceW(service, 0, ptr::null_mut());
            if started == 0 {
                let err = last_error();
                if err != ERROR_SERVICE_ALREADY_RUNNING {
                    CloseServiceHandle(service);
                    CloseServiceHandle(scm);
                    return Err(format!("StartServiceW failed ({err})"));
                }
            }

            // `StartServiceW` only queues the start. Wait for RUNNING so a
            // broken image path (the old error 87) is reported **here**, as a
            // failed install, instead of surfacing later as "TUN 打不开".
            let mut status = empty_status();
            let mut running = false;
            for _ in 0..START_WAIT_TRIES {
                if QueryServiceStatus(service, &mut status) != 0
                    && status.current_state == SERVICE_RUNNING
                {
                    running = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }
            let state = status.current_state;
            let exit_code = status.win32_exit_code;
            CloseServiceHandle(service);
            CloseServiceHandle(scm);
            if !running {
                return Err(format!(
                    "service did not reach RUNNING (state {state}, exit code {exit_code})"
                ));
            }
        }
        Ok(())
    }

    /// Stop the service (if running) and delete its registration.
    pub fn uninstall_service() -> Result<(), String> {
        let name = wide(SERVICE_NAME);
        unsafe {
            let scm = OpenSCManagerW(ptr::null(), ptr::null(), SC_MANAGER_CONNECT);
            if scm.is_null() {
                return Err(format!("OpenSCManagerW failed ({})", last_error()));
            }
            let service = OpenServiceW(
                scm,
                name.as_ptr(),
                SERVICE_STOP | SERVICE_QUERY_STATUS | ACCESS_DELETE,
            );
            if service.is_null() {
                let err = last_error();
                CloseServiceHandle(scm);
                if err == ERROR_SERVICE_DOES_NOT_EXIST {
                    return Ok(()); // already gone
                }
                return Err(format!("OpenServiceW failed ({err})"));
            }

            let mut status = empty_status();
            // A service that never started cannot be stopped: not an error.
            if ControlService(service, SERVICE_CONTROL_STOP, &mut status) == 0 {
                let err = last_error();
                if err != ERROR_SERVICE_NOT_ACTIVE {
                    CloseServiceHandle(service);
                    CloseServiceHandle(scm);
                    return Err(format!("ControlService(STOP) failed ({err})"));
                }
            }
            for _ in 0..STOP_WAIT_TRIES {
                if QueryServiceStatus(service, &mut status) != 0
                    && status.current_state == SERVICE_STOPPED
                {
                    break;
                }
                std::thread::sleep(Duration::from_millis(250));
            }

            let deleted = DeleteService(service);
            let err = if deleted == 0 { last_error() } else { 0 };
            CloseServiceHandle(service);
            CloseServiceHandle(scm);
            // "Marked for delete" is a successful uninstall: the SCM removes
            // the entry as soon as the last handle closes.
            if deleted == 0 && err != ERROR_SERVICE_MARKED_FOR_DELETE {
                return Err(format!("DeleteService failed ({err})"));
            }
        }
        Ok(())
    }

    const WAIT_OBJECT_0: DWORD = 0x0000_0000;
    const WAIT_TIMEOUT: DWORD = 0x0000_0102;
    const ERROR_ACCESS_DENIED: DWORD = 5;
    /// How long a terminated kernel may take to disappear before the helper
    /// refuses to start another one in its place (it still holds the TUN
    /// adapter, the routes and the ports).
    const CHILD_EXIT_TIMEOUT_MS: DWORD = 5000;

    /// The kernel process this service started.
    ///
    /// `handle` is the one `CreateProcessW` returned (`PROCESS_ALL_ACCESS`, so
    /// it can be both terminated **and** waited on) and is kept open for the
    /// child's whole lifetime. Re-opening the process by PID — as the old code
    /// did with `PROCESS_TERMINATE` only — yields a handle that cannot be
    /// waited on, so "stopped" was never actually confirmed.
    struct Child {
        pid: u32,
        handle: HANDLE,
    }

    /// `true` while `child` has not exited yet (a zero-timeout wait).
    ///
    /// Anything other than "signalled" counts as running: a kernel may only be
    /// reported as gone once the wait actually said so.
    fn child_is_alive(child: &Child) -> bool {
        match unsafe { WaitForSingleObject(child.handle, 0) } {
            WAIT_OBJECT_0 => false,
            WAIT_TIMEOUT => true,
            _ => {
                eprintln!(
                    "WaitForSingleObject(kernel {}) failed ({})",
                    child.pid,
                    unsafe { GetLastError() }
                );
                true
            }
        }
    }

    /// State shared between the service control handler and the pipe loop.
    struct ServiceState {
        status_handle: HANDLE,
        stop: bool,
        child: Option<Child>,
        /// Token of the last accepted `START`, echoed by `STATUS` so a client
        /// whose reply was lost can tell *its* kernel from a previous one.
        last_start_token: String,
    }

    impl ServiceState {
        /// `true` while the tracked kernel process is still running.
        fn child_alive(&self) -> bool {
            self.child.as_ref().map(child_is_alive).unwrap_or(false)
        }

        /// Forget the kernel and close its process handle.
        fn forget_child(&mut self) {
            if let Some(child) = self.child.take() {
                unsafe {
                    CloseHandle(child.handle);
                }
            }
        }

        /// Terminate the kernel and wait until it has **really** exited.
        ///
        /// `TerminateProcess` is asynchronous: without waiting, a restart could
        /// spawn the new kernel while the old one still holds the TUN adapter,
        /// the routes and the ports. Returns `true` only when no kernel is
        /// running any more; on a timeout the child stays tracked (still
        /// reported as running, still stoppable) instead of being forgotten.
        ///
        /// This is the single cleanup path for STOP, service shutdown, restart
        /// and the "reply could not be delivered" rollback.
        fn terminate_child(&mut self) -> bool {
            let Some(child) = self.child.take() else {
                return true; // nothing running
            };
            if !child_is_alive(&child) {
                // Already gone (crashed / killed elsewhere): just reap it.
                unsafe {
                    CloseHandle(child.handle);
                }
                return true;
            }
            let mut exited = false;
            unsafe {
                if TerminateProcess(child.handle, 0) == 0 {
                    let err = GetLastError();
                    // ERROR_ACCESS_DENIED: it exited between the probe above and
                    // this call — the wait below confirms it.
                    if err != ERROR_ACCESS_DENIED {
                        eprintln!("TerminateProcess(kernel {}) failed ({err})", child.pid);
                    }
                }
                match WaitForSingleObject(child.handle, CHILD_EXIT_TIMEOUT_MS) {
                    WAIT_OBJECT_0 => exited = true,
                    WAIT_TIMEOUT => eprintln!(
                        "kernel {} did not exit within {CHILD_EXIT_TIMEOUT_MS} ms",
                        child.pid
                    ),
                    _ => eprintln!(
                        "WaitForSingleObject(kernel {}) failed ({})",
                        child.pid,
                        GetLastError()
                    ),
                }
                if exited {
                    CloseHandle(child.handle);
                }
            }
            if !exited {
                // Keep tracking it: STATUS must keep reporting it as running and
                // a later STOP can try again (the handle is still open).
                self.child = Some(child);
            }
            exited
        }
    }

    // Handles are only ever used from the service threads while STATE's mutex is
    // held; raw pointers are not `Send` by default, so declare it explicitly.
    unsafe impl Send for ServiceState {}

    static STATE: Mutex<Option<ServiceState>> = Mutex::new(None);

    fn set_status(state: DWORD, controls: DWORD) {
        set_status_with_exit(state, controls, 0);
    }

    fn set_status_with_exit(state: DWORD, controls: DWORD, win32_exit_code: DWORD) {
        let guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = guard.as_ref() {
            let status = ServiceStatus {
                service_type: SERVICE_WIN32_OWN_PROCESS,
                current_state: state,
                controls_accepted: controls,
                win32_exit_code,
                service_specific_exit_code: 0,
                check_point: 0,
                wait_hint: 3000,
            };
            unsafe {
                SetServiceStatus(s.status_handle, &status);
            }
        }
    }

    /// Best-effort client touch on `PIPE_NAME` so a blocking `ConnectNamedPipe`
    /// in `serve_loop` wakes up immediately after `s.stop = true`.
    fn wake_pipe() {
        let name = wide(PIPE_NAME);
        let h = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                ptr::null_mut(),
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                ptr::null_mut(),
            )
        };
        if h != INVALID_HANDLE_VALUE && !h.is_null() {
            unsafe {
                CloseHandle(h);
            }
        }
    }

    unsafe extern "system" fn ctrl_handler(
        control: DWORD,
        _event_type: DWORD,
        _event_data: *mut core::ffi::c_void,
        _context: *mut core::ffi::c_void,
    ) -> DWORD {
        if control == SERVICE_CONTROL_STOP || control == SERVICE_CONTROL_SHUTDOWN {
            {
                // Scope the guard: `set_status` below locks STATE itself, and
                // std::sync::Mutex is not reentrant.
                let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
                if let Some(s) = guard.as_mut() {
                    s.stop = true;
                }
            }
            // Per Win32 SCM rules, report STOP_PENDING here and let
            // `service_main` perform cleanup and report SERVICE_STOPPED once.
            set_status(SERVICE_STOP_PENDING, 0);
            // Wake `ConnectNamedPipe` off the SCM thread so the handler returns
            // promptly even if `serve_loop` is busy with an in-flight request.
            let _ = std::thread::spawn(wake_pipe);
        }
        0
    }

    unsafe extern "system" fn service_main(_argc: DWORD, _argv: *mut *mut u16) {
        let name = wide(SERVICE_NAME);
        let handle = RegisterServiceCtrlHandlerExW(name.as_ptr(), ctrl_handler, ptr::null_mut());
        if handle.is_null() {
            return;
        }
        {
            let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
            *guard = Some(ServiceState {
                status_handle: handle,
                stop: false,
                child: None,
                // No START has been accepted yet.
                last_start_token: String::new(),
            });
        }
        set_status(SERVICE_START_PENDING, 0);
        // Create the first pipe instance BEFORE reporting SERVICE_RUNNING:
        // if CreateNamedPipeW fails, report STOPPED with a non-zero exit code
        // instead of pretending the service started cleanly (exit code 0).
        let first_pipe = make_pipe();
        if first_pipe == INVALID_HANDLE_VALUE {
            eprintln!("CreateNamedPipeW failed ({}) at service startup", unsafe { GetLastError() });
            set_status_with_exit(SERVICE_STOPPED, 0, 1);
            return;
        }
        set_status(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN);
        let ok = serve_loop(first_pipe);
        // The loop ended (stop requested, or the pipe is gone): never leave a
        // kernel behind — it would keep the TUN adapter, the routes and the DNS
        // hijack. Hold OP_LOCK so we wait for any worker's in-flight START to
        // finish spawning before terminating (never miss a racing child).
        let _op = OP_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !stop_child() {
            eprintln!("service shutdown: the kernel did not exit in time");
        }
        set_status_with_exit(SERVICE_STOPPED, 0, if ok { 0 } else { 1 });
    }

    pub fn run_service() -> i32 {
        let name = wide(SERVICE_NAME);
        let table = [
            ServiceTableEntry {
                service_name: name.as_ptr(),
                service_proc: Some(service_main),
            },
            ServiceTableEntry {
                service_name: ptr::null(),
                service_proc: None,
            },
        ];
        let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
        if ok == 0 {
            eprintln!("StartServiceCtrlDispatcherW failed ({})", unsafe { GetLastError() });
            return 1;
        }
        0
    }

    pub fn serve_foreground() -> i32 {
        // Foreground mode has no control handler, so `STATE` would stay `None`
        // and the pipe loop would exit after the very first request (it reads
        // "stop requested?" from there). Seed it once up front.
        {
            let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
            if guard.is_none() {
                *guard = Some(ServiceState {
                    status_handle: ptr::null_mut(),
                    stop: false,
                    child: None,
                    // No START has been accepted yet.
                    last_start_token: String::new(),
                });
            }
        }
        let first_pipe = make_pipe();
        if first_pipe == INVALID_HANDLE_VALUE {
            eprintln!("CreateNamedPipeW failed ({}) at foreground startup", unsafe { GetLastError() });
            return 1;
        }
        let ok = serve_loop(first_pipe);
        // Same rule as the service path: nothing may outlive the pipe loop.
        let _op = OP_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        if !stop_child() {
            eprintln!("foreground exit: the kernel did not exit in time");
        }
        if ok { 0 } else { 1 }
    }

    /// Build the SDDL: SYSTEM full access + owner SID (or Administrators) rw.
    fn pipe_sddl() -> String {
        // The owner SID sidecar written by `install --owner-sid` (before the
        // service was started).
        let exe = exe_path();
        let owner = std::fs::read_to_string(owner_sid_path(&exe))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| s.starts_with("S-"));
        let owner_ace = match owner {
            Some(sid) => format!("(A;;GRGW;;;{sid})"),
            None => "(A;;GRGW;;;BA)".to_string(), // Administrators
        };
        format!("D:P(A;;GA;;;SY){owner_ace}")
    }

    fn make_pipe() -> HANDLE {
        let sddl = wide(&pipe_sddl());
        let mut sd: *mut core::ffi::c_void = ptr::null_mut();
        let mut sa = SecurityAttributes {
            n_length: std::mem::size_of::<SecurityAttributes>() as DWORD,
            lp_security_descriptor: ptr::null_mut(),
            b_inherit_handle: 0,
        };
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            ) != 0
            {
                sa.lp_security_descriptor = sd;
            }
        }
        let name = wide(PIPE_NAME);
        let pipe = unsafe {
            CreateNamedPipeW(
                name.as_ptr(),
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                if sa.lp_security_descriptor.is_null() {
                    ptr::null_mut()
                } else {
                    &mut sa
                },
            )
        };
        unsafe {
            if !sd.is_null() {
                LocalFree(sd);
            }
        }
        pipe
    }

    fn read_line(pipe: HANDLE) -> Option<String> {
        let mut framer = LineFramer::new();
        let mut buf = [0u8; 4096];
        loop {
            let mut read: DWORD = 0;
            let ok = unsafe {
                ReadFile(pipe, buf.as_mut_ptr(), buf.len() as DWORD, &mut read, ptr::null_mut())
            };
            if ok == 0 || read == 0 {
                return None;
            }
            match framer.feed(&buf[..read as usize]) {
                FeedOutcome::Line(line) => return Some(line),
                FeedOutcome::NeedMore => continue,
                FeedOutcome::TooLong => {
                    eprintln!("pipe request exceeded {MAX_REQUEST_BYTES} bytes; dropping client");
                    return None;
                }
            }
        }
    }

    /// Send `line` (plus a newline) and wait until the client has **consumed**
    /// it. Returns `false` when the reply cannot be proven delivered.
    ///
    /// `DisconnectNamedPipe` discards whatever the client has not read yet, and
    /// the client issues its `ReadFile` only *after* its own `WriteFile`
    /// returns — so "write the reply, disconnect" loses the reply whenever the
    /// server wins that race, and the desktop app sees a broken pipe instead of
    /// `OK`. `FlushFileBuffers` on the server end returns only once the client
    /// has read everything; it fails (`ERROR_BROKEN_PIPE`) when the client went
    /// away first, which means the reply was **not** delivered.
    ///
    /// Like `ConnectNamedPipe` / `ReadFile` above, this waits on the client:
    /// a client that never reads (suspended process) stalls the loop — the same
    /// exposure the loop already has for a client that connects and never sends.
    fn write_reply(pipe: HANDLE, line: &str) -> bool {
        let bytes = format!("{line}\n");
        let mut offset = 0usize;
        while offset < bytes.len() {
            let mut written: DWORD = 0;
            let ok = unsafe {
                WriteFile(
                    pipe,
                    bytes[offset..].as_ptr(),
                    (bytes.len() - offset) as DWORD,
                    &mut written,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || written == 0 {
                eprintln!("WriteFile(pipe) failed ({})", last_error());
                return false;
            }
            offset += written as usize;
        }
        if unsafe { FlushFileBuffers(pipe) } == 0 {
            eprintln!("FlushFileBuffers(pipe) failed ({})", last_error());
            return false;
        }
        true
    }

    /// RAII wrapper so a pipe handle is always disconnected and closed even
    /// if a worker thread unwinds.
    struct PipeHandle(HANDLE);
    unsafe impl Send for PipeHandle {}
    impl Drop for PipeHandle {
        fn drop(&mut self) {
            unsafe {
                DisconnectNamedPipe(self.0);
                CloseHandle(self.0);
            }
        }
    }

    /// Serialises START / STOP (and the service's final child cleanup).
    ///
    /// Lock order is ALWAYS `OP_LOCK` -> `STATE`. Never acquire `OP_LOCK`
    /// while holding `STATE`. STATUS only takes `STATE` briefly so status
    /// probes keep answering while another client's START is running.
    static OP_LOCK: Mutex<()> = Mutex::new(());

    fn stop_requested() -> bool {
        STATE
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|s| s.stop)
            .unwrap_or(true)
    }

    fn serve_loop(first_pipe: HANDLE) -> bool {
        let mut next_pipe = first_pipe;
        let mut pipe_ok = true;
        loop {
            let connected = unsafe { ConnectNamedPipe(next_pipe, ptr::null_mut()) } != 0
                || unsafe { GetLastError() } == 535; // ERROR_PIPE_CONNECTED
            if !connected {
                unsafe { CloseHandle(next_pipe) };
                pipe_ok = false;
                break;
            }
            if stop_requested() {
                unsafe {
                    DisconnectNamedPipe(next_pipe);
                    CloseHandle(next_pipe);
                }
                break;
            }
            // Hand this connection to its own thread and immediately listen
            // on a fresh pipe instance: a client that connects and never sends
            // (or never reads its reply) can no longer stall STATUS/STOP for
            // every other client or block service shutdown.
            let pipe = PipeHandle(next_pipe);
            std::thread::spawn(move || {
                serve_one_client(pipe);
            });
            if stop_requested() {
                break;
            }
            next_pipe = make_pipe();
            if next_pipe == INVALID_HANDLE_VALUE {
                eprintln!("CreateNamedPipeW failed ({}) in accept loop", unsafe { GetLastError() });
                pipe_ok = false;
                break;
            }
        }
        pipe_ok
    }

    fn serve_one_client(_guard: PipeHandle) {
        let pipe = _guard.0;
        if stop_requested() {
            let _ = write_reply(pipe, "ERR\tservice is stopping");
            return;
        }
        if let Some(request) = read_line(pipe) {
            let (reply, started_pid) = handle_request(&request);
            if !write_reply(pipe, &reply) {
                if let Some(pid) = started_pid {
                    // The client never learned that its START succeeded. Only
                    // stop the child if it is STILL the one this request
                    // started — never kill a newer kernel started meanwhile.
                    let still_ours = STATE
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                        .and_then(|s| s.child.as_ref())
                        .map(|c| c.pid == pid)
                        .unwrap_or(false);
                    if still_ours {
                        let _op = OP_LOCK.lock().unwrap_or_else(|p| p.into_inner());
                        // Re-check under OP_LOCK before terminating.
                        let still_ours_now = STATE
                            .lock()
                            .unwrap_or_else(|p| p.into_inner())
                            .as_ref()
                            .and_then(|s| s.child.as_ref())
                            .map(|c| c.pid == pid)
                            .unwrap_or(false);
                        if still_ours_now && !stop_child() {
                            eprintln!("the kernel that was just started could not be stopped");
                        }
                    }
                }
            }
        }
    }

    /// `(reply, Some(pid) when THIS request started a kernel)`.
    ///
    /// `STATUS` reports the **live** process state (not the cached PID) and
    /// echoes the token of the last accepted `START`, so a client whose reply
    /// was lost can tell its own kernel from one left by an earlier start.
    fn handle_request(request: &str) -> (String, Option<u32>) {
        let mut parts = request.split('\t');
        match parts.next().unwrap_or("").trim() {
            "STATUS" => {
                let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
                let reply = match guard.as_mut() {
                    Some(s) => {
                        if s.child.is_some() && !s.child_alive() {
                            // Exited on its own (crash / killed elsewhere):
                            // reap it so nothing stale is reported.
                            s.forget_child();
                        }
                        let token = s.last_start_token.clone();
                        match s.child.as_ref() {
                            Some(child) => format!("OK\tRUNNING\t{}\t{token}", child.pid),
                            None => format!("OK\tSTOPPED\t\t{token}"),
                        }
                    }
                    None => "OK\tSTOPPED".to_string(),
                };
                (reply, None)
            }
            "STOP" => {
                let _op = OP_LOCK.lock().unwrap_or_else(|p| p.into_inner());
                if stop_child() {
                    ("OK\tSTOPPED".to_string(), None)
                } else {
                    (
                        "ERR\tkernel did not exit; it is still running".to_string(),
                        None,
                    )
                }
            }
            "START" => {
                let _op = OP_LOCK.lock().unwrap_or_else(|p| p.into_inner());
                if stop_requested() {
                    return ("ERR\tservice is stopping".to_string(), None);
                }
                let config_path = parts.next().unwrap_or("").trim();
                let data_root = parts.next().unwrap_or("").trim();
                if config_path.is_empty() || data_root.is_empty() {
                    return (
                        "ERR\tSTART requires <config_path> and <data_root>".to_string(),
                        None,
                    );
                }
                // Optional 3rd field: the client's token for this start. Kept
                // short and tab-free so it can be echoed verbatim.
                let token: String = parts
                    .next()
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .filter(|c| *c != '\t' && *c != '\n' && *c != '\r')
                    .take(64)
                    .collect();
                match start_child(config_path, data_root, &token) {
                    Ok(pid) => (format!("OK\tRUNNING\t{pid}\t{token}"), Some(pid)),
                    Err(msg) => (format!("ERR\t{msg}"), None),
                }
            }
            _ => ("ERR\tunknown request".to_string(), None),
        }
    }

    /// Terminate the kernel and wait until it has exited. `true` when nothing
    /// is running any more (the single cleanup path for STOP, restart, service
    /// shutdown and the reply-failure rollback).
    fn stop_child() -> bool {
        let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
        match guard.as_mut() {
            Some(s) => s.terminate_child(),
            None => true,
        }
    }

    /// Locate `<data_root>\cores\<ver>\mihomo.exe` (highest version wins).
    ///
    /// Versions are compared **numerically** — a plain string sort puts
    /// `v1.19.9` above `v1.19.35`, which would keep launching the older kernel
    /// after the desktop app installed an update. Kept in sync with
    /// `apps/desktop/src-tauri/src/paths.rs::semver_cmp` (this crate has no
    /// dependency on the desktop crate).
    fn find_kernel(data_root: &str) -> Option<PathBuf> {
        let cores = PathBuf::from(data_root).join("cores");
        let mut dirs: Vec<(String, PathBuf)> = std::fs::read_dir(&cores)
            .ok()?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir())
            .filter(|p| !p.join(KERNEL_QUARANTINE_MARKER).exists())
            .filter_map(|p| Some((p.file_name()?.to_string_lossy().into_owned(), p)))
            .collect();
        dirs.sort_by(|a, b| version_cmp(&a.0, &b.0));
        dirs.into_iter()
            .rev()
            .map(|(_, d)| d.join("mihomo.exe"))
            .find(|p| p.is_file())
    }

    /// Parse `v1.19.35` / `1.19.35` (pre-release suffix ignored).
    fn parse_version(tag: &str) -> Option<(u64, u64, u64)> {
        let s = tag.trim().trim_start_matches(|c| c == 'v' || c == 'V');
        let s = s.split('+').next().unwrap_or(s);
        let core = s.split('-').next().unwrap_or(s);
        let mut parts = core.split('.');
        let major = parts.next()?.parse().ok()?;
        let minor = parts.next().unwrap_or("0").parse().ok()?;
        let patch = parts.next().unwrap_or("0").parse().ok()?;
        Some((major, minor, patch))
    }

    /// SemVer-ish ordering: numeric first, then a stable tag beats its own
    /// pre-release. Unparseable tags sort below parseable ones.
    fn version_cmp(a: &str, b: &str) -> std::cmp::Ordering {
        use std::cmp::Ordering;
        match (parse_version(a), parse_version(b)) {
            (Some(x), Some(y)) => match x.cmp(&y) {
                Ordering::Equal => {
                    let a_pre = a.trim().trim_start_matches(|c| c == 'v' || c == 'V').contains('-');
                    let b_pre = b.trim().trim_start_matches(|c| c == 'v' || c == 'V').contains('-');
                    b_pre.cmp(&a_pre)
                }
                other => other,
            },
            (Some(_), None) => Ordering::Greater,
            (None, Some(_)) => Ordering::Less,
            (None, None) => a.cmp(b),
        }
    }

    fn start_child(config_path: &str, data_root: &str, token: &str) -> Result<u32, String> {
        // Caller holds OP_LOCK. Refuse if the service is already stopping so
        // a late START cannot spawn a kernel after shutdown's cleanup ran.
        if stop_requested() {
            return Err("service is stopping".to_string());
        }
        // The previous kernel must be **gone** — not merely asked to go — before
        // another one is spawned: it still holds the TUN adapter, the routes and
        // the ports until it has exited.
        if !stop_child() {
            return Err("previous kernel did not exit; refusing to start another one".to_string());
        }
        let kernel = find_kernel(data_root)
            .ok_or_else(|| format!("mihomo.exe not found under {data_root}\\cores"))?;
        let cmdline = format!(
            "\"{}\" -d \"{}\" -f \"{}\"",
            kernel.display(),
            data_root,
            config_path
        );
        let mut cmdline_w: Vec<u16> = OsStr::new(&cmdline)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        let app = wide(&kernel.display().to_string());
        let cwd = wide(data_root);
        let mut si: StartupInfoW = unsafe { std::mem::zeroed() };
        si.cb = std::mem::size_of::<StartupInfoW>() as DWORD;
        let mut pi: ProcessInformation = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            CreateProcessW(
                app.as_ptr(),
                cmdline_w.as_mut_ptr(),
                ptr::null_mut(),
                ptr::null_mut(),
                0,
                CREATE_NO_WINDOW,
                ptr::null_mut(),
                cwd.as_ptr(),
                &mut si,
                &mut pi,
            )
        };
        if ok == 0 {
            return Err(format!("CreateProcessW failed ({})", unsafe { GetLastError() }));
        }
        unsafe {
            CloseHandle(pi.h_thread);
        }
        let pid = pi.dw_process_id;
        {
            let mut guard = STATE.lock().unwrap_or_else(|p| p.into_inner());
            let child = Child {
                pid,
                handle: pi.h_process,
            };
            match guard.as_mut() {
                Some(s) => {
                    if s.stop {
                        // Stop was requested while CreateProcessW was running:
                        // terminate the just-spawned child before returning.
                        unsafe {
                            TerminateProcess(pi.h_process, 1);
                            WaitForSingleObject(pi.h_process, CHILD_EXIT_TIMEOUT_MS);
                            CloseHandle(pi.h_process);
                        }
                        return Err("service is stopping; aborted kernel start".to_string());
                    }
                    s.child = Some(child);
                    s.last_start_token = token.to_string();
                }
                None => {
                    // Foreground mode without a seeded state: keep the handle
                    // so the kernel stays stoppable.
                    *guard = Some(ServiceState {
                        status_handle: ptr::null_mut(),
                        stop: false,
                        child: Some(child),
                        last_start_token: token.to_string(),
                    });
                }
            }
        }
        Ok(pid)
    }

    // Keep unused FFI imports referenced (used in future status queries).
    #[allow(dead_code)]
    fn _token_helpers() {
        unsafe {
            let mut token: HANDLE = ptr::null_mut();
            let _ = OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token);
            let _ = GetTokenInformation(token, TOKEN_USER_CLASS, ptr::null_mut(), 0, ptr::null_mut());
            let _ = ConvertSidToStringSidW(ptr::null_mut(), ptr::null_mut());
            let _ = GetCurrentProcessId();
            let _ = OpenProcess(PROCESS_TERMINATE, 0, 0);
            let _ = FILE_ATTRIBUTE_NORMAL;
            let _ = OPEN_EXISTING;
            let _ = GENERIC_READ | GENERIC_WRITE;
        }
    }
}

// ===========================================================================
// Non-Windows stub
// ===========================================================================

#[cfg(not(windows))]
mod platform {
    pub fn run_service() -> i32 {
        eprintln!("aether-service is only supported on Windows");
        1
    }
    pub fn serve_foreground() -> i32 {
        eprintln!("aether-service is only supported on Windows");
        1
    }
    pub fn install_service(_binary_path: &str) -> Result<(), String> {
        Err("service installation is only supported on Windows".to_string())
    }
    pub fn uninstall_service() -> Result<(), String> {
        Err("service removal is only supported on Windows".to_string())
    }
}
