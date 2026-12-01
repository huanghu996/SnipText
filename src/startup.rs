use crate::config::wide;
use std::{mem, ptr};
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

// Only this application's value in the current user's logon entries is touched.
pub fn configure(enabled: bool) -> Result<(), String> {
    let path = std::env::current_exe().map_err(|e| e.to_string())?;
    let entry = wide(&format!("\"{}\"", path.display()));
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = wide("SnipText");
    unsafe {
        let mut handle = ptr::null_mut();
        let open = RegCreateKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            ptr::null_mut(),
            0,
            KEY_QUERY_VALUE | KEY_SET_VALUE,
            ptr::null(),
            &mut handle,
            ptr::null_mut(),
        );
        if open != ERROR_SUCCESS {
            return Err(format!("无法打开登录启动设置（{open}）。"));
        }
        let mut bytes = 0u32;
        let query = RegQueryValueExW(
            handle,
            name.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        );
        let code = if enabled {
            let mut existing = vec![0u16; (bytes as usize + 1) / 2];
            let matches = query == ERROR_SUCCESS
                && !existing.is_empty()
                && RegQueryValueExW(
                    handle,
                    name.as_ptr(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    existing.as_mut_ptr().cast(),
                    &mut bytes,
                ) == ERROR_SUCCESS
                && existing == entry;
            if matches {
                ERROR_SUCCESS
            } else {
                RegSetValueExW(
                    handle,
                    name.as_ptr(),
                    0,
                    REG_SZ,
                    entry.as_ptr().cast(),
                    mem::size_of_val(entry.as_slice()) as u32,
                )
            }
        } else if query == ERROR_FILE_NOT_FOUND {
            ERROR_SUCCESS
        } else {
            RegDeleteValueW(handle, name.as_ptr())
        };
        RegCloseKey(handle);
        if code == ERROR_SUCCESS {
            Ok(())
        } else {
            Err(format!("无法保存登录启动设置（{code}）。"))
        }
    }
}
