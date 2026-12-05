use crate::{
    capture,
    config::{self, wide, Chord, Config, ACTIONS, LANGUAGES},
    ocr,
    ocr_popup::ResultPopup,
    save_image, startup, transfer, translate, ui, update,
};
use std::{
    collections::HashMap,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc, OnceLock,
    },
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
    Command(usize),
    Close(usize),
    Dpi(usize, u32, RECT),
    Explorer,
    ScheduledUpdate,
    Checked(String, bool, Result<Option<update::Staged>, String>),
    Installing(Result<(), String>),
    OcrCheckStep(String),
    OcrHealth(bool, Result<(), String>),
    ServiceTested(Arc<AtomicBool>, Result<(), String>),
    Saved(Result<(), String>),
    Recognized(u64, Option<u32>, String, Result<(String, ocr::Mode), String>),
    PopupLanguagesChanged(usize, usize),
    PopupOcrMode(usize, usize),
    ModeRecognized(u64, u64, Result<(String, ocr::Mode), String>),
    PopupClosed(usize),
    TranslationPreview(u64, Arc<AtomicBool>, String),
    TranslationPartial(u64, Arc<AtomicBool>, String, translate::TranslationSource),
    Translated(u64, Arc<AtomicBool>, Result<translate::Translation, String>),
}
static EVENTS: OnceLock<(mpsc::Sender<Event>, u32)> = OnceLock::new();
static EXPLORER: OnceLock<u32> = OnceLock::new();
const STREAM_INTERVAL: std::time::Duration = std::time::Duration::from_millis(100);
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
        crate::ocr_popup::LANGUAGE_CHANGED => send(Event::PopupLanguagesChanged(w, l as usize)),
        crate::ocr_popup::OCR_MODE_CHANGED => {
            crate::ocr_health::log(&format!("mode-switch: proc got {w} {l}"));
            send(Event::PopupOcrMode(w, l as usize))
        }
        crate::ocr_popup::POPUP_CLOSED => send(Event::PopupClosed(w)),
        ui::TRAY_MSG if l as u32 == WM_LBUTTONDBLCLK => send(Event::Settings),
        ui::TRAY_MSG if l as u32 == WM_RBUTTONUP || l as u32 == WM_CONTEXTMENU => send(Event::Tray),
        WM_COMMAND => {
            if w & 0xffff == IDCANCEL as usize {
                send(Event::Close(hwnd as usize));
            } else {
                send(Event::Command(w & 0xffff));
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
struct TranslationRequest {
    popup_token: u64,
    source: Arc<str>,
    pair: translate::LanguagePair,
    cancelled: Arc<AtomicBool>,
    preview: Option<translate::LocalPreview>,
}

struct App {
    hwnd: HWND,
    icon: HICON,
    cfg: Config,
    bindings: Bindings,
    settings: Option<ui::Settings>,
    service_test_running: bool,
    pending_service_test: Option<(Arc<AtomicBool>, config::OnlineService, String, String)>,
    result_popup: Option<(u64, ResultPopup)>,
    // The selection image behind the result popup, kept so the mode switch
    // can re-run recognition without asking for another capture.
    ocr_input: Option<(u64, capture::Crop, String)>,
    mode_busy: bool,
    mode_seq: u64,
    mode_cancel: Option<Arc<AtomicBool>>,
    pending_mode: Option<(u64, ocr::Mode)>,
    pending_translation: Option<TranslationRequest>,
    local_preview: Option<translate::LocalPreview>,
    stream_shown: Option<u64>,
    translation_workers: usize,
    warning: String,
    running: bool,
    quitting: bool,
    busy: bool,
    ocr_checking: bool,
    ocr_ready: bool,
    ocr_status: String,
    ocr_report: Vec<String>,
    saving: usize,
    generation: u64,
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
            ui::set_message(s.feedback, text);
        }
        self.notify(text);
    }
    // The background models follow the saved warm-start settings, but only
    // once the components have passed a check, and never while they are being
    // repaired or the program is being updated.
    fn sync_ocr_prewarm(&self) {
        let ready = self.ocr_ready && !self.ocr_checking && !self.installing;
        ocr::prewarm(ocr::Warm {
            language: (ready && self.cfg.warm_ocr).then(|| self.cfg.language.clone()),
            tables: ready && self.cfg.warm_tables && self.cfg.ocr_tables,
        });
    }
    fn settings(&mut self) {
        if let Some(s) = &self.settings {
            self.refresh_startup_status();
            ui::show(s.form.hwnd);
            return;
        }
        match unsafe { ui::Settings::new(&self.cfg, &self.warning) } {
            Ok(form) => {
                form.set_ocr_status(&self.ocr_status, self.ocr_checking);
                form.set_ocr_report(&self.ocr_report);
                form.set_update_status(&self.update_status, self.checking);
                self.settings = Some(form);
            }
            Err(e) => ui::error(&e),
        }
    }
    fn apply_settings(&mut self) -> Result<(), String> {
        let Some(form) = &mut self.settings else {
            return Ok(());
        };
        let (cfg, keys) = form.values(&self.cfg);
        use ui::SettingsPage::{About, Capture, Ocr, Startup, Translation};
        let hotkey_pages = [Capture, Ocr, Translation];
        let parsed = config::chords(&cfg).map_err(|(index, reason)| {
            form.select_page(hotkey_pages[index]);
            reason
        })?;
        if !cfg.toolbar_buttons.contains(&true) {
            form.select_page(Capture);
            return Err("请给截图工具条至少留一个按钮。".into());
        }
        if cfg.translation_system_prompt.chars().count() > config::MAX_TRANSLATION_PROMPT_CHARS {
            form.select_page(Translation);
            return Err(crate::i18n::format(
                "翻译提示词最多 {0} 个字符，请精简后再保存。",
                &[&config::MAX_TRANSLATION_PROMPT_CHARS.to_string()],
            ));
        }
        config::validate_services(&cfg.online_services).map_err(|error| {
            form.select_page(Translation);
            error
        })?;
        update::repo_name(&cfg.update_repo).map_err(|error| {
            form.select_page(About);
            error
        })?;
        let language_changed = self.cfg.ui_language != cfg.ui_language;
        let startup_changed = self.cfg.autostart != cfg.autostart;
        let repo_changed = self.cfg.update_repo != cfg.update_repo;
        let enable_updates = !self.cfg.auto_update && cfg.auto_update;
        let old_chords: Vec<_> = self.bindings.ids.keys().copied().collect();
        let mut unavailable = Vec::new();
        let result = (|| {
            for (i, &chord) in parsed.iter().enumerate() {
                if let Err(err) = self.bindings.add(chord) {
                    if Chord::parse(&self.cfg.keys[i]).ok() == Some(chord) {
                        unavailable.push(cfg.keys[i].clone());
                    } else {
                        form.select_page(hotkey_pages[i]);
                        return Err(format!(
                            "「{}」绑定 {} 失败，请更换组合键。{err}",
                            crate::i18n::tr(ACTIONS[i]),
                            cfg.keys[i]
                        ));
                    }
                }
            }
            let startup_change = if startup_changed {
                Some(startup::repair(cfg.autostart).map_err(|e| {
                    form.select_page(Startup);
                    e
                })?)
            } else {
                None
            };
            let saved =
                config::save_with_service_keys(&cfg, &self.cfg, &keys.into_iter().collect());
            if saved.is_err() {
                if let Some(change) = startup_change {
                    change.rollback()?;
                }
            }
            saved
        })();
        if let Err(e) = result {
            self.bindings.retain(&old_chords);
            return Err(e);
        }
        self.bindings.retain(&parsed);
        if repo_changed || self.cfg.auto_update && !cfg.auto_update {
            self.staged.take();
            self.update_status = "更新设置已保存。".into();
        }
        self.cfg = cfg;
        self.sync_ocr_prewarm();
        crate::table::configure(self.cfg.ocr_tables);
        translate::set_online_concurrency(self.cfg.online_concurrency);
        self.run_pending_translation();
        crate::i18n::apply(&self.cfg.ui_language);
        self.warning = if unavailable.is_empty() {
            String::new()
        } else {
            format!(
                "{} 正被占用。可从托盘使用对应功能，或修改快捷键。",
                unavailable.join("、")
            )
        };
        self.settings.take();
        self.notify(&format!(
            "{}{}",
            crate::i18n::tr("设置已保存。"),
            crate::i18n::message(&self.warning)
        ));
        if language_changed {
            self.settings();
            if let Some(form) = &mut self.settings {
                form.select_page(ui::SettingsPage::Language);
            }
        }
        if self.cfg.auto_update && (repo_changed || enable_updates) {
            self.check_updates(false);
        }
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
        self.cancel_local_preview();
        self.result_popup.take();
        self.pending_translation.take();
        self.cancel_mode_recognition();
        self.ocr_input = None;
        self.pending_mode = None;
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
                match save_image::choose_path(self.hwnd, self.cfg.screenshot_directory.as_deref()) {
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
        let clipboard_at_selection = (!translate).then(capture::clipboard_sequence);
        let title = if translate {
            "翻译结果"
        } else {
            "文字识别结果"
        };
        let status = if self.ocr_checking {
            "正在准备文字识别…"
        } else {
            "正在识别选区文字…"
        };
        match ResultPopup::show(
            self.hwnd,
            area,
            crate::i18n::tr(title),
            crate::i18n::tr(status),
            translate,
        ) {
            Ok(popup) => self.result_popup = Some((token, popup)),
            Err(error) if translate => {
                self.report(&error);
                return;
            }
            Err(_) => self.notify("未能显示结果窗口，识别到的文字仍会复制到剪贴板。"),
        }
        self.busy = true;
        let lang = self.cfg.language.clone();
        let timeout = std::time::Duration::from_secs(u64::from(self.cfg.ocr_timeout_secs));
        self.ocr_input = Some((token, crop.clone(), lang.clone()));
        thread::spawn(move || {
            let result = ocr::recognize(&crop, &lang, timeout, None, None);
            send(Event::Recognized(
                token,
                clipboard_at_selection,
                lang,
                result,
            ));
        });
    }
    fn active_popup(&self, token: u64) -> Option<&ResultPopup> {
        self.result_popup
            .as_ref()
            .filter(|(id, popup)| *id == token && popup.is_open())
            .map(|(_, popup)| popup)
    }
    fn translate_recognized_text(
        &mut self,
        token: u64,
        source: String,
        ocr_language: &str,
        mode: ocr::Mode,
    ) {
        let Some(popup) = self.active_popup(token) else {
            return;
        };
        popup.set_ocr_mode(mode);
        popup.set_language_pair(translate::LanguagePair::detect_for_ocr(
            &source,
            ocr_language,
        ));
        popup.set_source(Arc::from(source));
        self.request_translation(token);
    }
    fn request_translation(&mut self, token: u64) {
        let Some(popup) = self.active_popup(token) else {
            return;
        };
        let (Some(pair), Some(source)) = (popup.language_pair(), popup.source()) else {
            return;
        };
        popup.set_text(crate::i18n::tr("正在翻译…"));
        let cancelled = popup.closed_flag();
        self.cancel_local_preview();
        self.stream_shown = None;
        let preview_token = Arc::clone(&cancelled);
        self.local_preview = translate::LocalPreview::schedule(
            Arc::clone(&source),
            &self.cfg,
            pair,
            Arc::clone(&cancelled),
            move |text| send(Event::TranslationPreview(token, preview_token, text)),
        );
        self.pending_translation = Some(TranslationRequest {
            popup_token: token,
            source,
            pair,
            cancelled,
            preview: self.local_preview.clone(),
        });
        self.run_pending_translation();
    }
    fn cancel_local_preview(&mut self) {
        if let Some(preview) = self.local_preview.take() {
            preview.cancel();
        }
    }

    fn finish_ocr(&self, token: u64, expected: u32, result: Result<(String, ocr::Mode), String>) {
        let popup = self.active_popup(token);
        let text = match result {
            Ok((text, mode)) => {
                if let Some(popup) = popup {
                    popup.set_ocr_mode(mode);
                }
                text
            }
            Err(error) => {
                if let Some(popup) = popup {
                    popup.set_text(&crate::i18n::message(&error));
                } else if self.result_popup.is_none() {
                    self.report(&error);
                }
                return;
            }
        };
        // Without a result window the clipboard is the only place for the
        // text, so it is copied even when automatic copying is off.
        let copy = self.cfg.ocr_auto_copy || self.result_popup.is_none();
        let notice = if !copy {
            None
        } else {
            match capture::copy_text(&text, Some(expected)) {
                Ok(capture::ClipboardWrite::Copied) => None,
                Ok(capture::ClipboardWrite::Changed) => {
                    Some("已保留刚复制的内容。识别结果如下。")
                }
                Err(_) => Some("剪贴板正忙，文字未复制。"),
            }
        };
        if let Some(popup) = popup {
            // The clipboard warning belongs to the display, not the OCR source.
            let source: Arc<str> = text.into();
            popup.set_source(Arc::clone(&source));
            if let Some(notice) = notice {
                popup.set_text(&format!("{}\r\n\r\n{source}", crate::i18n::tr(notice)));
            } else {
                popup.set_text(&source);
            }
        } else if self.result_popup.is_none() {
            self.report(notice.unwrap_or("识别文字已复制。"));
        }
    }
    // The popup's mode switch re-runs the kept selection under one model.
    fn popup_mode_changed(&mut self, identity: usize, index: usize) {
        let Some(mode) = ocr::Mode::from_index(index) else {
            crate::ocr_health::log("mode-switch: bad index");
            return;
        };
        // The popup posts its identity, like the language change event.
        let Some((token, popup)) = self.result_popup.as_ref() else {
            crate::ocr_health::log("mode-switch: no result popup");
            return;
        };
        crate::ocr_health::log(&format!(
            "mode-switch: identity {identity} popup {} open {}",
            popup.identity(),
            popup.is_open()
        ));
        if popup.identity() != identity || !popup.is_open() {
            return;
        }
        let token = *token;
        if !self
            .ocr_input
            .as_ref()
            .is_some_and(|(input, ..)| *input == token)
        {
            crate::ocr_health::log("mode-switch: no saved crop");
            return;
        }
        if self.mode_busy {
            // The newest request wins: stop the superseded one and start the
            // new mode as soon as it has stepped down.
            crate::ocr_health::log("mode-switch: busy, superseding");
            self.cancel_mode_recognition();
            self.pending_mode = Some((token, mode));
            return;
        }
        self.start_mode_recognition(token, mode);
    }
    fn cancel_mode_recognition(&mut self) {
        if let Some(flag) = self.mode_cancel.take() {
            crate::ocr_health::log("mode-switch: cancel");
            flag.store(true, Ordering::Relaxed);
        }
    }
    fn start_mode_recognition(&mut self, token: u64, mode: ocr::Mode) {
        let Some((_, crop, lang)) = self.ocr_input.clone() else {
            crate::ocr_health::log("mode-switch: start without crop");
            return;
        };
        crate::ocr_health::log(&format!("mode-switch: start token {token} mode {mode:?}"));
        self.mode_busy = true;
        self.mode_seq = self.mode_seq.wrapping_add(1);
        let seq = self.mode_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.mode_cancel = Some(Arc::clone(&cancel));
        if let Some(popup) = self.active_popup(token) {
            popup.set_text(crate::i18n::tr("正在识别选区文字…"));
        }
        let timeout = std::time::Duration::from_secs(u64::from(self.cfg.ocr_timeout_secs));
        thread::spawn(move || {
            let result = ocr::recognize(&crop, &lang, timeout, Some(mode), Some(cancel.as_ref()));
            send(Event::ModeRecognized(token, seq, result));
        });
    }
    fn mode_recognized(&mut self, token: u64, seq: u64, out: Result<(String, ocr::Mode), String>) {
        self.mode_busy = false;
        self.mode_cancel = None;
        crate::ocr_health::log(&format!(
            "mode-switch: done seq {seq}/{} popup {} pending {} result {}",
            self.mode_seq,
            self.active_popup(token).is_some(),
            self.pending_mode.is_some(),
            match &out {
                Ok((text, mode)) => format!("{mode:?} len {}", text.chars().count()),
                Err(error) => format!("err {error}"),
            }
        ));
        // A superseded result never touches the popup; the queued mode runs next.
        if seq == self.mode_seq && self.pending_mode.is_none() && self.active_popup(token).is_some()
        {
            match out {
                Ok((text, mode)) => {
                    if let Some(popup) = self.active_popup(token) {
                        popup.set_ocr_mode(mode);
                    }
                    let translate = self
                        .result_popup
                        .as_ref()
                        .is_some_and(|(id, popup)| *id == token && popup.is_translate());
                    if translate {
                        let language = self
                            .ocr_input
                            .as_ref()
                            .filter(|(input, ..)| *input == token)
                            .map(|(_, _, lang)| lang.clone())
                            .unwrap_or_default();
                        self.translate_recognized_text(token, text, &language, mode);
                    } else if let Some(popup) = self.active_popup(token) {
                        let source: Arc<str> = text.into();
                        popup.set_source(Arc::clone(&source));
                        popup.set_text(&source);
                    }
                }
                Err(error) => {
                    if let Some(popup) = self.active_popup(token) {
                        popup.set_text(&crate::i18n::message(&error));
                    }
                }
            }
        }
        if let Some((token, mode)) = self.pending_mode.take() {
            if self.active_popup(token).is_some()
                && self
                    .ocr_input
                    .as_ref()
                    .is_some_and(|(input, ..)| *input == token)
            {
                self.start_mode_recognition(token, mode);
            }
        }
    }
    fn run_pending_translation(&mut self) {
        // The transport limits actual HTTP requests. Keep one extra worker for
        // the newest choice to wait for a slot or translate entirely offline.
        // Rapid edits replace the one pending item instead of building a backlog.
        if self.translation_workers >= self.cfg.online_concurrency as usize + 1 {
            return;
        }
        let Some(request) = self.pending_translation.take() else {
            return;
        };
        if request.cancelled.load(Ordering::Acquire) {
            return;
        }
        let cfg = self.cfg.clone();
        self.translation_workers += 1;
        thread::spawn(move || {
            let TranslationRequest {
                popup_token,
                source,
                pair,
                cancelled,
                preview,
            } = request;
            let worker_cancelled = Arc::clone(&cancelled);
            let mut last_flush = None;
            let mut on_partial = move |engine: &translate::TranslationSource, text: &str| {
                let now = std::time::Instant::now();
                let due = !last_flush.is_some_and(|last| now.duration_since(last) < STREAM_INTERVAL);
                if due && !worker_cancelled.load(Ordering::Acquire) {
                    last_flush = Some(now);
                    send(Event::TranslationPartial(
                        popup_token,
                        Arc::clone(&worker_cancelled),
                        text.to_owned(),
                        engine.clone(),
                    ));
                }
            };
            let result = translate::translate_selection(
                &source,
                &cfg,
                pair,
                &cancelled,
                preview.as_ref(),
                &mut on_partial,
            );
            send(Event::Translated(popup_token, cancelled, result));
        });
    }

    fn migrate_settings(&mut self, command: usize) -> Result<(), String> {
        let Some(form) = &mut self.settings else {
            return Ok(());
        };
        let password = form.migration_password();
        if password.is_empty() {
            return Err("请先填写迁移密码。导入时需要使用导出时的同一个密码。".into());
        }
        if command == ui::EXPORT_CONFIG {
            if let Some(path) = form.choose_export_file()? {
                transfer::export(&path, &self.cfg, &password)?;
                ui::set_message(
                    form.feedback,
                    "加密备份已保存，包含已保存的设置和翻译服务密钥。",
                );
            }
        } else if let Some(path) = form.choose_import_file()? {
            let (mut imported, keys) = transfer::import(&path, &password)?;
            let missing_folder = imported
                .screenshot_directory
                .as_ref()
                .is_some_and(|folder| !folder.is_absolute() || !folder.is_dir());
            if missing_folder {
                imported.screenshot_directory = None;
            }
            form.stage_import(&imported, &keys);
            let message = if missing_folder {
                "已读入备份。原截图目录在本机不可用，已改为「下载」。点「保存设置」生效。"
            } else {
                "已读入备份。可以切换分类核对；点「保存设置」会替换本机配置，点「取消」放弃。"
            };
            ui::set_message(form.feedback, message);
        }
        Ok(())
    }
    fn run_next_service_test(&mut self) {
        if self.service_test_running {
            return;
        }
        // A slow request may still be finishing after its settings were edited.
        // Keep only the newest pending test, and use a single worker at a time.
        if let Some((cancelled, service, key, prompt)) = self.pending_service_test.take() {
            if cancelled.load(Ordering::Acquire) {
                return;
            }
            self.service_test_running = true;
            thread::spawn(move || {
                let result = translate::test_service(&service, key, &prompt, &cancelled);
                send(Event::ServiceTested(cancelled, result));
            });
        }
    }
    fn command(&mut self, id: usize) {
        if self.installing {
            return;
        }
        match id {
            ui::EXPORT_CONFIG | ui::IMPORT_CONFIG => {
                if let Err(error) = self.migrate_settings(id) {
                    if let Some(s) = &self.settings {
                        ui::set_message(s.feedback, &error);
                    }
                }
            }
            ui::OPEN_AUTHOR | ui::OPEN_PROJECT | ui::OPEN_LICENSES => {
                if let Some(s) = &self.settings {
                    if let Err(error) = s.open_about_link(id) {
                        ui::set_message(s.feedback, &error);
                    }
                }
            }
            ui::SAVE => {
                if let Err(e) = self.apply_settings() {
                    self.refresh_startup_status();
                    if let Some(s) = &self.settings {
                        ui::set_message(s.feedback, &e);
                    }
                }
            }
            ui::CHOOSE_SCREENSHOT_DIRECTORY => {
                if let Some(s) = &mut self.settings {
                    if let Err(error) = s.choose_screenshot_directory() {
                        ui::set_message(s.feedback, &error);
                    }
                }
            }
            ui::RESET_SCREENSHOT_DIRECTORY => {
                if let Some(s) = &mut self.settings {
                    s.reset_screenshot_directory();
                }
            }
            ui::SETTINGS_NAVIGATION => {
                if let Some(s) = &mut self.settings {
                    s.navigation_changed();
                }
                self.refresh_startup_status();
            }
            ui::REPAIR_STARTUP => self.repair_startup(),
            ui::TEST_SERVICE => {
                if let Some(test) = self
                    .settings
                    .as_mut()
                    .and_then(ui::Settings::begin_service_test)
                {
                    self.pending_service_test = Some(test);
                    self.run_next_service_test();
                }
            }
            ui::SERVICE_LIST..=ui::MOVE_SERVICE_DOWN => {
                if let Some(s) = &mut self.settings {
                    if let Err(error) = s.service_command(id) {
                        ui::set_message(s.feedback, &error);
                    }
                }
            }
            ui::OCR_TABLES => {
                if let Some(s) = &self.settings {
                    s.sync_warm_options();
                }
            }
            ui::MENU_REPAIR_OCR => self.check_ocr(true),
            ui::CHECK_UPDATES => {
                if let Some(s) = &self.settings {
                    if s.update_repo() != self.cfg.update_repo {
                        s.set_update_status(
                            "换了更新仓库，请先保存设置，再检查更新。",
                            self.checking,
                        );
                    } else {
                        self.check_updates(true);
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
            ui::MENU_EXIT => self.request_exit(),
            ui::MENU_UPDATES => self.show_updates(),
            ui::MENU_REPAIR_OCR => {
                self.settings();
                if let Some(form) = &mut self.settings {
                    form.select_page(ui::SettingsPage::Ocr);
                }
                self.check_ocr(true);
            }
            n if (ui::MENU_ACTION..ui::MENU_ACTION + 3).contains(&n) => {
                self.action(n - ui::MENU_ACTION)
            }
            n if (ui::MENU_LANG..ui::MENU_LANG + LANGUAGES.len()).contains(&n) => {
                let mut cfg = self.cfg.clone();
                cfg.language = LANGUAGES[n - ui::MENU_LANG].0.into();
                match config::save(&cfg) {
                    Ok(()) => {
                        self.cfg = cfg;
                        self.sync_ocr_prewarm();
                    }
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
        self.sync_ocr_prewarm();
        self.ocr_status = "正在检查文字识别组件…".into();
        self.ocr_report.clear();
        self.ocr_report.push(self.ocr_status.clone());
        if let Some(s) = &self.settings {
            s.set_ocr_status(&self.ocr_status, true);
            s.set_ocr_report(&self.ocr_report);
        }
        thread::spawn(move || {
            let result = ocr::prepare(manual, &mut |step| send(Event::OcrCheckStep(step.into())));
            send(Event::OcrHealth(manual, result));
        });
    }
    fn update_status(&mut self, text: &str) {
        self.update_status = text.to_string();
        if let Some(s) = &self.settings {
            s.set_update_status(text, self.checking);
        }
    }
    fn refresh_startup_status(&self) {
        if let Some(form) = self.settings.as_ref().filter(|s| s.on_startup_page()) {
            match startup::status() {
                Ok(state) => form.set_startup_status(
                    state.message(self.cfg.autostart),
                    state.repair_available(self.cfg.autostart),
                ),
                Err(error) => form.set_startup_status(&error, false),
            }
        }
    }
    fn repair_startup(&self) {
        let Some(form) = self.settings.as_ref().filter(|s| s.on_startup_page()) else {
            return;
        };
        if form.startup_enabled() != self.cfg.autostart {
            ui::set_message(form.feedback, "请先保存开机启动设置，再修复启动项。");
            return;
        }
        match startup::repair(self.cfg.autostart) {
            Ok(_) => ui::set_message(form.feedback, "启动项已按当前设置修复。"),
            Err(error) => ui::set_message(form.feedback, &error),
        }
        self.refresh_startup_status();
    }
    fn show_updates(&mut self) {
        self.settings();
        if let Some(s) = &mut self.settings {
            s.select_page(ui::SettingsPage::About);
        }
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
    fn request_exit(&mut self) {
        if self.saving == 0 {
            self.running = false;
        } else if !self.quitting {
            self.quitting = true;
            self.notify("截图正在保存，保存完成后将退出。");
        }
    }
    fn install_when_idle(&mut self) {
        if self.busy
            || self.translation_workers != 0
            || self.service_test_running
            || self.ocr_checking
            || self.saving > 0
            || self.installing
            || self.settings.is_some()
            || self.result_popup.as_ref().is_some_and(|(_, p)| p.is_open())
        {
            return;
        }
        if let Some(staged) = self.staged.take() {
            self.installing = true;
            self.sync_ocr_prewarm();
            self.notify("正在安装已校验的更新，完成后将自动重新启动。");
            thread::spawn(move || send(Event::Installing(update::install(staged))));
        }
    }
    fn handle(&mut self, event: Event) {
        if self.installing && !matches!(event, Event::Installing(_))
            || self.quitting && !matches!(event, Event::Saved(_))
        {
            return;
        }
        match event {
            Event::OcrCheckStep(step) => {
                self.ocr_report.push(step);
                if let Some(form) = &self.settings {
                    form.set_ocr_report(&self.ocr_report);
                }
            }
            Event::ServiceTested(token, result) => {
                self.service_test_running = false;
                if let Some(form) = &mut self.settings {
                    form.finish_service_test(&token, result);
                }
                self.run_next_service_test();
            }
            Event::Hotkey(id) => {
                if let Some(i) = self.cfg.keys.iter().position(|k| {
                    Chord::parse(k).ok().and_then(|c| self.bindings.ids.get(&c)) == Some(&id)
                }) {
                    self.action(i);
                }
            }
            Event::Tray => self.tray_menu(),
            Event::Settings => self.settings(),
            Event::Command(id) => self.command(id),
            Event::Explorer => unsafe {
                ui::tray(self.hwnd, self.icon, NIM_ADD, None);
            },
            Event::ScheduledUpdate => self.check_updates(false),
            Event::OcrHealth(manual, result) => {
                self.ocr_checking = false;
                self.ocr_ready = result.is_ok();
                self.sync_ocr_prewarm();
                self.ocr_status = result
                    .as_ref()
                    .err()
                    .cloned()
                    .unwrap_or_else(|| "文字识别已就绪。".into());
                if result.is_err() && self.ocr_report.last() != Some(&self.ocr_status) {
                    self.ocr_report.push(self.ocr_status.clone());
                }
                if let Some(s) = &self.settings {
                    s.set_ocr_status(&self.ocr_status, false);
                    s.set_ocr_report(&self.ocr_report);
                }
                match result {
                    Ok(()) if manual => self.notify("文字识别已就绪。现在可以框选图片里的文字了。"),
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
                if self.quitting && self.saving == 0 {
                    self.running = false;
                }
            }
            Event::Dpi(hwnd, dpi, rect) => {
                if let Some(s) = self
                    .settings
                    .as_mut()
                    .filter(|s| s.form.hwnd as usize == hwnd)
                {
                    unsafe {
                        s.form.rescale(dpi, rect);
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
                    self.sync_ocr_prewarm();
                    self.update_status(&e);
                    self.report(&e);
                }
            },
            Event::Close(w) => {
                if w == self.hwnd as usize {
                    self.request_exit();
                }
                if self
                    .settings
                    .as_ref()
                    .is_some_and(|s| s.form.hwnd as usize == w)
                {
                    self.settings.take();
                }
            }
            Event::Recognized(token, clipboard_at_selection, language, out) => {
                self.busy = false;
                if let Some(expected) = clipboard_at_selection {
                    self.finish_ocr(token, expected, out);
                } else {
                    match out {
                        Ok((source, mode)) => {
                            self.translate_recognized_text(token, source, &language, mode)
                        }
                        Err(error) => {
                            if let Some(popup) = self.active_popup(token) {
                                popup.set_text(&crate::i18n::message(&error));
                            }
                        }
                    }
                }
            }
            Event::PopupOcrMode(identity, index) => self.popup_mode_changed(identity, index),
            Event::ModeRecognized(token, seq, out) => self.mode_recognized(token, seq, out),
            Event::PopupLanguagesChanged(identity, revision) => {
                if let Some((token, popup)) = &self.result_popup {
                    if popup.identity() == identity && popup.language_revision() == revision {
                        self.request_translation(*token);
                    }
                }
            }
            Event::PopupClosed(identity) => {
                if self
                    .result_popup
                    .as_ref()
                    .is_some_and(|(_, popup)| popup.identity() == identity)
                {
                    self.cancel_local_preview();
                    self.pending_translation.take();
                    self.cancel_mode_recognition();
                    self.ocr_input = None;
                    self.pending_mode = None;
                }
            }
            Event::TranslationPreview(token, cancelled, text) => {
                if self.local_preview.is_some() && !cancelled.load(Ordering::Acquire) {
                    if let Some(popup) = self.active_popup(token) {
                        if Arc::ptr_eq(&cancelled, &popup.closed_flag()) {
                            popup.set_local_preview(text);
                        }
                    }
                }
            }
            Event::TranslationPartial(token, cancelled, text, source) => {
                if !cancelled.load(Ordering::Acquire) {
                    if let Some(popup) = self.active_popup(token) {
                        if Arc::ptr_eq(&cancelled, &popup.closed_flag()) {
                            popup.set_translation(text, source);
                            self.cancel_local_preview();
                            self.stream_shown = Some(token);
                        }
                    }
                }
            }
            Event::Translated(token, cancelled, out) => {
                self.translation_workers -= 1;
                let streamed = self.stream_shown == Some(token);
                if streamed {
                    self.stream_shown = None;
                }
                if !cancelled.load(Ordering::Acquire) {
                    if let Some(popup) = self.active_popup(token) {
                        match out {
                            Ok(translation) => {
                                popup.set_translation(translation.text, translation.source);
                            }
                            Err(_) if streamed => {}
                            Err(error) => {
                                popup.set_text(&crate::i18n::message(&error));
                            }
                        }
                        self.cancel_local_preview();
                    }
                }
                self.run_pending_translation();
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
        let (cfg, first_launch, warning) = match config::load() {
            Ok((cfg, fresh)) => (cfg, fresh, String::new()),
            Err(e) => (Config::default(), false, e),
        };
        crate::i18n::apply(&cfg.ui_language);
        crate::table::configure(cfg.ocr_tables);
        translate::set_online_concurrency(cfg.online_concurrency);
        let mut app = App {
            hwnd,
            icon,
            cfg,
            bindings: Bindings::new(hwnd),
            settings: None,
            service_test_running: false,
            pending_service_test: None,
            result_popup: None,
            ocr_input: None,
            mode_busy: false,
            mode_seq: 0,
            mode_cancel: None,
            pending_mode: None,
            pending_translation: None,
            local_preview: None,
            stream_shown: None,
            translation_workers: 0,
            warning,
            running: true,
            quitting: false,
            busy: false,
            ocr_checking: false,
            ocr_ready: false,
            ocr_status: String::new(),
            ocr_report: Vec::new(),
            saving: 0,
            generation: 0,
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
                    crate::i18n::tr(ACTIONS[i]),
                    key
                )),
            }
        }
        app.warning = warnings
            .iter()
            .map(|w| crate::i18n::message(w))
            .collect::<Vec<_>>()
            .join(" ");
        if first_launch && app.cfg.autostart {
            if let Err(e) = startup::initialize_new_profile() {
                app.warning.push_str(&crate::i18n::message(&e));
            }
        }
        if !ui::tray(hwnd, icon, NIM_ADD, None) {
            app.warning.push(' ');
            app.warning.push_str(crate::i18n::tr("托盘暂时不可用。"));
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
            let in_dialog = app.settings.as_ref().is_some_and(|s| {
                let h = s.form.hwnd;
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
