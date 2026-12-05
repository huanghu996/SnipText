use super::*;
use crate::translate::{Language, LanguagePair};
use crate::ui::appearance::fluent_button_colors;
use windows_sys::Win32::UI::Controls::{
    DRAWITEMSTRUCT, ODS_DISABLED, ODS_SELECTED, ODT_BUTTON, WM_MOUSELEAVE,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    EnableWindow, GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE,
    TRACKMOUSEEVENT,
};

const SOURCE: usize = 103;
const SWAP: usize = 104;
const TARGET: usize = 105;
const MORE: usize = 106;
const COPY_SOURCE: usize = 107;
const COPY_TRANSLATION: usize = 108;
const CHOICE: usize = 1000;

pub(super) fn is_action(id: usize) -> bool {
    (SOURCE..=COPY_TRANSLATION).contains(&id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Source,
    Target,
    More,
}

pub(super) struct LanguageControls {
    pub translate: bool,
    pub source: RefCell<Option<Arc<str>>>,
    pub translation: RefCell<Option<std::rc::Rc<String>>>,
    pub feedback: Cell<Option<(usize, bool)>>,
    compact_copy: Cell<bool>,
    pub pair: Cell<Option<LanguagePair>>,
    pub revision: Cell<usize>,
    buttons: Cell<[HWND; 6]>,
    menu: Cell<HWND>,
    kind: Cell<Menu>,
}

impl LanguageControls {
    pub fn new(translate: bool) -> Self {
        Self {
            translate,
            source: RefCell::default(),
            translation: RefCell::default(),
            feedback: Cell::new(None),
            compact_copy: Cell::new(false),
            pair: Cell::new(None),
            revision: Cell::new(0),
            buttons: Cell::new([null_mut(); 6]),
            menu: Cell::new(null_mut()),
            kind: Cell::new(Menu::More),
        }
    }

    pub unsafe fn prepare(&self, parent: HWND) -> bool {
        let mut buttons: [HWND; 6] = [null_mut(); 6];
        for (index, id) in (SOURCE..=COPY_TRANSLATION).enumerate() {
            if !self.translate && id != COPY_SOURCE {
                continue;
            }
            let h = button(parent, id, "", false);
            if h.is_null() {
                for &h in buttons[..index].iter().filter(|h| !h.is_null()) {
                    DestroyWindow(h);
                }
                return false;
            }
            buttons[index] = h;
        }
        self.buttons.set(buttons);
        if self.translate {
            set_label(buttons[3], "⋯");
        }
        self.refresh_copy();
        true
    }

    pub fn update_labels(&self) {
        let Some(pair) = self.pair.get() else {
            return;
        };
        let [source, swap, target, ..] = self.buttons.get();
        set_label(source, &Self::caption(pair.source));
        set_label(swap, "⇄");
        set_label(target, &Self::caption(pair.target));
    }

    fn copy_name(&self, id: usize) -> &'static str {
        tr(if id == COPY_TRANSLATION {
            "复制译文"
        } else if self.translate {
            "复制原文"
        } else {
            "复制文字"
        })
    }
    pub fn refresh_copy(&self) {
        let active = self.feedback.get();
        for (id, available) in [
            (COPY_SOURCE, self.source.borrow().is_some()),
            (COPY_TRANSLATION, self.translation.borrow().is_some()),
        ] {
            let button = self.buttons.get()[id - SOURCE];
            if button.is_null() {
                continue;
            }
            let normal = self.copy_name(id);
            let compact = self.compact_copy.get() && !self.translate;
            let feedback = active.filter(|&(used, _)| used == id).map(|(_, ok)| {
                if ok {
                    tr("已复制")
                } else {
                    tr("请重试")
                }
            });
            set_label(
                button,
                feedback.unwrap_or(if compact { tr("复制") } else { normal }),
            );
            unsafe {
                EnableWindow(button, available as i32);
                if !self.menu.get().is_null() {
                    let row = GetDlgItem(self.menu.get(), id as i32);
                    if !row.is_null() {
                        EnableWindow(row, available as i32);
                        set_label(row, feedback.unwrap_or(normal));
                    }
                }
            }
        }
    }

    pub fn replace_translation(&self, text: Option<String>) {
        self.translation
            .replace(text.filter(|s| !s.is_empty()).map(std::rc::Rc::new));
        // A successful copy describes the previous displayed translation.
        if self
            .feedback
            .get()
            .is_some_and(|(action, _)| action == COPY_TRANSLATION)
        {
            self.feedback.set(None);
        }
        self.refresh_copy();
    }

    unsafe fn copy(&self, state: &State, id: usize) {
        let result = if id == COPY_SOURCE {
            let source = self.source.borrow().clone();
            source.map(|text| {
                let result = crate::capture::copy_text_now(&text);
                if result.is_ok() && state.ocr_copy_notice.replace(false) && state.write_body(&text)
                {
                    state.arrange(false);
                }
                result
            })
        } else {
            let translation = self.translation.borrow().clone();
            translation.map(|text| crate::capture::copy_text_now(&text))
        };
        let Some(result) = result else {
            return;
        };
        self.feedback.set(Some((id, result.is_ok())));
        self.refresh_copy();
        state.refresh_hint();
        SetTimer(state.hwnd.get(), COPY_FEEDBACK_TIMER, 1800, None);
    }

    pub unsafe fn apply_font(&self, font: HFONT) {
        if !font.is_null() {
            for button in self.buttons.get().into_iter().filter(|h| !h.is_null()) {
                SendMessageW(button, WM_SETFONT, font as WPARAM, 0);
            }
        }
    }

    fn caption(lang: Language) -> String {
        format!("{} ▾", tr(lang.short_label()))
    }

    pub unsafe fn layout(&self, client: RECT, dpi: u32, font: HFONT, top: i32) -> RECT {
        let window = self.buttons.get()[4];
        let pair = self.pair.get();
        let language_width = pair.map(|pair| {
            [pair.source, pair.target]
                .into_iter()
                .map(|lang| label_width(window, font, &Self::caption(lang)))
                .max()
                .unwrap_or(0)
                + px(12, dpi)
        });
        let copy_sizes = [COPY_SOURCE, COPY_TRANSLATION]
            .map(|id| label_width(window, font, self.copy_name(id)) + px(16, dpi));
        let reduced = RECT {
            bottom: client.bottom - top,
            ..client
        };
        let (controls, text) = geometry(reduced, dpi, self.translate, language_width, copy_sizes);
        let compact =
            !self.translate && controls[4].is_some_and(|r| r.right - r.left < copy_sizes[0]);
        if self.compact_copy.replace(compact) != compact {
            self.refresh_copy();
        }
        for (button, bounds) in self.buttons.get().into_iter().zip(controls) {
            if button.is_null() {
                continue;
            }
            if let Some(r) = bounds {
                let (w, h) = size(r);
                SetWindowPos(
                    button,
                    null_mut(),
                    r.left,
                    r.top + top,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            } else {
                ShowWindow(button, SW_HIDE);
            }
        }
        RECT {
            top: text.top + top,
            ..text
        }
    }

    pub unsafe fn child_at(&self, window: HWND, point: POINT) -> bool {
        let child = ChildWindowFromPointEx(window, point, CWP_SKIPINVISIBLE);
        !child.is_null() && self.buttons.get().contains(&child)
    }

    pub unsafe fn is_interactive(&self, window: HWND, mut point: POINT) -> bool {
        let target = WindowFromPoint(point);
        if target.is_null() {
            return false;
        }
        let menu = self.menu.get();
        self.buttons.get().contains(&target)
            || (!menu.is_null() && (target == menu || IsChild(menu, target) != 0))
            || (target == window
                && ScreenToClient(window, &mut point) != 0
                && self.child_at(window, point))
    }

    pub fn menu_open(&self) -> bool {
        !self.menu.get().is_null()
    }

    pub unsafe fn close_menu(&self) {
        let menu = self.menu.replace(null_mut());
        if !menu.is_null() {
            DestroyWindow(menu);
        }
    }

    pub unsafe fn update_open_menu(&self, state: &State) {
        if !self.menu.get().is_null() && self.kind.get() == Menu::More {
            self.close_menu();
            self.open_menu(state, Menu::More);
        }
    }

    unsafe fn change(&self, state: &State, pair: LanguagePair) {
        self.close_menu();
        if self.pair.replace(Some(pair)) == Some(pair) {
            return;
        }
        let old = state.closed.replace(Arc::new(AtomicBool::new(false)));
        old.store(true, Ordering::Release);
        self.replace_translation(None);
        state.attribution.set(None);
        self.update_labels();
        state.arrange(false);
        let revision = self.revision.get().wrapping_add(1);
        self.revision.set(revision);
        if !state.owner.is_null() {
            PostMessageW(
                state.owner,
                LANGUAGE_CHANGED,
                state.mouse_token,
                revision as LPARAM,
            );
        }
    }

    pub unsafe fn command(&self, state: &State, id: usize) {
        match id {
            SWAP => {
                if let Some(pair) = self.pair.get() {
                    self.change(state, pair.reversed());
                }
            }
            SOURCE => self.open_menu(state, Menu::Source),
            TARGET => self.open_menu(state, Menu::Target),
            MORE => self.open_menu(state, Menu::More),
            COPY_SOURCE | COPY_TRANSLATION => self.copy(state, id),
            _ => (),
        }
    }

    unsafe fn choose(&self, state: &State, index: usize) {
        let (Some(pair), Some(&language)) = (self.pair.get(), Language::ALL.get(index)) else {
            return;
        };
        let next = match self.kind.get() {
            Menu::Source if language == pair.target => pair.reversed(),
            Menu::Source => LanguagePair {
                source: language,
                ..pair
            },
            Menu::Target if language == pair.source => pair.reversed(),
            Menu::Target => LanguagePair {
                target: language,
                ..pair
            },
            Menu::More => return,
        };
        self.change(state, next);
    }

    unsafe fn menu_anchor(&self, kind: Menu) -> Option<(HWND, RECT, RECT)> {
        let buttons = self.buttons.get();
        let preferred = match kind {
            Menu::Source => buttons[0],
            Menu::Target => buttons[2],
            Menu::More => buttons[3],
        };
        // A long translation can turn the compact button into a full toolbar
        // while its menu is open. Follow the visible replacement control.
        let anchor = [preferred, buttons[3], buttons[0]]
            .into_iter()
            .find(|&h| GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_VISIBLE != 0)?;
        let mut a = zeroed();
        if GetWindowRect(anchor, &mut a) == 0 {
            return None;
        }
        let mut info: MONITORINFO = zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        (GetMonitorInfoW(MonitorFromRect(&a, MONITOR_DEFAULTTONEAREST), &mut info) != 0)
            .then_some((anchor, a, info.rcWork))
    }

    pub unsafe fn follow_menu_anchor(&self) {
        let menu = self.menu.get();
        if menu.is_null() {
            return;
        }
        let Some((_, anchor, work)) = self.menu_anchor(self.kind.get()) else {
            return;
        };
        let mut menu_rect = zeroed();
        if GetWindowRect(menu, &mut menu_rect) == 0 {
            return;
        }
        let (w, h) = size(menu_rect);
        let (x, y) = menu_position(anchor, work, w, h);
        if (x, y) != (menu_rect.left, menu_rect.top) {
            SetWindowPos(
                menu,
                null_mut(),
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER,
            );
        }
    }

    unsafe fn open_menu(&self, state: &State, kind: Menu) {
        let already_open = !self.menu.get().is_null() && self.kind.get() == kind;
        self.close_menu();
        if already_open {
            return;
        }
        let pair = self.pair.get();
        let Some((anchor, a, work)) = self.menu_anchor(kind) else {
            return;
        };
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpszClassName: w!("SnipText.LanguageMenu"),
            lpfnWndProc: Some(menu_proc),
            hCursor: LoadCursorW(null_mut(), IDC_ARROW),
            hbrBackground: GetSysColorBrush(COLOR_WINDOW),
            ..zeroed()
        };
        if RegisterClassW(&class) == 0 && GetLastError() != ERROR_CLASS_ALREADY_EXISTS {
            return;
        }
        let (title, items) = match kind {
            Menu::More => {
                let mut items = Vec::new();
                if let Some(pair) = pair {
                    items.extend([
                        (
                            SOURCE,
                            format!("{}  ·  {}", tr("原文语言"), tr(pair.source.label())),
                        ),
                        (SWAP, format!("⇄  {}", tr("交换语言"))),
                        (
                            TARGET,
                            format!("{}  ·  {}", tr("目标语言"), tr(pair.target.label())),
                        ),
                    ]);
                }
                items.extend(
                    [COPY_SOURCE, COPY_TRANSLATION].map(|id| (id, self.copy_name(id).to_owned())),
                );
                (tr("翻译操作"), items)
            }
            Menu::Source | Menu::Target => {
                let Some(pair) = pair else {
                    return;
                };
                let selected = if kind == Menu::Source {
                    pair.source
                } else {
                    pair.target
                };
                let items = Language::ALL
                    .iter()
                    .enumerate()
                    .map(|(i, &lang)| {
                        let mark = if lang == selected { "✓ " } else { "　" };
                        (CHOICE + i, format!("{mark}{}", tr(lang.label())))
                    })
                    .collect();
                (
                    if kind == Menu::Source {
                        tr("原文语言")
                    } else {
                        tr("目标语言")
                    },
                    items,
                )
            }
        };
        let menu_title = crate::config::wide(title);
        let dpi = state.dpi.get().max(48);
        let (work_w, work_h) = size(work);
        let row = px(28, dpi).max(1);
        let count = items.len() as i32;
        let rows = count.min(((work_h - 4) / row).max(1));
        let cols = (count + rows - 1) / rows;
        let label_width = items
            .iter()
            .map(|(_, label)| label_width(anchor, state.hint_font.get(), label) + px(20, dpi))
            .max()
            .unwrap_or(0);
        let w = (cols * px(140, dpi).max(label_width) + 2)
            .min(work_w)
            .max(1);
        let h = (rows * row + 2).min(work_h).max(1);
        let (x, y) = menu_position(a, work, w, h);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.lpszClassName,
            menu_title.as_ptr(),
            WS_POPUP | WS_BORDER | WS_CLIPCHILDREN,
            x,
            y,
            w,
            h,
            state.hwnd.get(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        self.menu.set(hwnd);
        self.kind.set(kind);
        let mut client = zeroed();
        GetClientRect(hwnd, &mut client);
        for (i, (id, label)) in items.into_iter().enumerate() {
            let child = button(hwnd, id, &label, true);
            if child.is_null() {
                self.close_menu();
                return;
            }
            let col = i as i32 / rows;
            let line = i as i32 % rows;
            let x = col * client.right / cols;
            let y = line * client.bottom / rows;
            SendMessageW(child, WM_SETFONT, state.hint_font.get() as WPARAM, 0);
            SetWindowPos(
                child,
                null_mut(),
                x,
                y,
                (col + 1) * client.right / cols - x,
                (line + 1) * client.bottom / rows - y,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
            );
        }
        self.refresh_copy();
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

fn set_label(window: HWND, text: &str) {
    unsafe {
        SetWindowTextW(window, crate::config::wide(text).as_ptr());
    }
}

fn menu_position(anchor: RECT, work: RECT, w: i32, h: i32) -> (i32, i32) {
    let x = anchor
        .left
        .clamp(work.left, (work.right - w).max(work.left));
    let y = if anchor.bottom + h <= work.bottom {
        anchor.bottom
    } else {
        anchor.top - h
    };
    (x, y.clamp(work.top, (work.bottom - h).max(work.top)))
}

fn geometry(
    client: RECT,
    dpi: u32,
    translate: bool,
    land: Option<i32>,
    copy: [i32; 2],
) -> ([Option<RECT>; 6], RECT) {
    let (w, h) = size(client);
    let mut controls = [None; 6];
    let mut body = client;
    let row = px(28, dpi).max(1);
    let gap = px(3, dpi);
    let pad = px(4, dpi);
    let language = land.unwrap_or(0).max(px(45, dpi));
    let langs = if land.is_some() {
        &[(0, language), (1, px(31, dpi)), (2, language)][..]
    } else {
        &[]
    };
    let copies = [(4, copy[0]), (5, copy[1])];
    let copies = &copies[..if translate { 2 } else { 1 }];
    let span = |items: &[(usize, i32)]| items.iter().map(|&(_, width)| width + gap).sum::<i32>();
    let langs_w = span(langs);
    let copies_w = span(copies);
    let one_row = langs_w + copies_w + 2 * pad - gap <= w;
    let two_rows = !langs.is_empty()
        && langs_w.max(copies_w) + 2 * pad - gap <= w
        && h >= 2 * row + px(21, dpi);
    if h >= row + px(21, dpi) && (one_row || two_rows) {
        let mut x = pad;
        for &(slot, width) in langs {
            controls[slot] = Some(RECT {
                left: x,
                top: pad,
                right: x + width,
                bottom: row,
            });
            x += width + gap;
        }
        let y = if one_row {
            0
        } else {
            x = pad;
            row
        };
        for &(slot, width) in copies {
            controls[slot] = Some(RECT {
                left: x,
                top: y + pad,
                right: x + width,
                bottom: y + row,
            });
            x += width + gap;
        }
        body.top = y + row;
    } else {
        let slot = if translate { 3 } else { 4 };
        let width = if translate { px(38, dpi) } else { px(50, dpi) };
        if h >= row + px(18, dpi) {
            controls[slot] = Some(RECT {
                left: 0,
                top: 0,
                right: w.min(width),
                bottom: row,
            });
            body.top = row;
        } else {
            let width = width.min((w / 3).max(1)).min(w);
            controls[slot] = Some(RECT {
                left: w - width,
                top: 0,
                right: w,
                bottom: h,
            });
            body.right = w - width;
        }
    }
    (controls, body)
}
struct ButtonView {
    hot: Cell<bool>,
    pressed: Cell<bool>,
    left: bool,
}

unsafe fn button(parent: HWND, id: usize, text: &str, left: bool) -> HWND {
    let text = crate::config::wide(text);
    let h = CreateWindowExW(
        0,
        w!("BUTTON"),
        text.as_ptr(),
        WS_CHILD | BS_OWNERDRAW as u32,
        0,
        0,
        1,
        1,
        parent,
        id as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    if h.is_null() {
        return null_mut();
    }
    let view = Box::into_raw(Box::new(ButtonView {
        hot: Cell::new(false),
        pressed: Cell::new(false),
        left,
    }));
    if SetWindowSubclass(h, Some(button_proc), 1, 0) == 0 {
        drop(Box::from_raw(view));
        DestroyWindow(h);
        return null_mut();
    }
    SetWindowLongPtrW(h, GWLP_USERDATA, view as isize);
    h
}

// Flat Fluent command button, matching the capture toolbar.
pub(super) unsafe fn draw_item(item: &DRAWITEMSTRUCT) {
    unsafe {
        if item.CtlType != ODT_BUTTON || item.hDC.is_null() {
            return;
        }
        let view = GetWindowLongPtrW(item.hwndItem, GWLP_USERDATA) as *const ButtonView;
        if view.is_null() {
            return;
        }
        let view = &*view;
        let dc = item.hDC;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let pressed = !disabled && (view.pressed.get() || item.itemState & ODS_SELECTED != 0);
        let hot = !disabled && !pressed && view.hot.get();
        let (colors, text) = fluent_button_colors();
        let saved = SaveDC(dc);
        if saved == 0 {
            return;
        }
        FillRect(dc, &item.rcItem, GetSysColorBrush(COLOR_WINDOW));
        if hot || pressed {
            SelectObject(dc, GetStockObject(NULL_PEN));
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SetDCBrushColor(dc, if pressed { colors.pressed } else { colors.hover });
            let curve = px(8, GetDpiForWindow(item.hwndItem));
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
        let font = SendMessageW(item.hwndItem, WM_GETFONT, 0, 0) as HFONT;
        SelectObject(
            dc,
            if font.is_null() {
                GetStockObject(DEFAULT_GUI_FONT)
            } else {
                font
            },
        );
        SetBkMode(dc, TRANSPARENT as i32);
        SetTextColor(
            dc,
            if disabled { colors.disabled_text } else { text },
        );
        let mut label = [0u16; 256];
        let length = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
        if length > 0 {
            let mut bounds = item.rcItem;
            if view.left {
                bounds.left += px(10, GetDpiForWindow(item.hwndItem));
            }
            DrawTextW(
                dc,
                label.as_ptr(),
                length,
                &mut bounds,
                (if view.left { DT_LEFT } else { DT_CENTER })
                    | DT_VCENTER
                    | DT_SINGLELINE
                    | DT_NOPREFIX,
            );
        }
        RestoreDC(dc, saved);
    }
}

// Process pointer presses without giving a nonactivating window keyboard focus.
unsafe extern "system" fn button_proc(
    h: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    let view = GetWindowLongPtrW(h, GWLP_USERDATA) as *const ButtonView;
    let view = (!view.is_null()).then(|| &*view);
    match msg {
        WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
        WM_MOUSEMOVE => {
            if let Some(view) = view.filter(|v| !v.hot.get()) {
                view.hot.set(true);
                let mut track = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                TrackMouseEvent(&mut track);
                InvalidateRect(h, null(), 0);
            }
        }
        WM_MOUSELEAVE => {
            if let Some(view) = view.filter(|v| v.hot.get()) {
                view.hot.set(false);
                InvalidateRect(h, null(), 0);
            }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if let Some(view) = view.filter(|v| !v.pressed.get()) {
                view.pressed.set(true);
                InvalidateRect(h, null(), 0);
            }
            SetCapture(h);
            return 0;
        }
        WM_LBUTTONUP if GetCapture() == h => {
            ReleaseCapture();
            if let Some(view) = view {
                if view.pressed.replace(false) {
                    InvalidateRect(h, null(), 0);
                }
            }
            let mut rect = zeroed();
            GetClientRect(h, &mut rect);
            let pt = POINT {
                x: l as i16 as i32,
                y: (l >> 16) as i16 as i32,
            };
            if PtInRect(&rect, pt) != 0 {
                SendMessageW(
                    GetParent(h),
                    WM_COMMAND,
                    GetDlgCtrlID(h) as WPARAM,
                    h as LPARAM,
                );
            }
            return 0;
        }
        BM_CLICK => {
            SendMessageW(
                GetParent(h),
                WM_COMMAND,
                GetDlgCtrlID(h) as WPARAM,
                h as LPARAM,
            );
            return 0;
        }
        WM_CAPTURECHANGED => {
            if let Some(view) = view {
                if view.pressed.replace(false) {
                    InvalidateRect(h, null(), 0);
                }
            }
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(h, Some(button_proc), id);
            let view = GetWindowLongPtrW(h, GWLP_USERDATA) as *mut ButtonView;
            SetWindowLongPtrW(h, GWLP_USERDATA, 0);
            if !view.is_null() {
                drop(Box::from_raw(view));
            }
        }
        _ => (),
    }
    DefSubclassProc(h, msg, w, l)
}

unsafe extern "system" fn menu_proc(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let owner = GetWindow(h, GW_OWNER);
    let state = if owner.is_null() {
        null()
    } else {
        GetWindowLongPtrW(owner, GWLP_USERDATA) as *const State
    };
    if !state.is_null() {
        let state = &*state;
        match msg {
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_DRAWITEM if l != 0 => {
                draw_item(&*(l as *const DRAWITEMSTRUCT));
                return 1;
            }
            WM_COMMAND if state.languages.menu.get() == h => {
                let id = w & 0xffff;
                if is_action(id) {
                    state.languages.command(state, id);
                } else if id >= CHOICE {
                    state.languages.choose(state, id - CHOICE);
                }
                return 0;
            }
            WM_CLOSE => {
                state.languages.close_menu();
                return 0;
            }
            WM_NCDESTROY if state.languages.menu.get() == h => state.languages.menu.set(null_mut()),
            _ => (),
        }
    }
    DefWindowProcW(h, msg, w, l)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replaced_or_invalidated_translation_clears_only_its_own_copy_receipt() {
        let controls = LanguageControls::new(true);
        controls.feedback.set(Some((COPY_TRANSLATION, true)));
        controls.replace_translation(Some("online".into()));
        assert_eq!(controls.feedback.get(), None);
        assert_eq!(
            controls.translation.borrow().as_deref().map(String::as_str),
            Some("online")
        );
        controls.feedback.set(Some((COPY_SOURCE, true)));
        controls.replace_translation(None);
        assert_eq!(controls.feedback.get(), Some((COPY_SOURCE, true)));
        assert!(controls.translation.borrow().is_none());
    }

    #[test]
    fn menu_moves_with_the_trigger_as_new_content_grows_up_from_the_screen_edge() {
        let work = RECT {
            left: 0,
            top: 0,
            right: 3840,
            bottom: 2088,
        };
        let lower = RECT {
            left: 100,
            top: 1939,
            right: 160,
            bottom: 1997,
        };
        let upper = RECT {
            left: 30,
            top: 1141,
            right: 160,
            bottom: 1177,
        };
        assert_eq!(menu_position(lower, work, 210, 128), (100, 1811));
        assert_eq!(menu_position(upper, work, 210, 128), (30, 1177));
    }

    #[test]
    fn controls_fit_a_short_strip_narrow_column_and_wide_selection_at_each_dpi() {
        for dpi in [96, 120, 144, 192, 288, 384] {
            for (w, h) in [(221, 28), (28, 221), (2, 2), (px(510, dpi), px(200, dpi))] {
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: w,
                    bottom: h,
                };
                let (buttons, body) = geometry(
                    rect,
                    dpi,
                    true,
                    Some(px(82, dpi)),
                    [px(88, dpi), px(92, dpi)],
                );
                assert!(body.right > body.left && body.bottom > body.top);
                let shown: Vec<_> = buttons.into_iter().flatten().collect();
                assert_eq!(shown.len(), if w == px(510, dpi) { 5 } else { 1 });
                for b in shown {
                    assert!(b.left >= 0 && b.top >= 0 && b.right <= w && b.bottom <= h);
                    assert!(b.right > b.left && b.bottom > b.top);
                    assert!(b.bottom <= body.top || b.left >= body.right);
                }
            }
        }
    }
}
