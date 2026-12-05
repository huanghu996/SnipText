//! A non-activating OCR or translation result window, owned by the desktop UI thread.
mod attribution;
mod languages;
mod markdown;
mod modes;
use crate::i18n::tr;
use crate::translate::{LanguagePair, TranslationSource};
use attribution::Attribution;
use languages::LanguageControls;
use modes::ModeSwitch;
use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use windows_sys::core::{w, GUID};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, LoadLibraryW};
use windows_sys::Win32::System::Threading::GetCurrentProcessId;
use windows_sys::Win32::UI::Controls::{
    ShowScrollBar, DRAWITEMSTRUCT, EM_GETLINECOUNT, EM_LINESCROLL, EM_SETMARGINS, EM_SETSEL,
};
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_ESCAPE,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, SHCreateMemStream,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const BODY: usize = 101;
const HINT: usize = 102;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const CLICK_AWAY: u32 = WM_APP + 0x342;
const ESCAPE_PRESSED: u32 = WM_APP + 0x345;
const COPY_SELECTION: u32 = WM_APP + 0x346;
const COPY_FEEDBACK_TIMER: usize = 2;
pub const LANGUAGE_CHANGED: u32 = WM_APP + 0x343;
pub const POPUP_CLOSED: u32 = WM_APP + 0x344;
pub const OCR_MODE_CHANGED: u32 = WM_APP + 0x347;
static NEXT_MOUSE_TOKEN: AtomicUsize = AtomicUsize::new(1);

// RichEdit 4.1+ messages and TOM interfaces; windows-sys 0.59 omits them.
// RTF is loaded through ITextDocument::Open because EM_STREAMIN crashes
// inside msftedit on some Windows builds, and EN_REQUESTRESIZE never fires
// on them, so the content height is read from EM_POSFROMCHAR instead.
const EM_GETOLEINTERFACE: u32 = WM_USER + 60;
const EM_LINEINDEX: u32 = 0x00BB;
const EM_LINELENGTH: u32 = 0x00C1;
const EM_POSFROMCHAR: u32 = WM_USER + 38;
const EM_EXGETSEL: u32 = WM_USER + 52;
const EM_GETSELTEXT: u32 = WM_USER + 62;
const TOM_RTF: i32 = 1;
const VT_UNKNOWN: u16 = 13;
const IID_ITEXT_DOCUMENT: GUID = GUID {
    data1: 0x8CC497C0,
    data2: 0xA1DF,
    data3: 0x11CE,
    data4: [0x80, 0x98, 0x00, 0xAA, 0x00, 0x47, 0xBE, 0x5D],
};

#[repr(C)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: usize,
    second: usize,
}

#[repr(C)]
struct OleVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct TextDocumentVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // ITextDocument derives from IDispatch, so these include GetTypeInfoCount,
    // GetTypeInfo, GetIDsOfNames, Invoke, GetName, GetSelection, GetStoryCount,
    // GetStoryRanges, GetSaved, SetSaved, GetDefaultTabStop, SetDefaultTabStop
    // and New ahead of Open.
    dispatch_to_new: [usize; 13],
    open: unsafe extern "system" fn(*mut c_void, *const Variant, i32, i32) -> i32,
}

unsafe fn release_interface(unknown: *mut c_void) {
    unsafe {
        if !unknown.is_null() {
            let vtable = *(unknown as *mut *const OleVtbl);
            ((*vtable).release)(unknown);
        }
    }
}

unsafe fn open_rtf(body: HWND, rtf: &[u8]) -> bool {
    unsafe {
        let mut ole: *mut c_void = null_mut();
        if SendMessageW(
            body,
            EM_GETOLEINTERFACE,
            0,
            &mut ole as *mut *mut c_void as isize,
        ) == 0
            || ole.is_null()
        {
            return false;
        }
        let mut opened = false;
        let mut doc: *mut c_void = null_mut();
        let vtable = *(ole as *mut *const OleVtbl);
        if ((*vtable).query_interface)(ole, &IID_ITEXT_DOCUMENT, &mut doc) >= 0 && !doc.is_null() {
            let stream = SHCreateMemStream(rtf.as_ptr(), rtf.len() as u32);
            if !stream.is_null() {
                let variant = Variant {
                    kind: VT_UNKNOWN,
                    reserved: [0; 3],
                    value: stream as usize,
                    second: 0,
                };
                let vtable = *(doc as *mut *const TextDocumentVtbl);
                opened = ((*vtable).open)(doc, &variant, TOM_RTF, 1200) >= 0;
                release_interface(stream);
            }
            release_interface(doc);
        }
        release_interface(ole);
        opened
    }
}

fn rich_edit() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| unsafe { !LoadLibraryW(w!("Msftedit.dll")).is_null() })
}

// The RTF writer always ends with one empty base-size paragraph, so the top
// of the second-to-last line is the bottom of the real content. EM_POSFROMCHAR
// reports layout positions for lines scrolled out of view as well.
unsafe fn content_height(body: HWND) -> i32 {
    unsafe {
        SendMessageW(body, EM_SETSEL, 0, 0);
        SendMessageW(body, EM_LINESCROLL, 0, -i32::MAX as isize);
        let count = SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32;
        if count < 2 {
            return 0;
        }
        let index = SendMessageW(body, EM_LINEINDEX, (count - 2) as usize, 0);
        if index < 0 {
            return 0;
        }
        let position = SendMessageW(body, EM_POSFROMCHAR, index as usize, 0);
        ((position >> 16) as u16 as i16).max(0) as i32
    }
}

// Width in device pixels of the longest laid-out line. A line only reaches
// the control width when it wraps there, so probing at the widest allowed
// size tells how much width the content actually wants.
unsafe fn content_width(body: HWND) -> i32 {
    unsafe {
        SendMessageW(body, EM_SETSEL, 0, 0);
        SendMessageW(body, EM_LINESCROLL, 0, -i32::MAX as isize);
        let count = SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32;
        let mut right = 0;
        for line in 0..count {
            let index = SendMessageW(body, EM_LINEINDEX, line as usize, 0) as i32;
            if index < 0 {
                continue;
            }
            let length = SendMessageW(body, EM_LINELENGTH, index as usize, 0) as i32;
            if length <= 0 {
                continue;
            }
            let position =
                SendMessageW(body, EM_POSFROMCHAR, (index + length - 1) as usize, 0);
            let x = (position & 0xffff) as u16 as i16 as i32;
            right = right.max(x);
        }
        right
    }
}

#[repr(C)]
struct CharRange {
    min: i32,
    max: i32,
}

// The character range highlighted in the body, if any.
unsafe fn selection(body: HWND) -> Option<(i32, i32)> {
    unsafe {
        if body.is_null() {
            return None;
        }
        let mut range = CharRange { min: 0, max: 0 };
        SendMessageW(body, EM_EXGETSEL, 0, &mut range as *mut CharRange as isize);
        (range.min < range.max).then_some((range.min, range.max))
    }
}

pub struct ResultPopup {
    state: Box<State>,
}

struct State {
    mouse_token: usize,
    owner: HWND,
    closed: RefCell<Arc<AtomicBool>>,
    languages: LanguageControls,
    modes: ModeSwitch,
    attribution: Attribution,
    local_preview: Cell<bool>,
    hint_caption: RefCell<String>,
    ocr_copy_notice: Cell<bool>,
    hwnd: Cell<HWND>,
    body: Cell<HWND>,
    pending: RefCell<String>,
    rendered: Cell<Option<RenderKey>>,
    revision: Cell<u64>,
    hint: Cell<HWND>,
    body_font: Cell<HFONT>,
    hint_font: Cell<HFONT>,
    dpi: Cell<u32>,
    font_px: Cell<i32>,
    anchor: RECT,
    baseline: Cell<RECT>,
    work_area: Cell<RECT>,
    font_height_limit: Cell<i32>,
    line_height: Cell<i32>,
    // Content width already discovered for (revision, dpi, font size).
    natural_width: Cell<(u64, u32, i32, i32)>,
    arranging: Cell<bool>,
    wheel: Cell<i32>,
    // Character range already sent to the clipboard by selecting.
    last_copy: Cell<(i32, i32)>,
}

#[derive(Clone, Copy)]
struct MouseWatch {
    hwnd: HWND,
    hook: HHOOK,
    key_hook: HHOOK,
    token: usize,
    pending: bool,
}

// WH_MOUSE_LL and WH_KEYBOARD_LL call the installing UI thread before routing
// the original input. The popup never takes focus, so Esc is watched here.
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
            return Err(tr("无法启用点击关闭结果窗。").into());
        }
        // Clicking still closes the popup if Esc cannot be watched.
        let key_hook = SetWindowsHookExW(
            WH_KEYBOARD_LL,
            Some(result_key_hook),
            GetModuleHandleW(null()),
            0,
        );
        let active = MouseWatch {
            hwnd,
            hook,
            key_hook,
            token,
            pending: false,
        };
        if let Some(previous) = MOUSE_WATCH.with(|slot| slot.replace(Some(active))) {
            unhook(previous);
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
            unhook(watch);
        }
    });
}

fn unhook(watch: MouseWatch) {
    unsafe {
        UnhookWindowsHookEx(watch.hook);
        if !watch.key_hook.is_null() {
            UnhookWindowsHookEx(watch.key_hook);
        }
    }
}

fn is_escape_press(code: i32, msg: u32, vk: u32) -> bool {
    code == HC_ACTION as i32 && matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN) && vk == VK_ESCAPE as u32
}

fn is_copy_press(code: i32, msg: u32, vk: u32) -> bool {
    code == HC_ACTION as i32
        && msg == WM_KEYDOWN
        && vk == 'C' as u32
        && unsafe { GetAsyncKeyState(VK_CONTROL as i32) < 0 }
}

unsafe fn has_selection(hwnd: HWND) -> bool {
    unsafe {
        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const State;
        !state.is_null() && selection((*state).body.get()).is_some()
    }
}

// SnipText's own windows, such as settings or the hotkey recorder, keep their Esc.
fn foreground_is_own_window() -> bool {
    unsafe {
        let foreground = GetForegroundWindow();
        let mut process = 0;
        !foreground.is_null()
            && GetWindowThreadProcessId(foreground, &mut process) != 0
            && process == GetCurrentProcessId()
    }
}

// The popup never takes focus, so both keys are watched here and the popup
// receives them by message.
unsafe extern "system" fn result_key_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let vk = if lp == 0 {
        0
    } else {
        unsafe { (*(lp as *const KBDLLHOOKSTRUCT)).vkCode }
    };
    let msg = wp as u32;
    if code == HC_ACTION as i32 && !foreground_is_own_window() {
        if let Some(watch) = MOUSE_WATCH.with(Cell::get) {
            if is_escape_press(code, msg, vk) {
                // The press closes the popup and is not passed to the window below.
                if unsafe { PostMessageW(watch.hwnd, ESCAPE_PRESSED, watch.token, 0) } != 0 {
                    return 1;
                }
            } else if is_copy_press(code, msg, vk) && unsafe { has_selection(watch.hwnd) } {
                // Ctrl+C with a selection copies it instead of the
                // application below, which would overwrite the clipboard.
                if unsafe { PostMessageW(watch.hwnd, COPY_SELECTION, watch.token, 0) } != 0 {
                    return 1;
                }
            }
        }
    }
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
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
                if lp != 0 {
                    let point = unsafe { (*(lp as *const MSLLHOOKSTRUCT)).pt };
                    let mut bounds: RECT = unsafe { zeroed() };
                    // A press inside the window never dismisses it; the
                    // controls decide what an inside press means.
                    if unsafe { GetWindowRect(watch.hwnd, &mut bounds) } != 0
                        && point.x >= bounds.left
                        && point.x < bounds.right
                        && point.y >= bounds.top
                        && point.y < bounds.bottom
                    {
                        return;
                    }
                    let state = unsafe {
                        GetWindowLongPtrW(watch.hwnd, GWLP_USERDATA) as *const State
                    };
                    if !state.is_null()
                        && unsafe { (*state).languages.is_interactive(watch.hwnd, point) }
                    {
                        return;
                    }
                }
                watch.pending = true;
                slot.set(Some(watch));
                if unsafe { PostMessageW(watch.hwnd, CLICK_AWAY, watch.token, 0) } == 0 {
                    watch.pending = false;
                    slot.set(Some(watch));
                }
            }
        });
    }
    // Forward the original event, including a press that dismisses the language picker.
    unsafe { CallNextHookEx(null_mut(), code, wp, lp) }
}

fn px(dip: i32, dpi: u32) -> i32 {
    ((i64::from(dip) * i64::from(dpi.clamp(48, 768)) + 48) / 96) as i32
}

fn ordered(rect: RECT) -> RECT {
    RECT {
        left: rect.left.min(rect.right),
        top: rect.top.min(rect.bottom),
        right: rect.left.max(rect.right),
        bottom: rect.top.max(rect.bottom),
    }
}

fn size(rect: RECT) -> (i32, i32) {
    (
        rect.right.saturating_sub(rect.left),
        rect.bottom.saturating_sub(rect.top),
    )
}

// The selection and all three candidate bounds are physical screen pixels.
fn placement(anchor: RECT, work: RECT, monitor: RECT, desktop: RECT, gap: i32) -> RECT {
    let (width, height) = size(anchor);
    let (width, height) = (width.max(1), height.max(1));
    // When a selection cannot fit on one monitor, reuse its original position
    // rather than moving it into a gap between vertically staggered displays.
    let single_monitor = [work, monitor].into_iter().find(|&area| {
        let (w, h) = size(area);
        width <= w && height <= h
    });
    let bounds = single_monitor.unwrap_or(desktop);
    let (available_w, available_h) = size(bounds);
    let w = width.min(available_w.max(1));
    let h = height.min(available_h.max(1));
    let mut x = anchor
        .left
        .clamp(bounds.left, bounds.right.saturating_sub(w).max(bounds.left));
    let mut y = anchor
        .top
        .clamp(bounds.top, bounds.bottom.saturating_sub(h).max(bounds.top));
    if single_monitor.is_some() {
        let below = anchor.bottom.saturating_add(gap);
        let above = anchor.top.saturating_sub(gap).saturating_sub(h);
        let right = anchor.right.saturating_add(gap);
        let left = anchor.left.saturating_sub(gap).saturating_sub(w);
        if below >= bounds.top && below <= bounds.bottom.saturating_sub(h) {
            y = below;
        } else if above >= bounds.top && above <= bounds.bottom.saturating_sub(h) {
            y = above;
        } else if right >= bounds.left && right <= bounds.right.saturating_sub(w) {
            x = right;
        } else if left >= bounds.left && left <= bounds.right.saturating_sub(w) {
            x = left;
        }
    }
    RECT {
        left: x,
        top: y,
        right: x.saturating_add(w),
        bottom: y.saturating_add(h),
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
    pub fn show(
        owner: HWND,
        anchor: RECT,
        title: &str,
        text: &str,
        translate: bool,
    ) -> Result<Self, String> {
        let anchor = ordered(anchor);
        let state = Box::new(State {
            mouse_token: NEXT_MOUSE_TOKEN.fetch_add(1, Ordering::Relaxed),
            owner,
            closed: RefCell::new(Arc::new(AtomicBool::new(false))),
            languages: LanguageControls::new(translate),
            modes: ModeSwitch::new(),
            attribution: Attribution::default(),
            local_preview: Cell::new(false),
            hint_caption: RefCell::default(),
            ocr_copy_notice: Cell::new(false),
            hwnd: Cell::new(null_mut()),
            body: Cell::new(null_mut()),
            pending: RefCell::default(),
            rendered: Cell::new(None),
            revision: Cell::new(0),
            hint: Cell::new(null_mut()),
            body_font: Cell::new(null_mut()),
            hint_font: Cell::new(null_mut()),
            dpi: Cell::new(0),
            font_px: Cell::new(0),
            anchor,
            baseline: Cell::new(anchor),
            work_area: Cell::new(anchor),
            font_height_limit: Cell::new(0),
            line_height: Cell::new(1),
            natural_width: Cell::new((u64::MAX, 0, 0, 0)),
            arranging: Cell::new(false),
            wheel: Cell::new(0),
            last_copy: Cell::new((-1, -1)),
        });
        let popup = Self { state };
        unsafe {
            let instance = GetModuleHandleW(null());
            let class = WNDCLASSW {
                style: CS_DROPSHADOW,
                hInstance: instance,
                lpszClassName: w!("SnipText.OcrPopup"),
                lpfnWndProc: Some(popup_proc),
                hCursor: LoadCursorW(null_mut(), IDC_ARROW),
                hbrBackground: GetSysColorBrush(COLOR_WINDOW),
                ..zeroed()
            };
            if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                return Err(tr("无法创建结果悬浮窗。").into());
            }
            let title: Vec<u16> = title.encode_utf16().chain(Some(0)).collect();
            let hwnd = CreateWindowExW(
                WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                class.lpszClassName,
                title.as_ptr(),
                WS_POPUP | WS_CLIPCHILDREN,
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
                return Err(tr("无法打开结果悬浮窗。").into());
            }
            // DWMWCP_ROUND; ignored on Windows versions without the attribute.
            let corner = 2u32;
            windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const u32 as *const _,
                size_of::<u32>() as u32,
            );
            if !rich_edit() {
                return Err(tr("无法显示结果文字。").into());
            }
            let body = CreateWindowExW(
                0,
                w!("RICHEDIT50W"),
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
                w!(""),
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
                return Err(tr("无法显示结果文字。").into());
            }
            popup.state.body.set(body);
            popup.state.hint.set(hint);            if !popup.state.languages.prepare(hwnd)
                || !popup.state.modes.prepare(hwnd)
                || (translate && !popup.state.attribution.prepare(hwnd))
            {
                return Err(tr("无法初始化结果悬浮窗。").into());
            }
            for child in [body, hint] {
                if SetWindowSubclass(child, Some(child_proc), 1, hwnd as usize) == 0 {
                    return Err(tr("无法初始化结果悬浮窗。").into());
                }
            }
            if !popup.set_text(text) {
                return Err(tr("无法显示结果文字。").into());
            }
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            start_mouse_watch(hwnd, popup.state.mouse_token)?;
            UpdateWindow(hwnd);
        }
        Ok(popup)
    }

    pub fn closed_flag(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.state.closed.borrow())
    }

    pub fn identity(&self) -> usize {
        self.state.mouse_token
    }

    pub fn language_revision(&self) -> usize {
        self.state.languages.revision.get()
    }

    pub fn language_pair(&self) -> Option<LanguagePair> {
        self.state.languages.pair.get()
    }

    pub fn set_language_pair(&self, pair: LanguagePair) {
        if self.is_open() && self.state.languages.translate {
            let first = self.state.languages.pair.replace(Some(pair)).is_none();
            self.state.languages.update_labels();
            self.state.arrange(false);
            if first {
                unsafe {
                    self.state.languages.update_open_menu(&self.state);
                }
            }
        }
    }

    pub fn is_open(&self) -> bool {
        !self.state.hwnd.get().is_null()
    }

    pub fn set_source(&self, source: Arc<str>) {
        if self.is_open() {
            self.state
                .languages
                .source
                .replace((!source.is_empty()).then_some(source));
            self.state.languages.refresh_copy();
        }
    }
    pub fn source(&self) -> Option<Arc<str>> {
        self.state.languages.source.borrow().clone()
    }

    // The routed type reported by the recognition; the switch shows it and
    // lets the user re-run the selection under another type.
    pub fn set_ocr_mode(&self, mode: crate::ocr::Mode) {
        if self.is_open() && self.state.modes.set_mode(mode) {
            self.state.arrange(false);
        }
    }

    pub fn is_translate(&self) -> bool {
        self.state.languages.translate
    }

    /// Background work may finish after the user dismissed the window.
    pub fn set_text(&self, text: &str) -> bool {
        self.state.ocr_copy_notice.set(
            !self.state.languages.translate
                && self
                    .state
                    .languages
                    .source
                    .borrow()
                    .as_deref()
                    .is_some_and(|source| source != text),
        );
        self.state.write_body(text) && self.finish_result(None, false, None)
    }

    pub fn set_local_preview(&self, text: String) -> bool {
        self.state.write_body(&text)
            && self.finish_result(Some(text), true, Some(TranslationSource::Local))
    }

    pub fn set_translation(&self, text: String, source: TranslationSource) -> bool {
        self.state.write_body(&text) && self.finish_result(Some(text), false, Some(source))
    }

    fn finish_result(
        &self,
        translation: Option<String>,
        preview: bool,
        source: Option<TranslationSource>,
    ) -> bool {
        self.state.local_preview.set(preview);
        self.state.attribution.set(
            source
                .as_ref()
                .filter(|_| translation.as_ref().is_some_and(|s| !s.is_empty())),
        );
        self.state.languages.replace_translation(translation);
        // Recompute each result from the original selection, so a shorter
        // translation can give the extra screen space back.
        self.state.arrange(self.state.dpi.get() == 0)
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

fn message_face() -> [u16; 32] {
    unsafe {
        let mut metrics: NONCLIENTMETRICSW = zeroed();
        metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
        let measured = SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
            0,
        ) != 0;
        let mut face = metrics.lfMessageFont.lfFaceName;
        if measured {
            crate::ui::appearance::localize_message_face(&mut face, crate::i18n::language());
        }
        face
    }
}

fn message_face_name() -> String {
    let face = message_face();
    let end = face.iter().position(|&c| c == 0).unwrap_or(face.len());
    String::from_utf16_lossy(&face[..end])
}

fn new_font(height: i32) -> HFONT {
    let face = message_face();
    unsafe {
        CreateFontW(
            -height,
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
            face.as_ptr(),
        )
    }
}

struct ContentLayout {
    body: RECT,
    hint: Option<RECT>,
    scrollbar_fits: bool,
}

fn fit_size(base: RECT, work: RECT, anchor: RECT, width: i32, height: i32) -> RECT {
    let (work_width, work_height) = size(work);
    let height = height.clamp(1, work_height.max(1));
    let width = width.clamp(1, work_width.max(1));
    // When the original popup fits above the selection, keep the screenshot
    // visible while there is still enough free space above it.
    let top = if base.bottom <= anchor.top {
        (base.bottom - height).clamp(work.top, (work.bottom - height).max(work.top))
    } else {
        base.top
            .clamp(work.top, (work.bottom - height).max(work.top))
    };
    let left = base
        .left
        .clamp(work.left, (work.right - width).max(work.left));
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

struct MeasuredContent {
    area: RECT,
    parts: ContentLayout,
    line: i32,
    /// Height in device pixels the whole document needs at the current width.
    content: i32,
}

impl MeasuredContent {
    fn overflows(&self) -> bool {
        self.content > size(self.parts.body).1
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RenderKey {
    revision: u64,
    px: i32,
    dpi: u32,
    width: i32,
}

fn content_layout(
    w: i32,
    h: i32,
    dpi: u32,
    line: i32,
    preview_width: Option<i32>,
) -> ContentLayout {
    let footer = px(20, dpi);
    let gap = px(6, dpi);
    let pad = px(12, dpi);
    let pad_x = pad.min((w - 2 * line).max(0) / 4);
    let show_hint = match preview_width {
        Some(width) => w - 2 * pad_x >= width && h >= line + 1 + footer + gap,
        None => w >= px(160, dpi) && h >= 3 * line + footer + gap + 2 * pad,
    };
    let text_area = if show_hint { h - footer - gap } else { h };
    let pad_y = pad.min((text_area - line).max(0) / 4);
    let body = RECT {
        left: pad_x,
        top: pad_y,
        right: w - pad_x,
        bottom: text_area - pad_y,
    };
    ContentLayout {
        body,
        hint: show_hint.then_some(RECT {
            left: pad_x,
            top: body.bottom + gap,
            right: body.right,
            bottom: h - pad_y,
        }),
        scrollbar_fits: size(body).0 >= px(92, dpi) && size(body).1 >= 2 * line,
    }
}

fn font_line_height(control: HWND, font: HFONT, fallback: i32) -> i32 {
    unsafe {
        let dc = GetDC(control);
        if dc.is_null() {
            return fallback;
        }
        let prev = SelectObject(dc, font);
        let mut metrics: TEXTMETRICW = zeroed();
        let measured = GetTextMetricsW(dc, &mut metrics) != 0;
        SelectObject(dc, prev);
        ReleaseDC(control, dc);
        if measured {
            metrics.tmHeight.max(1)
        } else {
            fallback
        }
    }
}

fn label_width(control: HWND, font: HFONT, text: &str) -> i32 {
    unsafe {
        let dc = GetDC(control);
        if dc.is_null() {
            return 0;
        }
        let prev = SelectObject(dc, font);
        let value: Vec<u16> = text.encode_utf16().collect();
        let mut measured: SIZE = zeroed();
        GetTextExtentPoint32W(dc, value.as_ptr(), value.len() as i32, &mut measured);
        SelectObject(dc, prev);
        ReleaseDC(control, dc);
        measured.cx
    }
}

unsafe fn replace_font(window: HWND, slot: &Cell<HFONT>, font: HFONT) {
    if !font.is_null() {
        SendMessageW(window, WM_SETFONT, font as usize, 0);
        let old = slot.replace(font);
        if !old.is_null() {
            DeleteObject(old);
        }
    }
}

impl State {
    fn write_body(&self, text: &str) -> bool {
        if self.body.get().is_null() {
            return false;
        }
        self.pending.replace(text.to_owned());
        self.revision.set(self.revision.get().wrapping_add(1));
        self.wheel.set(0);
        self.last_copy.set((-1, -1));
        true
    }
    fn fonts(&self, dpi: u32, client_height: i32) {
        // Reserve a pixel so the control can display one complete line.
        let limit = (client_height - 1).clamp(1, px(32, dpi));
        let dpi_changed = self.dpi.replace(dpi) != dpi;
        if self.font_height_limit.replace(limit) == limit && !dpi_changed {
            return;
        }
        unsafe {
            if dpi_changed {
                replace_font(self.hint.get(), &self.hint_font, new_font(px(12, dpi)));
            }
            let minimum = px(12, dpi).max(1);
            let mut height = px(16, dpi).min(limit).max(minimum);
            loop {
                let font = new_font(height);
                let line = font_line_height(self.body.get(), font, height);
                if font.is_null() || line <= limit || height == minimum {
                    self.line_height.set(line);
                    self.font_px.set(height);
                    replace_font(self.body.get(), &self.body_font, font);
                    break;
                }
                DeleteObject(font);
                height = ((i64::from(height) * i64::from(limit) / i64::from(line)) as i32)
                    .clamp(minimum, height - 1);
            }
        }
    }

    fn arrange(&self, relocate: bool) -> bool {
        if self.body.get().is_null() {
            return false;
        }
        if self.arranging.replace(true) {
            return true;
        }
        let result = self.layout(relocate);
        self.arranging.set(false);
        result
    }

    fn parts(&self, w: i32, h: i32, dpi: u32, line: i32) -> ContentLayout {
        let preview_width = self.local_preview.get().then(|| {
            label_width(
                self.hwnd.get(),
                self.hint_font.get(),
                tr("本地译文 · 等待在线结果"),
            )
        });
        content_layout(w, h, dpi, line, preview_width)
    }

    fn render_key(&self, dpi: u32, width: i32) -> RenderKey {
        RenderKey {
            revision: self.revision.get(),
            px: self.font_px.get().max(1),
            dpi,
            width: width.max(1),
        }
    }

    // Tables may grow to a quarter of the monitor width, not the body width.
    fn table_cap(&self) -> i32 {
        unsafe {
            let monitor = MonitorFromRect(&self.anchor, MONITOR_DEFAULTTONEAREST);
            let mut mi: MONITORINFO = zeroed();
            mi.cbSize = size_of::<MONITORINFO>() as u32;
            let width = if GetMonitorInfoW(monitor, &mut mi) != 0 {
                mi.rcMonitor.right - mi.rcMonitor.left
            } else {
                GetSystemMetrics(SM_CXSCREEN)
            };
            (width / 4).max(240)
        }
    }

    unsafe fn render_body(&self, key: &RenderKey) {
        unsafe {
            let look = markdown::Look {
                face: message_face_name(),
                px: key.px,
                dpi: key.dpi,
                table_max: self.table_cap(),
            };
            let rtf = markdown::to_rtf(&self.pending.borrow(), &look);
            let body = self.body.get();
            if !open_rtf(body, &rtf) {
                let plain: Vec<u16> = self.pending.borrow().encode_utf16().chain([0]).collect();
                SendMessageW(body, WM_SETTEXT, 0, plain.as_ptr() as isize);
            }
            SendMessageW(body, EM_SETSEL, 0, 0);
            SendMessageW(body, EM_LINESCROLL, 0, -i32::MAX as isize);
            self.rendered.set(Some(*key));
        }
    }

    unsafe fn measure(&self, mut client: RECT, dpi: u32) -> MeasuredContent {
        let body = self.body.get();
        if self.dpi.get() != dpi {
            self.fonts(dpi, size(client).1);
        }
        client.bottom = (client.bottom - self.attribution.reserved(dpi)).max(0);
        let modes_top = self.modes.layout(client, dpi, self.hint_font.get());
        let area = self
            .languages
            .layout(client, dpi, self.hint_font.get(), modes_top);
        let (width, height) = size(area);
        self.fonts(dpi, height);
        let line = self.line_height.get().max(1);
        let parts = self.parts(width, height, dpi, line);
        let (w, h) = size(parts.body);
        SetWindowPos(
            body,
            null_mut(),
            area.left + parts.body.left,
            area.top + parts.body.top,
            w,
            h,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
        SendMessageW(
            body,
            EM_SETMARGINS,
            (EC_LEFTMARGIN | EC_RIGHTMARGIN) as usize,
            0,
        );
        let key = self.render_key(dpi, w);
        if self.rendered.get() != Some(key) {
            self.render_body(&key);
        }
        let mut content = content_height(body);
        if content <= 0 {
            content = (SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32)
                .max(1)
                .saturating_mul(line);
        }
        MeasuredContent {
            area,
            parts,
            line,
            content,
        }
    }

    fn layout(&self, relocate: bool) -> bool {
        unsafe {
            let hwnd = self.hwnd.get();
            let body = self.body.get();
            let mut dpi = self.dpi.get();
            if relocate {
                let monitor = MonitorFromRect(&self.anchor, MONITOR_DEFAULTTONEAREST);
                let mut mi: MONITORINFO = zeroed();
                mi.cbSize = size_of::<MONITORINFO>() as u32;
                if GetMonitorInfoW(monitor, &mut mi) == 0 {
                    return false;
                }
                let mut dy = 96;
                if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut dy) < 0 {
                    dpi = 96;
                }
                let left = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let top = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let desktop = RECT {
                    left,
                    top,
                    right: left.saturating_add(GetSystemMetrics(SM_CXVIRTUALSCREEN)),
                    bottom: top.saturating_add(GetSystemMetrics(SM_CYVIRTUALSCREEN)),
                };
                self.work_area.set(mi.rcWork);
                let original = placement(self.anchor, mi.rcWork, mi.rcMonitor, desktop, px(8, dpi));
                let (w, h) = size(original);
                let rect = fit_size(original, mi.rcWork, self.anchor, w, h);
                self.baseline.set(rect);
                let (w, h) = size(rect);
                if SetWindowPos(
                    hwnd,
                    HWND_TOPMOST,
                    rect.left,
                    rect.top,
                    w,
                    h,
                    SWP_NOACTIVATE,
                ) == 0
                {
                    return false;
                }
            }

            let mut client: RECT = zeroed();
            if GetClientRect(hwnd, &mut client) == 0 {
                return false;
            }
            let mut frame: RECT = zeroed();
            if GetWindowRect(hwnd, &mut frame) == 0 {
                return false;
            }
            let mut border = (
                size(frame).1 - size(client).1,
                size(frame).0 - size(client).0,
            );
            if size(client).1 == 0 {
                // A one-pixel frame cannot expose both border edges yet.
                let mut r: RECT = zeroed();
                if windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
                    &mut r,
                    GetWindowLongPtrW(hwnd, GWL_STYLE) as u32,
                    0,
                    GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32,
                    dpi,
                ) != 0
                {
                    border = (size(r).1, size(r).0);
                }
            }
            let (border_h, border_w) = border;
            let base = self.baseline.get();
            let work = self.work_area.get();
            let maximum = (size(work).1 - border_h).max(1);
            let max_width = (size(work).0 - border_w).max(1);
            let source_space = self.attribution.reserved(dpi);
            client.bottom =
                (size(base).1 - border_h).clamp((source_space + 1).min(maximum), maximum);
            // The width follows the same rule as the height below: start from
            // the selection, grow until the content fits, and only overflow
            // (with a scrollbar) once the work area itself is the cap.
            let stamp = (self.revision.get(), dpi, self.font_px.get().max(1));
            let cached = self.natural_width.get();
            let natural = if (cached.0, cached.1, cached.2) == stamp {
                cached.3
            } else {
                client.right = max_width;
                self.measure(client, dpi);
                let natural = content_width(body)
                    .saturating_add(2 * px(12, dpi))
                    .saturating_add(1)
                    .max(1);
                self.natural_width.set((stamp.0, stamp.1, stamp.2, natural));
                natural
            };
            // The mode switch has a fixed minimum width of its own.
            let natural = natural.max(self.modes.wanted_width(dpi, self.hint_font.get()));
            client.right = (size(base).0 - border_w)
                .max(natural)
                .clamp(1, max_width);
            ShowScrollBar(body, SB_VERT, 0);
            let mut measured = self.measure(client, dpi);
            if measured.overflows() && client.bottom < maximum {
                // The control reports the exact height its formatted content
                // needs at this width, so one correction replaces row math.
                let text_height = measured
                    .content
                    .saturating_add(1)
                    .saturating_add(2 * px(12, dpi));
                let header = client.bottom.saturating_sub(size(measured.area).1);
                let candidate = self.parts(size(measured.area).0, text_height, dpi, measured.line);
                let footer_loss = if candidate.hint.is_some() {
                    px(20, dpi) + px(6, dpi)
                } else {
                    0
                };
                client.bottom = text_height
                    .saturating_add(header)
                    .saturating_add(footer_loss)
                    .clamp(client.bottom, maximum);
                measured = self.measure(client, dpi);
                if measured.overflows() && client.bottom < maximum {
                    // Fallback when formatting changes between the two sizes;
                    // the window then scrolls.
                    client.bottom = maximum;
                    measured = self.measure(client, dpi);
                }
            }
            let rect = fit_size(
                base,
                work,
                self.anchor,
                client.right + border_w,
                client.bottom + border_h,
            );
            if (frame.left, frame.top, frame.right, frame.bottom)
                != (rect.left, rect.top, rect.right, rect.bottom)
            {
                let (w, h) = size(rect);
                if SetWindowPos(
                    hwnd,
                    null_mut(),
                    rect.left,
                    rect.top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                ) == 0
                {
                    return false;
                }
            }
            self.languages.apply_font(self.hint_font.get());
            let overflows = measured.overflows();
            let text_rect = measured.area;
            let parts = measured.parts;
            ShowScrollBar(body, SB_VERT, (parts.scrollbar_fits && overflows) as i32);
            if source_space > 0 {
                let (width, height) = size(parts.body);
                let occupied = measured
                    .content
                    .saturating_add(1)
                    .min(height)
                    .max(0);
                let x = text_rect.left + parts.body.left;
                let y = text_rect.top + parts.body.top;
                if occupied < height {
                    SetWindowPos(
                        body,
                        null_mut(),
                        x,
                        y,
                        width,
                        occupied,
                        SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                let top = y + occupied + px(3, dpi);
                let available_right = if top < client.bottom - source_space {
                    text_rect.right
                } else {
                    client.right
                };
                let caption = RECT {
                    left: x,
                    top,
                    right: (available_right - parts.body.left).max(x + 1),
                    bottom: y + occupied + source_space,
                };
                self.attribution
                    .position(caption, self.hint_font.get(), dpi);
            }
            if let Some(hint) = parts.hint {
                let (width, height) = size(hint);
                let brief = tr("选中文字复制 · 点击外部关闭");
                let scrolling = tr("滚动查看更多 · 选中文字复制 · 点击外部关闭");
                let caption = if self.local_preview.get() {
                    tr("本地译文 · 等待在线结果")
                } else if overflows && label_width(hwnd, self.hint_font.get(), scrolling) <= width {
                    scrolling
                } else {
                    brief
                };
                self.hint_caption.replace(caption.to_owned());
                self.refresh_hint();
                SetWindowPos(
                    self.hint.get(),
                    null_mut(),
                    text_rect.left + hint.left,
                    text_rect.top + hint.top + source_space,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
                );
            } else {
                ShowWindow(self.hint.get(), SW_HIDE);
            }
            self.languages.follow_menu_anchor();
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
                ((rect.bottom - rect.top) / self.line_height.get().max(1)).max(1)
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

    fn refresh_hint(&self) {
        let ordinary = self.hint_caption.borrow();
        let caption = match self.languages.feedback.get() {
            Some((_, true)) => tr("已复制到剪贴板"),
            Some((_, false)) => tr("未能复制，请再试一次"),
            None => &ordinary,
        };
        unsafe {
            SetWindowTextW(self.hint.get(), crate::config::wide(caption).as_ptr());
        }
    }

    // The selection is sent to the clipboard as soon as it is made: after a
    // drag or double-click, and again whenever the range has changed.
    unsafe fn copy_selection(&self, force: bool) {
        unsafe {
            let body = self.body.get();
            let Some(span) = selection(body) else {
                return;
            };
            if !force && self.last_copy.get() == span {
                return;
            }
            let length = SendMessageW(body, WM_GETTEXTLENGTH, 0, 0).max(0) as usize;
            let mut buffer: Vec<u16> = vec![0; length.saturating_add(1)];
            let copied = SendMessageW(body, EM_GETSELTEXT, 0, buffer.as_mut_ptr() as isize);
            if copied <= 0 {
                return;
            }
            let end = (copied as usize).min(length);
            // Embedded pictures would copy as object-replacement characters.
            let text: String = String::from_utf16_lossy(&buffer[..end])
                .chars()
                .filter(|&c| c != '\u{FFFC}')
                .collect();
            if text.trim().is_empty() {
                return;
            }
            let result = crate::capture::copy_text_now(&text);
            self.last_copy.set(span);
            // A sentinel id leaves the button labels alone; the hint reports it.
            self.languages
                .feedback
                .set(Some((usize::MAX, result.is_ok())));
            self.languages.refresh_copy();
            self.refresh_hint();
            SetTimer(self.hwnd.get(), COPY_FEEDBACK_TIMER, 1800, None);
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
            WM_COMMAND if languages::is_action(wp & 0xffff) => {
                state.languages.command(state, wp & 0xffff);
                0
            }
            WM_TIMER if wp == COPY_FEEDBACK_TIMER => {
                KillTimer(hwnd, wp);
                state.languages.feedback.set(None);
                state.languages.refresh_copy();
                state.refresh_hint();
                0
            }
            CLICK_AWAY if wp == state.mouse_token => {
                DestroyWindow(hwnd);
                0
            }
            COPY_SELECTION if wp == state.mouse_token => {
                state.copy_selection(true);
                0
            }
            // Esc first closes an open language list, then the popup.
            ESCAPE_PRESSED if wp == state.mouse_token => {
                if state.languages.menu_open() {
                    state.languages.close_menu();
                } else {
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN if wp == VK_ESCAPE as usize => {
                DestroyWindow(hwnd);
                0
            }
            // Presses on the popup finish an open language list but never
            // dismiss the window itself.
            _ if dismiss_message(msg) => {
                state.languages.close_menu();
                0
            }
            WM_MOUSEWHEEL => {
                state.scroll(wp);
                0
            }
            WM_DPICHANGED | WM_DISPLAYCHANGE => {
                state.languages.close_menu();
                state.arrange(true);
                0
            }
            WM_DRAWITEM if lp != 0 => {
                let item = &*(lp as *const DRAWITEMSTRUCT);
                if item.hwndItem == state.modes.hwnd() {
                    state.modes.draw(item);
                } else {
                    languages::draw_item(item);
                }
                1
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
                let dc = wp as HDC;
                let secondary =
                    lp as HWND == state.hint.get() || lp as HWND == state.attribution.label.get();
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
                state.closed.borrow().store(true, Ordering::Release);
                state.attribution.close();
                state.languages.close_menu();
                state.languages.source.take();
                state.languages.translation.take();
                stop_mouse_watch(hwnd, state.mouse_token);
                state.hwnd.set(null_mut());
                state.body.set(null_mut());
                state.hint.set(null_mut());
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                if !state.owner.is_null() {
                    PostMessageW(state.owner, POPUP_CLOSED, state.mouse_token, 0);
                }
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
            // Presses go to RichEdit so drag-selection shows the standard
            // highlight; the selection is copied when the press ends.
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                let state = GetWindowLongPtrW(owner as HWND, GWLP_USERDATA) as *const State;
                if !state.is_null() && (*state).languages.menu_open() {
                    (*state).languages.close_menu();
                    return 0;
                }
                DefSubclassProc(hwnd, msg, wp, lp)
            }
            WM_LBUTTONUP => {
                let result = DefSubclassProc(hwnd, msg, wp, lp);
                let state = GetWindowLongPtrW(owner as HWND, GWLP_USERDATA) as *const State;
                if !state.is_null() && hwnd == (*state).body.get() {
                    (*state).copy_selection(false);
                }
                result
            }
            WM_KEYDOWN if wp == VK_ESCAPE as usize => {
                SendMessageW(owner as HWND, WM_CLOSE, 0, 0);
                0
            }
            // The read-only body has no actions of its own to offer.
            WM_CONTEXTMENU => 0,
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
    fn a_partial_first_line_requires_height_even_when_the_content_is_one_row() {
        for dpi in [96, 144, 192, 288] {
            let line = px(15, dpi);
            for height in [0, 1, 10, line - 1, line, line + 1] {
                let area = rect(0, 0, 221, height);
                let measured = MeasuredContent {
                    area,
                    parts: content_layout(221, height, dpi, line, None),
                    line,
                    content: line,
                };
                assert_eq!(measured.overflows(), height < line);
            }
        }
    }
    #[test]
    fn the_richedit_accepts_generated_rtf_and_reports_its_height() {
        unsafe {
            assert!(rich_edit());
            let instance = GetModuleHandleW(null());
            let class = w!("SnipText.TestHost");
            let window_class = WNDCLASSW {
                hInstance: instance,
                lpszClassName: class,
                lpfnWndProc: Some(DefWindowProcW),
                ..zeroed()
            };
            if RegisterClassW(&window_class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
                panic!("could not register the test host class");
            }
            let host = CreateWindowExW(
                0,
                class,
                w!(""),
                WS_POPUP,
                0,
                0,
                600,
                600,
                null_mut(),
                null_mut(),
                instance,
                null(),
            );
            assert!(!host.is_null());
            let body = CreateWindowExW(
                0,
                w!("RICHEDIT50W"),
                null(),
                WS_CHILD
                    | WS_VISIBLE
                    | WS_VSCROLL
                    | (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL | ES_LEFT) as u32,
                0,
                0,
                400,
                300,
                host,
                null_mut(),
                instance,
                null(),
            );
            assert!(!body.is_null());
            let look = markdown::Look {
                face: "Segoe UI".into(),
                px: 16,
                dpi: 96,
                table_max: 480,
            };
            let rtf = markdown::to_rtf("| 甲 | 乙 |\n| --- | --- |\n| 1 | 2 |", &look);
            assert!(open_rtf(body, &rtf));
            let mut text = [0u16; 256];
            let length = GetWindowTextW(body, text.as_mut_ptr(), text.len() as i32);
            assert!(length > 0);
            let plain = String::from_utf16_lossy(&text[..length as usize]);
            assert!(plain.contains('甲') && plain.contains('乙'));
            let table = content_height(body);
            assert!(table > 0);
            let tall = markdown::to_rtf(&"line\n\n".repeat(24), &look);
            assert!(open_rtf(body, &tall));
            assert!(content_height(body) > table);
            DestroyWindow(host);
        }
    }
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
    fn only_an_escape_press_closes_the_popup_from_the_keyboard() {
        let esc = VK_ESCAPE as u32;
        let action = HC_ACTION as i32;
        assert!(is_escape_press(action, WM_KEYDOWN, esc));
        assert!(is_escape_press(action, WM_SYSKEYDOWN, esc));
        assert!(!is_escape_press(-1, WM_KEYDOWN, esc));
        assert!(!is_escape_press(action, WM_KEYUP, esc));
        assert!(!is_escape_press(action, WM_SYSKEYUP, esc));
        assert!(!is_escape_press(action, WM_KEYDOWN, 0x0d));
    }
    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> RECT {
        RECT {
            left,
            top,
            right,
            bottom,
        }
    }
    fn coords(r: RECT) -> (i32, i32, i32, i32) {
        (r.left, r.top, r.right, r.bottom)
    }

    #[test]
    fn reverse_selection_near_a_negative_monitor_edge_keeps_its_physical_extent() {
        let work = rect(-3840, -160, 0, 2000);
        let anchor = ordered(rect(-5, 1998, -665, 1578));
        let p = placement(anchor, work, work, work, 12);
        assert_eq!(size(p), (660, 420));
        assert_eq!(coords(p), (-665, 1146, -5, 1566));
    }

    #[test]
    fn wide_short_and_tall_narrow_selections_use_available_neighboring_space() {
        let monitor = rect(-200, -100, 1200, 900);
        let strip = rect(-100, 0, 1100, 21);
        let side = rect(-195, -75, -171, 875);
        let p = placement(strip, monitor, monitor, monitor, 7);
        assert_eq!(size(p), (1200, 21));
        assert_eq!(p.top, strip.bottom + 7);
        let p = placement(side, monitor, monitor, monitor, 7);
        assert_eq!(size(p), (24, 950));
        assert_eq!(p.left, side.right + 7);
    }

    #[test]
    fn taskbar_and_multiple_monitors_do_not_shrink_an_intact_selection() {
        let monitor = rect(-1920, 0, 0, 1080);
        let work = rect(-1920, 0, 0, 1024);
        let desktop = rect(-1920, -120, 2560, 1440);
        let tall = rect(-1920, 0, 0, 1070);
        let wide = rect(-1300, 130, 2410, 320);
        assert_eq!(
            coords(placement(tall, work, monitor, desktop, 8)),
            coords(tall)
        );
        assert_eq!(
            coords(placement(wide, work, monitor, desktop, 8)),
            coords(wide)
        );
        let stale = rect(-4100, -200, 1420, 1380);
        assert_eq!(
            coords(placement(stale, work, monitor, desktop, 8)),
            coords(desktop)
        );
    }

    #[test]
    fn small_client_areas_give_their_pixels_to_the_text() {
        let low = content_layout(680, 22, 144, 21, None);
        assert_eq!(size(low.body).1, 22);
        assert!(low.hint.is_none() && !low.scrollbar_fits);
        let narrow = content_layout(25, 840, 144, 32, None);
        assert_eq!(size(narrow.body).0, 25);
        assert!(narrow.hint.is_none() && !narrow.scrollbar_fits);
        let normal = content_layout(400, 220, 144, 32, None);
        assert!(normal.hint.is_some() && normal.scrollbar_fits);
    }

    #[test]
    fn a_preview_can_identify_itself_as_soon_as_a_single_line_and_status_fit() {
        let with_status = content_layout(539, 152, 144, 32, Some(300));
        assert!(size(with_status.body).1 >= 32 && with_status.hint.is_some());
        assert!(content_layout(539, 152, 144, 32, None).hint.is_none());
        assert!(content_layout(219, 26, 144, 25, Some(100)).hint.is_none());
        assert!(content_layout(219, 180, 144, 32, Some(300)).hint.is_none());
    }

    // fit_size with the baseline width; the width tests exercise growth below.
    fn fit_height(base: RECT, work: RECT, anchor: RECT, requested: i32) -> RECT {
        fit_size(base, work, anchor, size(base).0, requested)
    }

    #[test]
    fn growth_keeps_the_original_top_until_the_work_area_is_full_and_can_shrink() {
        let work = rect(0, 0, 3840, 2100);
        let anchor = rect(100, 900, 321, 928);
        let base = rect(100, 940, 321, 968);
        assert_eq!(
            coords(fit_height(base, work, anchor, 800)),
            (100, 940, 321, 1740)
        );
        assert_eq!(
            coords(fit_height(base, work, anchor, 1800)),
            (100, 300, 321, 2100)
        );
        assert_eq!(
            coords(fit_height(base, work, anchor, 4500)),
            (100, 0, 321, 2100)
        );
        assert_eq!(coords(fit_height(base, work, anchor, 28)), coords(base));
        let above = rect(90, 1960, 600, 2020);
        let low_selection = rect(90, 2030, 600, 2090);
        assert_eq!(
            coords(fit_height(above, work, low_selection, 500)),
            (90, 1520, 600, 2020)
        );
    }

    #[test]
    fn width_growth_stays_inside_the_work_area() {
        let work = rect(0, 0, 1000, 800);
        let anchor = rect(700, 100, 900, 140);
        let base = rect(700, 160, 900, 200);
        assert_eq!(
            coords(fit_size(base, work, anchor, 300, 40)),
            (700, 160, 1000, 200)
        );
        assert_eq!(
            coords(fit_size(base, work, anchor, 1200, 40)),
            (0, 160, 1000, 200)
        );
        assert_eq!(
            coords(fit_size(base, work, anchor, 140, 40)),
            (700, 160, 840, 200)
        );
    }
}
