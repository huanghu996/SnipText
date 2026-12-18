use super::{Area, Crop, Pixel};
use std::mem::zeroed;
use std::ptr::{null, null_mut};
use windows_sys::core::w;
use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::Ime::{
    ImmGetCompositionStringW, ImmGetContext, ImmReleaseContext, GCS_COMPSTR,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Tool {
    Arrow,
    Rect,
    Pen,
    Text,
}

// COLORREF is 0x00BBGGRR.
pub(super) const COLORS: [COLORREF; 6] = [
    0x0000FF, 0x00FFFF, 0xFF0000, 0x00FF00, 0x000000, 0xFFFFFF,
];

#[derive(Clone, Copy, Debug)]
pub(super) struct Style {
    pub color: COLORREF,
    pub width_px: i32,
}

// Coordinates are physical pixels relative to the selection's top-left.
#[derive(Clone, Debug)]
pub(super) enum Annotation {
    Arrow { from: Pixel, to: Pixel, style: Style },
    Rect { area: Area, style: Style },
    Pen { points: Vec<Pixel>, style: Style },
    Text { at: Pixel, size_px: i32, color: COLORREF, text: String },
}

impl Annotation {
    pub fn style_mut(&mut self) -> Option<&mut Style> {
        match self {
            Self::Arrow { style, .. } | Self::Rect { style, .. } | Self::Pen { style, .. } => {
                Some(style)
            }
            Self::Text { .. } => None,
        }
    }
}

pub(super) struct Editing {
    pub hwnd: HWND,
    pub at: Pixel,
    pub size_px: i32,
    pub color: COLORREF,
    font: HFONT,
}

impl Drop for Editing {
    fn drop(&mut self) {
        unsafe {
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}

pub(super) struct Markup {
    pub items: Vec<Annotation>,
    pub draft: Option<Annotation>,
    pub tool: Option<Tool>,
    pub anchor: Pixel,
    pub color: usize,
    pub width_dip: i32,
    pub font_dip: i32,
    pub dpi: u32,
    pub edit: Option<Editing>,
}

impl Default for Markup {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            draft: None,
            tool: None,
            anchor: Pixel(0, 0),
            color: 0,
            width_dip: 3,
            font_dip: 16,
            dpi: 96,
            edit: None,
        }
    }
}

pub(super) const WIDTHS: [i32; 5] = [2, 3, 5, 8, 12];
pub(super) const FONT_SIZES: [i32; 5] = [12, 16, 24, 36, 48];

impl Markup {
    pub fn style(&self) -> Style {
        Style {
            color: COLORS[self.color],
            width_px: super::tools::scaled(self.width_dip, self.dpi),
        }
    }

    pub fn font_px(&self) -> i32 {
        super::tools::scaled(self.font_dip, self.dpi).max(8)
    }

    pub fn size_level(&self) -> Option<usize> {
        let text = self.tool == Some(Tool::Text);
        let sizes = if text { &FONT_SIZES } else { &WIDTHS };
        let current = if text { self.font_dip } else { self.width_dip };
        sizes.iter().position(|&s| s == current)
    }

    // Keeps color/size preferences; the caller destroys any live edit first.
    pub fn reset(&mut self) {
        self.items.clear();
        self.draft = None;
        self.tool = None;
        self.edit = None;
    }
}

pub(super) fn arrow_head(from: Pixel, to: Pixel, width: i32) -> Option<[POINT; 3]> {
    let (dx, dy) = ((to.0 - from.0) as f64, (to.1 - from.1) as f64);
    let len = dx.hypot(dy);
    if len < 1.0 {
        return None;
    }
    let (ux, uy) = (dx / len, dy / len);
    let head = (4.0 * width.max(1) as f64).max(10.0).min(len);
    let half = head * 0.47;
    let (bx, by) = (to.0 as f64 - ux * head, to.1 as f64 - uy * head);
    Some([
        POINT { x: to.0, y: to.1 },
        POINT {
            x: (bx - uy * half).round() as i32,
            y: (by + ux * half).round() as i32,
        },
        POINT {
            x: (bx + uy * half).round() as i32,
            y: (by - ux * half).round() as i32,
        },
    ])
}

pub(super) fn push_pen_point(points: &mut Vec<Pixel>, point: Pixel) {
    if points.last() != Some(&point) {
        points.push(point);
    }
}

pub(super) fn step_size(current: i32, notches: i32, min: i32, max: i32) -> i32 {
    (current + notches).clamp(min, max)
}

/// Replays annotations in the same coordinate space for both the live
/// preview (origin = selection corner on the overlay) and the export DIB.
pub(super) unsafe fn draw(
    dc: HDC,
    origin: Pixel,
    clip: Area,
    items: &[Annotation],
    draft: Option<&Annotation>,
) {
    unsafe {
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        IntersectClipRect(dc, clip.0, clip.1, clip.2, clip.3);
        for item in items.iter().chain(draft) {
            match item {
                Annotation::Arrow { from, to, style } => {
                    let pen = CreatePen(PS_SOLID, style.width_px.max(1), style.color);
                    let old_pen = SelectObject(dc, pen);
                    MoveToEx(dc, origin.0 + from.0, origin.1 + from.1, null_mut());
                    LineTo(dc, origin.0 + to.0, origin.1 + to.1);
                    if let Some(head) = arrow_head(*from, *to, style.width_px) {
                        let points =
                            head.map(|p| POINT { x: p.x + origin.0, y: p.y + origin.1 });
                        let brush = CreateSolidBrush(style.color);
                        let old_brush = SelectObject(dc, brush);
                        SelectObject(dc, GetStockObject(NULL_PEN));
                        Polygon(dc, points.as_ptr(), 3);
                        SelectObject(dc, old_brush);
                        DeleteObject(brush);
                    }
                    SelectObject(dc, old_pen);
                    DeleteObject(pen);
                }
                Annotation::Rect { area, style } => {
                    let pen = CreatePen(PS_SOLID, style.width_px.max(1), style.color);
                    let old_pen = SelectObject(dc, pen);
                    let old_brush = SelectObject(dc, GetStockObject(NULL_BRUSH));
                    Rectangle(
                        dc,
                        origin.0 + area.0,
                        origin.1 + area.1,
                        origin.0 + area.2,
                        origin.1 + area.3,
                    );
                    SelectObject(dc, old_brush);
                    SelectObject(dc, old_pen);
                    DeleteObject(pen);
                }
                Annotation::Pen { points, style } => {
                    let pen = CreatePen(PS_SOLID, style.width_px.max(1), style.color);
                    let old_pen = SelectObject(dc, pen);
                    if points.len() == 1 {
                        let brush = CreateSolidBrush(style.color);
                        let old_brush = SelectObject(dc, brush);
                        SelectObject(dc, GetStockObject(NULL_PEN));
                        let r = (style.width_px.max(1) + 1) / 2;
                        let (x, y) = (origin.0 + points[0].0, origin.1 + points[0].1);
                        Ellipse(dc, x - r, y - r, x + r + 1, y + r + 1);
                        SelectObject(dc, old_brush);
                        DeleteObject(brush);
                    } else if points.len() > 1 {
                        let pts: Vec<POINT> = points
                            .iter()
                            .map(|p| POINT { x: origin.0 + p.0, y: origin.1 + p.1 })
                            .collect();
                        Polyline(dc, pts.as_ptr(), pts.len() as i32);
                    }
                    SelectObject(dc, old_pen);
                    DeleteObject(pen);
                }
                Annotation::Text { at, size_px, color, text } => {
                    let font = super::tools::message_font(*size_px);
                    if font.is_null() {
                        continue;
                    }
                    let old_font = SelectObject(dc, font);
                    SetBkMode(dc, TRANSPARENT as i32);
                    SetTextColor(dc, *color);
                    let wide: Vec<u16> = text.encode_utf16().collect();
                    let mut bounds = RECT {
                        left: origin.0 + at.0,
                        top: origin.1 + at.1,
                        right: clip.2,
                        bottom: clip.3,
                    };
                    DrawTextW(
                        dc,
                        wide.as_ptr(),
                        wide.len() as i32,
                        &mut bounds,
                        DT_LEFT | DT_TOP | DT_NOPREFIX,
                    );
                    SelectObject(dc, old_font);
                    DeleteObject(font);
                }
            }
        }
        RestoreDC(dc, saved);
    }
}

/// Burns the annotations into the exported crop; downstream copy/save/OCR
/// paths then need no changes.
pub(super) fn composite(crop: &mut Crop, items: &[Annotation]) {
    if items.is_empty() {
        return;
    }
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return;
        }
        let mut info: BITMAPINFO = zeroed();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = crop.width as i32;
        info.bmiHeader.biHeight = -(crop.height as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut std::ffi::c_void = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() || bits.is_null() {
            DeleteDC(dc);
            return;
        }
        let old = SelectObject(dc, bitmap);
        let buffer = std::slice::from_raw_parts_mut(bits.cast::<u8>(), crop.rgba.len());
        for (dst, src) in buffer.chunks_exact_mut(4).zip(crop.rgba.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        draw(
            dc,
            Pixel(0, 0),
            Area(0, 0, crop.width as i32, crop.height as i32),
            items,
            None,
        );
        GdiFlush();
        for (dst, src) in crop.rgba.chunks_exact_mut(4).zip(buffer.chunks_exact(4)) {
            dst[0] = src[2];
            dst[1] = src[1];
            dst[2] = src[0];
            dst[3] = 255;
        }
        SelectObject(dc, old);
        DeleteObject(bitmap);
        DeleteDC(dc);
    }
}

pub(super) unsafe fn refresh_edit_font(markup: &mut Markup) {
    let size_px = markup.font_px();
    if let Some(edit) = markup.edit.as_mut() {
        if edit.size_px == size_px {
            return;
        }
        unsafe {
            let font = super::tools::message_font(size_px);
            if font.is_null() {
                return;
            }
            SendMessageW(edit.hwnd, WM_SETFONT, font as usize, 1);
            let old = edit.font;
            edit.font = font;
            edit.size_px = size_px;
            if !old.is_null() {
                DeleteObject(old);
            }
        }
    }
}

unsafe fn composing(hwnd: HWND) -> bool {
    unsafe {
        let imc = ImmGetContext(hwnd);
        if imc.is_null() {
            return false;
        }
        let len = ImmGetCompositionStringW(imc, GCS_COMPSTR, null_mut(), 0);
        ImmReleaseContext(hwnd, imc);
        len > 0
    }
}

pub(super) unsafe fn start_edit(
    overlay: HWND,
    markup: &mut Markup,
    chosen: Area,
    client: Pixel,
    relative: Pixel,
) {
    unsafe {
        let size_px = markup.font_px();
        let font = super::tools::message_font(size_px);
        let width = (chosen.2 - client.0).max(super::tools::scaled(80, markup.dpi));
        let line = size_px * 4 / 3 + 8;
        let height = line.clamp(size_px + 4, (chosen.3 - client.1).max(size_px + 4));
        let hwnd = CreateWindowExW(
            0,
            w!("EDIT"),
            null(),
            WS_CHILD | WS_VISIBLE | ES_MULTILINE as u32 | ES_AUTOVSCROLL as u32 | ES_WANTRETURN as u32,
            client.0,
            client.1,
            width,
            height,
            overlay,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            if !font.is_null() {
                DeleteObject(font);
            }
            return;
        }
        SendMessageW(hwnd, WM_SETFONT, font as usize, 1);
        markup.edit = Some(Editing {
            hwnd,
            at: relative,
            size_px,
            color: COLORS[markup.color],
            font,
        });
        SetWindowSubclass(hwnd, Some(edit_proc), 1, 0);
        SetFocus(hwnd);
    }
}

pub(super) unsafe fn commit_edit(overlay: HWND, markup: &mut Markup) {
    let Some(edit) = markup.edit.take() else {
        return;
    };
    unsafe {
        let len = GetWindowTextLengthW(edit.hwnd);
        let mut buffer = vec![0u16; len as usize + 1];
        let read = GetWindowTextW(edit.hwnd, buffer.as_mut_ptr(), buffer.len() as i32);
        let text = String::from_utf16_lossy(&buffer[..read as usize]).replace("\r\n", "\n");
        if !text.trim().is_empty() {
            markup.items.push(Annotation::Text {
                at: edit.at,
                size_px: edit.size_px,
                color: edit.color,
                text,
            });
        }
        DestroyWindow(edit.hwnd);
        SetFocus(overlay);
    }
}

pub(super) unsafe fn cancel_edit(markup: &mut Markup) {
    if let Some(edit) = markup.edit.take() {
        unsafe {
            DestroyWindow(edit.hwnd);
        }
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    _data: usize,
) -> LRESULT {
    unsafe {
        let overlay = GetParent(hwnd);
        let state = GetWindowLongPtrW(overlay, GWLP_USERDATA) as *mut super::Overlay;
        if !state.is_null() {
            let markup = &mut (*state).markup;
            match msg {
                WM_KEYDOWN if wp as u16 == VK_ESCAPE && !composing(hwnd) => {
                    cancel_edit(markup);
                    super::invalidate_markup(overlay, &*state);
                    return 0;
                }
                WM_KEYDOWN
                    if wp as u16 == VK_RETURN
                        && GetKeyState(VK_CONTROL as i32) < 0
                        && !composing(hwnd) =>
                {
                    commit_edit(overlay, markup);
                    super::invalidate_markup(overlay, &*state);
                    return 0;
                }
                WM_KILLFOCUS
                    if markup.edit.as_ref().is_some_and(|e| e.hwnd == hwnd) =>
                {
                    commit_edit(overlay, markup);
                    super::invalidate_markup(overlay, &*state);
                    return 0;
                }
                WM_MOUSEWHEEL => {
                    return SendMessageW(overlay, WM_MOUSEWHEEL, wp, lp);
                }
                WM_NCDESTROY => {
                    RemoveWindowSubclass(hwnd, Some(edit_proc), id);
                }
                _ => {}
            }
        }
        DefSubclassProc(hwnd, msg, wp, lp)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arrow_head_points_along_the_shaft() {
        let head = arrow_head(Pixel(0, 0), Pixel(100, 0), 3).unwrap();
        assert_eq!((head[0].x, head[0].y), (100, 0));
        // Head length is max(4*width, 10) = 12, base sits behind the tip.
        assert_eq!(head[1].x, 88);
        assert_eq!(head[2].x, 88);
        assert_eq!(head[1].y, -head[2].y);
        assert!(head[1].y > 0);

        let up = arrow_head(Pixel(50, 50), Pixel(50, 0), 2).unwrap();
        assert_eq!((up[0].x, up[0].y), (50, 0));
        assert!(up[1].y > 0 && up[2].y > 0);
    }

    #[test]
    fn arrow_head_degenerates_safely() {
        assert!(arrow_head(Pixel(7, 7), Pixel(7, 7), 3).is_none());
        // Short shafts clamp the head to the shaft length.
        let tiny = arrow_head(Pixel(0, 0), Pixel(4, 0), 5).unwrap();
        assert!(tiny[1].x >= 0);
    }

    #[test]
    fn pen_drops_duplicate_points() {
        let mut points = Vec::new();
        push_pen_point(&mut points, Pixel(1, 1));
        push_pen_point(&mut points, Pixel(1, 1));
        push_pen_point(&mut points, Pixel(2, 1));
        push_pen_point(&mut points, Pixel(1, 1));
        assert_eq!(points, vec![Pixel(1, 1), Pixel(2, 1), Pixel(1, 1)]);
    }

    #[test]
    fn wheel_steps_clamp_to_range() {
        assert_eq!(step_size(3, 2, 1, 20), 5);
        assert_eq!(step_size(1, -3, 1, 20), 1);
        assert_eq!(step_size(20, 5, 1, 20), 20);
        assert_eq!(step_size(16, -1, 10, 72), 15);
    }

    #[test]
    fn draft_rect_does_not_erase_earlier_marks_inside_it() {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            assert!(!dc.is_null());
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = 1201;
            info.bmiHeader.biHeight = -801;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            info.bmiHeader.biCompression = BI_RGB;
            let mut bits: *mut std::ffi::c_void = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!bitmap.is_null() && !bits.is_null());
            let old = SelectObject(dc, bitmap);
            let buffer = std::slice::from_raw_parts_mut(bits.cast::<u8>(), 1201 * 801 * 4);
            buffer.fill(255);
            let style = Style { color: 0x0000FF, width_px: 5 };
            let a = Annotation::Rect { area: Area(200, 200, 601, 501), style };
            let b = Annotation::Rect { area: Area(400, 350, 1001, 701), style };
            draw(dc, Pixel(0, 0), Area(0, 0, 1201, 801), std::slice::from_ref(&a), Some(&b));
            GdiFlush();
            let red = |buf: &[u8], x: usize, y: usize| {
                let o = (y * 1201 + x) * 4;
                buf[o + 2] > 200 && buf[o] < 100
            };
            // A's right edge (x~598) at y=400 lies inside draft B.
            assert!((594..601).any(|x| red(buffer, x, 400)), "A right edge erased inside B");
            // A's bottom edge (y~498) at x=500 lies inside draft B.
            assert!((494..501).any(|y| red(buffer, 500, y)), "A bottom edge erased inside B");
            // B's own edges are present.
            assert!((996..1001).any(|x| red(buffer, x, 400)));
            // Same geometry with both rects committed (export path).
            buffer.fill(255);
            draw(dc, Pixel(0, 0), Area(0, 0, 1201, 801), &[a.clone(), b.clone()], None);
            GdiFlush();
            assert!((594..601).any(|x| red(buffer, x, 400)), "committed: A right edge erased inside B");
            assert!((494..501).any(|y| red(buffer, 500, y)), "committed: A bottom edge erased inside B");
            // Two separate draw calls on one DC, as the export composite does.
            buffer.fill(255);
            draw(dc, Pixel(0, 0), Area(0, 0, 1201, 801), std::slice::from_ref(&a), None);
            GdiFlush();
            draw(dc, Pixel(0, 0), Area(0, 0, 1201, 801), std::slice::from_ref(&b), None);
            GdiFlush();
            assert!((594..601).any(|x| red(buffer, x, 400)), "two-call: A right edge erased inside B");
            assert!((494..501).any(|y| red(buffer, 500, y)), "two-call: A bottom edge erased inside B");
            SelectObject(dc, old);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}