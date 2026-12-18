use super::{win_error, Area, Pixel};
use crate::ui::appearance::{fluent_button_colors, localize_message_face};
use std::cell::Cell;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED, ODT_BUTTON, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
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
    fn buttons(self) -> Vec<(usize, &'static str, u16)> {
        // Icons come from Segoe Fluent Icons with the matching MDL2 fallback.
        [
            (1, "完成", 0xE73Eu16, self.copy),
            (5, "取消", 0xE711, self.cancel),
            (2, "保存", 0xE74E, self.save),
            (3, "提取文字", 0xE8A5, self.ocr),
            (4, "翻译", 0xE8C1, self.translate),
            (6, "箭头", 0xE72A, true),
            (7, "矩形", 0xE739, true),
            (8, "画笔", 0xE70F, true),
            (9, "文字", 0xE8D2, true),
            (10, "颜色", 0xE790, true),
        ]
        .into_iter()
        .filter_map(|(id, title, icon, on)| on.then_some((id, title, icon)))
        .collect()
    }
}

pub(super) const CHOICE: u32 = WM_APP + 0x46;
pub(super) const TOOL: u32 = WM_APP + 0x47;
const SHADE_ALPHA: u8 = 112;
// Visual dot diameters (dip) for the five stroke-width / font-size levels.
const DOTS: [i32; 5] = [5, 8, 11, 15, 19];

unsafe extern "system" fn shade_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCHITTEST {
        return HTTRANSPARENT as LRESULT;
    }
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

struct ToolbarButton {
    icon: u16,
    primary: bool,
    hot: Cell<bool>,
    checked: Cell<bool>,
    swatch: Cell<Option<COLORREF>>,
    dot_dip: i32,
}

struct ToolbarLook {
    dpi: u32,
    font: HFONT,
    icon_font: HFONT,
}

impl Drop for ToolbarLook {
    fn drop(&mut self) {
        unsafe {
            for font in [self.font, self.icon_font] {
                if !font.is_null() {
                    DeleteObject(font);
                }
            }
        }
    }
}

unsafe fn draw_toolbar_button(hwnd: HWND, item: &DRAWITEMSTRUCT) {
    unsafe {
        if item.CtlType != ODT_BUTTON || item.hDC.is_null() {
            return;
        }
        let look = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const ToolbarLook;
        let view = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as *const ToolbarButton;
        if look.is_null() || view.is_null() {
            return;
        }
        let (look, view) = (&*look, &*view);
        let dc = item.hDC;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let pressed = item.itemState & ODS_SELECTED != 0 && !disabled;
        let hot = view.hot.get() && !disabled;
        let checked = view.checked.get() && !disabled;
        let (colors, text) = fluent_button_colors();
        // Flat Fluent command button: the card shows through until hovered.
        let accent = view.primary && !disabled;
        let fill = if accent {
            if pressed {
                colors.primary_pressed
            } else if hot {
                colors.primary_hover
            } else {
                colors.primary
            }
        } else if pressed || checked {
            colors.pressed
        } else {
            colors.hover
        };
        let ink = if disabled {
            colors.disabled_text
        } else if view.primary {
            colors.primary_text
        } else {
            text
        };
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        FillRect(dc, &item.rcItem, GetSysColorBrush(COLOR_WINDOW));
        if accent || hot || pressed || checked {
            SelectObject(dc, GetStockObject(NULL_PEN));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(dc, fill);
            let curve = scaled(8, look.dpi);
            RoundRect(
                dc,
                item.rcItem.left,
                item.rcItem.top,
                item.rcItem.right,
                item.rcItem.bottom,
                curve,
                curve,
            );
        }
        let mut label = [0u16; 128];
        let length = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
        let mut text_w = 0;
        if length > 0 && !look.font.is_null() {
            SelectObject(dc, look.font);
            let mut measured: SIZE = zeroed();
            if GetTextExtentPoint32W(dc, label.as_ptr(), length, &mut measured) != 0 {
                text_w = measured.cx;
            }
        }
        let icon_w = if look.icon_font.is_null() {
            0
        } else {
            scaled(16, look.dpi)
        };
        let gap = if icon_w > 0 && text_w > 0 {
            scaled(5, look.dpi)
        } else {
            0
        };
        let total = icon_w + gap + text_w;
        let mut x = item.rcItem.left + ((item.rcItem.right - item.rcItem.left - total) / 2).max(0);
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(dc, ink);
        if icon_w > 0 {
            if view.dot_dip > 0 {
                let d = scaled(view.dot_dip, look.dpi);
                let cx = x + icon_w / 2;
                let cy = item.rcItem.top + (item.rcItem.bottom - item.rcItem.top) / 2;
                let brush = CreateSolidBrush(view.swatch.get().unwrap_or(ink));
                let old_brush = SelectObject(dc, brush);
                SelectObject(dc, GetStockObject(NULL_PEN));
                Ellipse(dc, cx - d / 2, cy - d / 2, cx + (d + 1) / 2, cy + (d + 1) / 2);
                SelectObject(dc, old_brush);
                DeleteObject(brush);
            } else if let Some(swatch) = view.swatch.get() {
                let inset = scaled(2, look.dpi);
                let block = RECT {
                    left: x + inset,
                    top: item.rcItem.top + (item.rcItem.bottom - item.rcItem.top - icon_w) / 2 + inset,
                    right: x + icon_w - inset,
                    bottom: item.rcItem.top + (item.rcItem.bottom - item.rcItem.top + icon_w) / 2 - inset,
                };
                let brush = CreateSolidBrush(swatch);
                let old_brush = SelectObject(dc, brush);
                SelectObject(dc, GetStockObject(NULL_PEN));
                let curve = scaled(4, look.dpi);
                RoundRect(dc, block.left, block.top, block.right, block.bottom, curve, curve);
                SelectObject(dc, old_brush);
                DeleteObject(brush);
            } else {
                SelectObject(dc, look.icon_font);
                let glyph = [view.icon];
                let mut bounds = RECT {
                    left: x,
                    right: x + icon_w,
                    ..item.rcItem
                };
                DrawTextW(
                    dc,
                    glyph.as_ptr(),
                    1,
                    &mut bounds,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            x += icon_w + gap;
        }
        if length > 0 && !look.font.is_null() {
            SelectObject(dc, look.font);
            let mut bounds = RECT {
                left: x,
                right: item.rcItem.right,
                ..item.rcItem
            };
            DrawTextW(
                dc,
                label.as_ptr(),
                length,
                &mut bounds,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        RestoreDC(dc, saved);
    }
}

unsafe extern "system" fn toolbar_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            WM_COMMAND if (wp >> 16) == BN_CLICKED as usize && (1..=21).contains(&(wp & 0xffff)) => {
                let id = wp & 0xffff;
                let message = if id >= 6 { TOOL } else { CHOICE };
                PostMessageW(GetWindow(hwnd, GW_OWNER), message, id, 0);
                0
            }
            WM_DRAWITEM if lp != 0 => {
                draw_toolbar_button(hwnd, &*(lp as *const DRAWITEMSTRUCT));
                1
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe extern "system" fn toolbar_button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let view = &*(data as *const ToolbarButton);
    match msg {
        WM_MOUSEMOVE => {
            if !view.hot.get() {
                view.hot.set(true);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                unsafe {
                    TrackMouseEvent(&mut track);
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_MOUSELEAVE => {
            if view.hot.get() {
                view.hot.set(false);
                unsafe {
                    InvalidateRect(hwnd, null(), 0);
                }
            }
        }
        WM_NCDESTROY => {
            unsafe {
                RemoveWindowSubclass(hwnd, Some(toolbar_button_proc), id);
            }
        }
        _ => (),
    }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

fn register_class(name: *const u16, proc: WNDPROC, brush: HBRUSH, style: u32) -> Result<(), String> {
    unsafe {
        let class = WNDCLASSW {
            style,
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

pub(super) fn scaled(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi.clamp(96, 768)) + 48) / 96) as i32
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
            register_class(name, Some(shade_proc), GetStockObject(BLACK_BRUSH), 0)?;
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
    opt_w: i32,
    opt_h: i32,
    opt_y: i32,
}

fn place(work: Area, anchor: Pixel, dpi: u32, count: i32, options: bool) -> Layout {
    let px = |dip: i32| (dip * dpi.clamp(96, 768) as i32 + 48) / 96;
    let pad = px(6).min((work.width() / 8).max(1));
    let gap = px(4);
    let button_w = px(96).min((work.width() - 2 * pad).max(1));
    let cols = ((work.width() - 2 * pad + gap) / (button_w + gap)).clamp(1, count);
    let rows = (count + cols - 1) / cols;
    let opt_h = px(28);
    let extra = if options { gap + opt_h } else { 0 };
    let button_h = px(34)
        .min(((work.height() - 2 * pad - (rows - 1) * gap - extra) / rows).max(1));
    let w = (2 * pad + cols * button_w + (cols - 1) * gap).min(work.width());
    let h = (2 * pad + rows * button_h + (rows - 1) * gap + extra).min(work.height());
    let opt_w = px(28).min(((w - 2 * pad - 10 * gap) / 11).max(1));
    let opt_y = pad + rows * (button_h + gap);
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
        opt_w,
        opt_h,
        opt_y,
    }
}

pub(super) fn message_font(height_px: i32) -> HFONT {
    unsafe {
        let mut metrics: NONCLIENTMETRICSW = zeroed();
        metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        let measured = SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
            0,
        ) != 0;
        if !measured {
            GetObjectW(
                GetStockObject(DEFAULT_GUI_FONT),
                size_of::<LOGFONTW>() as i32,
                (&mut metrics.lfMessageFont as *mut LOGFONTW).cast(),
            );
        }
        let mut logfont = metrics.lfMessageFont;
        localize_message_face(&mut logfont.lfFaceName, crate::i18n::language());
        logfont.lfHeight = -height_px;
        logfont.lfWeight = FW_NORMAL as i32;
        // ClearType is unavailable on memory DIBs; antialiasing keeps the
        // live preview and the exported image looking the same.
        logfont.lfQuality = ANTIALIASED_QUALITY as u8;
        CreateFontIndirectW(&logfont)
    }
}

fn label_font(dpi: u32) -> HFONT {
    message_font(scaled(14, dpi))
}

fn icon_font(dpi: u32) -> HFONT {
    unsafe fn resolves(dc: HDC, font: HFONT, expected: &str) -> bool {
        if dc.is_null() {
            return true;
        }
        let previous = SelectObject(dc, font);
        let mut name = [0u16; 64];
        let count = GetTextFaceW(dc, name.len() as i32, name.as_mut_ptr());
        SelectObject(dc, previous);
        count > 0 && String::from_utf16_lossy(&name[..(count as usize - 1)]).eq_ignore_ascii_case(expected)
    }
    unsafe {
        let height = -scaled(16, dpi);
        let dc = GetDC(null_mut());
        let mut chosen = null_mut();
        for (face, name) in [
            (w!("Segoe Fluent Icons"), "Segoe Fluent Icons"),
            (w!("Segoe MDL2 Assets"), "Segoe MDL2 Assets"),
        ] {
            let font = CreateFontW(
                height,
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
                face,
            );
            if font.is_null() {
                continue;
            }
            if resolves(dc, font, name) {
                chosen = font;
                break;
            }
            DeleteObject(font);
        }
        if !dc.is_null() {
            ReleaseDC(null_mut(), dc);
        }
        chosen
    }
}

pub(super) struct Toolbar {
    pub(super) hwnd: HWND,
    look: *mut ToolbarLook,
    buttons: Vec<(usize, HWND, *mut ToolbarButton)>,
    work: Area,
    anchor: Pixel,
    dpi: u32,
    count: i32,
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
            let work = Area(r.left, r.top, r.right, r.bottom);
            let count = buttons.len() as i32;
            let layout = place(work, anchor, dpi, count, false);
            let panel = layout.panel;
            let name = w!("SnipTranslate.SelectionToolbar");
            register_class(
                name,
                Some(toolbar_proc),
                GetSysColorBrush(COLOR_WINDOW),
                CS_DROPSHADOW,
            )?;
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
            // DWMWCP_ROUND; ignored on Windows versions without the attribute.
            let corner = 2u32;
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                33,
                &corner as *const u32 as *const _,
                size_of::<u32>() as u32,
            );
            let look = Box::into_raw(Box::new(ToolbarLook {
                dpi,
                font: label_font(dpi),
                icon_font: icon_font(dpi),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, look as isize);
            let mut toolbar = Self {
                hwnd,
                look,
                buttons: Vec::new(),
                work,
                anchor,
                dpi,
                count,
            };
            // (id, title, icon, swatch, dot diameter, visible, checked)
            let mut specs: Vec<(usize, Vec<u16>, u16, Option<COLORREF>, i32, bool, bool)> =
                buttons
                    .into_iter()
                    .map(|(id, label, icon)| {
                        let title: Vec<u16> = crate::i18n::tr(label)
                            .encode_utf16()
                            .chain(Some(0))
                            .collect();
                        (
                            id,
                            title,
                            icon,
                            (id == 10).then_some(super::annotate::COLORS[0]),
                            0,
                            true,
                            false,
                        )
                    })
                    .collect();
            for i in 0..super::annotate::COLORS.len() {
                specs.push((
                    11 + i,
                    Vec::new(),
                    0,
                    Some(super::annotate::COLORS[i]),
                    0,
                    false,
                    i == 0,
                ));
            }
            for i in 0..DOTS.len() {
                specs.push((
                    17 + i,
                    Vec::new(),
                    0,
                    Some(super::annotate::COLORS[0]),
                    DOTS[i],
                    false,
                    i == 1,
                ));
            }
            for (id, title, icon, swatch, dot, visible, checked) in specs {
                let view = Box::into_raw(Box::new(ToolbarButton {
                    icon,
                    primary: id == 1,
                    hot: Cell::new(false),
                    checked: Cell::new(checked),
                    swatch: Cell::new(swatch),
                    dot_dip: dot,
                }));
                let button = CreateWindowExW(
                    0,
                    w!("BUTTON"),
                    if title.is_empty() { null() } else { title.as_ptr() },
                    WS_CHILD | BS_OWNERDRAW as u32 | if visible { WS_VISIBLE } else { 0 },
                    0,
                    0,
                    1,
                    1,
                    hwnd,
                    id as HMENU,
                    instance,
                    null(),
                );
                if button.is_null() {
                    drop(Box::from_raw(view));
                    return Err(win_error("无法创建截图按钮"));
                }
                toolbar.buttons.push((id, button, view));
                SetWindowLongPtrW(button, GWLP_USERDATA, view as isize);
                SetWindowSubclass(button, Some(toolbar_button_proc), 1, view as usize);
                if !(*look).font.is_null() {
                    SendMessageW(button, WM_SETFONT, (*look).font as usize, 1);
                }
            }
            toolbar.relayout(false);
            Ok(toolbar)
        }
    }

    fn relayout(&self, options: bool) {
        unsafe {
            let layout = place(self.work, self.anchor, self.dpi, self.count, options);
            let panel = layout.panel;
            SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                panel.0,
                panel.1,
                panel.width(),
                panel.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            for (index, (id, hwnd, _)) in self.buttons.iter().enumerate() {
                let (x, y, w, h, show) = if *id >= 11 {
                    let i = (*id - 11) as i32;
                    (
                        layout.pad + i * (layout.opt_w + layout.gap),
                        layout.opt_y,
                        layout.opt_w,
                        layout.opt_h,
                        options,
                    )
                } else {
                    let i = index as i32;
                    (
                        layout.pad + (i % layout.cols) * (layout.button_w + layout.gap),
                        layout.pad + (i / layout.cols) * (layout.button_h + layout.gap),
                        layout.button_w,
                        layout.button_h,
                        true,
                    )
                };
                SetWindowPos(
                    *hwnd,
                    null_mut(),
                    x,
                    y,
                    w,
                    h,
                    SWP_NOACTIVATE | if show { SWP_SHOWWINDOW } else { SWP_HIDEWINDOW },
                );
            }
            UpdateWindow(self.hwnd);
        }
    }

    pub(super) fn set_options_visible(&self, visible: bool) {
        self.relayout(visible);
    }

    pub(super) fn set_checked(&self, id: usize) {
        unsafe {
            for (button_id, hwnd, view) in &self.buttons {
                if (6..=9).contains(button_id) {
                    (**view).checked.set(*button_id == id);
                    InvalidateRect(*hwnd, null(), 0);
                }
            }
        }
    }

    pub(super) fn set_style(&self, color: usize, level: Option<usize>) {
        let swatch = super::annotate::COLORS[color];
        unsafe {
            for (id, hwnd, view) in &self.buttons {
                match *id {
                    10 => (**view).swatch.set(Some(swatch)),
                    11..=16 => (**view).checked.set(*id - 11 == color),
                    17..=21 => {
                        (**view).swatch.set(Some(swatch));
                        (**view).checked.set(level == Some(*id - 17));
                    }
                    _ => continue,
                }
                InvalidateRect(*hwnd, null(), 0);
            }
        }
    }
}
impl Drop for Toolbar {
    fn drop(&mut self) {
        unsafe {
            if IsWindow(self.hwnd) != 0 {
                DestroyWindow(self.hwnd);
            }
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(self.look));
            for (_, _, view) in self.buttons.drain(..) {
                drop(Box::from_raw(view));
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
        let l = place(work, Pixel(-5, 1915), 192, 5, false);
        assert!(l.panel.2 <= -5 && l.panel.3 <= 1915);
        assert_eq!(work.intersection(l.panel), Some(l.panel));
        let tiny = Area(400, 200, 800, 440);
        let l = place(tiny, Pixel(799, 439), 288, 5, false);
        assert_eq!(tiny.intersection(l.panel), Some(l.panel));
        assert!(l.cols < 5);
    }

    #[test]
    fn ten_buttons_wrap_inside_a_small_work_area() {
        let work = Area(0, 0, 1366, 768);
        let l = place(work, Pixel(1360, 760), 144, 10, false);
        assert_eq!(work.intersection(l.panel), Some(l.panel));
        assert!(l.cols < 10);
        let rows = (10 + l.cols - 1) / l.cols;
        assert!(rows > 1);
        assert!(l.panel.height() >= rows * l.button_h);
    }

    #[test]
    fn options_row_grows_the_panel_and_fits_eleven_cells() {
        let work = Area(0, 0, 1366, 768);
        let base = place(work, Pixel(700, 400), 96, 10, false);
        let with = place(work, Pixel(700, 400), 96, 10, true);
        assert!(with.panel.height() > base.panel.height());
        assert_eq!(work.intersection(with.panel), Some(with.panel));
        assert!(11 * with.opt_w + 10 * with.gap <= with.panel.width() - 2 * with.pad);
        assert!(with.opt_y + with.opt_h <= with.panel.height() - with.pad);
    }
}
