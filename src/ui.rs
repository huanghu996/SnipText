use crate::config::{
    self, wide, Config, ACTIONS, LANGUAGES, ZHIPU_BASE, ZHIPU_KEYS_PAGE, ZHIPU_MODEL,
};
use crate::save_image;
use std::{cell::Cell, mem, path::PathBuf, ptr};
mod appearance;
mod surface;
use appearance::TextRole;
use surface::{Child, Surface};
use windows_sys::Win32::System::SystemServices::SS_NOPREFIX;
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{
        Controls::*, HiDpi::GetDpiForWindow, Input::KeyboardAndMouse::SetFocus, Shell::*,
        WindowsAndMessaging::*,
    },
};

pub const TRAY_MSG: u32 = WM_APP + 11;
pub const SHOW_SETTINGS: u32 = WM_APP + 12;
pub const WAKE: u32 = WM_APP + 13;
pub const SAVE: usize = 501;
pub const APPLY_ZHIPU: usize = 510;
pub const GET_ZHIPU_KEY: usize = 511;
pub const CHOOSE_SCREENSHOT_DIRECTORY: usize = 512;
pub const RESET_SCREENSHOT_DIRECTORY: usize = 513;
pub const SETTINGS_NAVIGATION: usize = 514;
pub const CHECK_UPDATES: usize = 509;
pub const MENU_SETTINGS: usize = 100;
pub const MENU_EXIT: usize = 101;
pub const MENU_UPDATES: usize = 102;
pub const MENU_REPAIR_OCR: usize = 103;
pub const MENU_ACTION: usize = 110;
pub const MENU_LANG: usize = 120;
pub const CLASS: &str = "SnipText.NativeWindow.1";

pub fn error(message: &str) {
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide(message).as_ptr(),
            wide("截图翻译助手").as_ptr(),
            MB_OK | MB_ICONWARNING | MB_SETFOREGROUND,
        );
    }
}
pub fn set_text(hwnd: HWND, text: &str) {
    unsafe {
        SetWindowTextW(hwnd, wide(text).as_ptr());
    }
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
    n.szTip = fixed("截图翻译助手 · 右键打开菜单");
    if let Some(text) = info {
        n.uFlags |= NIF_INFO;
        n.szInfoTitle = fixed("截图翻译助手");
        n.szInfo = fixed(text);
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
        let text = format!("{}\t{}", action, cfg.keys[i]);
        AppendMenuW(menu, MF_STRING, MENU_ACTION + i, wide(&text).as_ptr());
    }
    for (i, (id, name)) in LANGUAGES.iter().enumerate() {
        AppendMenuW(
            langs,
            MF_STRING | if *id == cfg.language { MF_CHECKED } else { 0 },
            MENU_LANG + i,
            wide(name).as_ptr(),
        );
    }
    AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
    AppendMenuW(menu, MF_POPUP, langs as usize, wide("识别语言").as_ptr());
    let (flags, label) = if checking_ocr {
        (MF_GRAYED, "正在检查文字识别…")
    } else {
        (MF_STRING, "检查并修复文字识别")
    };
    AppendMenuW(menu, flags, MENU_REPAIR_OCR, wide(label).as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_SETTINGS, wide("设置…").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_UPDATES, wide("启动与更新…").as_ptr());
    AppendMenuW(menu, MF_STRING, MENU_EXIT, wide("退出").as_ptr());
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
impl Form {
    unsafe fn new(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
        let hwnd = window(title, style, WS_EX_CONTROLPARENT, 200, 200)?;
        let mut form = Self {
            hwnd,
            surface: Box::new(Surface::new()),
            dpi: 96,
            logical_size: [width, height],
            building_page: Cell::new(None),
        };
        form.surface.attach(hwnd)?;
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
            wide(text).as_ptr(),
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
        self.surface.add(Child {
            hwnd: child,
            rect,
            role: TextRole::Body,
            page: self.building_page.get(),
        });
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
        self.control(
            "BUTTON",
            text,
            id,
            WS_TABSTOP | BS_PUSHBUTTON as u32,
            rect,
            0,
        )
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
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
const MODES: [&str; 2] = ["在线 · 多语言译简中", "离线 · 英语译简中"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Capture,
    Ocr,
    Translation,
    Updates,
}

impl SettingsPage {
    const ALL: [Self; 4] = [Self::Capture, Self::Ocr, Self::Translation, Self::Updates];

    fn title(self) -> &'static str {
        match self {
            Self::Capture => "截图",
            Self::Ocr => "文字识别",
            Self::Translation => "翻译",
            Self::Updates => "启动与更新",
        }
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
    mode: HWND,
    base: HWND,
    model: HWND,
    key: HWND,
    ocr_status: HWND,
    repair: HWND,
    repo: HWND,
    startup: HWND,
    auto: HWND,
    update_status: HWND,
    check: HWND,
    pub feedback: HWND,
}
impl Settings {
    pub fn select_page(&mut self, page: SettingsPage) {
        if self.page == Some(page) {
            return;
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
        set_text(self.ocr_status, text);
        enable(self.repair, !checking);
    }

    pub fn set_update_status(&self, status: &str, checking: bool) {
        set_text(self.update_status, status);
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
            None => set_text(self.directory_path, "找不到系统下载文件夹，请选择文件夹。"),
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

    pub fn apply_zhipu(&self) -> Result<(), String> {
        if get_text(self.base).trim().trim_end_matches('/') != ZHIPU_BASE {
            let key = config::read_key(ZHIPU_BASE)?;
            set_text(self.key, &key);
            unsafe {
                SendMessageW(self.key, EM_SETMODIFY, 0, 0);
            }
        }
        set_text(self.base, ZHIPU_BASE);
        set_text(self.model, ZHIPU_MODEL);
        set_text(
            self.feedback,
            "已选智谱免费模型。填入你自己的智谱 API Key，点“保存设置”即可。",
        );
        unsafe {
            SetFocus(self.key);
        }
        Ok(())
    }

    pub fn open_zhipu_keys(&self) {
        let opened = unsafe {
            ShellExecuteW(
                self.form.hwnd,
                wide("open").as_ptr(),
                wide(ZHIPU_KEYS_PAGE).as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if opened as isize <= 32 {
            set_text(
                self.feedback,
                &format!("请用浏览器打开 {ZHIPU_KEYS_PAGE} 创建密钥。"),
            );
        }
    }
    pub fn edited_key(&self) -> bool {
        unsafe { SendMessageW(self.key, EM_GETMODIFY, 0, 0) != 0 }
    }
    pub unsafe fn new(cfg: &Config, key: &str, feedback: &str) -> Result<Self, String> {
        let form = Form::new("截图翻译助手 · 设置", 700, 486)?;
        form.title("设置", [26, 26, 140, 43], TextRole::Sidebar);
        let navigation = form.control(
            "LISTBOX",
            "",
            SETTINGS_NAVIGATION,
            WS_TABSTOP
                | (LBS_NOTIFY | LBS_OWNERDRAWFIXED | LBS_HASSTRINGS | LBS_NOINTEGRALHEIGHT) as u32,
            [14, 82, 148, 184],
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
        let heading = form.title("", [208, 23, 460, 45], TextRole::Heading);
        let hotkey = |page: SettingsPage, text: &str, index: usize| {
            form.building_page.set(Some(page));
            form.label(text, [208, 88, 175, 24]);
            form.edit(
                &cfg.keys[index],
                210 + index,
                [385, 82, 283, 30],
                ES_AUTOHSCROLL as u32,
            )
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
                [208 + i as i32 * 92, 321, 90, 28],
                cfg.toolbar_buttons[i],
            )
        });

        let ocr_key = hotkey(SettingsPage::Ocr, "识别并复制快捷键", 1);
        form.label("识别语言", [208, 145, 175, 24]);
        let names = LANGUAGES.map(|(_, name)| name);
        let i = LANGUAGES
            .iter()
            .position(|(id, _)| *id == cfg.language)
            .unwrap_or(0);
        let language = form.combo(213, &names, i, [385, 138, 283, 220]);
        form.title("识别组件", [208, 210, 460, 26], TextRole::Section);
        let ocr_status = form.label("", [208, 248, 460, 58]);
        let repair = form.button("检查并修复", MENU_REPAIR_OCR, [208, 317, 132, 31]);

        let translate_key = hotkey(SettingsPage::Translation, "截图翻译快捷键", 2);
        form.label("翻译模式", [208, 135, 175, 24]);
        let mode = form.combo(214, &MODES, cfg.offline as usize, [385, 129, 283, 110]);
        form.title("在线翻译服务", [208, 184, 460, 27], TextRole::Section);
        form.label("API 地址", [208, 230, 100, 23]);
        let base = form.edit(&cfg.base, 215, [315, 223, 353, 29], ES_AUTOHSCROLL as u32);
        form.label("模型名称", [208, 270, 100, 23]);
        let model = form.edit(&cfg.model, 216, [315, 263, 353, 29], ES_AUTOHSCROLL as u32);
        form.label("API 密钥", [208, 310, 100, 23]);
        let key = form.edit(
            key,
            217,
            [315, 303, 353, 29],
            (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
        );
        form.button("使用智谱免费模型", APPLY_ZHIPU, [208, 346, 158, 31]);
        form.button("获取智谱密钥…", GET_ZHIPU_KEY, [375, 346, 148, 31]);

        form.building_page.set(Some(SettingsPage::Updates));
        let startup = form.checkbox(
            "登录 Windows 时启动",
            230,
            [208, 82, 460, 28],
            cfg.autostart,
        );
        let auto = form.checkbox(
            "启动时和每 24 小时检查更新，空闲时自动安装",
            231,
            [208, 123, 460, 28],
            cfg.auto_update,
        );
        form.title("软件更新", [208, 181, 290, 27], TextRole::Section);
        form.label(
            &format!("当前版本  {}", env!("CARGO_PKG_VERSION")),
            [504, 184, 164, 24],
        );
        form.label("受信任的 GitHub 仓库（所有者/仓库名）", [208, 227, 460, 23]);
        let repo = form.edit(
            &cfg.update_repo,
            232,
            [208, 256, 460, 30],
            ES_AUTOHSCROLL as u32,
        );
        let check = form.button("立即检查", CHECK_UPDATES, [208, 301, 118, 31]);
        let update_status = form.label("", [208, 344, 460, 39]);

        form.building_page.set(None);
        let feedback = form.label(feedback, [208, 386, 460, 38]);
        form.button("取消", IDCANCEL as usize, [451, 439, 91, 32]);
        form.button("保存设置", SAVE, [553, 439, 115, 32]);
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
            mode,
            base,
            model,
            key,
            ocr_status,
            repair,
            repo,
            startup,
            auto,
            update_status,
            check,
            feedback,
        };
        settings.show_screenshot_directory();
        settings.select_page(SettingsPage::Capture);
        show(settings.form.hwnd);
        SetFocus(navigation);
        Ok(settings)
    }
    pub fn values(&self, previous: &Config) -> (Config, String) {
        let checked = |hwnd| unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0 };
        (
            Config {
                keys: self.keys.map(|w| get_text(w).trim().to_string()),
                screenshot_directory: self.screenshot_directory.clone(),
                toolbar_buttons: self.toolbar_buttons.map(checked),
                language: LANGUAGES[sel(self.language).min(LANGUAGES.len() - 1)]
                    .0
                    .into(),
                offline: sel(self.mode) == 1,
                base: get_text(self.base).trim().trim_end_matches('/').into(),
                model: get_text(self.model).trim().into(),
                autostart: checked(self.startup),
                auto_update: checked(self.auto),
                update_repo: self.update_repo(),
                ..previous.clone()
            },
            get_text(self.key).trim().into(),
        )
    }
}
