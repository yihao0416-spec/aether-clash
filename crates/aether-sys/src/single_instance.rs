//! Per-user single-instance guard and cross-process "show window" signal.
//!
//! The desktop process owns machine-global side effects: the HKCU system proxy
//! (and its snapshot file under LOCALAPPDATA/AetherClash), the TUN helper Named
//! Pipe and local proxy ports. Two instances running side by side would restore
//! each other's proxy snapshots and fight over ports. A named mutex scoped per
//! Windows session (Local\\) prevents that before AppState is built and before
//! startup proxy recovery touches the registry.

#![cfg(windows)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type HANDLE = *mut core::ffi::c_void;
type DWORD = u32;
type BOOL = i32;

const ERROR_ALREADY_EXISTS: DWORD = 183;
const ERROR_SUCCESS: DWORD = 0;
const EVENT_MODIFY_STATE: DWORD = 0x0002;
const SYNCHRONIZE: DWORD = 0x0010_0000;
const WAIT_OBJECT_0: DWORD = 0;
const DUPLICATE_SAME_ACCESS: DWORD = 2;

#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(attrs: *mut core::ffi::c_void, initial_owner: BOOL, name: *const u16) -> HANDLE;
    fn CreateEventW(
        attrs: *mut core::ffi::c_void,
        manual_reset: BOOL,
        initial_state: BOOL,
        name: *const u16,
    ) -> HANDLE;
    fn OpenEventW(access: DWORD, inherit: BOOL, name: *const u16) -> HANDLE;
    fn SetEvent(event: HANDLE) -> BOOL;
    fn WaitForSingleObject(handle: HANDLE, ms: DWORD) -> DWORD;
    fn GetLastError() -> DWORD;
    fn CloseHandle(handle: HANDLE) -> BOOL;
    fn GetCurrentProcess() -> HANDLE;
    fn DuplicateHandle(
        src_proc: HANDLE,
        src: HANDLE,
        dst_proc: HANDLE,
        dst: *mut HANDLE,
        access: DWORD,
        inherit: BOOL,
        options: DWORD,
    ) -> BOOL;
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Stable FNV-1a 64 hash for naming kernel objects (identifiers, not secrets).
pub fn stable_hash(text: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x100_0000_01b3);
    }
    h
}

pub fn mutex_name(sid: &str, scope: &str) -> String {
    format!("Local\\AetherClash.SingleInstance.{:016x}", stable_hash(&format!("{sid}|{scope}")))
}

pub fn activation_event_name(sid: &str, scope: &str) -> String {
    format!("Local\\AetherClash.ShowWindow.{:016x}", stable_hash(&format!("{sid}|{scope}")))
}

fn current_namespace_sid() -> String {
    crate::current_user_sid().unwrap_or_else(|| {
        std::env::var("USERNAME").unwrap_or_else(|_| "default-user".to_string())
    })
}

/// Held for the lifetime of the primary GUI process. Closing the handle on
/// Drop (and on process termination by the OS) releases the mutex so a later
/// launch is never permanently locked out after a crash.
pub struct SingleInstanceGuard {
    mutex: HANDLE,
    event: HANDLE,
    stop: Arc<AtomicBool>,
    listener: std::sync::Mutex<Option<std::thread::JoinHandle<()>>>,
}

// Handles are only passed to thread-safe Win32 calls; CloseHandle runs after
// the listener thread is stopped and joined.
unsafe impl Send for SingleInstanceGuard {}
unsafe impl Sync for SingleInstanceGuard {}

impl SingleInstanceGuard {
    /// Try to become the primary instance for this user + scope. Returns
    /// `Ok(None)` when another live process already holds it.
    pub fn acquire(scope: &str) -> std::io::Result<Option<Self>> {
        Self::acquire_for_sid(&current_namespace_sid(), scope)
    }

    pub fn acquire_for_sid(sid: &str, scope: &str) -> std::io::Result<Option<Self>> {
        let mname = wide(&mutex_name(sid, scope));
        let ename = wide(&activation_event_name(sid, scope));
        unsafe {
            let mutex = CreateMutexW(std::ptr::null_mut(), 1, mname.as_ptr());
            if mutex.is_null() {
                return Err(std::io::Error::last_os_error());
            }
            let err = GetLastError();
            if err == ERROR_ALREADY_EXISTS {
                CloseHandle(mutex);
                return Ok(None);
            }
            if err != ERROR_SUCCESS {
                CloseHandle(mutex);
                return Err(std::io::Error::from_raw_os_error(err as i32));
            }
            // Auto-reset event: one signal wakes the listener once.
            let event = CreateEventW(std::ptr::null_mut(), 0, 0, ename.as_ptr());
            if event.is_null() {
                let e = std::io::Error::last_os_error();
                CloseHandle(mutex);
                return Err(e);
            }
            Ok(Some(Self {
                mutex,
                event,
                stop: Arc::new(AtomicBool::new(false)),
                listener: std::sync::Mutex::new(None),
            }))
        }
    }

    /// Start listening for activation requests from later launches.
    pub fn start_listener<F>(&self, on_activate: F)
    where
        F: Fn() + Send + 'static,
    {
        let mut slot = self.listener.lock().unwrap_or_else(|p| p.into_inner());
        if slot.is_some() {
            return;
        }
        let event = unsafe {
            let mut out: HANDLE = std::ptr::null_mut();
            if DuplicateHandle(
                GetCurrentProcess(),
                self.event,
                GetCurrentProcess(),
                &mut out,
                0,
                0,
                DUPLICATE_SAME_ACCESS,
            ) != 0
            {
                out
            } else {
                std::ptr::null_mut()
            }
        };
        if event.is_null() {
            return;
        }
        let event_addr = event as usize;
        let stop = Arc::clone(&self.stop);
        let handle = std::thread::spawn(move || {
            let event = event_addr as HANDLE;
            while !stop.load(Ordering::SeqCst) {
                let rc = unsafe { WaitForSingleObject(event, 500) };
                if rc == WAIT_OBJECT_0 {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    on_activate();
                }
            }
            unsafe { CloseHandle(event); };
        });
        *slot = Some(handle);
    }

    /// Ask the already-running instance to bring its main window to the front.
    /// Retries briefly to tolerate an instance still inside Tauri startup.
    pub fn signal_existing(scope: &str) -> bool {
        Self::signal_existing_for_sid(&current_namespace_sid(), scope)
    }

    pub fn signal_existing_for_sid(sid: &str, scope: &str) -> bool {
        let ename = wide(&activation_event_name(sid, scope));
        for attempt in 0..8 {
            unsafe {
                let ev = OpenEventW(EVENT_MODIFY_STATE | SYNCHRONIZE, 0, ename.as_ptr());
                if !ev.is_null() {
                    let ok = SetEvent(ev) != 0;
                    CloseHandle(ev);
                    if ok {
                        return true;
                    }
                }
            }
            if attempt < 7 {
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
        }
        false
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        unsafe {
            SetEvent(self.event);
            if let Some(h) = self.listener.get_mut().unwrap_or_else(|p| p.into_inner()).take() {
                let _ = h.join();
            }
            CloseHandle(self.event);
            CloseHandle(self.mutex);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_namespaced_and_deterministic() {
        let a1 = mutex_name("S-1-5-21-1", "gui");
        let a2 = mutex_name("S-1-5-21-1", "gui");
        let b = mutex_name("S-1-5-21-2", "gui");
        let c = mutex_name("S-1-5-21-1", "other");
        assert_eq!(a1, a2);
        assert_ne!(a1, b);
        assert_ne!(a1, c);
        assert!(a1.starts_with("Local\\"));
        assert!(activation_event_name("S-1-5-21-1", "gui").starts_with("Local\\"));
    }

    #[test]
    fn second_acquire_is_rejected_until_first_drops_and_signals_arrive() {
        let scope = format!("test-{}", std::process::id());
        let sid = "S-1-5-21-unit-test";
        let first = SingleInstanceGuard::acquire_for_sid(sid, &scope)
            .expect("acquire")
            .expect("first instance");
        assert!(SingleInstanceGuard::acquire_for_sid(sid, &scope)
            .expect("acquire second")
            .is_none());

        let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let hits2 = Arc::clone(&hits);
        first.start_listener(move || {
            hits2.fetch_add(1, Ordering::SeqCst);
        });
        assert!(SingleInstanceGuard::signal_existing_for_sid(sid, &scope));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while hits.load(Ordering::SeqCst) == 0 && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        drop(first);
        let again = SingleInstanceGuard::acquire_for_sid(sid, &scope)
            .expect("re-acquire after drop")
            .expect("mutex released after drop");
        drop(again);
    }
}
