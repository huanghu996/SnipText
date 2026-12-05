use crate::config::{
    wide, Config, OnlineService, ACTIONS, LANGUAGES, MAX_OCR_TIMEOUT_SECS, MAX_ONLINE_CONCURRENCY,
    MIN_OCR_TIMEOUT_SECS,
};
use crate::i18n::{message, tr, PREFERENCES};
use crate::save_image;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::{cell::Cell, collections::HashMap, mem, os::windows::ffi::OsStrExt, path::PathBuf, ptr};
pub(crate) mod appearance;
mod hotkey_recorder;
mod services;
mod surface;
pub(crate) use appearance::TextRole;
use services::ServiceEditor;
pub use services::{MOVE_SERVICE_DOWN, SERVICE_LIST, TEST_SERVICE};
use surface::{Child, Surface};
use windows_sys::Win32::System::SystemServices::SS_NOPREFIX;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::SetFocus, Shell::*, WindowsAndMessaging::*,
    },
};

pub const TRAY_MSG: u32 = WM_APP + 11;
pub const SHOW_SETTINGS: u32 = WM_APP + 12;
pub const WAKE: u32 = WM_APP + 13;
pub const SAVE: usize = 501;
pub const CHOOSE_SCREENSHOT_DIRECTORY: usize = 512;
pub const RESET_SCREENSHOT_DIRECTORY: usize = 513;
pub const SETTINGS_NAVIGATION: usize = 514;
pub const OCR_TABLES: usize = 235;
pub const EXPORT_CONFIG: usize = 520;
pub const IMPORT_CONFIG: usize = 521;
pub const OPEN_AUTHOR: usize = 522;
pub const OPEN_PROJECT: usize = 523;
pub const OPEN_LICENSES: usize = 524;
pub const REPAIR_STARTUP: usize = 525;
pub const CHECK_UPDATES: usize = 509;
pub const MENU_SETTINGS: usize = 100;
pub const MENU_EXIT: usize = 101;
pub const MENU_UPDATES: usize = 102;
pub const MENU_REPAIR_OCR: usize = 103;
pub const MENU_ACTION: usize = 110;
pub const MENU_LANG: usize = 120;
pub const CLASS: &str = "SnipText.NativeWindow.1";
const SETTINGS_FOOTER_TOP: i32 = 680;

pub fn error(message: &str) {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(&crate::i18n::message(message)).as_ptr(),
            wide(tr("截图翻译助手")).as_ptr(),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}
pub fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(text).as_ptr());
    }
}
pub fn set_message(hwnd: HWND, text: &str) {
    set_text(hwnd, &message(text));
}
fn get_text(hwnd: HWND) -> String {
    unsafe {
        let mut data = vec![0u16; GetWindowTextLengthW(hwnd) as usize + 1];
        let count = GetWindowTextW(hwnd, data.as_mut_ptr(), data.len() as i32);
        String::from_utf16_lossy(&data[..count as usize])
    }
}
fn sel(hwnd: HWND) -> usize {
    unsafe { SendMessageW(hwnd, CB_GETCURSEL, 0, 0).max(0) as usize }
}
fn set_sel(hwnd: HWND, index: usize) {
    unsafe {
        SendMessageW(hwnd, CB_SETCURSEL, index, 0);
    }
}
pub fn show(hwnd: HWND) {
    unsafe {
        ShowWindow(hwnd, SW_SHOWNORMAL);
        SetForegroundWindow(hwnd);
    }
}
pub fn enable(hwnd: HWND, enabled: bool) {
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::EnableWindow(hwnd, enabled.into());
    }
}

pub unsafe fn register(icon: HICON, proc: WNDPROC) -> Result<(), String> {
    let class = wide(CLASS);
    let wc = WNDCLASSW {
        lpfnWndProc: proc,
        hInstance: GetModuleHandleW(ptr::null()),
        lpszClassName: class.as_ptr(),
        hbrBackground: (COLOR_BTNFACE + 1) as _,
        hCursor: LoadCursorW(ptr::null_mut(), IDC_ARROW),
        hIcon: icon,
        ..mem::zeroed()
    };
    if RegisterClassW(&wc) == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

pub unsafe fn tray_icon() -> HICON {
    let ico = include_bytes!("../assets/icon.ico");
    // The last directory entry contains the largest PNG icon.
    let last = 6 + (u16::from_le_bytes([ico[4], ico[5]]) as usize - 1) * 16;
    let start = u32::from_le_bytes(ico[last + 12..last + 16].try_into().unwrap()) as usize;
    let size = u32::from_le_bytes(ico[last + 8..last + 12].try_into().unwrap());
    let icon = CreateIconFromResourceEx(ico[start..].as_ptr(), size, 1, 0x30000, 32, 32, 0);
    if icon.is_null() {
        LoadIconW(ptr::null_mut(), IDI_APPLICATION)
    } else {
        icon
    }
}

pub unsafe fn window(
    title: &str,
    style: u32,
    ex: u32,
    width: i32,
    height: i32,
) -> Result<HWND, String> {
    let hwnd = CreateWindowExW(
        ex,
        wide(CLASS).as_ptr(),
        wide(title).as_ptr(),
        style,
        CW_USEDEFAULT,
        CW_USEDEFAULT,
        width,
        height,
        ptr::null_mut(),
        ptr::null_mut(),
        GetModuleHandleW(ptr::null()),
        ptr::null(),
    );
    if hwnd.is_null() {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(hwnd)
    }
}

fn fixed<const N: usize>(s: &str) -> [u16; N] {
    let mut buf = [0u16; N];
    for (v, u) in buf[..N - 1].iter_mut().zip(s.encode_utf16()) {
        *v = u;
    }
    buf
}
pub unsafe fn tray(hwnd: HWND, icon: HICON, op: u32, info: Option<&str>) -> bool {
    let mut n: NOTIFYICONDATAW = mem::zeroed();
    n.cbSize = mem::size_of_val(&n) as u32;
    n.hWnd = hwnd;
    n.uID = 1;
    n.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    n.uCallbackMessage = TRAY_MSG;
    n.hIcon = icon;
    n.szTip = fixed(tr("截图翻译助手 · 右键打开菜单"));
    if let Some(text) = info {
        n.uFlags |= NIF_INFO;
        n.szInfoTitle = fixed(tr("截图翻译助手"));
        n.szInfo = fixed(&message(text));
        n.dwInfoFlags = NIIF_INFO;
    }
    Shell_NotifyIconW(op, &n) != 0
}

pub unsafe fn menu(hwnd: HWND, cfg: &Config, checking_ocr: bool) -> usize {
    let menu = CreatePopupMenu();
    let langs = CreatePopupMenu();
    if menu.is_null() || langs.is_null() {
        if !menu.is_null() {
            DestroyMenu(menu);
        }
        if !langs.is_null() {
            DestroyMenu(langs);
        }
        return 0;
    }
    for (i, action) in ACTIONS.iter().enumerate() {
        let text = format!("{}\t{}", tr(action), cfg.keys[i]);
        AppendMenuW(menu, MF_STRING, MENU_ACTION + i, wide(&text).as_ptr());
    }
    for (i, (id, name)) in LANGUAGES.iter().enumerate() {
        AppendMenuW(
            langs,
            MF_STRING | if *id == cfg.language { MF_CHECKED } else { 0 },
            MENU_LANG + i,
            wide(tr(name)).as_ptr(),
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(
        menu,
        MF_POPUP,
        langs as usize,
        wide(tr("识别语言")).as_ptr(),
    );
    let (flags, label) = if checking_ocr {
        (MF_GRAYED, "正在检查文字识别…")
    } else {
        (MF_STRING, "检查并修复文字识别")
    };
    AppendMenuW(menu, flags, MENU_REPAIR_OCR, wide(tr(label)).as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_SETTINGS, wide(tr("设置…")).as_ptr());
    AppendMenuW(
        menu,
        MF_STRING,
        MENU_UPDATES,
        wide(tr("关于与更新…")).as_ptr(),
    );
    AppendMenuW(menu, MF_STRING, MENU_EXIT, wide(tr("退出")).as_ptr());
    let mut pt: POINT = mem::zeroed();
    GetCursorPos(&mut pt);
    SetForegroundWindow(hwnd);
    let id = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON,
        pt.x,
        pt.y,
        0,
        hwnd,
        ptr::null(),
    );
    PostMessageW(hwnd, WM_NULL, 0, 0);
    DestroyMenu(menu);
    id as usize
}

pub struct Form {
    pub hwnd: HWND,
    surface: Box<Surface>,
    dpi: i32,
    logical_size: [i32; 2],
    building_page: Cell<Option<SettingsPage>>,
}

const DWMWA_CAPTION_COLOR: u32 = 35;

unsafe fn set_caption_color(hwnd: HWND, color: COLORREF) {
    windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute(
        hwnd,
        DWMWA_CAPTION_COLOR,
        &color as *const COLORREF as *const _,
        mem::size_of::<COLORREF>() as u32,
    );
}

impl Form {
    unsafe fn new(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let hwnd = window(tr(title), style, WS_EX_CONTROLPARENT, 200, 200)?;
        let mut form = Self {
            hwnd,
            surface: Box::new(Surface::new()),
            dpi: 96,
            logical_size: [width, height],
            building_page: Cell::new(None),
        };
        form.surface.attach(hwnd)?;
        if let Some(color) = form.surface.caption_color() {
            set_caption_color(hwnd, color);
        }
        let mut position = mem::zeroed();
        GetWindowRect(hwnd, &mut position);
        form.rescale(GetDpiForWindow(hwnd).max(96), position);
        Ok(form)
    }
    pub unsafe fn rescale(&mut self, actual_dpi: u32, position: RECT) {
        let [width, height] = self.logical_size;
        let mut rect: RECT = mem::zeroed();
        windows_sys::Win32::UI::HiDpi::AdjustWindowRectExForDpi(
            &mut rect,
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX,
            0,
            WS_EX_CONTROLPARENT,
            actual_dpi,
        );
        let frame_w = rect.right - rect.left;
        let frame_h = rect.bottom - rect.top;
        let monitor = MonitorFromRect(&position, MONITOR_DEFAULTTONEAREST);
        let mut info: MONITORINFO = mem::zeroed();
        info.cbSize = mem::size_of_val(&info) as u32;
        let mut dpi = actual_dpi as i32;
        let mut x = position.left;
        let mut y = position.top;
        if GetMonitorInfoW(monitor, &mut info) != 0 {
            let area = info.rcWork;
            dpi = dpi
                .min((area.right - area.left - frame_w) * 96 / width)
                .min((area.bottom - area.top - frame_h) * 96 / height)
                .max(1);
            x = x.clamp(
                area.left,
                (area.right - (width * dpi / 96 + frame_w)).max(area.left),
            );
            y = y.clamp(
                area.top,
                (area.bottom - (height * dpi / 96 + frame_h)).max(area.top),
            );
        }
        SetWindowPos(
            self.hwnd,
            ptr::null_mut(),
            x,
            y,
            width * dpi / 96 + frame_w,
            height * dpi / 96 + frame_h,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
        for child in self.surface.children.borrow().iter() {
            let [x, y, w, h] = child.rect.map(|n| n * dpi / 96);
            SetWindowPos(
                child.hwnd,
                ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        self.surface.refresh(self.hwnd, dpi as u32);
        self.dpi = dpi;
    }
    unsafe fn control(
        &self,
        class: &str,
        text: &str,
        id: usize,
        flags: u32,
        rect: [i32; 4],
        ex: u32,
    ) -> HWND {
        let [x, y, w, h] = rect.map(|v| v * self.dpi / 96);
        let child = CreateWindowExW(
            ex,
            wide(class).as_ptr(),
            wide(if matches!(class, "BUTTON" | "STATIC") {
                tr(text)
            } else {
                text
            })
            .as_ptr(),
            WS_CHILD
                | if self.building_page.get().is_none() {
                    WS_VISIBLE
                } else {
                    0
                }
                | flags,
            x,
            y,
            w,
            h,
            self.hwnd,
            id as _,
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        self.surface.add(Child::new(
            child,
            rect,
            TextRole::Body,
            self.building_page.get(),
        ));
        child
    }
    unsafe fn label(&self, text: &str, rect: [i32; 4]) -> HWND {
        self.control("STATIC", text, 0, SS_NOPREFIX as u32, rect, 0)
    }
    unsafe fn title(&self, text: &str, rect: [i32; 4], role: TextRole) -> HWND {
        let label = self.label(text, rect);
        self.surface.set_role(label, role);
        label
    }
    unsafe fn hint(&self, text: &str, rect: [i32; 4]) -> HWND {
        self.title(text, rect, TextRole::Hint)
    }
    unsafe fn mark_hint(&self, hwnd: HWND) {
        self.surface.set_role(hwnd, TextRole::Hint);
    }
    unsafe fn checkbox(&self, text: &str, id: usize, rect: [i32; 4], checked: bool) -> HWND {
        let button = self.control(
            "BUTTON",
            text,
            id,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            rect,
            0,
        );
        SendMessageW(button, BM_SETCHECK, checked as usize, 0);
        button
    }
    unsafe fn edit(&self, text: &str, id: usize, rect: [i32; 4], flags: u32) -> HWND {
        self.control("EDIT", text, id, WS_TABSTOP | flags, rect, WS_EX_CLIENTEDGE)
    }
    unsafe fn button(&self, text: &str, id: usize, rect: [i32; 4]) -> HWND {
        let button = self.control("BUTTON", text, id, WS_TABSTOP | BS_OWNERDRAW as u32, rect, 0);
        self.surface.mark_push(button, false);
        button
    }
    unsafe fn primary_button(&self, text: &str, id: usize, rect: [i32; 4]) -> HWND {
        let button = self.control("BUTTON", text, id, WS_TABSTOP | BS_OWNERDRAW as u32, rect, 0);
        self.surface.mark_push(button, true);
        button
    }
    unsafe fn combo(&self, id: usize, options: &[&str], index: usize, rect: [i32; 4]) -> HWND {
        let h = self.control(
            "COMBOBOX",
            "",
            id,
            WS_TABSTOP | WS_VSCROLL | CBS_DROPDOWNLIST as u32,
            rect,
            0,
        );
        for value in options {
            SendMessageW(h, CB_ADDSTRING, 0, wide(value).as_ptr() as isize);
        }
        set_sel(h, index);
        h
    }
}
impl Drop for Form {
    fn drop(&mut self) {
        if let Some(token) = self.surface.service_test.take() {
            token.store(true, Ordering::Release);
        }
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
const MODES: [&str; 2] = ["按列表顺序翻译", "仅用本地英译中"];

fn preference_index(code: &str) -> usize {
    PREFERENCES
        .iter()
        .position(|&(id, _)| id == code)
        .unwrap_or(0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Capture,
    Ocr,
    Translation,
    Startup,
    Migration,
    Language,
    About,
}

impl SettingsPage {
    const ALL: [Self; 7] = [
        Self::Capture,
        Self::Ocr,
        Self::Translation,
        Self::Startup,
        Self::Migration,
        Self::Language,
        Self::About,
    ];

    fn title(self) -> &'static str {
        tr(match self {
            Self::Capture => "截图",
            Self::Ocr => "文字识别",
            Self::Translation => "翻译",
            Self::Startup => "启动",
            Self::Migration => "配置迁移",
            Self::Language => "语言设置",
            Self::About => "关于我们",
        })
    }
}

pub struct Settings {
    pub form: Form,
    page: Option<SettingsPage>,
    navigation: HWND,
    heading: HWND,
    keys: [HWND; 3],
    toolbar_buttons: [HWND; 5],
    screenshot_directory: Option<PathBuf>,
    default_directory: Option<PathBuf>,
    directory_path: HWND,
    reset_directory: HWND,
    language: HWND,
    ocr_auto_copy: HWND,
    ocr_tables: HWND,
    ocr_timeout: HWND,
    warm_ocr: HWND,
    warm_tables: HWND,
    ui_language: HWND,
    mode: HWND,
    preview_delay: HWND,
    online_concurrency: HWND,
    stream: HWND,
    prompt: HWND,
    services: ServiceEditor,
    ocr_status: HWND,
    ocr_report: HWND,
    repair: HWND,
    repo: HWND,
    startup: HWND,
    startup_status: HWND,
    repair_startup: HWND,
    auto: HWND,
    update_status: HWND,
    check: HWND,
    migration_password: HWND,
    pub feedback: HWND,
}
impl Settings {
    pub fn on_startup_page(&self) -> bool {
        self.page == Some(SettingsPage::Startup)
    }

    pub fn startup_enabled(&self) -> bool {
        unsafe { SendMessageW(self.startup, BM_GETCHECK, 0, 0) != 0 }
    }

    pub fn set_startup_status(&self, message: &str, repair_available: bool) {
        set_message(self.startup_status, message);
        enable(self.repair_startup, repair_available);
    }

    pub fn migration_password(&self) -> String {
        get_text(self.migration_password)
    }

    // A warm model follows its feature: the table model can only be
    // preloaded while table recognition is enabled.
    pub fn sync_warm_options(&self) {
        let checked = |hwnd| unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0 };
        enable(self.warm_tables, checked(self.ocr_tables));
    }

    pub fn choose_export_file(&self) -> Result<Option<PathBuf>, String> {
        save_image::choose_config_export(self.form.hwnd)
    }

    pub fn choose_import_file(&self) -> Result<Option<PathBuf>, String> {
        save_image::choose_config_import(self.form.hwnd)
    }

    pub fn stage_import(&mut self, cfg: &Config, key_edits: &HashMap<String, String>) {
        for (field, key) in self.keys.iter().zip(&cfg.keys) {
            set_text(*field, key);
        }
        self.screenshot_directory
            .clone_from(&cfg.screenshot_directory);
        self.show_screenshot_directory();
        let set_checked = |hwnd, enabled: bool| unsafe {
            SendMessageW(hwnd, BM_SETCHECK, enabled as usize, 0);
        };
        for (field, checked) in self.toolbar_buttons.iter().zip(cfg.toolbar_buttons) {
            set_checked(*field, checked);
        }
        let language = LANGUAGES
            .iter()
            .position(|(id, _)| *id == cfg.language)
            .unwrap_or(0);
        set_sel(self.language, language);
        set_checked(self.ocr_auto_copy, cfg.ocr_auto_copy);
        set_checked(self.ocr_tables, cfg.ocr_tables);
        set_sel(
            self.ocr_timeout,
            (cfg.ocr_timeout_secs.clamp(MIN_OCR_TIMEOUT_SECS, MAX_OCR_TIMEOUT_SECS)
                - MIN_OCR_TIMEOUT_SECS) as usize,
        );
        set_checked(self.warm_ocr, cfg.warm_ocr);
        set_checked(self.warm_tables, cfg.warm_tables);
        self.sync_warm_options();
        set_sel(self.ui_language, preference_index(&cfg.ui_language));
        set_sel(self.mode, cfg.offline as usize);
        set_sel(self.preview_delay, cfg.local_preview_delay_secs as usize);
        set_checked(self.stream, cfg.stream_translation);
        set_sel(
            self.online_concurrency,
            (cfg.online_concurrency - 1) as usize,
        );
        set_text(self.prompt, &cfg.translation_system_prompt);
        set_checked(self.startup, cfg.autostart);
        set_checked(self.auto, cfg.auto_update);
        set_text(self.repo, &cfg.update_repo);
        self.services.stage_import(
            &cfg.online_services,
            cfg.local_position(),
            key_edits,
            &self.form.surface,
        );
        if self.page == Some(SettingsPage::Translation) {
            if let Err(error) = self.services.read_selection(&self.form.surface) {
                set_message(self.feedback, &error);
            }
        }
    }

    pub fn open_about_link(&self, id: usize) -> Result<(), String> {
        if self.page != Some(SettingsPage::About) {
            return Ok(());
        }
        let target = match id {
            OPEN_AUTHOR => wide("https://github.com/huanghu996"),
            OPEN_PROJECT => wide("https://github.com/huanghu996/SnipText"),
            OPEN_LICENSES => {
                let path = std::env::current_exe()
                    .ok()
                    .and_then(|exe| exe.parent().map(|dir| dir.join("THIRD-PARTY-NOTICES.txt")))
                    .filter(|path| path.is_file())
                    .ok_or(
                        "找不到第三方许可索引，请在完整安装目录中打开 THIRD-PARTY-NOTICES.txt。",
                    )?;
                path.as_os_str().encode_wide().chain(Some(0)).collect()
            }
            _ => return Ok(()),
        };
        let result = unsafe {
            ShellExecuteW(
                self.form.hwnd,
                wide("open").as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize > 32 {
            Ok(())
        } else if id == OPEN_LICENSES {
            Err("请在安装目录中打开 THIRD-PARTY-NOTICES.txt 查看许可索引。".into())
        } else {
            Err("无法打开浏览器，请检查默认浏览器设置。".into())
        }
    }

    pub fn select_page(&mut self, page: SettingsPage) {
        if self.page == Some(page) {
            return;
        }
        hotkey_recorder::cancel(self.form.hwnd);
        if self.page == Some(SettingsPage::Translation) {
            self.services.invalidate_test(&self.form.surface);
        }
        unsafe {
            let focus = windows_sys::Win32::UI::Input::KeyboardAndMouse::GetFocus();
            let children = self.form.surface.children.borrow();
            if children.iter().any(|child| {
                child.hwnd == focus && child.page.is_some() && child.page != Some(page)
            }) {
                SetFocus(self.navigation);
            }
            for child in children.iter().filter(|child| child.page.is_some()) {
                ShowWindow(
                    child.hwnd,
                    if child.page == Some(page) {
                        SW_SHOWNA
                    } else {
                        SW_HIDE
                    },
                );
            }
            set_text(self.heading, page.title());
            SendMessageW(self.navigation, LB_SETCURSEL, page as usize, 0);
        }
        if page == SettingsPage::Translation {
            if let Err(error) = self.services.read_selection(&self.form.surface) {
                set_message(self.feedback, &error);
            }
        }
        self.page = Some(page);
    }

    pub fn navigation_changed(&mut self) {
        let index = unsafe { SendMessageW(self.navigation, LB_GETCURSEL, 0, 0) };
        if let Some(&page) = SettingsPage::ALL.get(index as usize) {
            self.select_page(page);
        }
    }

    pub fn set_ocr_status(&self, status: &str, checking: bool) {
        let text = if checking {
            "正在检查文字识别组件…"
        } else if status.is_empty() {
            "文字识别已就绪。"
        } else {
            status
        };
        set_message(self.ocr_status, text);
        enable(self.repair, !checking);
    }

    pub fn set_ocr_report(&self, lines: &[String]) {
        let report = if lines.is_empty() {
            tr("点击“检查并修复”可查看检查进度和结果。").to_owned()
        } else {
            lines
                .iter()
                .map(|line| message(line))
                .collect::<Vec<_>>()
                .join("\r\n")
        };
        set_text(self.ocr_report, &report);
    }

    pub fn set_update_status(&self, status: &str, checking: bool) {
        set_message(self.update_status, status);
        enable(self.check, !checking);
    }

    pub fn update_repo(&self) -> String {
        get_text(self.repo)
            .trim()
            .trim_end_matches('/')
            .trim_start_matches("https://github.com/")
            .into()
    }

    fn show_screenshot_directory(&self) {
        let directory = self
            .screenshot_directory
            .as_ref()
            .or(self.default_directory.as_ref());
        match directory {
            Some(path) => set_text(self.directory_path, &path.to_string_lossy()),
            None => set_message(self.directory_path, "找不到系统下载文件夹，请选择文件夹。"),
        }
        enable(self.reset_directory, self.screenshot_directory.is_some());
    }

    pub fn choose_screenshot_directory(&mut self) -> Result<(), String> {
        let initial = self
            .screenshot_directory
            .as_deref()
            .or(self.default_directory.as_deref());
        if let Some(path) = save_image::choose_directory(self.form.hwnd, initial)? {
            self.screenshot_directory = Some(path);
            self.show_screenshot_directory();
        }
        Ok(())
    }

    pub fn reset_screenshot_directory(&mut self) {
        self.screenshot_directory = None;
        self.show_screenshot_directory();
        unsafe { SetFocus(self.directory_path) };
    }

    pub fn service_command(&mut self, id: usize) -> Result<(), String> {
        if self.page != Some(SettingsPage::Translation) {
            return Ok(());
        }
        self.services.command(id, &self.form.surface)
    }

    pub fn begin_service_test(
        &mut self,
    ) -> Option<(Arc<AtomicBool>, OnlineService, String, String)> {
        if self.page != Some(SettingsPage::Translation) {
            return None;
        }
        let prompt = get_text(self.prompt).trim().to_owned();
        self.services
            .begin_test(&self.form.surface)
            .map(|(token, service, key)| (token, service, key, prompt))
    }

    pub fn finish_service_test(&mut self, token: &Arc<AtomicBool>, result: Result<(), String>) {
        if self.page == Some(SettingsPage::Translation) {
            self.services.finish_test(&self.form.surface, token, result);
        }
    }
    pub unsafe fn new(cfg: &Config, feedback: &str) -> Result<Self, String> {
        let form = Form::new("截图翻译助手 · 设置", 700, SETTINGS_FOOTER_TOP + 58)?;
        form.title("设置", [26, 26, 140, 43], TextRole::Sidebar);
        let navigation = form.control(
            "LISTBOX",
            "",
            SETTINGS_NAVIGATION,
            WS_TABSTOP
                | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32,
            [14, 82, 148, 320],
            0,
        );
        if navigation.is_null() {
            return Err("设置分类未能创建，请重新打开设置。".into());
        }
        for page in SettingsPage::ALL {
            SendMessageW(
                navigation,
                LB_ADDSTRING,
                0,
                wide(page.title()).as_ptr() as isize,
            );
        }
        let heading = form.title("", [208, 23, 198, 45], TextRole::Heading);
        let hotkey = |page: SettingsPage, text: &str, index: usize| {
            form.building_page.set(Some(page));
            form.label(text, [208, 88, 175, 24]);
            let field = form.edit(
                &cfg.keys[index],
                210 + index,
                [385, 82, 184, 30],
                ES_AUTOHSCROLL as u32,
            );
            form.button("录制", 527 + index, [578, 82, 90, 30]);
            field
        };

        let capture_key = hotkey(SettingsPage::Capture, "截图快捷键", 0);
        form.title("截图保存位置", [208, 143, 460, 26], TextRole::Section);
        let directory_path = form.edit(
            "",
            245,
            [208, 178, 460, 30],
            (ES_READONLY | ES_AUTOHSCROLL) as u32,
        );
        form.button(
            "选择文件夹…",
            CHOOSE_SCREENSHOT_DIRECTORY,
            [208, 219, 130, 31],
        );
        let reset_directory =
            form.button("恢复默认", RESET_SCREENSHOT_DIRECTORY, [348, 219, 103, 31]);
        form.title("截图工具条按钮", [208, 285, 460, 25], TextRole::Section);
        let toolbar_buttons = std::array::from_fn(|i| {
            let titles = ["完成", "取消", "保存", "提取文字", "翻译"];
            form.checkbox(
                titles[i],
                240 + i,
                [
                    208 + (i % 3) as i32 * 154,
                    321 + (i / 3) as i32 * 34,
                    150,
                    28,
                ],
                cfg.toolbar_buttons[i],
            )
        });

        let ocr_key = hotkey(SettingsPage::Ocr, "识别并复制快捷键", 1);
        form.label("识别语言", [208, 145, 175, 24]);
        let names = LANGUAGES.map(|(_, name)| tr(name));
        let i = LANGUAGES
            .iter()
            .position(|(id, _)| *id == cfg.language)
            .unwrap_or(0);
        let language = form.combo(213, &names, i, [385, 138, 283, 220]);
        let ocr_auto_copy = form.checkbox(
            "识别后自动复制文字",
            234,
            [208, 180, 460, 26],
            cfg.ocr_auto_copy,
        );
        let ocr_tables = form.checkbox(
            "识别表格并输出 Markdown 表格",
            OCR_TABLES,
            [208, 212, 460, 26],
            cfg.ocr_tables,
        );
        form.hint("关闭后不加载对应的模型，占用更少内存。", [230, 239, 438, 22]);
        form.label("识别超时（秒）", [208, 271, 140, 22]);
        let timeouts: Vec<_> = (MIN_OCR_TIMEOUT_SECS..=MAX_OCR_TIMEOUT_SECS)
            .map(|seconds| seconds.to_string())
            .collect();
        let ocr_timeout = form.combo(
            571,
            &timeouts.iter().map(String::as_str).collect::<Vec<_>>(),
            (cfg.ocr_timeout_secs.clamp(MIN_OCR_TIMEOUT_SECS, MAX_OCR_TIMEOUT_SECS)
                - MIN_OCR_TIMEOUT_SECS) as usize,
            [385, 265, 120, 220],
        );
        form.title("热启动", [208, 301, 460, 26], TextRole::Section);
        let warm_ocr = form.checkbox("OCR引擎", 233, [208, 329, 140, 26], cfg.warm_ocr);
        let warm_tables = form.checkbox("表格模型", 237, [348, 329, 140, 26], cfg.warm_tables);
        form.hint(
            "勾选的组件会在后台预先加载，识别更快，但会多占用内存。",
            [230, 356, 438, 22],
        );
        form.title("识别组件", [208, 386, 460, 26], TextRole::Section);
        let ocr_status = form.label("", [208, 418, 460, 44]);
        let repair = form.button("检查并修复", MENU_REPAIR_OCR, [208, 465, 145, 31]);
        form.title("检查记录", [208, 507, 460, 24], TextRole::Section);
        let ocr_report = form.edit(
            tr("点击“检查并修复”可查看检查进度和结果。"),
            256,
            [208, 537, 460, 58],
            (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32 | WS_VSCROLL,
        );

        form.building_page.set(Some(SettingsPage::Translation));
        form.label("截图翻译快捷键", [208, 73, 195, 22]);
        form.label("翻译模式", [427, 73, 241, 22]);
        let translate_key = form.edit(
            &cfg.keys[2],
            212,
            [208, 100, 126, 29],
            ES_AUTOHSCROLL as u32,
        );
        form.button("录制", 529, [340, 100, 75, 29]);
        let mode = form.combo(
            214,
            &MODES.map(tr),
            cfg.offline as usize,
            [427, 100, 241, 110],
        );
        let services = ServiceEditor::new(&form, &cfg.online_services, cfg.local_position());
        form.label("本地译文等待时间（秒）", [208, 450, 170, 25]);
        let mut delays = vec![tr("0（关闭）").to_owned()];
        delays.extend((1..=60).map(|seconds| seconds.to_string()));
        let preview_delay = form.combo(
            570,
            &delays.iter().map(String::as_str).collect::<Vec<_>>(),
            cfg.local_preview_delay_secs as usize,
            [382, 445, 111, 220],
        );
        form.label("在线并发数", [503, 450, 110, 25]);
        let limits: Vec<_> = (1..=MAX_ONLINE_CONCURRENCY)
            .map(|limit| limit.to_string())
            .collect();
        let online_concurrency = form.combo(
            572,
            &limits.iter().map(String::as_str).collect::<Vec<_>>(),
            (cfg.online_concurrency - 1) as usize,
            [617, 445, 51, 200],
        );
        form.hint(
            "在线翻译等待时先显示本地译文，返回后自动替换。",
            [208, 478, 460, 22],
        );
        let stream = form.checkbox(
            "流式输出译文（边生成边显示）",
            259,
            [208, 504, 460, 26],
            cfg.stream_translation,
        );
        form.title("系统提示词（可选）", [208, 536, 190, 27], TextRole::Section);
        form.hint("仅用于在线翻译，留空则用内置提示词", [398, 537, 270, 22]);
        let prompt = form.edit(
            &cfg.translation_system_prompt,
            258,
            [208, 567, 460, 66],
            (ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32 | WS_VSCROLL,
        );
        form.building_page.set(Some(SettingsPage::Startup));
        let startup = form.checkbox(
            "登录 Windows 时启动",
            230,
            [208, 82, 460, 28],
            cfg.autostart,
        );
        form.title("Windows 启动项状态", [208, 152, 460, 27], TextRole::Section);
        let startup_status = form.control(
            "STATIC",
            "正在读取启动项…",
            250,
            SS_NOPREFIX as u32,
            [208, 195, 460, 64],
            0,
        );
        let repair_startup = form.button("修复启动项", REPAIR_STARTUP, [208, 276, 135, 32]);
        enable(repair_startup, false);

        form.building_page.set(Some(SettingsPage::Migration));
        form.title("加密配置备份", [208, 83, 460, 27], TextRole::Section);
        form.hint(
            "导出已保存的设置和 API 密钥，换机时用同一个密码导入。",
            [208, 125, 460, 48],
        );
        form.label("备份密码", [208, 190, 460, 23]);
        let migration_password = form.edit(
            "",
            248,
            [208, 220, 460, 30],
            (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
        );
        form.button("导出加密配置…", EXPORT_CONFIG, [208, 271, 153, 32]);
        form.button("导入加密配置…", IMPORT_CONFIG, [373, 271, 153, 32]);
        form.hint(
            "导入后可切换分类核对，点击“保存设置”后生效。",
            [208, 329, 460, 43],
        );

        form.building_page.set(Some(SettingsPage::Language));
        form.title("界面语言", [208, 83, 460, 27], TextRole::Section);
        let options: Vec<_> = PREFERENCES
            .iter()
            .map(|&(code, label)| if code == "system" { tr(label) } else { label })
            .collect();
        let ui_language = form.combo(
            255,
            &options,
            preference_index(&cfg.ui_language),
            [208, 124, 364, 220],
        );
        form.hint(
            "保存后，设置和托盘菜单会使用所选语言。",
            [208, 180, 460, 52],
        );

        form.building_page.set(Some(SettingsPage::About));
        form.hint(
            &format!(
                "SnipText {} · {} huanghu996",
                env!("CARGO_PKG_VERSION"),
                tr("作者")
            ),
            [412, 35, 256, 26],
        );
        form.button("作者 GitHub 主页", OPEN_AUTHOR, [208, 76, 158, 30]);
        form.button("SnipText 项目仓库", OPEN_PROJECT, [378, 76, 174, 30]);
        form.title("软件更新", [208, 122, 460, 26], TextRole::Section);
        let auto = form.checkbox(
            "启动时和每 24 小时检查更新，空闲时自动安装",
            231,
            [208, 150, 460, 26],
            cfg.auto_update,
        );
        form.label("GitHub 更新仓库", [208, 189, 132, 23]);
        let repo = form.edit(
            &cfg.update_repo,
            232,
            [346, 182, 322, 29],
            ES_AUTOHSCROLL as u32,
        );
        let check = form.button("立即检查", CHECK_UPDATES, [208, 224, 118, 30]);
        let update_status = form.control(
            "STATIC",
            "",
            251,
            SS_NOPREFIX as u32,
            [339, 218, 329, 53],
            0,
        );
        form.title("开源组件", [208, 280, 218, 26], TextRole::Section);
        form.button("第三方许可", OPEN_LICENSES, [542, 274, 126, 30]);
        let components = [
            "截图与界面　XCap 采集屏幕，windows-rs 调用系统接口。",
            "文字识别　RapidOCR-json 运行 PaddleOCR 模型，ONNX Runtime 推理，OpenCV 处理图像。",
            "本地翻译　Argos 分发 OPUS-MT 英中模型，CTranslate2 推理，SentencePiece 分词，pySBD 分句。",
            "配置备份　ring 加密并验证配置备份。"
        ].map(tr).join("\r\n");
        form.edit(
            &components,
            249,
            [208, 311, 460, 127],
            (ES_READONLY | ES_MULTILINE | ES_AUTOVSCROLL) as u32 | WS_VSCROLL,
        );
        form.hint(
            "THIRD-PARTY-NOTICES.txt · ocr/licenses · offline/licenses",
            [208, 439, 460, 21],
        );

        form.building_page.set(None);
        let feedback = form.label(&message(feedback), [208, SETTINGS_FOOTER_TOP - 40, 460, 39]);
        SetWindowLongPtrW(feedback, GWLP_ID, 569);
        form.button(
            "取消",
            IDCANCEL as usize,
            [451, SETTINGS_FOOTER_TOP + 13, 91, 32],
        );
        form.primary_button("保存设置", SAVE, [553, SETTINGS_FOOTER_TOP + 13, 115, 32]);
        let mut settings = Self {
            form,
            page: None,
            navigation,
            heading,
            screenshot_directory: cfg.screenshot_directory.clone(),
            default_directory: save_image::default_directory().ok(),
            directory_path,
            reset_directory,
            keys: [capture_key, ocr_key, translate_key],
            toolbar_buttons,
            language,
            ocr_auto_copy,
            ocr_tables,
            ocr_timeout,
            warm_ocr,
            warm_tables,
            ui_language,
            mode,
            preview_delay,
            online_concurrency,
            stream,
            prompt,
            services,
            ocr_status,
            ocr_report,
            repair,
            repo,
            startup,
            startup_status,
            repair_startup,
            auto,
            update_status,
            check,
            migration_password,
            feedback,
        };
        settings.show_screenshot_directory();
        settings.sync_warm_options();
        settings.select_page(SettingsPage::Capture);
        show(settings.form.hwnd);
        SetFocus(navigation);
        Ok(settings)
    }
    pub fn values(&mut self, _previous: &Config) -> (Config, Vec<(String, String)>) {
        let (online_services, key_edits) = self.services.values(&self.form.surface);
        let checked = |hwnd| unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0 };
        (
            Config {
                keys: self.keys.map(|w| get_text(w).trim().to_string()),
                screenshot_directory: self.screenshot_directory.clone(),
                toolbar_buttons: self.toolbar_buttons.map(checked),
                language: LANGUAGES[sel(self.language).min(LANGUAGES.len() - 1)]
                    .0
                    .into(),
                ocr_auto_copy: checked(self.ocr_auto_copy),
                ocr_tables: checked(self.ocr_tables),
                ocr_timeout_secs: sel(self.ocr_timeout) as u32 + MIN_OCR_TIMEOUT_SECS,
                warm_ocr: checked(self.warm_ocr),
                warm_tables: checked(self.warm_tables),
                ui_language: PREFERENCES[sel(self.ui_language).min(PREFERENCES.len() - 1)]
                    .0
                    .into(),
                offline: sel(self.mode) == 1,
                stream_translation: checked(self.stream),
                translation_system_prompt: get_text(self.prompt).trim().to_owned(),
                local_preview_delay_secs: sel(self.preview_delay) as u32,
                online_concurrency: sel(self.online_concurrency) as u32 + 1,
                online_services,
                local_translation_position: self.services.local_position(),
                autostart: checked(self.startup),
                auto_update: checked(self.auto),
                update_repo: self.update_repo(),
            },
            key_edits,
        )
    }
}
