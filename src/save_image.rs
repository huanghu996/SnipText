use crate::{capture::Crop, config::wide};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{BufWriter, Write},
    mem,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::atomic::{AtomicU64, Ordering},
};
use windows::{
    core::{w, HRESULT, PCWSTR, PWSTR},
    Win32::{
        Foundation::{ERROR_CANCELLED, HWND as DialogOwner},
        System::Com::{
            CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
            COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
        },
        UI::Shell::{
            Common::COMDLG_FILTERSPEC, FileOpenDialog, FileSaveDialog, IFileDialog, IShellItem,
            SHCreateItemFromParsingName, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR,
            FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS, SIGDN_FILESYSPATH,
        },
    },
};
use windows_sys::Win32::{
    Foundation::{HWND, SYSTEMTIME},
    System::SystemInformation::GetLocalTime,
    UI::Shell::{FOLDERID_Downloads, SHGetKnownFolderPath, KF_FLAG_CREATE, KF_FLAG_DONT_VERIFY},
};

unsafe fn take_shell_path(path: PWSTR) -> PathBuf {
    let result = PathBuf::from(OsString::from_wide(path.as_wide()));
    CoTaskMemFree(Some(path.0.cast()));
    result
}

fn downloads(flags: i32) -> Result<PathBuf, String> {
    unsafe {
        let mut path = null_mut();
        let hr = SHGetKnownFolderPath(&FOLDERID_Downloads, flags as u32, null_mut(), &mut path);
        if hr < 0 || path.is_null() {
            CoTaskMemFree(Some(path.cast()));
            return Err("无法找到系统下载文件夹，请在设置中指定截图保存目录。".into());
        }
        Ok(take_shell_path(PWSTR(path)))
    }
}

pub fn default_directory() -> Result<PathBuf, String> {
    downloads(KF_FLAG_DONT_VERIFY)
}

#[derive(Clone, Copy)]
enum DialogKind {
    Screenshot,
    Folder,
    ExportConfig,
    ImportConfig,
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

unsafe fn file_dialog(kind: DialogKind) -> windows::core::Result<IFileDialog> {
    let class = match kind {
        DialogKind::Screenshot | DialogKind::ExportConfig => &FileSaveDialog,
        DialogKind::Folder | DialogKind::ImportConfig => &FileOpenDialog,
    };
    let dialog: IFileDialog = CoCreateInstance(class, None, CLSCTX_INPROC_SERVER)?;
    let options = dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
    match kind {
        DialogKind::Screenshot => {
            dialog.SetOptions(options | FOS_OVERWRITEPROMPT)?;
            dialog.SetTitle(PCWSTR(wide(crate::i18n::tr("保存截图")).as_ptr()))?;
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(wide(crate::i18n::tr("PNG 图片 (*.png)")).as_ptr()),
                pszSpec: w!("*.png"),
            }])?;
            dialog.SetDefaultExtension(w!("png"))?;
            let mut now: SYSTEMTIME = mem::zeroed();
            GetLocalTime(&mut now);
            let name = wide(&format!(
                "{} {:04}-{:02}-{:02} {:02}{:02}{:02}.png",
                crate::i18n::tr("截图"),
                now.wYear,
                now.wMonth,
                now.wDay,
                now.wHour,
                now.wMinute,
                now.wSecond
            ));
            dialog.SetFileName(PCWSTR(name.as_ptr()))?;
        }
        DialogKind::Folder => {
            dialog.SetOptions(options | FOS_PICKFOLDERS)?;
            dialog.SetTitle(PCWSTR(wide(crate::i18n::tr("选择截图保存目录")).as_ptr()))?;
        }
        DialogKind::ExportConfig | DialogKind::ImportConfig => {
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: PCWSTR(
                    wide(crate::i18n::tr("SnipText 加密配置备份 (*.snipconfig)")).as_ptr(),
                ),
                pszSpec: w!("*.snipconfig"),
            }])?;
            dialog.SetDefaultExtension(w!("snipconfig"))?;
            if matches!(kind, DialogKind::ExportConfig) {
                dialog.SetOptions(options | FOS_OVERWRITEPROMPT)?;
                dialog.SetTitle(PCWSTR(wide(crate::i18n::tr("导出加密配置")).as_ptr()))?;
                dialog.SetFileName(PCWSTR(
                    wide(crate::i18n::tr("SnipText-配置备份.snipconfig")).as_ptr(),
                ))?;
            } else {
                dialog.SetOptions(options | FOS_FILEMUSTEXIST)?;
                dialog.SetTitle(PCWSTR(wide(crate::i18n::tr("导入加密配置")).as_ptr()))?;
            }
        }
    }
    Ok(dialog)
}

fn choose(
    owner: HWND,
    directory: Option<&Path>,
    kind: DialogKind,
) -> Result<Option<PathBuf>, String> {
    let requested = directory.filter(|p| p.is_absolute() && p.is_dir());
    let folder = match requested {
        Some(p) => Some(p.to_path_buf()),
        None if matches!(kind, DialogKind::ExportConfig | DialogKind::ImportConfig) => None,
        None => match downloads(KF_FLAG_CREATE) {
            Ok(downloads) => Some(downloads),
            // The picker must remain usable to repair an unavailable Downloads location.
            Err(_) if matches!(kind, DialogKind::Folder) => None,
            Err(e) => return Err(e),
        },
    };
    let dialog_error = "无法打开文件选择窗口，请稍后再试。";
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)
            .ok()
            .map_err(|_| dialog_error)?;
        let _apartment = Apartment;
        let dialog = file_dialog(kind).map_err(|_| dialog_error)?;
        if let Some(folder) = folder {
            let path: Vec<_> = folder.as_os_str().encode_wide().chain(Some(0)).collect();
            let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)
                .map_err(|_| "无法打开截图保存目录，请在设置中重新选择。")?;
            // SetFolder overrides Explorer's most recently used folder on every invocation.
            dialog
                .SetFolder(&item)
                .map_err(|_| "无法打开截图保存目录，请在设置中重新选择。")?;
        }
        if let Err(e) = dialog.Show((!owner.is_null()).then_some(DialogOwner(owner))) {
            return if e.code() == HRESULT::from_win32(ERROR_CANCELLED.0) {
                Ok(None)
            } else {
                Err(dialog_error.into())
            };
        }
        let result = dialog
            .GetResult()
            .and_then(|item| item.GetDisplayName(SIGDN_FILESYSPATH))
            .map_err(|_| "无法读取所选位置，请重新选择。")?;
        Ok(Some(take_shell_path(result)))
    }
}

pub fn choose_path(owner: HWND, directory: Option<&Path>) -> Result<Option<PathBuf>, String> {
    choose(owner, directory, DialogKind::Screenshot)
}

pub fn choose_directory(owner: HWND, initial: Option<&Path>) -> Result<Option<PathBuf>, String> {
    choose(owner, initial, DialogKind::Folder)
}

pub fn choose_config_export(owner: HWND) -> Result<Option<PathBuf>, String> {
    choose(owner, None, DialogKind::ExportConfig)
}

pub fn choose_config_import(owner: HWND) -> Result<Option<PathBuf>, String> {
    choose(owner, None, DialogKind::ImportConfig)
}

static SEQUENCE: AtomicU64 = AtomicU64::new(0);

pub fn write_png(path: &Path, crop: &Crop) -> Result<(), String> {
    let parent = path.parent().ok_or("请选择一个文件夹来保存截图。")?;
    let (temporary, file) = loop {
        let n = SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".SnipText-{}-{n}.tmp", std::process::id()));
        match File::create_new(&tmp) {
            Ok(file) => break (tmp, file),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("这个文件夹无法写入，请换一个位置保存。".into()),
        }
    };
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut writer = BufWriter::new(file);
        let mut png = png::Encoder::new(&mut writer, crop.width, crop.height);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.set_compression(png::Compression::Fast);
        let mut png = png.write_header()?;
        let mut stream = png.stream_writer_with_size(64 * 1024)?;
        stream.write_all(&crop.rgba)?;
        stream.finish()?;
        png.finish()?;
        writer.into_inner()?.sync_all()?;
        fs::rename(&temporary, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
        return Err("图片没能保存。请检查磁盘空间，或换一个文件名再试。".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_dialogs_keep_the_png_name_and_use_filesystem_folders() {
        assert!(default_directory().unwrap().is_absolute());
        unsafe {
            CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok().unwrap();
            let _apartment = Apartment;
            let save = file_dialog(DialogKind::Screenshot).unwrap();
            let save_flags = FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT | FOS_PATHMUSTEXIST;
            assert_eq!(save.GetOptions().unwrap() & save_flags, save_flags);
            let name = take_shell_path(save.GetFileName().unwrap());
            assert_eq!(name.extension().unwrap(), "png");
            assert!(name.to_string_lossy().starts_with("截图 "));
            let picker = file_dialog(DialogKind::Folder).unwrap();
            let picker_flags = FOS_FORCEFILESYSTEM | FOS_PICKFOLDERS;
            assert_eq!(picker.GetOptions().unwrap() & picker_flags, picker_flags);
            let export = file_dialog(DialogKind::ExportConfig).unwrap();
            assert_eq!(export.GetOptions().unwrap() & save_flags, save_flags);
            assert_eq!(
                take_shell_path(export.GetFileName().unwrap())
                    .extension()
                    .unwrap(),
                "snipconfig"
            );
            let import = file_dialog(DialogKind::ImportConfig).unwrap();
            let import_flags = FOS_FORCEFILESYSTEM | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST;
            assert_eq!(import.GetOptions().unwrap() & import_flags, import_flags);
        }
    }

    #[test]
    fn replaces_file_with_original_rgba_and_preserves_it_after_failed_encode() {
        let path =
            std::env::temp_dir().join(format!("SnipText-save-test-{}.png", std::process::id()));
        fs::write(&path, b"previous").unwrap();
        let mut crop = Crop {
            width: 2,
            height: 1,
            rgba: vec![240, 100, 0, 255, 30, 40, 50, 255],
        };
        write_png(&path, &crop).unwrap();
        let mut reader = png::Decoder::new(File::open(&path).unwrap())
            .read_info()
            .unwrap();
        let mut bytes = vec![0u8; reader.output_buffer_size()];
        reader.next_frame(&mut bytes).unwrap();
        assert_eq!(bytes, crop.rgba);
        drop(reader);
        let before = fs::read(&path).unwrap();
        crop.rgba.clear();
        assert!(write_png(&path, &crop).is_err());
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::remove_file(path).unwrap();
    }
}
