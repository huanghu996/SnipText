use crate::config::{
    self, wide, Config, ACTIONS, LANGUAGES, ZHIPU_BASE, ZHIPU_KEYS_PAGE, ZHIPU_MODEL,
};
use std::{cell::RefCell, mem, ptr};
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
pub const COPY_TRANSLATION: usize = 502;
pub const COPY_ORIGINAL: usize = 503;
pub const RETRANSLATE: usize = 504;
pub const SWITCH_MODE: usize = 505;
pub const OPEN_SETTINGS: usize = 506;
pub const OPEN_UPDATES: usize = 507;
pub const APPLY_ZHIPU: usize = 510;
pub const GET_ZHIPU_KEY: usize = 511;
pub const SAVE_UPDATES: usize = 508;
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
pub fn set_sel(hwnd: HWND, index: usize) {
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
    font: HFONT,
    dpi: i32,
    logical_size: [i32; 2],
    children: RefCell<Vec<(HWND, [i32; 4])>>,
}
impl Form {
    unsafe fn new(title: &str, width: i32, height: i32) -> Result<Self, String> {
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let hwnd = window(title, style, WS_EX_CONTROLPARENT, 200, 200)?;
        let mut form = Self {
            hwnd,
            font: ptr::null_mut(),
            dpi: 96,
            logical_size: [width, height],
            children: Default::default(),
        };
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
        let font = CreateFontW(
            -14 * dpi / 96,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            DEFAULT_CHARSET as u32,
            0,
            0,
            CLEARTYPE_QUALITY as u32,
            0,
            wide("Microsoft YaHei UI").as_ptr(),
        );
        for &(child, logical) in self.children.borrow().iter() {
            let [x, y, w, h] = logical.map(|n| n * dpi / 96);
            SetWindowPos(
                child,
                ptr::null_mut(),
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            SendMessageW(child, WM_SETFONT, font as usize, 1);
        }
        if !self.font.is_null() {
            DeleteObject(self.font);
        }
        self.font = font;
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
            WS_CHILD | WS_VISIBLE | flags,
            x,
            y,
            w,
            h,
            self.hwnd,
            id as _,
            GetModuleHandleW(ptr::null()),
            ptr::null(),
        );
        SendMessageW(child, WM_SETFONT, self.font as usize, 1);
        self.children.borrow_mut().push((child, rect));
        child
    }
    unsafe fn label(&self, text: &str, rect: [i32; 4]) -> HWND {
        self.control("STATIC", text, 0, SS_NOPREFIX as u32, rect, 0)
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
            if !self.font.is_null() {
                DeleteObject(self.font);
            }
        }
    }
}
const MODES: [&str; 2] = ["在线 · 多语言译简中", "离线 · 英语译简中"];

pub struct Settings {
    pub form: Form,
    keys: [HWND; 3],
    toolbar_buttons: [HWND; 5],
    language: HWND,
    mode: HWND,
    base: HWND,
    model: HWND,
    key: HWND,
    pub feedback: HWND,
}
impl Settings {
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
        let form = Form::new("截图翻译助手 · 设置", 476, 501)?;
        form.label("全局快捷键", [18, 14, 300, 22]);
        let mut keys = [ptr::null_mut(); 3];
        for i in 0..3 {
            let x = 18 + i as i32 * 148;
            form.label(ACTIONS[i], [x, 44, 142, 21]);
            keys[i] = form.edit(
                &cfg.keys[i],
                210 + i,
                [x, 67, 134, 25],
                ES_AUTOHSCROLL as u32,
            );
        }
        form.label("识别语言", [18, 109, 180, 20]);
        form.label("翻译模式", [235, 109, 215, 20]);
        let names = LANGUAGES.map(|(_, n)| n);
        let i = LANGUAGES
            .iter()
            .position(|(id, _)| *id == cfg.language)
            .unwrap_or(0);
        let language = form.combo(213, &names, i, [18, 132, 198, 240]);
        let mode = form.combo(214, &MODES, cfg.offline as usize, [235, 132, 221, 110]);
        form.label("在线 API 地址", [18, 181, 120, 21]);
        let base = form.edit(&cfg.base, 215, [140, 177, 316, 26], ES_AUTOHSCROLL as u32);
        form.label("模型名称", [18, 221, 120, 21]);
        let model = form.edit(&cfg.model, 216, [140, 217, 316, 26], ES_AUTOHSCROLL as u32);
        form.label("API 密钥", [18, 261, 120, 21]);
        let key = form.edit(
            key,
            217,
            [140, 257, 316, 26],
            (ES_PASSWORD | ES_AUTOHSCROLL) as u32,
        );
        form.button("使用智谱免费模型", APPLY_ZHIPU, [18, 298, 155, 28]);
        form.button("获取智谱密钥…", GET_ZHIPU_KEY, [184, 298, 147, 28]);
        form.label("截图工具条显示哪些按钮", [18, 337, 400, 21]);
        let mut toolbar_buttons = [ptr::null_mut(); 5];
        for (i, label) in ["完成", "取消", "保存", "提取文字", "翻译"]
            .iter()
            .enumerate()
        {
            let button = form.control(
                "BUTTON",
                label,
                240 + i,
                WS_TABSTOP | BS_AUTOCHECKBOX as u32,
                [18 + i as i32 * 88, 359, 88, 25],
                0,
            );
            SendMessageW(button, BM_SETCHECK, cfg.toolbar_buttons[i] as usize, 0);
            toolbar_buttons[i] = button;
        }
        let feedback = form.label(feedback, [18, 398, 438, 52]);
        form.button("启动与更新…", OPEN_UPDATES, [18, 458, 140, 30]);
        form.button("保存设置", SAVE, [345, 458, 111, 30]);
        show(form.hwnd);
        SetFocus(keys[0]);
        Ok(Self {
            form,
            keys,
            toolbar_buttons,
            language,
            mode,
            base,
            model,
            key,
            feedback,
        })
    }
    pub fn values(&self, previous: &Config) -> (Config, String) {
        (
            Config {
                keys: self.keys.map(|w| get_text(w).trim().to_string()),
                toolbar_buttons: self
                    .toolbar_buttons
                    .map(|w| unsafe { SendMessageW(w, BM_GETCHECK, 0, 0) != 0 }),
                language: LANGUAGES[sel(self.language).min(LANGUAGES.len() - 1)]
                    .0
                    .into(),
                offline: sel(self.mode) == 1,
                base: get_text(self.base).trim().trim_end_matches('/').into(),
                model: get_text(self.model).trim().into(),
                ..previous.clone()
            },
            get_text(self.key).trim().into(),
        )
    }
}

pub struct UpdateForm {
    pub form: Form,
    pub status: HWND,
    repo: HWND,
    auto: HWND,
    startup: HWND,
    pub check: HWND,
}
impl UpdateForm {
    pub unsafe fn new(cfg: &Config, status: &str) -> Result<Self, String> {
        let form = Form::new("截图翻译助手 · 启动与更新", 466, 290)?;
        form.label(
            &format!("当前版本  {}", env!("CARGO_PKG_VERSION")),
            [16, 13, 400, 23],
        );
        let startup = form.control(
            "BUTTON",
            "登录 Windows 时启动",
            230,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            [16, 46, 430, 23],
            0,
        );
        let auto = form.control(
            "BUTTON",
            "启动时和每 24 小时检查更新，空闲时自动安装",
            231,
            WS_TABSTOP | BS_AUTOCHECKBOX as u32,
            [16, 76, 435, 23],
            0,
        );
        SendMessageW(startup, BM_SETCHECK, cfg.autostart as usize, 0);
        SendMessageW(auto, BM_SETCHECK, cfg.auto_update as usize, 0);
        form.label(
            "受信任的 GitHub Releases 仓库（所有者/仓库名）",
            [16, 116, 435, 22],
        );
        let repo = form.edit(
            &cfg.update_repo,
            232,
            [16, 143, 432, 26],
            ES_AUTOHSCROLL as u32,
        );
        let status = form.label(status, [16, 181, 432, 62]);
        let check = form.button("立即检查", CHECK_UPDATES, [16, 246, 112, 30]);
        form.button("保存设置", SAVE_UPDATES, [336, 246, 112, 30]);
        show(form.hwnd);
        Ok(Self {
            form,
            status,
            repo,
            auto,
            startup,
            check,
        })
    }
    pub fn values(&self, cfg: &Config) -> Config {
        let checked = |hwnd| unsafe { SendMessageW(hwnd, BM_GETCHECK, 0, 0) != 0 };
        let repo = get_text(self.repo);
        Config {
            autostart: checked(self.startup),
            auto_update: checked(self.auto),
            update_repo: repo
                .trim()
                .trim_end_matches('/')
                .trim_start_matches("https://github.com/")
                .into(),
            ..cfg.clone()
        }
    }
}

pub struct ResultForm {
    pub form: Form,
    pub original: HWND,
    pub translated: HWND,
    pub status: HWND,
    pub mode: HWND,
    pub retry: HWND,
    pub copy: HWND,
    pub source: String,
    pub translation: String,
    pub language: String,
}
impl ResultForm {
    pub unsafe fn new(cfg: &Config) -> Result<Self, String> {
        let form = Form::new("截图翻译助手 · 翻译", 506, 394)?;
        form.label("翻译模式", [16, 16, 75, 22]);
        let mode = form.combo(
            SWITCH_MODE,
            &MODES,
            cfg.offline as usize,
            [92, 11, 228, 110],
        );
        form.button("设置…", OPEN_SETTINGS, [403, 10, 85, 26]);
        let multiline = (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32 | WS_VSCROLL;
        form.label("原文", [16, 52, 100, 21]);
        let original = form.edit("", 220, [16, 75, 472, 89], multiline);
        form.label("简体中文", [16, 175, 160, 21]);
        let translated = form.edit("", 221, [16, 199, 472, 90], multiline);
        let status = form.label("", [16, 298, 472, 48]);
        let retry = form.button("重新翻译", RETRANSLATE, [16, 350, 104, 30]);
        form.button("复制原文", COPY_ORIGINAL, [261, 350, 103, 30]);
        let copy = form.button("复制译文", COPY_TRANSLATION, [375, 350, 113, 30]);
        Ok(Self {
            form,
            original,
            translated,
            status,
            mode,
            retry,
            copy,
            source: String::new(),
            translation: String::new(),
            language: cfg.language.clone(),
        })
    }
    pub fn update_text(&mut self, src: String, out: String) {
        fn crlf(value: &str) -> String {
            value.replace("\r\n", "\n").replace('\n', "\r\n")
        }
        set_text(self.original, &crlf(&src));
        set_text(self.translated, &crlf(&out));
        self.source = src;
        self.translation = out;
        enable(self.copy, !self.translation.is_empty());
    }
    pub fn busy(&self, busy: bool) {
        enable(self.mode, !busy);
        enable(self.retry, !busy && !self.source.is_empty());
    }
    pub fn offline(&self) -> bool {
        sel(self.mode) == 1
    }
}
