use crate::{capture::Crop, config::wide};
use std::{
    ffi::OsString,
    fs::{self, File},
    io::{BufWriter, Write},
    mem,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, SYSTEMTIME},
    System::SystemInformation::GetLocalTime,
    UI::Controls::Dialogs::*,
};

pub fn choose_path(owner: HWND) -> Result<Option<PathBuf>, String> {
    unsafe {
        let mut now: SYSTEMTIME = mem::zeroed();
        GetLocalTime(&mut now);
        let name = wide(&format!(
            "截图 {:04}-{:02}-{:02} {:02}{:02}{:02}.png",
            now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
        ));
        let mut buffer = vec![0u16; 32768];
        buffer[..name.len()].copy_from_slice(&name);
        let filter = wide("PNG 图片 (*.png)\0*.png\0");
        let ext = wide("png");
        let title = wide("保存截图");
        let mut dialog = OPENFILENAMEW {
            lStructSize: mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: owner,
            lpstrFile: buffer.as_mut_ptr(),
            nMaxFile: buffer.len() as u32,
            lpstrFilter: filter.as_ptr(),
            nFilterIndex: 1,
            lpstrDefExt: ext.as_ptr(),
            lpstrTitle: title.as_ptr(),
            Flags: OFN_EXPLORER | OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR | OFN_PATHMUSTEXIST,
            ..mem::zeroed()
        };
        if GetSaveFileNameW(&mut dialog) == 0 {
            return if CommDlgExtendedError() == 0 {
                Ok(None)
            } else {
                Err("保存窗口没能打开，请重新截图再试一次。".into())
            };
        }
        let end = buffer.iter().position(|&c| c == 0).unwrap_or(buffer.len());
        Ok(Some(OsString::from_wide(&buffer[..end]).into()))
    }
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
