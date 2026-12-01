use crate::{
    capture,
    config::{self, wide, Chord, Config, ACTIONS, LANGUAGES},
    ocr,
    ocr_popup::OcrPopup,
    save_image, startup, translate, ui, update,
};
use std::{
    collections::HashMap,
    ptr,
    sync::{mpsc, OnceLock},
    thread,
};
use windows_sys::Win32::{
    Foundation::*,
    System::Threading::{CreateMutexW, GetCurrentThreadId},
    UI::{
        HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2},
        Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT},
        Shell::{NIM_ADD, NIM_DELETE, NIM_MODIFY},
        WindowsAndMessaging::*,
    },
};

enum Event {
    Hotkey(i32),
    Tray,
    Settings,
    Command(usize, u16),
    Close(usize),
    Dpi(usize, u32, RECT),
    Explorer,
    ScheduledUpdate,
    Checked(String, bool, Result<Option<update::Staged>, String>),
    Installing(Result<(), String>),
    OcrHealth(bool, Result<(), String>),
    Saved(Result<(), String>),
    Recognized(u64, bool, Result<String, String>),
    Translated(u64, Result<String, String>),
}
static EVENTS: OnceLock<(mpsc::Sender<Event>, u32)> = OnceLock::new();
static EXPLORER: OnceLock<u32> = OnceLock::new();
fn send(event: Event) {
    if let Some((tx, tid)) = EVENTS.get() {
        if tx.send(event).is_ok() {
            unsafe {
                PostThreadMessageW(*tid, ui::WAKE, 0, 0);
            }
        }
    }
}
unsafe extern "system" fn proc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => send(Event::Hotkey(w as i32)),
        WM_DPICHANGED if l != 0 => send(Event::Dpi(
            hwnd as usize,
            (w & 0xffff) as u32,
            *(l as *const RECT),
        )),
        WM_TIMER if w == 1 => send(Event::ScheduledUpdate),
        ui::SHOW_SETTINGS => send(Event::Settings),
        ui::TRAY_MSG if l as u32 == WM_LBUTTONDBLCLK => send(Event::Settings),
        ui::TRAY_MSG if l as u32 == WM_RBUTTONUP || l as u32 == WM_CONTEXTMENU => send(Event::Tray),
        WM_COMMAND => {
            if w & 0xffff == IDCANCEL as usize {
                send(Event::Close(hwnd as usize));
            } else {
                send(Event::Command(w & 0xffff, (w >> 16) as u16));
            }
        }
        WM_CLOSE => send(Event::Close(hwnd as usize)),
        _ if Some(&msg) == EXPLORER.get() => send(Event::Explorer),
        _ => return DefWindowProcW(hwnd, msg, w, l),
    }
    0
}

// A registration belongs to a chord, so swapping two actions doesn't require a temporary unbind.
struct Bindings {
    hwnd: HWND,
    ids: HashMap<Chord, i32>,
    next: i32,
}
impl Bindings {
    fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            ids: HashMap::new(),
            next: 1,
        }
    }
    fn add(&mut self, chord: Chord) -> Result<(), String> {
        if self.ids.contains_key(&chord) {
            return Ok(());
        }
        let mut id = self.next;
        while self.ids.values().any(|&v| v == id) {
            id = id % 0xbfff + 1;
        }
        self.next = id % 0xbfff + 1;
        if unsafe { RegisterHotKey(self.hwnd, id, chord.modifiers | MOD_NOREPEAT, chord.key) } == 0
        {
            return Err(std::io::Error::last_os_error().to_string());
        }
        self.ids.insert(chord, id);
        Ok(())
    }
    fn retain(&mut self, keep: &[Chord]) {
        self.ids.retain(|key, id| {
            if keep.contains(key) {
                true
            } else {
                unsafe {
                    UnregisterHotKey(self.hwnd, *id);
                }
                false
            }
        });
    }
}
impl Drop for Bindings {
    fn drop(&mut self) {
        self.retain(&[]);
    }
}
struct App {
    hwnd: HWND,
    icon: HICON,
    cfg: Config,
    bindings: Bindings,
    settings: Option<ui::Settings>,
    result: Option<ui::ResultForm>,
    ocr_popup: Option<(u64, OcrPopup)>,
    warning: String,
    running: bool,
    busy: bool,
    ocr_checking: bool,
    ocr_status: String,
    saving: usize,
    generation: u64,
    visible_generation: u64,
    updates: Option<ui::UpdateForm>,
    checking: bool,
    installing: bool,
    update_status: String,
    staged: Option<update::Staged>,
}
impl App {
    fn notify(&self, text: &str) {
        unsafe {
            ui::tray(self.hwnd, self.icon, NIM_MODIFY, Some(text));
        }
    }
    fn report(&self, text: &str) {
        if let Some(s) = &self.settings {
            ui::set_text(s.feedback, text);
        }
        self.notify(text);
    }
    fn settings(&mut self) {
        if let Some(s) = &self.settings {
            ui::show(s.form.hwnd);
            return;
        }
        let key = match config::read_key(&self.cfg.base) {
            Ok(k) => k,
            Err(e) => {
                self.warning = e;
                String::new()
            }
        };
        let feedback = if self.warning.is_empty() {
            &self.ocr_status
        } else {
            &self.warning
        };
        match unsafe { ui::Settings::new(&self.cfg, &key, feedback) } {
            Ok(form) => self.settings = Some(form),
            Err(e) => ui::error(&e),
        }
    }
    fn apply_settings(&mut self) -> Result<(), String> {
        let Some(form) = &self.settings else {
            return Ok(());
        };
        let (cfg, key) = form.values(&self.cfg);
        let edited_key = form.edited_key();
        let parsed = config::chords(&cfg)?;
        if !cfg.toolbar_buttons.contains(&true) {
            return Err("请给截图工具条至少留一个按钮。".into());
        }
        if !cfg.base.is_empty() {
            let url = url::Url::parse(&cfg.base).map_err(|_| "请输入完整的 API 地址。")?;
            let local = matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"));
            if url.host().is_none()
                || !(url.scheme() == "https" || url.scheme() == "http" && local)
                || !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err("API 地址须为 HTTPS；本机接口也可使用 HTTP。".into());
            }
        } else if !key.is_empty() {
            return Err("请先填写密钥对应的 API 地址。".into());
        }
        let old_chords: Vec<_> = self.bindings.ids.keys().copied().collect();
        let mut unavailable = Vec::new();
        let result = (|| {
            for (i, &chord) in parsed.iter().enumerate() {
                if let Err(err) = self.bindings.add(chord) {
                    if Chord::parse(&self.cfg.keys[i]).ok() == Some(chord) {
                        unavailable.push(cfg.keys[i].clone());
                    } else {
                        return Err(format!(
                            "「{}」绑定 {} 失败，请更换组合键。{err}",
                            ACTIONS[i], cfg.keys[i]
                        ));
                    }
                }
            }
            let previous = config::read_key(&cfg.base)?;
            // Switching endpoints never transfers an untouched password field to the new host.
            let key = if cfg.base != self.cfg.base && !edited_key {
                previous.clone()
            } else {
                key
            };
            if previous != key {
                config::write_key(&cfg.base, &key)?;
            }
            if let Err(e) = config::save(&cfg) {
                if previous != key {
                    config::write_key(&cfg.base, &previous)?;
                }
                return Err(e);
            }
            Ok(())
        })();
        if let Err(e) = result {
            self.bindings.retain(&old_chords);
            return Err(e);
        }
        self.bindings.retain(&parsed);
        self.cfg = cfg;
        self.warning = if unavailable.is_empty() {
            String::new()
        } else {
            format!(
                "{} 正被占用。可从托盘使用对应功能，或修改快捷键。",
                unavailable.join("、")
            )
        };
        if let Some(r) = &self.result {
            ui::set_sel(r.mode, self.cfg.offline as usize);
        }
        self.settings.take();
        self.notify(&format!("设置已保存。{}", self.warning));
        Ok(())
    }
    fn action(&mut self, index: usize) {
        if self.installing {
            return;
        }
        if self.busy && index != 0 {
            self.notify("上一项识别或翻译正在进行。");
            return;
        }
        use capture::CaptureAction;
        // Hide the previous result before the desktop is frozen for the next selection.
        self.ocr_popup.take();
        let selection = if index == 0 {
            let [copy, cancel, save, ocr, translate] = self.cfg.toolbar_buttons;
            capture::select_with_toolbar(&capture::ToolbarOptions {
                copy,
                cancel,
                save,
                ocr,
                translate,
            })
        } else {
            let action = if index == 1 {
                CaptureAction::Ocr
            } else {
                CaptureAction::Translate
            };
            capture::select_region().map(|crop| crop.map(|(img, area)| (img, action, area)))
        };
        let (crop, action, area) = match selection {
            Ok(Some(selection)) => selection,
            Ok(None) => return,
            Err(e) => {
                self.report(&e);
                return;
            }
        };
        match action {
            CaptureAction::Copy => {
                if let Err(e) = capture::copy_image(&crop) {
                    self.report(&e);
                }
                return;
            }
            CaptureAction::Save => {
                match save_image::choose_path(self.hwnd) {
                    Ok(Some(path)) => {
                        self.saving += 1;
                        thread::spawn(move || {
                            send(Event::Saved(save_image::write_png(&path, &crop)))
                        });
                    }
                    Ok(None) => (),
                    Err(e) => self.report(&e),
                }
                return;
            }
            _ => (),
        }
        if self.busy {
            self.notify("上一项识别或翻译正在进行，稍后再试。");
            return;
        }
        self.generation = self.generation.wrapping_add(1);
        let token = self.generation;
        let translate = matches!(action, CaptureAction::Translate);
        if translate {
            if self.result.is_none() {
                match unsafe { ui::ResultForm::new(&self.cfg) } {
                    Ok(r) => self.result = Some(r),
                    Err(e) => {
                        self.report(&e);
                        return;
                    }
                }
            }
            self.visible_generation = token;
            let r = self.result.as_mut().unwrap();
            r.update_text(String::new(), String::new());
            r.language = self.cfg.language.clone();
            ui::set_sel(r.mode, self.cfg.offline as usize);
            ui::set_text(
                r.status,
                if self.ocr_checking {
                    "正在准备文字识别，准备好后会自动翻译…"
                } else {
                    "正在识别选区文字…"
                },
            );
            r.busy(true);
            ui::show(r.form.hwnd);
        } else {
            let status = if self.ocr_checking {
                "正在准备文字识别…"
            } else {
                "正在识别文字…"
            };
            match OcrPopup::show(self.hwnd, area, status) {
                Ok(popup) => self.ocr_popup = Some((token, popup)),
                Err(_) => self.notify("未能显示结果窗口，识别到的文字仍会复制到剪贴板。"),
            }
        }
        self.busy = true;
        let lang = self.cfg.language.clone();
        thread::spawn(move || {
            send(Event::Recognized(
                token,
                translate,
                ocr::recognize(&crop, &lang),
            ));
        });
    }
    fn translate(&mut self) {
        if self.busy {
            return;
        }
        let Some(r) = &mut self.result else { return };
        if r.source.is_empty() {
            return;
        }
        let offline = r.offline();
        if offline && !translate::supports_offline(&r.language, &r.source) {
            r.update_text(r.source.clone(), String::new());
            ui::set_text(
                r.status,
                "离线组件支持英语译简体中文。可在上方切换在线翻译。",
            );
            r.busy(false);
            return;
        }
        let cfg = self.cfg.clone();
        let key = if offline {
            String::new()
        } else {
            if cfg.base.is_empty() || cfg.model.is_empty() {
                ui::set_text(
                    r.status,
                    "请点“设置”，选择“使用智谱免费模型”，填入自己的 API Key 并保存，再点“重新翻译”。",
                );
                r.busy(false);
                return;
            }
            match config::read_key(&cfg.base) {
                Ok(k) => k,
                Err(e) => {
                    ui::set_text(r.status, &e);
                    r.busy(false);
                    return;
                }
            }
        };
        r.update_text(r.source.clone(), String::new());
        r.busy(true);
        ui::set_text(
            r.status,
            if offline {
                "正在本机翻译…"
            } else {
                "正在请求在线翻译…"
            },
        );
        let source = r.source.clone();
        let token = self.visible_generation;
        self.busy = true;
        thread::spawn(move || {
            let result = if offline {
                translate::offline(&source)
            } else {
                translate::online(&source, &cfg.base, &cfg.model, &key)
            };
            send(Event::Translated(token, result));
        });
    }
    fn command(&mut self, id: usize, notify: u16) {
        if self.installing {
            return;
        }
        match id {
            ui::SAVE => {
                if let Err(e) = self.apply_settings() {
                    if let Some(s) = &self.settings {
                        ui::set_text(s.feedback, &e);
                    }
                }
            }
            ui::OPEN_SETTINGS => self.settings(),
            ui::APPLY_ZHIPU => {
                if let Some(s) = &self.settings {
                    if let Err(error) = s.apply_zhipu() {
                        ui::set_text(s.feedback, &error);
                    }
                }
            }
            ui::GET_ZHIPU_KEY => {
                if let Some(s) = &self.settings {
                    s.open_zhipu_keys();
                }
            }
            ui::OPEN_UPDATES => self.show_updates(),
            ui::SAVE_UPDATES | ui::CHECK_UPDATES => {
                let old_repo = self.cfg.update_repo.clone();
                let was_on = self.cfg.auto_update;
                if let Err(e) = self.save_updates() {
                    self.update_status(&e);
                    return;
                }
                if id == ui::CHECK_UPDATES {
                    self.check_updates(true);
                } else {
                    self.updates.take();
                    if self.cfg.auto_update && (!was_on || old_repo != self.cfg.update_repo) {
                        self.check_updates(false);
                    }
                }
            }
            ui::RETRANSLATE => self.translate(),
            ui::SWITCH_MODE if notify == CBN_SELCHANGE as u16 => {
                if let Some(r) = &self.result {
                    let old = self.cfg.offline;
                    self.cfg.offline = r.offline();
                    if let Err(e) = config::save(&self.cfg) {
                        self.cfg.offline = old;
                        ui::set_sel(r.mode, old as usize);
                        ui::set_text(r.status, &e);
                        return;
                    }
                }
                self.translate();
            }
            ui::COPY_TRANSLATION | ui::COPY_ORIGINAL => {
                if let Some(r) = &self.result {
                    let text = if id == ui::COPY_ORIGINAL {
                        &r.source
                    } else {
                        &r.translation
                    };
                    if !text.is_empty() {
                        match capture::copy_text(text) {
                            Ok(()) => ui::set_text(r.status, "已复制到剪贴板。"),
                            Err(e) => ui::set_text(r.status, &e),
                        }
                    }
                }
            }
            _ => (),
        }
    }
    fn tray_menu(&mut self) {
        let id = unsafe { ui::menu(self.hwnd, &self.cfg, self.ocr_checking) };
        match id {
            ui::MENU_SETTINGS => self.settings(),
            ui::MENU_EXIT => self.running = false,
            ui::MENU_UPDATES => self.show_updates(),
            ui::MENU_REPAIR_OCR => self.check_ocr(true),
            n if (ui::MENU_ACTION..ui::MENU_ACTION + 3).contains(&n) => {
                self.action(n - ui::MENU_ACTION)
            }
            n if (ui::MENU_LANG..ui::MENU_LANG + LANGUAGES.len()).contains(&n) => {
                let mut cfg = self.cfg.clone();
                cfg.language = LANGUAGES[n - ui::MENU_LANG].0.into();
                match config::save(&cfg) {
                    Ok(()) => self.cfg = cfg,
                    Err(e) => self.report(&e),
                }
            }
            _ => (),
        }
    }
    fn check_ocr(&mut self, manual: bool) {
        if self.ocr_checking {
            return;
        }
        self.ocr_checking = true;
        if manual {
            self.notify("正在检查文字识别，缺少的文件会自动补齐。");
        }
        thread::spawn(move || send(Event::OcrHealth(manual, ocr::prepare())));
    }
    fn update_status(&mut self, text: &str) {
        self.update_status = text.to_string();
        if let Some(u) = &self.updates {
            ui::set_text(u.status, text);
            ui::enable(u.check, !self.checking && !self.installing);
        }
    }
    fn show_updates(&mut self) {
        if let Some(u) = &self.updates {
            ui::show(u.form.hwnd);
            return;
        }
        match unsafe { ui::UpdateForm::new(&self.cfg, &self.update_status) } {
            Ok(u) => {
                ui::enable(u.check, !self.checking && !self.installing);
                self.updates = Some(u);
            }
            Err(e) => self.report(&e),
        }
    }
    fn save_updates(&mut self) -> Result<(), String> {
        let Some(u) = &self.updates else {
            return Ok(());
        };
        let next = u.values(&self.cfg);
        let parts: Vec<_> = next.update_repo.split('/').collect();
        if parts.len() != 2
            || parts.iter().any(|s| {
                s.is_empty()
                    || *s == "."
                    || *s == ".."
                    || !s
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.'))
            })
        {
            return Err("请输入 GitHub 仓库，如 huanghu996/SnipText。".into());
        }
        if next.autostart != self.cfg.autostart {
            startup::configure(next.autostart)?;
        }
        if let Err(e) = config::save(&next) {
            if next.autostart != self.cfg.autostart {
                let _ = startup::configure(self.cfg.autostart);
            }
            return Err(e);
        }
        if next.update_repo != self.cfg.update_repo || !next.auto_update && self.cfg.auto_update {
            self.staged.take();
        }
        self.cfg = next;
        Ok(())
    }
    fn check_updates(&mut self, manual: bool) {
        if self.checking || self.installing || (!manual && !self.cfg.auto_update) {
            return;
        }
        if self.staged.is_some() {
            self.update_status("更新已就绪。关闭设置、翻译和识别结果窗口后会自动安装。");
            return;
        }
        self.checking = true;
        self.update_status("正在检查 GitHub Releases…");
        let repo = self.cfg.update_repo.clone();
        thread::spawn(move || {
            let result = update::check_and_stage(&repo);
            send(Event::Checked(repo, manual, result));
        });
    }
    fn install_when_idle(&mut self) {
        if self.busy
            || self.ocr_checking
            || self.saving > 0
            || self.installing
            || self.settings.is_some()
            || self.result.is_some()
            || self.ocr_popup.as_ref().is_some_and(|(_, p)| p.is_open())
            || self.updates.is_some()
        {
            return;
        }
        if let Some(staged) = self.staged.take() {
            self.installing = true;
            self.notify("正在安装已校验的更新，完成后将自动重新启动。");
            thread::spawn(move || send(Event::Installing(update::install(staged))));
        }
    }
    fn handle(&mut self, event: Event) {
        if self.installing && !matches!(event, Event::Installing(_)) {
            return;
        }
        match event {
            Event::Hotkey(id) => {
                if let Some(i) = self.cfg.keys.iter().position(|k| {
                    Chord::parse(k).ok().and_then(|c| self.bindings.ids.get(&c)) == Some(&id)
                }) {
                    self.action(i);
                }
            }
            Event::Tray => self.tray_menu(),
            Event::Settings => self.settings(),
            Event::Command(id, n) => self.command(id, n),
            Event::Explorer => unsafe {
                ui::tray(self.hwnd, self.icon, NIM_ADD, None);
            },
            Event::ScheduledUpdate => self.check_updates(false),
            Event::OcrHealth(manual, result) => {
                self.ocr_checking = false;
                self.ocr_status = result.as_ref().err().cloned().unwrap_or_default();
                match result {
                    Ok(()) if manual => self.report("文字识别已就绪。现在可以框选图片里的文字了。"),
                    Ok(()) => (),
                    Err(e) => self.report(&e),
                }
            }
            Event::Saved(result) => {
                self.saving = self.saving.saturating_sub(1);
                match result {
                    Ok(()) => self.notify("截图已保存。"),
                    Err(e) => self.report(&e),
                }
            }
            Event::Dpi(hwnd, dpi, rect) => {
                for form in [
                    self.settings.as_mut().map(|w| &mut w.form),
                    self.result.as_mut().map(|w| &mut w.form),
                    self.updates.as_mut().map(|w| &mut w.form),
                ]
                .into_iter()
                .flatten()
                {
                    if form.hwnd as usize == hwnd {
                        unsafe {
                            form.rescale(dpi, rect);
                        }
                        break;
                    }
                }
            }
            Event::Checked(repo, manual, result) => {
                self.checking = false;
                if repo != self.cfg.update_repo || !manual && !self.cfg.auto_update {
                    self.update_status("更新设置已更改。");
                    if repo != self.cfg.update_repo {
                        self.check_updates(false);
                    }
                    return;
                }
                match result {
                    Ok(None) => self.update_status("已是最新正式版。"),
                    Ok(Some(staged)) => {
                        self.update_status(&format!(
                            "{} 版已校验。关闭设置、翻译和识别结果窗口后会自动安装。",
                            staged.version
                        ));
                        self.staged = Some(staged);
                    }
                    Err(e) => self.update_status(&e),
                }
            }
            Event::Installing(out) => match out {
                Ok(()) => self.running = false,
                Err(e) => {
                    self.installing = false;
                    self.update_status(&e);
                    self.report(&e);
                }
            },
            Event::Close(w) => {
                if w == self.hwnd as usize {
                    self.running = false;
                }
                if self
                    .settings
                    .as_ref()
                    .is_some_and(|s| s.form.hwnd as usize == w)
                {
                    self.settings.take();
                }
                if self
                    .result
                    .as_ref()
                    .is_some_and(|r| r.form.hwnd as usize == w)
                {
                    self.result.take();
                    self.visible_generation = 0;
                }
                if self
                    .updates
                    .as_ref()
                    .is_some_and(|u| u.form.hwnd as usize == w)
                {
                    self.updates.take();
                }
            }
            Event::Recognized(token, to_translate, out) => {
                self.busy = false;
                if !to_translate {
                    let (message, fallback) = match out {
                        Ok(text) => match capture::copy_text(&text) {
                            Ok(()) => (text, "识别文字已复制。"),
                            Err(_) => (
                                format!("剪贴板正忙，文字未复制。\r\n\r\n{text}"),
                                "剪贴板正忙，文字未复制。",
                            ),
                        },
                        Err(e) => (e, ""),
                    };
                    match self.ocr_popup.as_mut() {
                        Some((id, popup)) if *id == token => {
                            popup.set_text(&message);
                        }
                        None => self.report(if fallback.is_empty() {
                            &message
                        } else {
                            fallback
                        }),
                        _ => (),
                    }
                } else if self.visible_generation == token {
                    if let Some(r) = &mut self.result {
                        match out {
                            Ok(text) => {
                                r.update_text(text, String::new());
                                r.busy(false);
                                self.translate();
                            }
                            Err(e) => {
                                ui::set_text(r.status, &e);
                                r.busy(false);
                            }
                        }
                    }
                }
            }
            Event::Translated(token, out) => {
                self.busy = false;
                if self.visible_generation == token {
                    if let Some(r) = &mut self.result {
                        match out {
                            Ok(text) => {
                                r.update_text(r.source.clone(), text);
                                ui::set_text(r.status, "翻译完成。");
                            }
                            Err(e) => ui::set_text(r.status, &e),
                        }
                        r.busy(false);
                    }
                }
            }
        }
    }
}

pub fn run() -> Result<(), String> {
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let mutex = CreateMutexW(ptr::null(), 0, wide("Local\\SnipText.Instance.1").as_ptr());
        if mutex.is_null() {
            return Err(std::io::Error::last_os_error().to_string());
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            let old = FindWindowW(
                wide(ui::CLASS).as_ptr(),
                wide("SnipText.Controller").as_ptr(),
            );
            if !old.is_null() {
                PostMessageW(old, ui::SHOW_SETTINGS, 0, 0);
            }
            CloseHandle(mutex);
            return Ok(());
        }
        let icon = ui::tray_icon();
        ui::register(icon, Some(proc))?;
        let hwnd = ui::window("SnipText.Controller", WS_POPUP, WS_EX_TOOLWINDOW, 0, 0)?;
        let (tx, rx) = mpsc::channel();
        let _ = EVENTS.set((tx, GetCurrentThreadId()));
        let _ = EXPLORER.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let (cfg, warning) = match config::load() {
            Ok(c) => (c, String::new()),
            Err(e) => (Config::default(), e),
        };
        let mut app = App {
            hwnd,
            icon,
            cfg,
            bindings: Bindings::new(hwnd),
            settings: None,
            result: None,
            ocr_popup: None,
            warning,
            running: true,
            busy: false,
            ocr_checking: false,
            ocr_status: String::new(),
            saving: 0,
            generation: 0,
            visible_generation: 0,
            updates: None,
            checking: false,
            installing: false,
            staged: None,
            update_status: "从受信任仓库下载正式版本，安装前校验 SHA-256。".into(),
        };
        let mut warnings = Vec::new();
        if !app.warning.is_empty() {
            warnings.push(app.warning.clone());
        }
        for (i, key) in app.cfg.keys.iter().enumerate() {
            match Chord::parse(key).and_then(|c| {
                if app.bindings.ids.contains_key(&c) {
                    Err("与另一个功能重复".into())
                } else {
                    app.bindings.add(c)
                }
            }) {
                Ok(()) => (),
                Err(_) => warnings.push(format!(
                    "{} 的 {} 无法注册，请在设置中改绑。",
                    ACTIONS[i], key
                )),
            }
        }
        app.warning = warnings.join(" ");
        if app.cfg.autostart {
            if let Err(e) = startup::configure(true) {
                app.warning.push_str(&e);
            }
        }
        if !ui::tray(hwnd, icon, NIM_ADD, None) {
            app.warning.push_str(" 托盘暂时不可用。");
        }
        if !app.warning.is_empty() {
            app.settings();
        }
        update::signal_startup_ready();
        app.check_ocr(false);
        SetTimer(hwnd, 1, 24 * 60 * 60 * 1000, None);
        app.check_updates(false);
        while app.running {
            while let Ok(event) = rx.try_recv() {
                app.handle(event);
                if !app.running {
                    break;
                }
            }
            if !app.running {
                break;
            }
            app.install_when_idle();
            let mut msg: MSG = std::mem::zeroed();
            if GetMessageW(&mut msg, ptr::null_mut(), 0, 0) <= 0 {
                break;
            }
            let in_dialog = [
                app.settings.as_ref().map(|s| s.form.hwnd),
                app.result.as_ref().map(|r| r.form.hwnd),
                app.updates.as_ref().map(|u| u.form.hwnd),
            ]
            .into_iter()
            .flatten()
            .any(|h| {
                (msg.hwnd == h || IsChild(h, msg.hwnd) != 0) && IsDialogMessageW(h, &mut msg) != 0
            });
            if !in_dialog {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        KillTimer(hwnd, 1);
        ui::tray(hwnd, icon, NIM_DELETE, None);
        drop(app);
        DestroyWindow(hwnd);
        CloseHandle(mutex);
        Ok(())
    }
}
