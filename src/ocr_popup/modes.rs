use super::*;
use crate::ocr::Mode;
use crate::ui::appearance::segmented_colors;
use windows_sys::Win32::UI::Controls::{ODT_BUTTON, WM_MOUSELEAVE};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};

pub(super) const MODE_SWITCH: usize = 109;
const LABELS: [&str; 2] = ["文字", "表格"];

// The popup's manual override of the automatic routing, drawn as the
// Win11 segmented control (Win32 has none, so this is owner-drawn in the
// Fluent palette the rest of the app already uses).
pub(super) struct ModeSwitch {
    button: Cell<HWND>,
    // None until the first recognition reports the routed type.
    mode: Cell<Option<Mode>>,
    hot: Cell<Option<usize>>,
    pressed: Cell<Option<usize>>,
}

impl ModeSwitch {
    pub fn new() -> Self {
        Self {
            button: Cell::new(null_mut()),
            mode: Cell::new(None),
            hot: Cell::new(None),
            pressed: Cell::new(None),
        }
    }

    pub fn hwnd(&self) -> HWND {
        self.button.get()
    }

    pub unsafe fn prepare(&self, parent: HWND) -> bool {
        unsafe {
            let h = CreateWindowExW(
                0,
                w!("BUTTON"),
                null(),
                WS_CHILD | BS_OWNERDRAW as u32,
                0,
                0,
                1,
                1,
                parent,
                MODE_SWITCH as HMENU,
                GetModuleHandleW(null()),
                null(),
            );
            if h.is_null() {
                return false;
            }
            if SetWindowSubclass(h, Some(mode_proc), 1, parent as usize) == 0 {
                DestroyWindow(h);
                return false;
            }
            self.button.set(h);
            true
        }
    }

    // Returns true when the switch turns visible for the first time, so the
    // popup can claim the extra row.
    pub fn set_mode(&self, mode: Mode) -> bool {
        let previous = self.mode.replace(Some(mode));
        if previous == Some(mode) {
            return false;
        }
        unsafe {
            let button = self.button.get();
            if !button.is_null() {
                InvalidateRect(button, null(), 0);
            }
        }
        previous.is_none()
    }

    fn segment_width(button: HWND, font: HFONT, dpi: u32, index: usize) -> i32 {
        label_width(button, font, tr(LABELS[index])) + px(20, dpi)
    }

    fn group_width(button: HWND, font: HFONT, dpi: u32) -> i32 {
        (0..LABELS.len())
            .map(|index| Self::segment_width(button, font, dpi, index))
            .sum::<i32>()
            + 2 * px(4, dpi)
    }

    // Width the popup should be willing to grow to, so no segment clips.
    pub unsafe fn wanted_width(&self, dpi: u32, font: HFONT) -> i32 {
        if self.mode.get().is_none() {
            return 0;
        }
        Self::group_width(self.button.get(), font, dpi)
    }

    // Consumes the top strip of the client; returns its height.
    pub unsafe fn layout(&self, client: RECT, dpi: u32, font: HFONT) -> i32 {
        unsafe {
            let button = self.button.get();
            if button.is_null() {
                return 0;
            }
            if self.mode.get().is_none() {
                ShowWindow(button, SW_HIDE);
                return 0;
            }
            if !font.is_null() {
                SendMessageW(button, WM_SETFONT, font as usize, 0);
            }
            let pad = px(4, dpi);
            let width = Self::group_width(button, font, dpi).min((size(client).0 - 2 * pad).max(1));
            let height = px(24, dpi).max(1);
            SetWindowPos(
                button,
                null_mut(),
                pad,
                pad,
                width,
                height,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
            pad + height + px(2, dpi)
        }
    }

    unsafe fn segment_at(&self, button: HWND, x: i32) -> Option<usize> {
        unsafe {
            if self.mode.get().is_none() {
                return None;
            }
            let dpi = GetDpiForWindow(button);
            let font = SendMessageW(button, WM_GETFONT, 0, 0) as HFONT;
            let mut client: RECT = zeroed();
            if GetClientRect(button, &mut client) == 0 || x < 0 || x >= client.right {
                return None;
            }
            let mut left = 0;
            for index in 0..LABELS.len() {
                let width = Self::segment_width(button, font, dpi, index);
                if x < left + width {
                    return Some(index);
                }
                left += width;
            }
            None
        }
    }

    unsafe fn choose(&self, state: &State, index: usize) {
        unsafe {
            let Some(mode) = Mode::from_index(index) else {
                return;
            };
            self.mode.set(Some(mode));
            InvalidateRect(self.button.get(), null(), 0);
            crate::ocr_health::log(&format!(
                "mode-switch: click identity {} index {}",
                state.mouse_token, index
            ));
            if !state.owner.is_null() {
                PostMessageW(
                    state.owner,
                    OCR_MODE_CHANGED,
                    state.mouse_token,
                    index as LPARAM,
                );
            }
        }
    }

    pub(super) unsafe fn draw(&self, item: &DRAWITEMSTRUCT) {
        unsafe {
            let Some(mode) = self.mode.get() else {
                return;
            };
            if item.CtlType != ODT_BUTTON || item.hDC.is_null() {
                return;
            }
            let dc = item.hDC;
            let button = item.hwndItem;
            let dpi = GetDpiForWindow(button);
            let colors = segmented_colors();
            let saved = SaveDC(dc);
            if saved == 0 {
                return;
            }
            FillRect(dc, &item.rcItem, GetSysColorBrush(COLOR_WINDOW));
            SetBkMode(dc, TRANSPARENT as i32);
            let font = SendMessageW(button, WM_GETFONT, 0, 0) as HFONT;
            SelectObject(
                dc,
                if font.is_null() {
                    GetStockObject(DEFAULT_GUI_FONT)
                } else {
                    font
                },
            );
            let radius = px(5, dpi).max(1);
            let outlined = |dc: HDC, rect: &RECT, fill: COLORREF, border: COLORREF| {
                let pen = CreatePen(PS_SOLID as i32, 1, border);
                let brush = CreateSolidBrush(fill);
                let saved_pen = SelectObject(dc, pen);
                let saved_brush = SelectObject(dc, brush);
                RoundRect(dc, rect.left, rect.top, rect.right, rect.bottom, radius, radius);
                SelectObject(dc, saved_brush);
                SelectObject(dc, saved_pen);
                DeleteObject(pen);
                DeleteObject(brush);
            };
            outlined(dc, &item.rcItem, colors.container, colors.border);
            let mut left = item.rcItem.left;
            for index in 0..LABELS.len() {
                let width = Self::segment_width(button, font, dpi, index);
                let cell = RECT {
                    left,
                    top: item.rcItem.top,
                    right: (left + width).min(item.rcItem.right),
                    bottom: item.rcItem.bottom,
                };
                left += width;
                let selected = mode.index() == index;
                if selected {
                    let inset = px(2, dpi);
                    let pill = RECT {
                        left: cell.left + px(2, dpi),
                        top: cell.top + inset,
                        right: cell.right - px(2, dpi),
                        bottom: cell.bottom - inset,
                    };
                    outlined(dc, &pill, colors.selected, colors.selected_border);
                } else if self.hot.get() == Some(index) {
                    let brush = CreateSolidBrush(colors.hover);
                    let saved_pen = SelectObject(dc, GetStockObject(NULL_PEN));
                    let saved_brush = SelectObject(dc, brush);
                    RoundRect(dc, cell.left, cell.top, cell.right, cell.bottom, radius, radius);
                    SelectObject(dc, saved_brush);
                    SelectObject(dc, saved_pen);
                    DeleteObject(brush);
                }
                SetTextColor(dc, if selected { colors.text } else { colors.muted });
                let label = crate::config::wide(tr(LABELS[index]));
                let mut bounds = cell;
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    -1,
                    &mut bounds,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            RestoreDC(dc, saved);
        }
    }
}

// Pointer presses without taking focus, like the language buttons.
unsafe extern "system" fn mode_proc(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    owner: usize,
) -> LRESULT {
    let state = GetWindowLongPtrW(owner as HWND, GWLP_USERDATA) as *const State;
    let state = (!state.is_null()).then(|| &*state);
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            if let Some(state) = state {
                let switch = &state.modes;
                let hot = switch.segment_at(h, l as i16 as i32);
                if switch.hot.replace(hot) != hot {
                    InvalidateRect(h, null(), 0);
                }
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
            }
        }
        WM_MOUSELEAVE => {
            if let Some(state) = state {
                if state.modes.hot.replace(None).is_some() {
                    InvalidateRect(h, null(), 0);
                }
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Some(state) = state {
                let switch = &state.modes;
                switch.pressed.set(switch.segment_at(h, l as i16 as i32));
                InvalidateRect(h, null(), 0);
            }
            SetCapture(h);
            return 0;
        }
        WM_LBUTTONUP if GetCapture() == h => {
            // WM_CAPTURECHANGED clears `pressed`, and ReleaseCapture delivers
            // it before this code resumes, so read the press first.
            let released = state.and_then(|state| state.modes.pressed.replace(None));
            ReleaseCapture();
            if let Some(state) = state {
                let switch = &state.modes;
                let hit = switch.segment_at(h, l as i16 as i32);
                switch.hot.set(hit);
                InvalidateRect(h, null(), 0);
                if released.is_some() && released == hit {
                    switch.choose(state, hit.unwrap_or(0));
                }
            }
            return 0;
        }
        WM_CAPTURECHANGED => {
            if let Some(state) = state {
                state.modes.pressed.set(None);
                InvalidateRect(h, null(), 0);
            }
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(h, Some(mode_proc), id);
        }
        _ => (),
    }
    DefSubclassProc(h, msg, w, l)
}
