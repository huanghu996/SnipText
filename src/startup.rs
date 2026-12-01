use crate::config::wide;
use std::os::windows::ffi::OsStrExt;
use std::{path::Path, ptr};
use windows_sys::core::w;
use windows_sys::Win32::{
    Foundation::{ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_SUCCESS},
    System::Registry::*,
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";

#[derive(Clone, Debug, PartialEq, Eq)]
struct Value {
    kind: u32,
    bytes: Vec<u8>,
}

fn command(path: &Path) -> Value {
    let quote = u16::from(b'"');
    let line: Vec<_> = std::iter::once(quote)
        .chain(path.as_os_str().encode_wide())
        .chain([quote, 0])
        .collect();
    Value {
        kind: REG_SZ,
        bytes: line.into_iter().flat_map(u16::to_le_bytes).collect(),
    }
}

fn current_command() -> Result<Value, String> {
    Ok(command(
        &std::env::current_exe().map_err(|_| "无法定位当前 SnipText 程序。")?,
    ))
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        unsafe {
            RegCloseKey(self.0);
        }
    }
}

fn missing(code: u32) -> bool {
    matches!(code, ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND)
}

fn read(root: HKEY, subkey: &str) -> Result<Option<Value>, String> {
    // Use a read-only handle and retain the original bytes (including the type)
    // so a failed settings save can restore even a noncanonical command.
    let mut handle = ptr::null_mut();
    let code =
        unsafe { RegOpenKeyExW(root, wide(subkey).as_ptr(), 0, KEY_QUERY_VALUE, &mut handle) };
    if missing(code) {
        return Ok(None);
    }
    if code != ERROR_SUCCESS {
        return Err(format!("无法读取 Windows 登录启动项（{code}）。"));
    }
    let key = Key(handle);
    let mut kind = 0;
    let mut len = 0;
    let query = |kind: &mut u32, buffer: *mut u8, len: &mut u32| unsafe {
        RegQueryValueExW(key.0, w!("SnipText"), ptr::null_mut(), kind, buffer, len)
    };
    let code = query(&mut kind, ptr::null_mut(), &mut len);
    if missing(code) {
        return Ok(None);
    }
    if code != ERROR_SUCCESS {
        return Err(format!("无法读取登录启动项（{code}）。"));
    }
    if len > 65_536 {
        return Err("登录启动项数据异常，请在 Windows 启动应用中检查 SnipText。".into());
    }
    let mut bytes = vec![0; len as usize];
    let code = query(&mut kind, bytes.as_mut_ptr(), &mut len);
    if missing(code) {
        return Ok(None);
    }
    if code != ERROR_SUCCESS {
        return Err(format!("登录启动项读取中断（{code}），请重试。"));
    }
    bytes.truncate(len as usize);
    Ok(Some(Value { kind, bytes }))
}

fn write(root: HKEY, subkey: &str, value: Option<&Value>) -> Result<(), String> {
    let path = wide(subkey);
    let code = unsafe {
        match value {
            Some(value) => RegSetKeyValueW(
                root,
                path.as_ptr(),
                w!("SnipText"),
                value.kind,
                value.bytes.as_ptr().cast(),
                value.bytes.len() as u32,
            ),
            None => RegDeleteKeyValueW(root, path.as_ptr(), w!("SnipText")),
        }
    };
    if code == ERROR_SUCCESS || (value.is_none() && missing(code)) {
        Ok(())
    } else {
        Err(format!("无法更改 Windows 登录启动项（{code}）。"))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Approval {
    Allowed,
    Disabled,
    Unknown,
}

fn approval(value: Option<&Value>) -> Approval {
    let Some(value) = value else {
        return Approval::Allowed;
    };
    // Explorer records the state as a DWORD followed by an 8-byte timestamp.
    // Only change a recognized per-user Disable record on explicit repair.
    if value.kind != REG_BINARY || value.bytes.len() != 12 {
        return Approval::Unknown;
    }
    match &value.bytes[..4] {
        [0 | 2, 0, 0, 0] => Approval::Allowed,
        [3, 0, 0, 0] => Approval::Disabled,
        _ => Approval::Unknown,
    }
}

const LONG_COMMAND: &str =
    "当前程序路径超过 Windows 登录启动命令的 260 字符限制。请移到较短的路径。";

impl Value {
    fn too_long_for_run(&self) -> bool {
        self.bytes.len() > (260 + 1) * 2
    }
}

pub struct StartupStatus {
    too_long: bool,
    registered: bool,
    current: bool,
    approval: Approval,
}

impl StartupStatus {
    pub fn message(&self, preferred: bool) -> &'static str {
        if preferred && self.too_long {
            return LONG_COMMAND;
        }
        match (preferred, self.registered, self.current, self.approval) {
            (false, false, _, _) => "未注册登录启动项。",
            (false, true, _, _) => "Windows 仍有 SnipText 启动项。可修复以移除。",
            (true, _, _, Approval::Unknown) => {
                "Windows 启动授权状态未知。请在「设置 → 应用 → 启动」中检查 SnipText。"
            }
            (true, _, _, Approval::Disabled) => {
                "Windows 已禁用此启动项。修复后将使用当前程序在登录时启动。"
            }
            (true, false, _, _) => "缺少登录启动项。可修复以注册当前程序。",
            (true, true, false, _) => "已登记的程序路径或参数与当前程序不符。可修复以更新。",
            (true, true, true, _) => "已注册当前程序，Windows 未禁用此启动项。",
        }
    }

    pub fn repair_available(&self, preferred: bool) -> bool {
        if preferred {
            !self.too_long
                && self.approval != Approval::Unknown
                && (!self.current || self.approval == Approval::Disabled)
        } else {
            self.registered
        }
    }
}

struct Entries {
    run: Option<Value>,
    approval: Option<Value>,
}

impl Entries {
    fn read(root: HKEY) -> Result<Self, String> {
        Ok(Self {
            run: read(root, RUN)?,
            approval: read(root, APPROVED)?,
        })
    }
    fn status(&self, command: &Value) -> StartupStatus {
        StartupStatus {
            too_long: command.too_long_for_run(),
            registered: self.run.is_some(),
            current: self.run.as_ref() == Some(command),
            approval: approval(self.approval.as_ref()),
        }
    }
}

pub fn status() -> Result<StartupStatus, String> {
    Ok(Entries::read(HKEY_CURRENT_USER)?.status(&current_command()?))
}

struct Edit {
    subkey: &'static str,
    before: Option<Value>,
    after: Option<Value>,
}

pub struct StartupChange {
    root: HKEY,
    edits: Vec<Edit>,
}

impl StartupChange {
    fn apply(
        &mut self,
        subkey: &'static str,
        before: Option<Value>,
        after: Option<Value>,
    ) -> Result<(), String> {
        if before != after {
            if subkey == RUN && after.as_ref().is_some_and(Value::too_long_for_run) {
                return Err(LONG_COMMAND.into());
            }
            if read(self.root, subkey)? != before {
                return Err("Windows 启动项已在其他地方更改，请刷新后重试。".into());
            }
            write(self.root, subkey, after.as_ref())?;
            self.edits.push(Edit {
                subkey,
                before,
                after,
            });
        }
        Ok(())
    }

    pub fn rollback(self) -> Result<(), String> {
        let mut results = Ok(());
        for edit in self.edits.into_iter().rev() {
            let result = match read(self.root, edit.subkey) {
                Ok(now) if now == edit.before => Ok(()),
                Ok(now) if now == edit.after => write(self.root, edit.subkey, edit.before.as_ref()),
                Ok(_) => Err("启动项已在其他地方更改，保留了外部更改。".into()),
                Err(error) => Err(error),
            };
            results = results.and(result);
        }
        results
    }
}

fn repair_in(root: HKEY, desired: Option<Value>) -> Result<StartupChange, String> {
    let enabled = desired.is_some();
    let entries = Entries::read(root)?;
    let approved = approval(entries.approval.as_ref());
    if enabled && approved == Approval::Unknown {
        return Err("Windows 启动授权状态未知，请先在系统的「启动」设置中检查 SnipText。".into());
    }
    let mut change = StartupChange {
        root,
        edits: Vec::new(),
    };
    change.apply(RUN, entries.run, desired)?;
    if enabled && approved == Approval::Disabled {
        if let Err(error) = change.apply(APPROVED, entries.approval, None) {
            change.rollback().map_err(|rollback| {
                format!(
                    "{} {}",
                    crate::i18n::message(&error),
                    crate::i18n::message(&rollback)
                )
            })?;
            return Err(error);
        }
    }
    Ok(change)
}

pub fn repair(enabled: bool) -> Result<StartupChange, String> {
    let desired = if enabled {
        Some(current_command()?)
    } else {
        None
    };
    repair_in(HKEY_CURRENT_USER, desired)
}

fn initialize_in(root: HKEY, command: Value) -> Result<(), String> {
    let entries = Entries::read(root)?;
    if entries.run.is_none() && entries.approval.is_none() {
        StartupChange {
            root,
            edits: Vec::new(),
        }
        .apply(RUN, None, Some(command))?;
    }
    Ok(())
}

// Called only when a new profile is created, never on ordinary app launches.
pub fn initialize_new_profile() -> Result<(), String> {
    initialize_in(HKEY_CURRENT_USER, current_command()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    // Pass this real key as our private HKCU root. No process-wide registry
    // redirection is involved; concurrent tests and the user's Run key are untouched.
    struct Registry {
        key: Key,
        path: Vec<u16>,
    }

    impl Registry {
        fn new() -> Self {
            static ID: AtomicUsize = AtomicUsize::new(0);
            let path = wide(&format!(
                r"Software\SnipText.StartupTest-{}-{}",
                std::process::id(),
                ID.fetch_add(1, Ordering::Relaxed)
            ));
            let mut handle = ptr::null_mut();
            let mut disposition = 0;
            let code = unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    path.as_ptr(),
                    0,
                    ptr::null_mut(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_ALL_ACCESS,
                    ptr::null(),
                    &mut handle,
                    &mut disposition,
                )
            };
            assert_eq!(code, ERROR_SUCCESS);
            assert_eq!(disposition, REG_CREATED_NEW_KEY);
            Self {
                key: Key(handle),
                path,
            }
        }
    }

    impl Drop for Registry {
        fn drop(&mut self) {
            unsafe {
                RegDeleteTreeW(HKEY_CURRENT_USER, self.path.as_ptr());
            }
        }
    }

    fn sample() -> Value {
        command(Path::new(r"C:\测试 程序\SnipText.exe"))
    }

    fn value(kind: u32, bytes: &[u8]) -> Value {
        Value {
            kind,
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn a_long_path_can_still_inspect_and_remove_an_existing_registration() {
        let registry = Registry::new();
        let root = registry.key.0;
        let long = command(
            &Path::new(r"C:\")
                .join("long".repeat(70))
                .join("SnipText.exe"),
        );
        write(root, RUN, Some(&sample())).unwrap();
        let status = Entries::read(root).unwrap().status(&long);
        assert_eq!(status.message(true), LONG_COMMAND);
        assert!(!status.repair_available(true) && status.repair_available(false));
        assert!(repair_in(root, Some(long)).is_err());
        assert_eq!(read(root, RUN).unwrap(), Some(sample()));
        repair_in(root, None).unwrap();
        assert!(read(root, RUN).unwrap().is_none());
    }

    #[test]
    fn the_registered_command_launches_a_native_binary_from_a_path_with_spaces() {
        use std::fs;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{
            CreateProcessW, GetExitCodeProcess, WaitForSingleObject, CREATE_NO_WINDOW,
            PROCESS_INFORMATION, STARTUPINFOW,
        };
        let registry = Registry::new();
        let work = std::env::temp_dir().join(format!(
            "SnipText 登录测试 {}",
            crate::config::new_service_id()
        ));
        fs::create_dir(&work).unwrap();
        let binary = work.join("SnipText fixture.exe");
        // where.exe with no arguments exits immediately without touching other
        // processes, the real configuration, the user's files, or the registry.
        let system = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        fs::copy(system.join("System32/where.exe"), &binary).unwrap();
        initialize_in(registry.key.0, command(&binary)).unwrap();
        let value = read(registry.key.0, RUN).unwrap().unwrap();
        let mut line: Vec<u16> = value
            .bytes
            .chunks_exact(2)
            .map(|p| u16::from_le_bytes([p[0], p[1]]))
            .collect();
        assert_eq!(
            String::from_utf16(&line[..line.len() - 1]).unwrap(),
            format!("\"{}\"", binary.display())
        );
        unsafe {
            let mut startup: STARTUPINFOW = std::mem::zeroed();
            startup.cb = std::mem::size_of_val(&startup) as u32;
            let mut child: PROCESS_INFORMATION = std::mem::zeroed();
            assert_ne!(
                CreateProcessW(
                    ptr::null(),
                    line.as_mut_ptr(),
                    ptr::null(),
                    ptr::null(),
                    0,
                    CREATE_NO_WINDOW,
                    ptr::null(),
                    ptr::null(),
                    &startup,
                    &mut child
                ),
                0
            );
            assert_eq!(WaitForSingleObject(child.hProcess, 5000), WAIT_OBJECT_0);
            let mut exit_code = 0;
            assert_ne!(GetExitCodeProcess(child.hProcess, &mut exit_code), 0);
            assert_eq!(exit_code, 2);
            CloseHandle(child.hThread);
            CloseHandle(child.hProcess);
        }
        fs::remove_file(binary).unwrap();
        fs::remove_dir(work).unwrap();
    }

    #[test]
    fn read_only_status_and_new_profile_do_not_overwrite_user_choices() {
        let reg = Registry::new();
        let root = reg.key.0;
        assert!(Entries::read(root)
            .unwrap()
            .status(&sample())
            .repair_available(true));
        let mut key = ptr::null_mut();
        assert!(missing(unsafe {
            RegOpenKeyExW(root, wide(RUN).as_ptr(), 0, KEY_QUERY_VALUE, &mut key)
        }));

        let disabled = value(REG_BINARY, &[3, 0, 0, 0, 11, 22, 33, 44, 55, 66, 77, 88]);
        write(root, APPROVED, Some(&disabled)).unwrap();
        initialize_in(root, sample()).unwrap();
        assert!(read(root, RUN).unwrap().is_none());
        assert_eq!(read(root, APPROVED).unwrap(), Some(disabled.clone()));

        write(root, APPROVED, None).unwrap();
        initialize_in(root, sample()).unwrap();
        assert_eq!(read(root, RUN).unwrap(), Some(sample()));
        let healthy = Entries::read(root).unwrap().status(&sample());
        assert!(!healthy.repair_available(true));
        assert!(healthy.repair_available(false));
        assert!(repair_in(root, Some(sample())).unwrap().edits.is_empty());

        let moved = command(Path::new(r"C:\Other\SnipText.exe"));
        write(root, RUN, Some(&moved)).unwrap();
        initialize_in(root, sample()).unwrap();
        assert_eq!(read(root, RUN).unwrap(), Some(moved.clone()));
        let stale = Entries::read(root).unwrap().status(&sample());
        assert!(stale.message(true).contains("路径或参数") && stale.repair_available(true));
    }

    #[test]
    fn explicit_repair_and_rollback_restore_only_sniptext_and_original_bytes() {
        let reg = Registry::new();
        let root = reg.key.0;
        let disabled = value(REG_BINARY, &[3, 0, 0, 0, 99, 1, 2, 3, 4, 5, 6, 7]);
        let wrong = Value {
            kind: REG_EXPAND_SZ,
            bytes: wide(r#""C:\测试 程序\SnipText.exe" --update-helper"#)
                .into_iter()
                .flat_map(u16::to_le_bytes)
                .collect(),
        };
        write(root, RUN, Some(&wrong)).unwrap();
        write(root, APPROVED, Some(&disabled)).unwrap();
        for path in [RUN, APPROVED] {
            let other = [8u8; 6];
            assert_eq!(
                unsafe {
                    RegSetKeyValueW(
                        root,
                        wide(path).as_ptr(),
                        w!("Another Program"),
                        REG_BINARY,
                        other.as_ptr().cast(),
                        6,
                    )
                },
                ERROR_SUCCESS
            );
        }
        let before = Entries::read(root).unwrap().status(&sample());
        assert!(before.repair_available(true) && before.message(true).contains("已禁用"));
        let change = repair_in(root, Some(sample())).unwrap();
        assert_eq!(read(root, RUN).unwrap(), Some(sample()));
        assert!(read(root, APPROVED).unwrap().is_none());
        assert!(repair_in(root, Some(sample())).unwrap().edits.is_empty());
        change.rollback().unwrap();
        assert_eq!(read(root, RUN).unwrap(), Some(wrong.clone()));
        assert_eq!(read(root, APPROVED).unwrap(), Some(disabled.clone()));
        let remove = repair_in(root, None).unwrap();
        assert!(read(root, RUN).unwrap().is_none());
        assert_eq!(read(root, APPROVED).unwrap(), Some(disabled));
        assert!(repair_in(root, None).unwrap().edits.is_empty());
        remove.rollback().unwrap();
        assert_eq!(read(root, RUN).unwrap(), Some(wrong));
        for path in [RUN, APPROVED] {
            let mut bytes = [0u8; 6];
            let mut len = bytes.len() as u32;
            assert_eq!(
                unsafe {
                    RegGetValueW(
                        root,
                        wide(path).as_ptr(),
                        w!("Another Program"),
                        RRF_RT_REG_BINARY,
                        ptr::null_mut(),
                        bytes.as_mut_ptr().cast(),
                        &mut len,
                    )
                },
                ERROR_SUCCESS
            );
            assert_eq!(bytes, [8; 6]);
        }
    }

    #[test]
    fn unsupported_windows_records_and_intervening_external_edits_are_preserved() {
        let reg = Registry::new();
        let root = reg.key.0;
        let future = value(REG_BINARY, &[7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        write(root, APPROVED, Some(&future)).unwrap();
        assert!(repair_in(root, Some(sample())).is_err());
        assert_eq!(read(root, APPROVED).unwrap(), Some(future));
        assert!(read(root, RUN).unwrap().is_none());
        let status = Entries::read(root).unwrap().status(&sample());
        assert!(!status.repair_available(true) && status.message(true).contains("未知"));
        write(root, APPROVED, None).unwrap();
        let change = repair_in(root, Some(sample())).unwrap();
        let external = command(Path::new(r"C:\OtherInstance\SnipText.exe"));
        write(root, RUN, Some(&external)).unwrap();
        assert!(change.rollback().is_err());
        assert_eq!(read(root, RUN).unwrap(), Some(external));
    }
}
