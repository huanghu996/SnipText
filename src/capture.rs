use std::mem::{size_of, zeroed};
use std::ptr::{copy_nonoverlapping, null, null_mut};
use std::time::Duration;

use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT,
};
use windows_sys::Win32::System::Ole::{CF_DIB, CF_UNICODETEXT};
use windows_sys::Win32::UI::Controls::EM_GETLINECOUNT;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_ESCAPE, VK_RETURN,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[path = "annotation.rs"]
mod annotate;
#[path = "capture_hdr.rs"]
mod hdr;
#[path = "selection_tools.rs"]
mod tools;
pub use tools::{CaptureAction, ToolbarOptions};

#[derive(Debug, Clone)]
pub struct Crop {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Pixel(i32, i32);

// Half-open bounds in physical pixels. Display origins may be negative.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Area(i32, i32, i32, i32);

impl Area {
    fn width(self) -> i32 {
        self.2 - self.0
    }
    fn height(self) -> i32 {
        self.3 - self.1
    }

    fn intersection(self, other: Self) -> Option<Self> {
        let area = Self(
            self.0.max(other.0),
            self.1.max(other.1),
            self.2.min(other.2),
            self.3.min(other.3),
        );
        (area.2 > area.0 && area.3 > area.1).then_some(area)
    }

    fn translated(self, dx: i32, dy: i32) -> Self {
        Self(self.0 + dx, self.1 + dy, self.2 + dx, self.3 + dy)
    }

    fn rect(self) -> RECT {
        RECT {
            left: self.0,
            top: self.1,
            right: self.2,
            bottom: self.3,
        }
    }
}

fn selection(start: Pixel, end: Pixel) -> Option<Area> {
    (start != end).then(|| {
        Area(
            start.0.min(end.0),
            start.1.min(end.1),
            start.0.max(end.0) + 1,
            start.1.max(end.1) + 1,
        )
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gesture {
    Idle,
    FirstPress {
        origin: Pixel,
        tolerance: Pixel,
    },
    Dragging {
        origin: Pixel,
    },
    Following {
        origin: Pixel,
    },
    EndPress {
        origin: Pixel,
        end: Pixel,
        tolerance: Pixel,
    },
}

impl Gesture {
    fn press(self, point: Pixel, tolerance: Pixel) -> Self {
        match self {
            Self::Idle => Self::FirstPress {
                origin: point,
                tolerance,
            },
            Self::Following { origin } => Self::EndPress {
                origin,
                end: point,
                tolerance,
            },
            pressing => pressing,
        }
    }

    fn moved(self, point: Pixel) -> Self {
        let outside = |from: Pixel, tolerance: Pixel| {
            from.0.abs_diff(point.0) >= tolerance.0 as u32
                || from.1.abs_diff(point.1) >= tolerance.1 as u32
        };
        match self {
            Self::FirstPress { origin, tolerance } if outside(origin, tolerance) => {
                Self::Dragging { origin }
            }
            Self::EndPress {
                origin,
                end,
                tolerance,
            } if outside(end, tolerance) => Self::Dragging { origin },
            other => other,
        }
    }

    fn preview(self, point: Pixel) -> Option<Area> {
        match self {
            Self::Dragging { origin } | Self::Following { origin } => selection(origin, point),
            Self::EndPress { origin, end, .. } => selection(origin, end),
            _ => None,
        }
    }

    fn button_held(self) -> bool {
        matches!(
            self,
            Self::FirstPress { .. } | Self::Dragging { .. } | Self::EndPress { .. }
        )
    }

    // Test the final mouse-up too: rapid drags can coalesce every move message.
    fn release(self, point: Pixel) -> (Self, Option<Area>) {
        let gesture = self.moved(point);
        match gesture {
            Self::FirstPress { origin, .. } => (Self::Following { origin }, None),
            Self::EndPress { origin, .. } | Self::Dragging { origin } => {
                match gesture.preview(point) {
                    Some(area) => (Self::Idle, Some(area)),
                    None => (Self::Following { origin }, None),
                }
            }
            other => (other, None),
        }
    }
}

fn drag_tolerance(hwnd: HWND, at: Pixel) -> Pixel {
    unsafe {
        let monitor = MonitorFromPoint(POINT { x: at.0, y: at.1 }, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) < 0 {
            dx = GetDpiForWindow(hwnd).max(96);
            dy = dx;
        }
        Pixel(
            scaled_drag_metric(GetSystemMetricsForDpi(SM_CXDRAG, 96), dx),
            scaled_drag_metric(GetSystemMetricsForDpi(SM_CYDRAG, 96), dy),
        )
    }
}

fn scaled_drag_metric(baseline: i32, dpi: u32) -> i32 {
    // Some Windows builds return the same drag metric at 96, 144 and 192 DPI.
    // Scale the user's 96-DPI setting once into monitor physical pixels.
    ((i64::from(baseline.max(1)) * i64::from(dpi.max(1)) + 48) / 96).clamp(1, i64::from(i32::MAX))
        as i32
}

struct Tile {
    area: Area,
    // Top-down BGRX, shared between the GDI preview and final crop.
    pixels: Vec<u8>,
}

fn screenshot_error(error: xcap::XCapError) -> String {
    format!("无法截取屏幕：{error}")
}

fn freeze() -> Result<Vec<Tile>, String> {
    let mut tiles = Vec::new();
    let profiles = hdr::display_profiles();
    for monitor in xcap::Monitor::all().map_err(screenshot_error)? {
        let x = monitor.x().map_err(screenshot_error)?;
        let y = monitor.y().map_err(screenshot_error)?;
        let width = monitor.width().map_err(screenshot_error)?;
        let height = monitor.height().map_err(screenshot_error)?;
        let name = monitor.name().map_err(screenshot_error)?;
        let right = i32::try_from(width)
            .ok()
            .and_then(|w| x.checked_add(w))
            .ok_or("显示器宽度无效")?;
        let bottom = i32::try_from(height)
            .ok()
            .and_then(|h| y.checked_add(h))
            .ok_or("显示器高度无效")?;
        let bytes = pixel_bytes(width, height)?;
        let area = Area(x, y, right, bottom);
        let handle = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONULL) };
        if handle.is_null() {
            return Err("显示器配置已变化，请重新截图".into());
        }
        let pixels = match hdr::mapping(&profiles, &name, handle as usize)? {
            Some(mapping) => {
                hdr::capture(handle as usize, width, height, mapping).map_err(|e| {
                    crate::i18n::format(
                        "显示器 {0} HDR 截图失败：{1}",
                        &[&name, &crate::i18n::message(&e.to_string())],
                    )
                })?
            }
            None => {
                // XCap's GDI backend computes its single-surface byte count in i32.
                if bytes > i32::MAX as usize {
                    return Err("单屏像素数超出 GDI 截图库的上限".into());
                }
                let image = monitor.capture_image().map_err(screenshot_error)?;
                if image.dimensions() != (width, height) {
                    return Err("截图期间显示器分辨率已变化，请重新截图".into());
                }
                let mut pixels = image.into_raw();
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
                pixels
            }
        };
        tiles.push(Tile { area, pixels });
    }
    Ok(tiles)
}

fn pixel_bytes(width: u32, height: u32) -> Result<usize, String> {
    let bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4));
    bytes
        .filter(|&n| n > 0 && n <= isize::MAX as usize)
        .ok_or_else(|| "截图尺寸无效".into())
}

fn crop_tiles(tiles: &mut [Tile], area: Area) -> Result<Crop, String> {
    let width = area.width() as u32;
    let height = area.height() as u32;
    let len = pixel_bytes(width, height)?;
    // Later tiles paint over earlier ones on mirrored or overlapping displays.
    let last = tiles
        .iter()
        .rposition(|tile| tile.area.intersection(area).is_some());
    let mut rgba = match last.filter(|&index| tiles[index].area.intersection(area) == Some(area)) {
        Some(index) => {
            let tile = &mut tiles[index];
            let mut data = std::mem::take(&mut tile.pixels);
            if tile.area != area {
                let stride = tile.area.width() as usize * 4;
                let row_bytes = width as usize * 4;
                let first =
                    (area.1 - tile.area.1) as usize * stride + (area.0 - tile.area.0) as usize * 4;
                // Move toward the beginning, so each unread row stays intact.
                for row in 0..height as usize {
                    let src = first + row * stride;
                    data.copy_within(src..src + row_bytes, row * row_bytes);
                }
                data.truncate(len);
                data.shrink_to_fit();
            }
            data
        }
        None => copy_region(tiles, area, len)?,
    };
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
        pixel[3] = 255;
    }
    Ok(Crop {
        width,
        height,
        rgba,
    })
}

fn copy_region(tiles: &[Tile], area: Area, len: usize) -> Result<Vec<u8>, String> {
    let width = area.width() as usize;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(len)
        .map_err(|_| "内存不足，无法创建选区图片")?;
    rgba.resize(len, 0);
    for tile in tiles {
        if let Some(part) = area.intersection(tile.area) {
            for y in part.1..part.3 {
                let src = ((y - tile.area.1) as usize * tile.area.width() as usize
                    + (part.0 - tile.area.0) as usize)
                    * 4;
                let dst = ((y - area.1) as usize * width + (part.0 - area.0) as usize) * 4;
                let n = part.width() as usize * 4;
                rgba[dst..dst + n].copy_from_slice(&tile.pixels[src..src + n]);
            }
        }
    }
    Ok(rgba)
}

struct Overlay {
    tiles: Vec<Tile>,
    desktop: Area,
    gesture: Gesture,
    current: Pixel,
    chosen: Option<Area>,
    options: Option<ToolbarOptions>,
    shade: Option<tools::Shade>,
    toolbar: Option<tools::Toolbar>,
    markup: annotate::Markup,
    action: Option<CaptureAction>,
    error: Option<String>,
    done: bool,
}

impl Overlay {
    fn finish(&mut self) {
        if !self.done {
            self.done = true;
            // GetMessage can dispatch a synchronous cancellation and go straight
            // back to sleep. Wake the queue even if no physical input follows.
            unsafe {
                PostMessageW(null_mut(), WM_NULL, 0, 0);
            }
        }
    }

    fn point(&self, hwnd: HWND, param: LPARAM) -> Pixel {
        let (w, h) = (self.desktop.width(), self.desktop.height());
        let mut reference = POINT { x: w / 2, y: h / 2 };
        // Use live cursor position only to distinguish identical low words
        // on desktops wider than one entire 16-bit period.
        if w > 65536 || h > 65536 {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                if GetCursorPos(&mut pt) != 0 && ScreenToClient(hwnd, &mut pt) != 0 {
                    if w > 65536 {
                        reference.x = pt.x;
                    }
                    if h > 65536 {
                        reference.y = pt.y;
                    }
                }
            }
        }
        Pixel(
            message_axis(param as u16, w, reference.x),
            message_axis((param >> 16) as u16, h, reference.y),
        )
    }

    fn outline(&self) -> Option<Area> {
        self.gesture.preview(self.current).or(self.chosen)
    }
}

fn message_axis(low: u16, extent: i32, reference: i32) -> i32 {
    let low = i32::from(low);
    if low >= extent {
        // Outside either the left/top edge (negative signed value) or the far edge.
        return if 65536 - low < low - (extent - 1) {
            0
        } else {
            extent - 1
        };
    }
    if extent <= 65536 {
        return low;
    }
    let max_period = (extent - 1 - low) / 65536;
    let nearest = (i64::from(reference) - i64::from(low) + 32768).div_euclid(65536);
    low + nearest.clamp(0, i64::from(max_period)) as i32 * 65536
}

fn win_error(operation: &str) -> String {
    format!(
        "{}: {}",
        crate::i18n::tr(operation),
        std::io::Error::last_os_error()
    )
}

unsafe fn toggle_outline(hwnd: HWND, dc: HDC, area: Area) {
    // DrawFocusRect uses one physical pixel. Nested outlines keep the frame
    // legible on dense displays without repainting the whole desktop.
    let thickness = unsafe { GetDpiForWindow(hwnd) }.div_ceil(96).clamp(1, 4) as i32;
    for inset in 0..thickness {
        if area.width() <= inset * 2 || area.height() <= inset * 2 {
            break;
        }
        let edge = Area(
            area.0 + inset,
            area.1 + inset,
            area.2 - inset,
            area.3 - inset,
        );
        unsafe {
            DrawFocusRect(dc, &edge.rect());
        }
    }
}

unsafe fn paint(hwnd: HWND, state: &Overlay) {
    unsafe {
        let mut ps: PAINTSTRUCT = zeroed();
        let dc = BeginPaint(hwnd, &mut ps);
        if !dc.is_null() {
            FillRect(dc, &ps.rcPaint, GetStockObject(BLACK_BRUSH));
            let dirty = Area(
                ps.rcPaint.left,
                ps.rcPaint.top,
                ps.rcPaint.right,
                ps.rcPaint.bottom,
            );
            for tile in &state.tiles {
                let area = tile.area.translated(-state.desktop.0, -state.desktop.1);
                if area.intersection(dirty).is_none() {
                    continue;
                }
                let w = area.width();
                let h = area.height();
                let mut info: BITMAPINFO = zeroed();
                info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
                info.bmiHeader.biWidth = w;
                info.bmiHeader.biHeight = -h;
                info.bmiHeader.biPlanes = 1;
                info.bmiHeader.biBitCount = 32;
                info.bmiHeader.biCompression = BI_RGB;
                StretchDIBits(
                    dc,
                    area.0,
                    area.1,
                    w,
                    h,
                    0,
                    0,
                    w,
                    h,
                    tile.pixels.as_ptr().cast(),
                    &info,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
            if let Some(area) = state.chosen {
                annotate::draw(
                    dc,
                    Pixel(area.0, area.1),
                    area,
                    &state.markup.items,
                    state.markup.draft.as_ref(),
                );
            }
            if let Some(area) = state.outline() {
                toggle_outline(hwnd, dc, area);
            }
        }
        EndPaint(hwnd, &ps);
    }
}

unsafe fn refresh_selection(hwnd: HWND, state: *mut Overlay, old: Option<Area>) {
    unsafe {
        let now = (*state).outline();
        if old == now {
            return;
        }
        let dc = GetDC(hwnd);
        if !dc.is_null() {
            for area in [old, now].into_iter().flatten() {
                toggle_outline(hwnd, dc, area);
            }
            ReleaseDC(hwnd, dc);
        }
        if let Some(shade) = &(*state).shade {
            if let Err(e) = shade.reveal(now) {
                (*state).error = Some(e);
                (*state).finish();
            }
        }
    }
}

fn markup_contains(state: &Overlay, point: Pixel) -> bool {
    state.chosen.is_some_and(|a| {
        point.0 >= a.0 && point.0 < a.2 && point.1 >= a.1 && point.1 < a.3
    })
}

fn markup_relative(state: &Overlay, point: Pixel) -> Pixel {
    let area = state.chosen.expect("markup requires a selection");
    Pixel(point.0 - area.0, point.1 - area.1)
}

// The markup phase repaints the selection from fresh pixels instead of
// XOR-toggling, so annotations and the outline never leave ghosts.
unsafe fn invalidate_markup(hwnd: HWND, state: &Overlay) {
    unsafe {
        if let Some(area) = state.chosen {
            let pad = GetDpiForWindow(hwnd).div_ceil(96).clamp(1, 4) as i32 + 1;
            let frame = Area(area.0 - pad, area.1 - pad, area.2 + pad, area.3 + pad);
            InvalidateRect(hwnd, &frame.rect(), 0);
        }
    }
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let create = &*(lp as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Overlay;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint(hwnd, &*state);
                0
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let point = (*state).point(hwnd, lp);
                if (*state).markup.tool.is_some() && markup_contains(&*state, point) {
                    annotate::commit_edit(hwnd, &mut (*state).markup);
                    let relative = markup_relative(&*state, point);
                    let chosen = (*state).chosen.expect("selection checked above");
                    let tool = (*state).markup.tool.expect("tool checked above");
                    let markup = &mut (*state).markup;
                    markup.anchor = relative;
                    let style = markup.style();
                    match tool {
                        annotate::Tool::Text => {
                            annotate::start_edit(hwnd, markup, chosen, point, relative);
                        }
                        annotate::Tool::Arrow => {
                            markup.draft = Some(annotate::Annotation::Arrow {
                                from: relative,
                                to: relative,
                                style,
                            });
                            SetCapture(hwnd);
                        }
                        annotate::Tool::Rect => {
                            markup.draft = Some(annotate::Annotation::Rect {
                                area: Area(relative.0, relative.1, relative.0, relative.1),
                                style,
                            });
                            SetCapture(hwnd);
                        }
                        annotate::Tool::Pen => {
                            markup.draft = Some(annotate::Annotation::Pen {
                                points: vec![relative],
                                style,
                            });
                            SetCapture(hwnd);
                        }
                    }
                    invalidate_markup(hwnd, &*state);
                    return 0;
                }
                let old = (*state).outline();
                drop((*state).toolbar.take());
                (*state).chosen = None;
                annotate::cancel_edit(&mut (*state).markup);
                (*state).markup.reset();
                let global = Pixel((*state).desktop.0 + point.0, (*state).desktop.1 + point.1);
                (*state).gesture = (*state).gesture.press(point, drag_tolerance(hwnd, global));
                (*state).current = point;
                refresh_selection(hwnd, state, old);
                SetCapture(hwnd);
                0
            }
            WM_MOUSEMOVE if (*state).markup.draft.is_some() => {
                let point = (*state).point(hwnd, lp);
                let relative = markup_relative(&*state, point);
                let markup = &mut (*state).markup;
                match markup.draft.as_mut() {
                    Some(annotate::Annotation::Arrow { to, .. }) => *to = relative,
                    Some(annotate::Annotation::Rect { area, .. }) => {
                        *area = selection(markup.anchor, relative).unwrap_or(Area(
                            markup.anchor.0,
                            markup.anchor.1,
                            markup.anchor.0,
                            markup.anchor.1,
                        ));
                    }
                    Some(annotate::Annotation::Pen { points, .. }) => {
                        annotate::push_pen_point(points, relative);
                    }
                    _ => {}
                }
                invalidate_markup(hwnd, &*state);
                0
            }
            WM_MOUSEMOVE if (*state).gesture != Gesture::Idle => {
                let point = (*state).point(hwnd, lp);
                if point != (*state).current {
                    let old = (*state).outline();
                    (*state).gesture = (*state).gesture.moved(point);
                    (*state).current = point;
                    refresh_selection(hwnd, state, old);
                }
                0
            }
            WM_LBUTTONUP if (*state).markup.draft.is_some() => {
                let point = (*state).point(hwnd, lp);
                let relative = markup_relative(&*state, point);
                let markup = &mut (*state).markup;
                let finished = match markup.draft.take() {
                    Some(annotate::Annotation::Arrow { from, to, style }) => {
                        (from != to).then_some(annotate::Annotation::Arrow { from, to, style })
                    }
                    Some(annotate::Annotation::Rect { style, .. }) => selection(markup.anchor, relative)
                        .map(|area| annotate::Annotation::Rect { area, style }),
                    pen @ Some(annotate::Annotation::Pen { .. }) => pen,
                    other => other,
                };
                markup.items.extend(finished);
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                invalidate_markup(hwnd, &*state);
                0
            }
            WM_LBUTTONUP if (*state).gesture.button_held() => {
                let old = (*state).outline();
                let point = (*state).point(hwnd, lp);
                let (next, selected) = (*state).gesture.release(point);
                (*state).gesture = next;
                (*state).current = match next {
                    Gesture::Following { origin } => origin,
                    _ => point,
                };
                (*state).chosen = selected;
                refresh_selection(hwnd, state, old);
                if GetCapture() == hwnd {
                    ReleaseCapture();
                }
                match ((*state).options, (*state).chosen) {
                    (None, Some(_)) => {
                        (*state).action = Some(CaptureAction::Copy);
                        (*state).finish();
                    }
                    (Some(options), Some(_)) if !(*state).done => {
                        let anchor = Pixel(
                            (*state).desktop.0 + (*state).current.0,
                            (*state).desktop.1 + (*state).current.1,
                        );
                        match tools::Toolbar::new(hwnd, anchor, options) {
                            Ok(panel) => {
                                let monitor = MonitorFromPoint(
                                    POINT { x: anchor.0, y: anchor.1 },
                                    MONITOR_DEFAULTTONEAREST,
                                );
                                let (mut dpi, mut dpi_y) = (0, 0);
                                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dpi_y) < 0
                                {
                                    dpi = GetDpiForWindow(hwnd);
                                }
                                (*state).markup.dpi = dpi.max(96);
                                panel.set_style(
                                    (*state).markup.color,
                                    (*state).markup.size_level(),
                                );
                                (*state).toolbar = Some(panel);
                                invalidate_markup(hwnd, &*state);
                            }
                            Err(error) => {
                                (*state).error = Some(error);
                                (*state).finish();
                            }
                        }
                    }
                    _ => {}
                }
                0
            }
            tools::CHOICE if (*state).toolbar.is_some() => {
                let options = (*state).options.unwrap_or_default();
                let action = match wp {
                    1 if options.copy => Some(CaptureAction::Copy),
                    2 if options.save => Some(CaptureAction::Save),
                    3 if options.ocr => Some(CaptureAction::Ocr),
                    4 if options.translate => Some(CaptureAction::Translate),
                    5 if options.cancel => None,
                    _ => return 0,
                };
                (*state).action = action;
                (*state).finish();
                0
            }
            tools::TOOL if (*state).toolbar.is_some() => {
                let markup = &mut (*state).markup;
                match wp {
                    10 => {
                        markup.color = (markup.color + 1) % annotate::COLORS.len();
                        let color = annotate::COLORS[markup.color];
                        if let Some(style) = markup.draft.as_mut().and_then(|d| d.style_mut()) {
                            style.color = color;
                        }
                        if let Some(edit) = markup.edit.as_mut() {
                            edit.color = color;
                            InvalidateRect(edit.hwnd, null(), 0);
                        }
                        if let Some(bar) = &(*state).toolbar {
                            bar.set_style(markup.color, markup.size_level());
                        }
                        invalidate_markup(hwnd, &*state);
                    }
                    11..=16 => {
                        markup.color = wp - 11;
                        let color = annotate::COLORS[markup.color];
                        if let Some(style) = markup.draft.as_mut().and_then(|d| d.style_mut()) {
                            style.color = color;
                        }
                        if let Some(edit) = markup.edit.as_mut() {
                            edit.color = color;
                            InvalidateRect(edit.hwnd, null(), 0);
                        }
                        if let Some(bar) = &(*state).toolbar {
                            bar.set_style(markup.color, markup.size_level());
                        }
                        invalidate_markup(hwnd, &*state);
                    }
                    17..=21 => {
                        let level = wp - 17;
                        if markup.tool == Some(annotate::Tool::Text) {
                            markup.font_dip = annotate::FONT_SIZES[level];
                            annotate::refresh_edit_font(markup);
                        } else {
                            markup.width_dip = annotate::WIDTHS[level];
                            let width_px = tools::scaled(markup.width_dip, markup.dpi);
                            if let Some(style) = markup.draft.as_mut().and_then(|d| d.style_mut())
                            {
                                style.width_px = width_px;
                            }
                        }
                        if let Some(bar) = &(*state).toolbar {
                            bar.set_style(markup.color, Some(level));
                        }
                        invalidate_markup(hwnd, &*state);
                    }
                    6..=9 => {
                        let tool = match wp {
                            6 => annotate::Tool::Arrow,
                            7 => annotate::Tool::Rect,
                            8 => annotate::Tool::Pen,
                            _ => annotate::Tool::Text,
                        };
                        if markup.tool == Some(tool) {
                            markup.tool = None;
                        } else {
                            annotate::commit_edit(hwnd, markup);
                            markup.tool = Some(tool);
                        }
                        let checked = match markup.tool {
                            Some(active) if active == tool => wp,
                            _ => 0,
                        };
                        if let Some(bar) = &(*state).toolbar {
                            bar.set_checked(checked);
                            bar.set_options_visible(markup.tool.is_some());
                            bar.set_style(markup.color, markup.size_level());
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_MOUSEWHEEL if (*state).markup.tool.is_some() => {
                let notches = ((wp >> 16) & 0xFFFF) as i16 as i32 / 120;
                let markup = &mut (*state).markup;
                if markup.tool == Some(annotate::Tool::Text) {
                    markup.font_dip = annotate::step_size(markup.font_dip, notches, 10, 72);
                    annotate::refresh_edit_font(markup);
                } else {
                    markup.width_dip = annotate::step_size(markup.width_dip, notches, 1, 20);
                    let width_px = tools::scaled(markup.width_dip, markup.dpi);
                    if let Some(style) = markup.draft.as_mut().and_then(|d| d.style_mut()) {
                        style.width_px = width_px;
                    }
                }
                if let Some(bar) = &(*state).toolbar {
                    bar.set_style(markup.color, markup.size_level());
                }
                invalidate_markup(hwnd, &*state);
                0
            }
            WM_CTLCOLOREDIT
                if (*state).markup.edit.as_ref().is_some_and(|e| e.hwnd == lp as HWND) =>
            {
                let color = (*state).markup.edit.as_ref().map_or(0, |e| e.color);
                SetTextColor(wp as HDC, color);
                SetBkColor(wp as HDC, 0xFFFFFF);
                GetStockObject(WHITE_BRUSH) as LRESULT
            }
            WM_COMMAND
                if (wp >> 16) == EN_UPDATE as usize
                    && (*state).markup.edit.as_ref().is_some_and(|e| e.hwnd == lp as HWND) =>
            {
                let edit = (*state).markup.edit.as_ref().expect("checked above");
                let area = (*state).chosen.expect("edit requires a selection");
                let lines = SendMessageW(edit.hwnd, EM_GETLINECOUNT, 0, 0).max(1) as i32;
                let line = edit.size_px * 4 / 3;
                let top = area.1 + edit.at.1;
                let height = (lines * line + 8)
                    .clamp(edit.size_px + 4, (area.3 - top).max(edit.size_px + 4));
                let mut frame: RECT = zeroed();
                GetWindowRect(edit.hwnd, &mut frame);
                SetWindowPos(
                    edit.hwnd,
                    null_mut(),
                    0,
                    0,
                    frame.right - frame.left,
                    height,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
                0
            }
            WM_SETCURSOR
                if wp == hwnd as usize
                    && (*state).markup.tool == Some(annotate::Tool::Text) =>
            {
                SetCursor(LoadCursorW(null_mut(), IDC_IBEAM));
                1
            }
            WM_KEYDOWN | WM_SYSKEYDOWN if wp == VK_ESCAPE as usize => {
                (*state).finish();
                0
            }
            WM_KEYDOWN if (*state).toolbar.is_some() => {
                let options = (*state).options.unwrap_or_default();
                let ctrl = GetKeyState(VK_CONTROL as i32) < 0;
                if ctrl && wp as u16 == 0x5A {
                    if (*state).markup.items.pop().is_some() {
                        invalidate_markup(hwnd, &*state);
                    }
                    return 0;
                }
                let action = match wp as u16 {
                    VK_RETURN => CaptureAction::Copy,
                    0x53 if ctrl && options.save => CaptureAction::Save,
                    0x4f if !ctrl && options.ocr => CaptureAction::Ocr,
                    0x54 if !ctrl && options.translate => CaptureAction::Translate,
                    _ => return DefWindowProcW(hwnd, msg, wp, lp),
                };
                (*state).action = Some(action);
                (*state).finish();
                0
            }
            WM_CAPTURECHANGED if (*state).markup.draft.is_some() => {
                (*state).markup.draft = None;
                invalidate_markup(hwnd, &*state);
                0
            }
            WM_CAPTURECHANGED if (*state).gesture.button_held() => {
                (*state).finish();
                0
            }
            WM_KILLFOCUS if (*state).gesture != Gesture::Idle => {
                (*state).finish();
                0
            }
            WM_CANCELMODE | WM_DISPLAYCHANGE | WM_RBUTTONUP | WM_CLOSE => {
                (*state).finish();
                0
            }
            WM_ACTIVATEAPP if wp == 0 => {
                (*state).finish();
                0
            }
            WM_NCDESTROY => {
                (*state).finish();
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// Called on the desktop UI thread, with per-monitor V2 DPI awareness.
pub fn select_region() -> Result<Option<(Crop, RECT)>, String> {
    Ok(select(None)?.map(|(crop, _, rect)| (crop, rect)))
}

pub fn select_with_toolbar(
    options: &ToolbarOptions,
) -> Result<Option<(Crop, CaptureAction, RECT)>, String> {
    select(Some(*options))
}

fn select(options: Option<ToolbarOptions>) -> Result<Option<(Crop, CaptureAction, RECT)>, String> {
    let tiles = freeze()?;
    let desktop = tiles
        .iter()
        .map(|t| t.area)
        .reduce(|a, b| Area(a.0.min(b.0), a.1.min(b.1), a.2.max(b.2), a.3.max(b.3)))
        .ok_or("未检测到显示器")?;
    let mut state = Box::new(Overlay {
        tiles,
        desktop,
        gesture: Gesture::Idle,
        current: Pixel(0, 0),
        chosen: None,
        options,
        shade: None,
        toolbar: None,
        markup: annotate::Markup::default(),
        action: None,
        error: None,
        done: false,
    });
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: instance,
            hCursor: LoadCursorW(null_mut(), IDC_CROSS),
            lpszClassName: w!("SnipTranslate.RegionOverlay"),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return Err(win_error("无法注册框选窗口"));
        }
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            class.lpszClassName,
            crate::config::wide(crate::i18n::tr("点击起点和终点，或按住拖动框选。Esc 取消"))
                .as_ptr(),
            WS_POPUP,
            desktop.0,
            desktop.1,
            desktop.width(),
            desktop.height(),
            null_mut(),
            null_mut(),
            instance,
            (&mut *state as *mut Overlay).cast(),
        );
        if hwnd.is_null() {
            return Err(win_error("无法创建框选窗口"));
        }
        ShowWindow(hwnd, SW_SHOW);
        match tools::Shade::new(hwnd, desktop) {
            Ok(shade) => state.shade = Some(shade),
            Err(error) => {
                DestroyWindow(hwnd);
                return Err(error);
            }
        }
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        UpdateWindow(hwnd);
        let mut error = None;
        while !state.done {
            let mut message: MSG = zeroed();
            let status = GetMessageW(&mut message, null_mut(), 0, 0);
            if status <= 0 {
                if status < 0 {
                    error = Some(win_error("截图消息循环失败"));
                } else {
                    PostQuitMessage(message.wParam as i32);
                }
                break;
            }
            // A second global shortcut during a drag must not enqueue another
            // capture behind this one in the controller's event channel.
            if message.message == WM_HOTKEY {
                continue;
            }
            if matches!(message.message, WM_KEYDOWN | WM_SYSKEYDOWN)
                && state.toolbar.as_ref().is_some_and(|bar| {
                    bar.hwnd == message.hwnd || IsChild(bar.hwnd, message.hwnd) != 0
                })
            {
                SendMessageW(hwnd, message.message, message.wParam, message.lParam);
                continue;
            }
            TranslateMessage(&message);
            DispatchMessageW(&message);
        }
        if GetCapture() == hwnd {
            ReleaseCapture();
        }
        annotate::cancel_edit(&mut state.markup);
        drop(state.toolbar.take());
        drop(state.shade.take());
        if IsWindow(hwnd) != 0 {
            DestroyWindow(hwnd);
        }
        if let Some(error) = error.or(state.error.take()) {
            return Err(error);
        }
    }
    state
        .chosen
        .zip(state.action)
        .map(|(area, action)| {
            let screen = area.translated(desktop.0, desktop.1);
            crop_tiles(&mut state.tiles, screen).map(|mut crop| {
                annotate::composite(&mut crop, &state.markup.items);
                (crop, action, screen.rect())
            })
        })
        .transpose()
}

struct ClipboardWindow(HWND);

impl Drop for ClipboardWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.0);
        }
    }
}

struct GlobalBlock(HGLOBAL);

impl Drop for GlobalBlock {
    fn drop(&mut self) {
        unsafe {
            GlobalFree(self.0);
        }
    }
}

pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

#[derive(PartialEq, Eq)]
pub enum ClipboardWrite {
    Copied,
    Changed,
}

fn set_clipboard(
    format: u32,
    len: usize,
    expected: Option<u32>,
    fill: impl FnOnce(&mut [u8]),
) -> Result<ClipboardWrite, String> {
    unsafe {
        let handle = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, len);
        if handle.is_null() {
            return Err(win_error("剪贴板内存不足"));
        }
        let block = GlobalBlock(handle);
        let data = GlobalLock(handle).cast::<u8>();
        if data.is_null() {
            return Err(win_error("无法锁定剪贴板内存"));
        }
        fill(std::slice::from_raw_parts_mut(data, len));
        GlobalUnlock(handle);

        // A non-null HWND is required to acquire clipboard ownership when emptying it.
        let hwnd = CreateWindowExW(
            0,
            w!("STATIC"),
            null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            null_mut(),
            GetModuleHandleW(null()),
            null(),
        );
        if hwnd.is_null() {
            return Err(win_error("无法创建剪贴板窗口"));
        }
        let _window = ClipboardWindow(hwnd);
        for attempt in 0..6 {
            if OpenClipboard(hwnd) != 0 {
                break;
            }
            if attempt == 5 {
                return Err(win_error("剪贴板正在被其他程序占用"));
            }
            std::thread::sleep(Duration::from_millis(12));
        }
        // Compare while the clipboard is open so a later user copy always wins.
        let result = if expected.is_some_and(|old| clipboard_sequence() != old) {
            Ok(ClipboardWrite::Changed)
        } else if EmptyClipboard() == 0 || SetClipboardData(format, handle).is_null() {
            Err(win_error("写入剪贴板失败"))
        } else {
            // Windows owns and frees the global allocation after SetClipboardData.
            std::mem::forget(block);
            Ok(ClipboardWrite::Copied)
        };
        CloseClipboard();
        result
    }
}

fn fill_dib(crop: &Crop, data: &mut [u8]) {
    // CF_DIB starts with a BITMAPINFOHEADER, followed by bottom-up BGRA rows.
    data[..40].fill(0);
    data[..4].copy_from_slice(&40u32.to_le_bytes());
    data[4..8].copy_from_slice(&crop.width.to_le_bytes());
    data[8..12].copy_from_slice(&crop.height.to_le_bytes());
    data[12..14].copy_from_slice(&1u16.to_le_bytes());
    data[14..16].copy_from_slice(&32u16.to_le_bytes());
    let stride = crop.width as usize * 4;
    for (dst, src) in data[40..]
        .chunks_exact_mut(stride)
        .zip(crop.rgba.rchunks_exact(stride))
    {
        dst.copy_from_slice(src);
        for pixel in dst.chunks_exact_mut(4) {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
    }
}

pub fn copy_image(crop: &Crop) -> Result<(), String> {
    let pixels = pixel_bytes(crop.width, crop.height)?;
    if pixels != crop.rgba.len() || crop.width > i32::MAX as u32 || crop.height > i32::MAX as u32 {
        return Err("截图像素长度与尺寸不一致".into());
    }
    let len = pixels.checked_add(40).ok_or("截图过大")?;
    set_clipboard(CF_DIB as u32, len, None, |data| fill_dib(crop, data)).map(|_| ())
}

// An explicit button click replaces the clipboard, including anything copied
// after the initial OCR. Automatic copying checks the original sequence.
pub fn copy_text_now(text: &str) -> Result<(), String> {
    copy_text(text, None).map(|_| ())
}

pub fn copy_text(text: &str, expected: Option<u32>) -> Result<ClipboardWrite, String> {
    let units = crate::config::multiline_wide(text);
    set_clipboard(
        CF_UNICODETEXT as u32,
        units.len() * 2,
        expected,
        |data| unsafe {
            copy_nonoverlapping(units.as_ptr().cast::<u8>(), data.as_mut_ptr(), data.len());
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_desktops_preserve_each_queued_click_instead_of_sampling_the_cursor() {
        assert_eq!(message_axis(33_210, 40_000, 19_700), 33_210);
        assert_eq!(message_axis(37, 4_320, 3_000), 37);
        assert_eq!(message_axis(0, 65_536, 32_768), 0);
        assert_eq!(message_axis(61, 72_000, 69_000), 65_597);
        assert_eq!(message_axis(50_000, 72_000, 0), 50_000);
        assert_eq!(message_axis(0xfffe, 1_920, 960), 0);
        assert_eq!(message_axis(1_922, 1_920, 960), 1_919);
    }

    #[test]
    fn a_subrectangle_inside_the_topmost_tile_uses_its_buffer_and_preserves_stride() {
        let source = Area(-3, -2, 4, 4);
        let inside = Area(-1, -1, 3, 3);
        let raw: Vec<u8> = (0..source.width() * source.height())
            .flat_map(|n| [n as u8, 66, 99, 0])
            .collect();
        let mut tiles = [
            Tile {
                area: inside,
                pixels: vec![255; 64],
            },
            Tile {
                area: source,
                pixels: raw,
            },
        ];
        let actual = crop_tiles(&mut tiles, inside).unwrap();
        assert!(tiles[1].pixels.is_empty());
        let expected: Vec<_> = (1..5)
            .flat_map(|y| (2..6).flat_map(move |x| [99, 66, (y * 7 + x) as u8, 255]))
            .collect();
        assert_eq!(actual.rgba, expected);
        assert_eq!((actual.width, actual.height), (4, 4));
        assert_eq!(actual.rgba.capacity(), actual.rgba.len());
    }

    #[test]
    fn synchronous_cancel_wakes_a_blocked_selection_without_another_input_event() {
        use std::sync::mpsc::channel;
        let (ready, hwnd) = channel();
        let (closed, result) = channel();
        let receiver = std::thread::spawn(move || unsafe {
            let class = WNDCLASSW {
                lpfnWndProc: Some(overlay_proc),
                hInstance: GetModuleHandleW(null()),
                lpszClassName: w!("SnipText.TestCaptureWake"),
                ..zeroed()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let mut state = Overlay {
                tiles: Vec::new(),
                desktop: Area(0, 0, 1, 1),
                gesture: Gesture::Idle,
                current: Pixel(0, 0),
                chosen: None,
                options: None,
                shade: None,
                toolbar: None,
                markup: annotate::Markup::default(),
                action: None,
                error: None,
                done: false,
            };
            let window = CreateWindowExW(
                0,
                class.lpszClassName,
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                class.hInstance,
                (&mut state as *mut Overlay).cast(),
            );
            assert!(!window.is_null());
            ready.send(window as usize).unwrap();
            while !state.done {
                let mut msg: MSG = zeroed();
                assert!(GetMessageW(&mut msg, null_mut(), 0, 0) > 0);
                DispatchMessageW(&msg);
            }
            closed.send(()).unwrap();
            DestroyWindow(window);
            UnregisterClassW(class.lpszClassName, class.hInstance);
        });
        let window = hwnd.recv_timeout(Duration::from_secs(5)).unwrap() as HWND;
        unsafe {
            SendMessageW(window, WM_CANCELMODE, 0, 0);
        }
        let woke = result.recv_timeout(Duration::from_secs(1)).is_ok();
        // Allow a failing implementation to exit cleanly, without user input.
        if !woke {
            unsafe {
                PostMessageW(window, WM_NULL, 0, 0);
            }
        }
        receiver.join().unwrap();
        assert!(
            woke,
            "sending WM_CANCELMODE should exit the modal message loop"
        );
    }

    #[test]
    fn drag_threshold_scales_the_users_setting_on_each_monitor() {
        assert_eq!(scaled_drag_metric(4, 96), 4);
        assert_eq!(scaled_drag_metric(4, 144), 6);
        assert_eq!(scaled_drag_metric(8, 192), 16);
    }

    #[test]
    fn first_click_tolerates_jitter_and_second_click_keeps_the_endpoint() {
        let origin = Pixel(100, 80);
        let tolerance = Pixel(6, 6);
        let first = Gesture::Idle.press(origin, tolerance);
        assert_eq!(first.moved(Pixel(103, 78)).preview(Pixel(103, 78)), None);
        let (following, selected) = first.release(Pixel(103, 78));
        assert_eq!(selected, None);
        assert!(!following.button_held());
        assert_eq!(
            following.preview(Pixel(110, 70)),
            Some(Area(100, 70, 111, 81))
        );
        let end = following.press(Pixel(110, 70), tolerance);
        assert_eq!(
            end.release(Pixel(112, 73)),
            (Gesture::Idle, Some(Area(100, 70, 111, 81)))
        );
    }

    #[test]
    fn drag_accepts_a_coalesced_mouseup_and_remembers_crossing_the_threshold() {
        let first = Gesture::Idle.press(Pixel(10, 10), Pixel(6, 6));
        assert_eq!(
            first.release(Pixel(42, 12)),
            (Gesture::Idle, Some(Area(10, 10, 43, 13)))
        );
        let dragged = first.moved(Pixel(16, 10));
        assert_eq!(
            dragged.release(Pixel(11, 10)),
            (Gesture::Idle, Some(Area(10, 10, 12, 11)))
        );
    }

    #[test]
    fn same_pixel_double_click_waits_and_adjacent_pixels_can_form_a_thin_crop() {
        let p = Pixel(50, 50);
        let tolerance = Pixel(8, 8);
        let (following, _) = Gesture::Idle.press(p, tolerance).release(p);
        assert_eq!(following.press(p, tolerance).release(p), (following, None));
        let tiny = following
            .press(Pixel(50, 49), tolerance)
            .release(Pixel(50, 49));
        assert_eq!(tiny, (Gesture::Idle, Some(Area(50, 49, 51, 51))));
    }

    #[test]
    #[ignore = "shows the actual selection overlay briefly on an interactive Windows desktop"]
    fn live_native_rectangle() {
        use std::time::Instant;
        use windows_sys::Win32::System::Threading::GetCurrentThreadId;
        use windows_sys::Win32::UI::HiDpi::{
            SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        };
        unsafe {
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        let tid = unsafe { GetCurrentThreadId() };
        let started = Instant::now();
        let input = std::thread::spawn(move || {
            // Windows rescales cross-context synthetic mouse coordinates.
            // Post test events in the same physical coordinate space as the overlay.
            unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            }
            loop {
                unsafe {
                    let hwnd = FindWindowW(w!("SnipTranslate.RegionOverlay"), null());
                    if !hwnd.is_null()
                        && GetWindowThreadProcessId(hwnd, null_mut()) == tid
                        && IsWindowVisible(hwnd) != 0
                    {
                        let elapsed = started.elapsed();
                        // Post only to our own window. No global mouse/keyboard input.
                        PostMessageW(hwnd, WM_LBUTTONDOWN, 1, (50 << 16) | 50);
                        PostMessageW(hwnd, WM_MOUSEMOVE, 1, (81 << 16) | 113);
                        PostMessageW(hwnd, WM_LBUTTONUP, 0, (81 << 16) | 113);
                        return Some(elapsed);
                    }
                    if started.elapsed() >= Duration::from_secs(8) {
                        PostThreadMessageW(tid, WM_QUIT, 0, 0);
                        return None;
                    }
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        let (crop, anchor) = select_region().unwrap().unwrap();
        assert_eq!(
            (anchor.right - anchor.left, anchor.bottom - anchor.top),
            (64, 32)
        );
        let elapsed = input
            .join()
            .unwrap()
            .expect("selection window did not appear");
        assert_eq!((crop.width, crop.height), (64, 32));
        assert_eq!(crop.rgba.len(), 64 * 32 * 4);
        eprintln!(
            "Native selection visible in {:.3}s, selected 64x32",
            elapsed.as_secs_f64()
        );
    }

    #[test]
    fn full_selection_reaches_edge_and_normalizes_direction() {
        assert_eq!(selection(Pixel(4, 3), Pixel(0, 0)), Some(Area(0, 0, 5, 4)));
        assert_eq!(selection(Pixel(2, 2), Pixel(2, 2)), None);
    }

    #[test]
    fn mixed_dpi_4k_and_8k_selection_stays_in_physical_pixels() {
        // An 8K display at 200% left of a 4K display at 150%. The OS returns
        // physical positions in PMv2, including the secondary display's negative x.
        let desktop = Area(-7680, 0, 3840, 4320);
        let rect = selection(Pixel(7660, 40), Pixel(7699, 89))
            .unwrap()
            .translated(desktop.0, desktop.1);
        assert_eq!(rect, Area(-20, 40, 20, 90));
        assert_eq!(
            rect.intersection(Area(-7680, 0, 0, 4320)).unwrap().width(),
            20
        );
        assert_eq!(
            rect.intersection(Area(0, 0, 3840, 2160)).unwrap().width(),
            20
        );
        assert_eq!(pixel_bytes(7680, 4320).unwrap(), 132_710_400);
    }

    #[test]
    fn crossing_negative_origin_and_display_gap_preserves_colors() {
        let left = Tile {
            area: Area(-2, 0, 0, 1),
            pixels: vec![1, 2, 3, 0, 10, 20, 30, 0],
        };
        let right = Tile {
            area: Area(0, -1, 1, 1),
            pixels: vec![4, 5, 6, 0, 40, 50, 60, 0],
        };
        let output = crop_tiles(&mut [left, right], Area(-1, -1, 1, 1)).unwrap();
        assert_eq!((output.width, output.height), (2, 2));
        assert_eq!(
            output.rgba,
            [0, 0, 0, 255, 6, 5, 4, 255, 30, 20, 10, 255, 60, 50, 40, 255]
        );
    }

    #[test]
    fn whole_monitor_reuses_its_buffer_and_respects_overlapping_displays() {
        let whole = Area(-2, 0, 0, 1);
        let full = || Tile {
            area: whole,
            pixels: vec![1, 2, 3, 0, 4, 5, 6, 0],
        };
        let overlap = || Tile {
            area: Area(-1, 0, 0, 1),
            pixels: vec![7, 8, 9, 0],
        };
        let mut tiles = [overlap(), full()];
        let pixels = tiles[1].pixels.as_ptr();
        let output = crop_tiles(&mut tiles, whole).unwrap();
        assert_eq!(output.rgba.as_ptr(), pixels);
        assert_eq!(output.rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
        let output = crop_tiles(&mut [full(), overlap()], whole).unwrap();
        assert_eq!(output.rgba, [3, 2, 1, 255, 9, 8, 7, 255]);
    }

    #[test]
    fn clipboard_dib_uses_bottom_up_rows_and_bgr_channels() {
        let crop = Crop {
            width: 1,
            height: 2,
            rgba: vec![1, 2, 3, 255, 10, 11, 12, 255],
        };
        let mut data = vec![0xff; 48];
        fill_dib(&crop, &mut data);
        assert_eq!(&data[8..12], &2u32.to_le_bytes());
        assert_eq!(&data[14..16], &32u16.to_le_bytes());
        assert_eq!(&data[16..40], &[0; 24]);
        assert_eq!(&data[40..], &[12, 11, 10, 255, 3, 2, 1, 255]);
    }
}
