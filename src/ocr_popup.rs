//! A non-activating OCR or translation result window, owned by the desktop UI thread.
use std::cell::{Cell, RefCell};
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use windows_sys::core::w;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{ShowScrollBar, EM_GETLINECOUNT, EM_LINESCROLL, EM_SETSEL};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_ESCAPE;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const BODY: usize = 101;
const HINT: usize = 102;
const CLICK_AWAY: u32 = WM_APP + 0x342;
static NEXT_MOUSE_TOKEN: AtomicUsize = AtomicUsize::new(1);

pub struct ResultPopup {
    state: Box<State>,
}

struct State {
    mouse_token: usize,
    closed: Arc<AtomicBool>,
    hwnd: Cell<HWND>,
    body: Cell<HWND>,
    hint: Cell<HWND>,
    body_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    dpi: Cell<u32>,
    anchor: RECT,
    sample: RefCell<Vec<u16>>,
    long: Cell<bool>,
    arranging: Cell<bool>,
    wheel: Cell<i32>,
}

#[derive(Clone, Copy)]
struct MouseWatch {
    hwnd: HWND,
    hook: HHOOK,
    token: usize,
    pending: bool,
}

// WH_MOUSE_LL calls the installing UI thread before routing the original click.
thread_local! {
    static MOUSE_WATCH: Cell<Option<MouseWatch>> = const { Cell::new(None) };
}

fn start_mouse_watch(hwnd: HWND, token: usize) -> Result<(), String> {
    unsafe {
        let hook = SetWindowsHookExW(
            WH_MOUSE_LL,
            Some(mouse_click_hook),
            GetModuleHandleW(null()),
            0,
        );
        if hook.is_null() {
            return Err("无法启用点击关闭结果窗。".into());
        }
        let active = MouseWatch {
            hwnd,
            hook,
            token,
            pending: false,
        };
        if let Some(previous) = MOUSE_WATCH.with(|slot| slot.replace(Some(active))) {
            UnhookWindowsHookEx(previous.hook);
            PostMessageW(previous.hwnd, CLICK_AWAY, previous.token, 0);
        }
    }
    Ok(())
}

fn stop_mouse_watch(hwnd: HWND, token: usize) {
    MOUSE_WATCH.with(|slot| {
        if let Some(watch) = slot
            .get()
            .filter(|watch| watch.hwnd == hwnd && watch.token == token)
        {
            slot.set(None);
            unsafe {
                UnhookWindowsHookEx(watch.hook);
            }
        }
    });
}

fn is_mouse_press(code: i32, msg: u32) -> bool {
    code == HC_ACTION as i32
        && matches!(
            msg,
            WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN
        )
}

unsafe extern "system" fn mouse_click_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if is_mouse_press(code, wp as u32) {
        MOUSE_WATCH.with(|slot| {
            if let Some(mut watch) = slot.get().filter(|watch| !watch.pending) {
                watch.pending = true;
                slot.set(Some(watch));
                if unsafe { PostMessageW(watch.hwnd, CLICK_AWAY, watch.token, 0) } == 0 {
                    watch.pending = false;
                    slot.set(Some(watch));
                }
            }
        });
    }
    // No coordinates or event contents are needed. Always pass the event on.
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

fn px(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi.clamp(48, 768)) + 48) / 96) as i32
}

// Prefer an unobstructed placement next to the selection on the monitor
// containing most of it. Coordinates remain signed physical desktop pixels.
fn place(work: RECT, anchor: RECT, width: i32, height: i32, gap: i32) -> RECT {
    let w = width.clamp(1, (work.right - work.left).max(1));
    let h = height.clamp(1, (work.bottom - work.top).max(1));
    let mut x = anchor.left.clamp(work.left, work.right - w);
    let y = if anchor.bottom.saturating_add(gap).saturating_add(h) <= work.bottom {
        anchor.bottom.saturating_add(gap)
    } else if anchor.top.saturating_sub(gap).saturating_sub(h) >= work.top {
        anchor.top - gap - h
    } else {
        if anchor.right.saturating_add(gap).saturating_add(w) <= work.right {
            x = anchor.right + gap;
        } else if anchor.left.saturating_sub(gap).saturating_sub(w) >= work.left {
            x = anchor.left - gap - w;
        }
        anchor.top
    }
    .clamp(work.top, work.bottom - h);
    RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    }
}

fn dismiss_message(message: u32) -> bool {
    matches!(
        message,
        WM_LBUTTONDOWN
            | WM_RBUTTONDOWN
            | WM_MBUTTONDOWN
            | WM_XBUTTONDOWN
            | WM_LBUTTONDBLCLK
            | WM_RBUTTONDBLCLK
            | WM_MBUTTONDBLCLK
            | WM_XBUTTONDBLCLK
            | WM_NCLBUTTONDOWN
            | WM_NCRBUTTONDOWN
            | WM_NCMBUTTONDOWN
            | WM_NCXBUTTONDOWN
            | WM_POINTERDOWN
    )
}

impl ResultPopup {
    pub fn show(owner: HWND, anchor: RECT, title: &str, text: &str) -> Result<Self, String> {
        let state = Box::new(State {
            mouse_token: NEXT_MOUSE_TOKEN.fetch_add(1, Ordering::Relaxed),
            closed: Arc::new(AtomicBool::new(false)),
            hwnd: Cell::new(null_mut()),
            body: Cell::new(null_mut()),
            hint: Cell::new(null_mut()),
            body_font: Cell::new(null_mut()),
            hint_font: Cell::new(null_mut()),
            dpi: Cell::new(0),
            anchor,
            sample: RefCell::new(Vec::new()),
            long: Cell::new(false),
            arranging: Cell::new(false),
            wheel: Cell::new(0),
        });
        let popup = Self { state };
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: w!("SnipText.OcrPopup"),
                lpfnWndProc: Some(popup_proc),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                ..zeroed()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err("无法创建结果悬浮窗。".into());
            }
            let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.lpszClassName,
                title.as_ptr(),
                WS_POPUP | WS_BORDER | WS_CLIPCHILDREN,
                anchor.left,
                anchor.top,
                1,
                1,
                owner,
                null_mut(),
                instance,
                (&*popup.state as *const State).cast(),
            );
            if hwnd.is_null() {
                return Err("无法打开结果悬浮窗。".into());
            }
            let body = CreateWindowExW(
                0,
                w!("EDIT"),
                null(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_VSCROLL
                    | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL | ES_LEFT) as u32,
                0,
                0,
                1,
                1,
                hwnd,
                BODY as HMENU,
                instance,
                null(),
            );
            let hint = CreateWindowExW(
                0,
                w!("STATIC"),
                w!("点击任意位置关闭"),
                WS_CHILD | WS_VISIBLE | 0x100, // SS_NOTIFY
                0,
                0,
                1,
                1,
                hwnd,
                HINT as HMENU,
                instance,
                null(),
            );
            if body.is_null() || hint.is_null() {
                return Err("无法显示结果文字。".into());
            }
            popup.state.body.set(body);
            popup.state.hint.set(hint);
            for child in [body, hint] {
                if SetWindowSubclass(child, Some(child_proc), 1, hwnd as usize) == 0 {
                    return Err("无法初始化结果悬浮窗。".into());
                }
            }
            if !popup.set_text(text) {
                return Err("无法显示结果文字。".into());
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            start_mouse_watch(hwnd, popup.state.mouse_token)?;
            UpdateWindow(hwnd);
        }
        Ok(popup)
    }

    pub fn closed_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.state.closed)
    }

    pub fn is_open(&self) -> bool {
        !self.state.hwnd.get().is_null()
    }

    /// Background work may finish after the user dismissed the window.
    pub fn set_text(&self, text: &str) -> bool {
        if !self.is_open() {
            return false;
        }
        let normalized = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', "\r\n")
            .replace('\0', "�");
        let content: Vec<u16> = normalized.encode_utf16().chain(Some(0)).collect();
        self.state.long.set(content.len() > 1024);
        *self.state.sample.borrow_mut() = content[..(content.len() - 1).min(1024)].to_vec();
        unsafe {
            if SetWindowTextW(self.state.body.get(), content.as_ptr()) == 0 {
                return false;
            }
            SendMessageW(self.state.body.get(), EM_SETSEL, 0, 0);
            SendMessageW(self.state.body.get(), EM_LINESCROLL, 0, -i32::MAX as isize);
        }
        self.state.wheel.set(0);
        self.state.arrange()
    }
}

impl Drop for ResultPopup {
    fn drop(&mut self) {
        let hwnd = self.state.hwnd.get();
        if !hwnd.is_null() {
            unsafe {
                DestroyWindow(hwnd);
            }
        }
    }
}

fn new_font(dip: i32, dpi: u32) -> HFONT {
    unsafe {
        CreateFontW(
            -px(dip, dpi),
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
        )
    }
}

impl State {
    fn fonts(&self, dpi: u32) {
        if self.dpi.replace(dpi) == dpi {
            return;
        }
        for (ctrl, slot, dip) in [
            (self.body.get(), &self.body_font, 16),
            (self.hint.get(), &self.hint_font, 12),
        ] {
            unsafe {
                let font = new_font(dip, dpi);
                if !font.is_null() {
                    SendMessageW(ctrl, WM_SETFONT, font as usize, 0);
                    let old = slot.replace(font);
                    if !old.is_null() {
                        DeleteObject(old);
                    }
                }
            }
        }
    }

    fn arrange(&self) -> bool {
        if self.body.get().is_null() {
            return false;
        }
        if self.arranging.replace(true) {
            return true;
        }
        let result = self.layout();
        self.arranging.set(false);
        result
    }

    fn layout(&self) -> bool {
        unsafe {
            let hwnd = self.hwnd.get();
            let body = self.body.get();
            let monitor = MonitorFromRect(&self.anchor, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(monitor, &mut mi) == 0 {
                return false;
            }
            let work = mi.rcWork;
            let (work_w, work_h) = (work.right - work.left, work.bottom - work.top);
            if work_w <= 0 || work_h <= 0 {
                return false;
            }
            let (mut dpi, mut dy) = (96, 96);
            if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy) < 0 {
                dpi = 96;
            }
            self.fonts(dpi);
            let pad = px(12, dpi);
            let dc = GetDC(body);
            let mut measure: RECT = zeroed();
            let mut metrics: TEXTMETRICW = zeroed();
            if !dc.is_null() {
                let prev = SelectObject(dc, self.body_font.get());
                GetTextMetricsW(dc, &mut metrics);
                let sample = self.sample.borrow();
                DrawTextW(
                    dc,
                    sample.as_ptr(),
                    sample.len() as i32,
                    &mut measure,
                    DT_CALCRECT | DT_NOPREFIX | DT_EXPANDTABS,
                );
                SelectObject(dc, prev);
                ReleaseDC(body, dc);
            }
            let line = metrics.tmHeight.max(px(18, dpi));
            let widest = px(440, dpi).min(work_w);
            let narrowest = px(190, dpi).min(widest);
            let desired = if self.long.get() {
                widest
            } else {
                measure.right - measure.left + 2 * pad + px(12, dpi)
            };
            let width = desired.clamp(narrowest, widest);
            let body_w = (width - 2 * pad - 2).max(1);
            let footer_h = px(20, dpi);
            let extra = 2 * pad + px(6, dpi) + footer_h + 2;
            let max_body = (work_h / 2).min(px(320, dpi)).min(work_h - extra).max(1);
            // Let the real multiline edit calculate its word wrapping at this
            // monitor's font and width. Only the short preview is measured above.
            ShowScrollBar(body, SB_VERT, 0);
            SetWindowPos(
                body,
                null_mut(),
                pad,
                pad,
                body_w,
                max_body,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            let rows = (SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32).max(1);
            let desired_h = rows.saturating_mul(line).saturating_add(px(5, dpi));
            let scroll = desired_h > max_body;
            let body_h = desired_h.min(max_body);
            let rect = place(work, self.anchor, width, body_h + extra, px(8, dpi));
            SetWindowPos(
                hwnd,
                HWND_TOPMOST,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE,
            );
            SetWindowPos(
                body,
                null_mut(),
                pad,
                pad,
                body_w,
                body_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            ShowScrollBar(body, SB_VERT, scroll as i32);
            SetWindowTextW(
                self.hint.get(),
                if scroll {
                    w!("滚动查看更多 · 点击任意位置关闭")
                } else {
                    w!("点击任意位置关闭")
                },
            );
            SetWindowPos(
                self.hint.get(),
                null_mut(),
                pad,
                pad + body_h + px(6, dpi),
                body_w,
                footer_h,
                SWP_NOACTIVATE | SWP_NOZORDER,
            );
            true
        }
    }

    fn scroll(&self, wparam: WPARAM) {
        let accumulated = self.wheel.get() + ((wparam >> 16) as i16) as i32;
        self.wheel.set(accumulated % 120);
        let ticks = accumulated / 120;
        if ticks == 0 {
            return;
        }
        unsafe {
            let mut lines = 3u32;
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                (&mut lines as *mut u32).cast(),
                0,
            );
            let count = if lines == u32::MAX {
                let mut rect: RECT = zeroed();
                GetClientRect(self.body.get(), &mut rect);
                ((rect.bottom - rect.top) / px(21, self.dpi.get())).max(1)
            } else {
                lines.min(i32::MAX as u32) as i32
            };
            SendMessageW(
                self.body.get(),
                EM_LINESCROLL,
                0,
                (-ticks).saturating_mul(count) as isize,
            );
        }
    }
}

unsafe extern "system" fn popup_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let state = (*(lp as *const CREATESTRUCTW)).lpCreateParams as *const State;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, state as isize);
            (*state).hwnd.set(hwnd);
        }
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        if state.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        let state = &*state;
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            CLICK_AWAY if wp == state.mouse_token => {
                DestroyWindow(hwnd);
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            _ if dismiss_message(msg) || (msg == WM_KEYDOWN && wp == VK_ESCAPE as usize) => {
                DestroyWindow(hwnd);
                0
            }
            WM_MOUSEWHEEL => {
                state.scroll(wp);
                0
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                state.arrange();
                0
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let dc = wp as HDC;
                let secondary = lp as HWND == state.hint.get();
                SetTextColor(
                    dc,
                    GetSysColor(if secondary {
                        COLOR_GRAYTEXT
                    } else {
                        COLOR_WINDOWTEXT
                    }),
                );
                SetBkColor(dc, GetSysColor(COLOR_WINDOW));
                GetSysColorBrush(COLOR_WINDOW) as LRESULT
            }
            WM_NCDESTROY => {
                state.closed.store(true, Ordering::Release);
                stop_mouse_watch(hwnd, state.mouse_token);
                state.hwnd.set(null_mut());
                state.body.set(null_mut());
                state.hint.set(null_mut());
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                for font in [&state.body_font, &state.hint_font] {
                    let f = font.replace(null_mut());
                    if !f.is_null() {
                        DeleteObject(f);
                    }
                }
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe extern "system" fn child_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    owner: usize,
) -> LRESULT {
    unsafe {
        match msg {
            WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
            _ if dismiss_message(msg) || (msg == WM_KEYDOWN && wp == VK_ESCAPE as usize) => {
                SendMessageW(owner as HWND, WM_CLOSE, 0, 0);
                0
            }
            WM_MOUSEWHEEL => SendMessageW(owner as HWND, msg, wp, lp),
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(child_proc), id);
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            _ => DefSubclassProc(hwnd, msg, wp, lp),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_button_presses_dismiss_across_applications() {
        for msg in [
            WM_LBUTTONDOWN,
            WM_RBUTTONDOWN,
            WM_MBUTTONDOWN,
            WM_XBUTTONDOWN,
        ] {
            assert!(is_mouse_press(HC_ACTION as i32, msg));
            assert!(!is_mouse_press(-1, msg));
        }
        for msg in [
            WM_LBUTTONUP,
            WM_RBUTTONUP,
            WM_MBUTTONUP,
            WM_XBUTTONUP,
            WM_MOUSEMOVE,
            WM_MOUSEWHEEL,
            WM_MOUSEHWHEEL,
        ] {
            assert!(!is_mouse_press(HC_ACTION as i32, msg));
        }
    }
    #[test]
    fn popup_uses_work_area_above_a_lower_edge_on_the_left_monitor() {
        let work = RECT {
            left: -3840,
            top: -160,
            right: 0,
            bottom: 2000,
        };
        let anchor = RECT {
            left: -90,
            top: 1850,
            right: -5,
            bottom: 1998,
        };
        let r = place(work, anchor, 660, 420, 12);
        assert_eq!((r.right, r.bottom), (0, 1838));
        assert!(r.left >= work.left && r.top >= work.top);
    }
    #[test]
    fn oversized_content_fits_small_monitor() {
        let r = RECT {
            left: 1280,
            top: 80,
            right: 1600,
            bottom: 260,
        };
        let p = place(r, r, 900, 670, 8);
        assert_eq!((p.left, p.top, p.right, p.bottom), (1280, 80, 1600, 260));
    }
}
