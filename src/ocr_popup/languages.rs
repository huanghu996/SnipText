use super::*;
use crate::translate::{Language, LanguagePair};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};

const SOURCE: usize = 103;
const SWAP: usize = 104;
const TARGET: usize = 105;
const MORE: usize = 106;
const CHOICE: usize = 1000;

pub(super) fn is_action(id: usize) -> bool {
    (SOURCE..=MORE).contains(&id)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Menu {
    Source,
    Target,
    More,
}

pub(super) struct LanguageControls {
    pub pair: Cell<Option<LanguagePair>>,
    pub revision: Cell<usize>,
    buttons: Cell<[HWND; 4]>,
    menu: Cell<HWND>,
    kind: Cell<Menu>,
}

impl LanguageControls {
    pub fn new() -> Self {
        Self {
            pair: Cell::new(None),
            revision: Cell::new(0),
            buttons: Cell::new([null_mut(); 4]),
            menu: Cell::new(null_mut()),
            kind: Cell::new(Menu::More),
        }
    }

    pub unsafe fn prepare(&self, parent: HWND) -> bool {
        if !self.buttons.get()[0].is_null() {
            return true;
        }
        let mut buttons = [null_mut(); 4];
        for (index, id) in [SOURCE, SWAP, TARGET, MORE].into_iter().enumerate() {
            let h = button(parent, id, "", 0);
            if h.is_null() {
                for &h in &buttons[..index] {
                    DestroyWindow(h);
                }
                return false;
            }
            buttons[index] = h;
        }
        self.buttons.set(buttons);
        true
    }

    pub fn update_labels(&self) {
        let Some(pair) = self.pair.get() else {
            return;
        };
        let [source, swap, target, more] = self.buttons.get();
        set_label(source, &Self::caption(pair.source));
        set_label(swap, "⇄");
        set_label(target, &Self::caption(pair.target));
        set_label(more, "⋯");
    }

    pub unsafe fn apply_font(&self, font: HFONT) {
        if self.pair.get().is_some() && !font.is_null() {
            for button in self.buttons.get() {
                SendMessageW(button, WM_SETFONT, font as WPARAM, 0);
            }
        }
    }

    fn caption(lang: Language) -> String {
        format!("{} ▾", tr(lang.short_label()))
    }

    pub unsafe fn layout(&self, client: RECT, dpi: u32, font: HFONT) -> RECT {
        let Some(pair) = self.pair.get() else {
            return client;
        };
        let window = self.buttons.get()[0];
        let label = [pair.source, pair.target]
            .iter()
            .map(|&lang| label_width(window, font, &Self::caption(lang)) + px(12, dpi))
            .max()
            .unwrap_or_default();
        let (controls, text) = geometry(client, dpi, label);
        for (button, bounds) in self.buttons.get().into_iter().zip(controls) {
            if let Some(r) = bounds {
                let (w, h) = size(r);
                SetWindowPos(
                    button,
                    null_mut(),
                    r.left,
                    r.top,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            } else {
                ShowWindow(button, SW_HIDE);
            }
        }
        text
    }

    pub unsafe fn is_interactive(&self, target: HWND) -> bool {
        if target.is_null() {
            return false;
        }
        let menu = self.menu.get();
        self.buttons.get().contains(&target)
            || (!menu.is_null() && (target == menu || IsChild(menu, target) != 0))
    }

    pub unsafe fn close_menu(&self) {
        let menu = self.menu.replace(null_mut());
        if !menu.is_null() {
            DestroyWindow(menu);
        }
    }

    unsafe fn change(&self, state: &State, pair: LanguagePair) {
        self.close_menu();
        if self.pair.replace(Some(pair)) == Some(pair) {
            return;
        }
        let old = state.closed.replace(Arc::new(AtomicBool::new(false)));
        old.store(true, Ordering::Release);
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
        let Some(pair) = self.pair.get() else {
            return;
        };
        match id {
            SWAP => self.change(state, pair.reversed()),
            SOURCE => self.open_menu(state, Menu::Source),
            TARGET => self.open_menu(state, Menu::Target),
            MORE => self.open_menu(state, Menu::More),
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
        let Some(pair) = self.pair.get() else {
            return;
        };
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
            Menu::More => (
                tr("翻译方向"),
                vec![
                    (
                        SOURCE,
                        format!("{}  ·  {}", tr("原文语言"), tr(pair.source.label())),
                    ),
                    (SWAP, format!("⇄  {}", tr("交换语言"))),
                    (
                        TARGET,
                        format!("{}  ·  {}", tr("目标语言"), tr(pair.target.label())),
                    ),
                ],
            ),
            Menu::Source | Menu::Target => {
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
            let child = button(hwnd, id, &label, BS_LEFT as u32);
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

fn geometry(client: RECT, dpi: u32, measured_label_width: i32) -> ([Option<RECT>; 4], RECT) {
    let (w, h) = size(client);
    let mut buttons = [None; 4];
    let mut area = client;
    let header = px(28, dpi).max(1);
    let gap = px(3, dpi);
    let pad = px(4, dpi);
    let label = px(60, dpi).max(measured_label_width);
    let swap = px(31, dpi);
    if h >= header + px(21, dpi) && w >= 2 * (pad + gap + label) + swap {
        let mut x = pad;
        for (slot, width) in [label, swap, label].into_iter().enumerate() {
            buttons[slot] = Some(RECT {
                left: x,
                top: pad,
                right: x + width,
                bottom: header,
            });
            x += width + gap;
        }
        area.top = header;
    } else if h >= header + px(18, dpi) {
        buttons[3] = Some(RECT {
            left: 0,
            top: 0,
            right: w.min(px(42, dpi)),
            bottom: header,
        });
        area.top = header;
    } else {
        let trigger = px(32, dpi).min((w / 3).max(1)).min(w);
        buttons[3] = Some(RECT {
            left: w - trigger,
            top: 0,
            right: w,
            bottom: h,
        });
        area.right = w - trigger;
    }
    (buttons, area)
}

unsafe fn button(parent: HWND, id: usize, text: &str, style: u32) -> HWND {
    let text = crate::config::wide(text);
    let h = CreateWindowExW(
        0,
        w!("BUTTON"),
        text.as_ptr(),
        WS_CHILD | BS_PUSHBUTTON as u32 | style,
        0,
        0,
        1,
        1,
        parent,
        id as HMENU,
        GetModuleHandleW(null()),
        null(),
    );
    if !h.is_null() && SetWindowSubclass(h, Some(button_proc), 1, 0) == 0 {
        DestroyWindow(h);
        return null_mut();
    }
    h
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
    match msg {
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            SetCapture(h);
            SendMessageW(h, BM_SETSTATE, 1, 0);
            0
        }
        WM_LBUTTONUP if GetCapture() == h => {
            ReleaseCapture();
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
            0
        }
        BM_CLICK => {
            SendMessageW(
                GetParent(h),
                WM_COMMAND,
                GetDlgCtrlID(h) as WPARAM,
                h as LPARAM,
            );
            0
        }
        WM_CAPTURECHANGED => {
            SendMessageW(h, BM_SETSTATE, 0, 0);
            DefSubclassProc(h, msg, w, l)
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(h, Some(button_proc), id);
            DefSubclassProc(h, msg, w, l)
        }
        _ => DefSubclassProc(h, msg, w, l),
    }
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
                let (buttons, body) = geometry(rect, dpi, px(82, dpi));
                assert!(body.right > body.left && body.bottom > body.top);
                let shown: Vec<_> = buttons.into_iter().flatten().collect();
                assert_eq!(shown.len(), if w == px(510, dpi) { 3 } else { 1 });
                for b in shown {
                    assert!(b.left >= 0 && b.top >= 0 && b.right <= w && b.bottom <= h);
                    assert!(b.right > b.left && b.bottom > b.top);
                    assert!(b.bottom <= body.top || b.left >= body.right);
                }
            }
        }
    }
}
