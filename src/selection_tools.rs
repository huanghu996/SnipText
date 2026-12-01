use super::{win_error, Area, Pixel};
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureAction {
    Copy,
    Save,
    Ocr,
    Translate,
}

#[derive(Clone, Copy, Debug)]
pub struct ToolbarOptions {
    pub copy: bool,
    pub cancel: bool,
    pub save: bool,
    pub ocr: bool,
    pub translate: bool,
}

impl Default for ToolbarOptions {
    fn default() -> Self {
        Self {
            copy: true,
            cancel: true,
            save: true,
            ocr: true,
            translate: true,
        }
    }
}

impl ToolbarOptions {
    fn buttons(self) -> Vec<(usize, &'static str)> {
        [
            (1, "✓ 完成", self.copy),
            (5, "× 取消", self.cancel),
            (2, "保存", self.save),
            (3, "提取文字", self.ocr),
            (4, "翻译", self.translate),
        ]
        .into_iter()
        .filter_map(|(id, title, on)| on.then_some((id, title)))
        .collect()
    }
}

pub(super) const CHOICE: u32 = WM_APP + 0x46;
const SHADE_ALPHA: u8 = 112;

unsafe extern "system" fn shade_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT as LRESULT;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

unsafe extern "system" fn toolbar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_COMMAND if (wp >> 16) == BN_CLICKED as usize && (1..=5).contains(&(wp & 0xffff)) => {
                PostMessageW(GetWindow(hwnd, GW_OWNER), CHOICE, wp & 0xffff, 0);
                0
            }
            WM_PAINT => {
                let mut paint: PAINTSTRUCT = zeroed();
                let dc = BeginPaint(hwnd, &mut paint);
                let mut rect: RECT = zeroed();
                GetClientRect(hwnd, &mut rect);
                FrameRect(dc, &rect, GetSysColorBrush(COLOR_3DSHADOW));
                EndPaint(hwnd, &paint);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

fn register_class(name: *const u16, proc: WNDPROC, brush: HBRUSH) -> Result<(), String> {
    unsafe {
        let class = WNDCLASSW {
            lpfnWndProc: proc,
            lpszClassName: name,
            hInstance: GetModuleHandleW(null()),
            hbrBackground: brush,
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(win_error("无法创建截图界面"));
        }
        Ok(())
    }
}

pub(super) struct Shade {
    hwnd: HWND,
    width: i32,
    height: i32,
}
impl Shade {
    pub(super) fn new(owner: HWND, desktop: Area) -> Result<Self, String> {
        unsafe {
            let name = w!("SnipTranslate.SelectionShade");
            register_class(name, Some(shade_proc), GetStockObject(BLACK_BRUSH))?;
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT
                    | WS_EX_NOACTIVATE,
                name,
                null(),
                WS_POPUP,
                desktop.0,
                desktop.1,
                desktop.width(),
                desktop.height(),
                owner,
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            if hwnd.is_null() {
                return Err(win_error("无法创建截图遮罩"));
            }
            let shade = Self {
                hwnd,
                width: desktop.width(),
                height: desktop.height(),
            };
            if SetLayeredWindowAttributes(hwnd, 0, SHADE_ALPHA, LWA_ALPHA) == 0 {
                return Err(win_error("无法设置截图遮罩透明度"));
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            UpdateWindow(hwnd);
            Ok(shade)
        }
    }

    pub(super) fn reveal(&self, selection: Option<Area>) -> Result<(), String> {
        unsafe {
            let Some(area) = selection else {
                if SetWindowRgn(self.hwnd, null_mut(), 1) == 0 {
                    return Err(win_error("无法重置截图遮罩"));
                }
                return Ok(());
            };
            let cover = CreateRectRgn(0, 0, self.width, self.height);
            let hole = CreateRectRgnIndirect(&area.rect());
            let applied = !cover.is_null()
                && !hole.is_null()
                && CombineRgn(cover, cover, hole, RGN_DIFF) != 0
                && SetWindowRgn(self.hwnd, cover, 1) != 0;
            // SetWindowRgn takes ownership of cover only on success.
            if !hole.is_null() {
                DeleteObject(hole);
            }
            if !applied {
                if !cover.is_null() {
                    DeleteObject(cover);
                }
                return Err("无法显示截图选区，请重新框选。".into());
            }
            Ok(())
        }
    }
}
impl Drop for Shade {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
        }
    }
}

struct Layout {
    panel: Area,
    cols: i32,
    button_w: i32,
    button_h: i32,
    pad: i32,
    gap: i32,
}

fn place(work: Area, anchor: Pixel, dpi: u32, count: i32) -> Layout {
    let px = |dip: i32| (dip * dpi.clamp(96, 768) as i32 + 48) / 96;
    let pad = px(5).min((work.width() / 8).max(1));
    let gap = px(3);
    let button_w = px(64).min((work.width() - 2 * pad).max(1));
    let cols = ((work.width() - 2 * pad + gap) / (button_w + gap)).clamp(1, count);
    let rows = (count + cols - 1) / cols;
    let button_h = px(30).min(((work.height() - 2 * pad - (rows - 1) * gap) / rows).max(1));
    let w = (2 * pad + cols * button_w + (cols - 1) * gap).min(work.width());
    let h = (2 * pad + rows * button_h + (rows - 1) * gap).min(work.height());
    let offset = px(9);
    let coord = |at: i32, lo: i32, hi: i32, size: i32| {
        let near = if at + offset + size <= hi {
            at + offset
        } else {
            at - offset - size
        };
        near.clamp(lo, hi - size)
    };
    let x = coord(anchor.0, work.0, work.2, w);
    let y = coord(anchor.1, work.1, work.3, h);
    Layout {
        panel: Area(x, y, x + w, y + h),
        cols,
        button_w,
        button_h,
        pad,
        gap,
    }
}

pub(super) struct Toolbar {
    pub(super) hwnd: HWND,
    font: HFONT,
}
impl Toolbar {
    pub(super) fn new(owner: HWND, anchor: Pixel, options: ToolbarOptions) -> Result<Self, String> {
        let buttons = options.buttons();
        if buttons.is_empty() {
            return Err("请至少选择一个截图工具条按钮。".into());
        }
        unsafe {
            let monitor = MonitorFromPoint(
                POINT {
                    x: anchor.0,
                    y: anchor.1,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            let mut info: MONITORINFO = zeroed();
            info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut info) == 0 {
                return Err(win_error("无法确定工具条位置"));
            }
            let r = info.rcWork;
            let (mut dpi, mut dpi_y) = (0, 0);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) < 0 {
                dpi = GetDpiForWindow(owner);
            }
            let layout = place(
                Area(r.left, r.top, r.right, r.bottom),
                anchor,
                dpi,
                buttons.len() as i32,
            );
            let panel = layout.panel;
            let name = w!("SnipTranslate.SelectionToolbar");
            register_class(name, Some(toolbar_proc), GetSysColorBrush(COLOR_WINDOW))?;
            let instance = GetModuleHandleW(null());
            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                name,
                crate::config::wide(crate::i18n::tr("截图工具条")).as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
                panel.0,
                panel.1,
                panel.width(),
                panel.height(),
                owner,
                null_mut(),
                instance,
                null(),
            );
            if hwnd.is_null() {
                return Err(win_error("无法创建截图工具条"));
            }
            let font = CreateFontW(
                -((14 * dpi.max(96) as i32 + 48) / 96),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                0,
                0,
                CLEARTYPE_QUALITY as u32,
                0,
                w!("Microsoft YaHei UI"),
            );
            let toolbar = Self { hwnd, font };
            for (i, (id, label)) in buttons.into_iter().enumerate() {
                let index = i as i32;
                let x = layout.pad + (index % layout.cols) * (layout.button_w + layout.gap);
                let y = layout.pad + (index / layout.cols) * (layout.button_h + layout.gap);
                let title: Vec<u16> = crate::i18n::tr(label)
                    .encode_utf16()
                    .chain(Some(0))
                    .collect();
                let button = CreateWindowExW(
                    0,
                    w!("BUTTON"),
                    title.as_ptr(),
                    WS_CHILD | WS_VISIBLE | BS_PUSHBUTTON as u32,
                    x,
                    y,
                    layout.button_w,
                    layout.button_h,
                    hwnd,
                    id as HMENU,
                    instance,
                    null(),
                );
                if button.is_null() {
                    return Err(win_error("无法创建截图按钮"));
                }
                if !font.is_null() {
                    SendMessageW(button, WM_SETFONT, font as usize, 1);
                }
            }
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                panel.0,
                panel.1,
                panel.width(),
                panel.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            UpdateWindow(hwnd);
            Ok(toolbar)
        }
    }
}
impl Drop for Toolbar {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toolbar_flips_at_edges_on_a_left_hand_4k_monitor() {
        let work = Area(-3840, -160, 0, 1920);
        let l = place(work, Pixel(-5, 1915), 192, 5);
        assert!(l.panel.2 <= -5 && l.panel.3 <= 1915);
        assert_eq!(work.intersection(l.panel), Some(l.panel));
        let tiny = Area(400, 200, 800, 440);
        let l = place(tiny, Pixel(799, 439), 288, 5);
        assert_eq!(tiny.intersection(l.panel), Some(l.panel));
        assert!(l.cols < 5);
    }
}
