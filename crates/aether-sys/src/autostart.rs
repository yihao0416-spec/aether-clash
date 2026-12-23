//! Per-user autostart via `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

use crate::win_ffi as ffi;
use crate::SysError;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE_NAME: &str = "AetherClash";

/// Read the registered autostart command, if any.
pub fn get_command() -> Result<Option<String>, SysError> {
    let sub = ffi::wide(RUN_KEY);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe { ffi::RegOpenKeyExW(ffi::HKEY_CURRENT_USER, sub.as_ptr(), 0, ffi::KEY_READ, &mut key) };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegOpenKeyExW failed ({rc})")));
    }
    let name = ffi::wide(VALUE_NAME);
    let mut value_type: ffi::DWORD = 0;
    let mut size: ffi::DWORD = 0;
    let rc = unsafe {
        ffi::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            std::ptr::null_mut(),
            &mut size,
        )
    };
    if rc != ffi::ERROR_SUCCESS {
        unsafe { ffi::RegCloseKey(key) };
        return Ok(None);
    }
    let mut buf = vec![0u8; size as usize];
    let mut size2 = size;
    let rc = unsafe {
        ffi::RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null_mut(),
            &mut value_type,
            buf.as_mut_ptr(),
            &mut size2,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegQueryValueExW(data) failed ({rc})")));
    }
    let mut u16s: Vec<u16> = Vec::with_capacity(buf.len() / 2);
    for chunk in buf.chunks_exact(2) {
        u16s.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Ok(Some(ffi::from_wide_until_nul(&u16s)))
}

/// `true` when the autostart value exists.
pub fn is_enabled() -> Result<bool, SysError> {
    Ok(get_command()?.is_some())
}

/// Register `command` for autostart (idempotent).
pub fn enable(command: &str) -> Result<(), SysError> {
    let sub = ffi::wide(RUN_KEY);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe {
        ffi::RegCreateKeyExW(
            ffi::HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            std::ptr::null(),
            0,
            ffi::KEY_WRITE,
            std::ptr::null_mut(),
            &mut key,
            std::ptr::null_mut(),
        )
    };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegCreateKeyExW(Run) failed ({rc})")));
    }
    let name = ffi::wide(VALUE_NAME);
    let wide_data = ffi::wide(command);
    let bytes: Vec<u8> = wide_data.iter().flat_map(|u| u.to_le_bytes()).collect();
    let rc = unsafe {
        ffi::RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            ffi::REG_SZ,
            bytes.as_ptr(),
            bytes.len() as ffi::DWORD,
        )
    };
    unsafe { ffi::RegCloseKey(key) };
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegSetValueExW(Run) failed ({rc})")));
    }
    Ok(())
}

/// Remove the autostart value (idempotent).
pub fn disable() -> Result<(), SysError> {
    let sub = ffi::wide(RUN_KEY);
    let mut key: ffi::HKEY = std::ptr::null_mut();
    let rc = unsafe { ffi::RegOpenKeyExW(ffi::HKEY_CURRENT_USER, sub.as_ptr(), 0, ffi::KEY_WRITE, &mut key) };
    if rc == ffi::ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    if rc != ffi::ERROR_SUCCESS {
        return Err(SysError::Os(format!("RegOpenKeyExW(Run) failed ({rc})")));
    }
    let name = ffi::wide(VALUE_NAME);
    let rc = unsafe { ffi::RegDeleteValueW(key, name.as_ptr()) };
    unsafe { ffi::RegCloseKey(key) };
    if rc == ffi::ERROR_SUCCESS || rc == ffi::ERROR_FILE_NOT_FOUND {
        Ok(())
    } else {
        Err(SysError::Os(format!("RegDeleteValueW(Run) failed ({rc})")))
    }
}
