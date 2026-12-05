use super::{enable, get_text, sel, set_message, set_sel, set_text, wide, Form, Surface, TextRole};
use crate::config::{self, OnlineService, ThinkingLevel};
use crate::i18n::tr;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

use super::ids::{
    ADD_SERVICE, MOVE_SERVICE_UP, SERVICE_BASE as BASE, SERVICE_HTTP_CONSENT as HTTP_CONSENT_ID,
    SERVICE_KEY as KEY, SERVICE_MODEL as MODEL, SERVICE_NAME as NAME,
    SERVICE_ONLINE_HELP as ONLINE_HELP, SERVICE_TEST_STATUS as TEST_STATUS,
    SERVICE_THINKING as THINKING_ID, REMOVE_SERVICE,
};
pub use super::ids::{MOVE_SERVICE_DOWN, SERVICE_LIST, TEST_SERVICE};

pub(super) const HTTP_CONSENT: usize = HTTP_CONSENT_ID;
pub(super) const THINKING: usize = THINKING_ID;

struct Draft {
    service: OnlineService,
    // Unvisited profiles do not read their credentials.
    key: Option<String>,
    key_edited: bool,
}

enum Entry {
    Local,
    Online(Draft),
}

fn draft_entries(
    services: &[OnlineService],
    local_position: usize,
    keys: &HashMap<String, String>,
) -> Vec<Entry> {
    let mut entries: Vec<_> = services
        .iter()
        .cloned()
        .map(|mut service| {
            let key = keys.get(&service.id).cloned();
            if !config::requires_http_consent(&service.base)
                || !grant_matches(&service.base, service.trusted_http_base.as_deref())
            {
                service.trusted_http_base = None;
            }
            Entry::Online(Draft {
                service,
                key_edited: key.is_some(),
                key,
            })
        })
        .collect();
    entries.insert(local_position.min(entries.len()), Entry::Local);
    entries
}

pub(super) struct ServiceEditor {
    window: HWND,
    list: HWND,
    name: HWND,
    base: HWND,
    model: HWND,
    key: HWND,
    thinking: HWND,
    online_labels: [HWND; 5],
    online_help: HWND,
    http_consent: HWND,
    test: HWND,
    test_status: HWND,
    local_title: HWND,
    local_help: HWND,
    remove: HWND,
    up: HWND,
    down: HWND,
    entries: Vec<Entry>,
    active: Option<usize>,
}

fn row(index: usize, name: &str) -> Vec<u16> {
    let name = name.trim();
    wide(&format!(
        "{}. {}",
        index + 1,
        if name.is_empty() {
            tr("未命名服务")
        } else {
            name
        }
    ))
}

impl ServiceEditor {
    pub unsafe fn new(form: &Form, services: &[OnlineService], local_position: usize) -> Self {
        form.title(
            "翻译服务（按顺序尝试）",
            [208, 148, 460, 27],
            TextRole::Section,
        );
        let list = form.control(
            "LISTBOX",
            "",
            SERVICE_LIST,
            WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            [208, 184, 147, 78],
            WS_EX_CLIENTEDGE,
        );
        form.button("添加", ADD_SERVICE, [208, 268, 70, 28]);
        let remove = form.button("删除", REMOVE_SERVICE, [285, 268, 70, 28]);
        let up = form.button("上移", MOVE_SERVICE_UP, [208, 301, 70, 28]);
        let down = form.button("下移", MOVE_SERVICE_DOWN, [285, 301, 70, 28]);
        let field = |label, id, y, flags| {
            (
                form.label(label, [369, y + 5, 81, 23]),
                form.edit("", id, [451, y, 217, 28], flags | ES_AUTOHSCROLL as u32),
            )
        };
        let (name_label, name) = field("名称", NAME, 184, 0);
        let (base_label, base) = field("API 地址", BASE, 214, 0);
        let (model_label, model) = field("模型", MODEL, 244, 0);
        let (key_label, key) = field("API 密钥", KEY, 274, ES_PASSWORD as u32);
        let thinking_label = form.label("模型思考", [369, 307, 81, 23]);
        let levels = ThinkingLevel::ALL
            .iter()
            .map(|level| tr(level.label()))
            .collect::<Vec<_>>();
        let thinking = form.combo(THINKING, &levels, 0, [451, 302, 217, 150]);
        let online_help = form.control(
            "STATIC",
            "支持 Chat Completions 接口。服务无需密钥时可留空。",
            ONLINE_HELP,
            windows_sys::Win32::System::SystemServices::SS_NOPREFIX as u32,
            [369, 336, 299, 44],
            0,
        );
        form.mark_hint(online_help);
        let http_consent = form.checkbox(
            "允许向此地址明文发送文字和密钥",
            HTTP_CONSENT,
            [369, 336, 299, 40],
            false,
        );
        let test = form.button("测试 API", TEST_SERVICE, [208, 334, 112, 32]);
        let test_status = form.control(
            "STATIC",
            "",
            TEST_STATUS,
            windows_sys::Win32::System::SystemServices::SS_NOPREFIX as u32,
            [334, 384, 334, 60],
            0,
        );
        let local_title = form.title("本地英译中", [369, 186, 299, 28], TextRole::Section);
        let local_help = form.hint(
            "在这台电脑上将英语译成简体中文。无需网络或密钥。默认最后尝试，也可以上移优先使用。",
            [369, 226, 299, 114],
        );
        let entries = draft_entries(services, local_position, &HashMap::new());
        let editor = Self {
            window: form.hwnd,
            list,
            name,
            base,
            model,
            key,
            thinking,
            online_labels: [
                name_label,
                base_label,
                model_label,
                key_label,
                thinking_label,
            ],
            online_help,
            http_consent,
            test,
            test_status,
            local_title,
            local_help,
            remove,
            up,
            down,
            entries,
            active: None,
        };
        editor.rebuild_list(0);
        editor.enable_controls();
        editor
    }

    pub fn stage_import(
        &mut self,
        services: &[OnlineService],
        local_position: usize,
        keys: &HashMap<String, String>,
        surface: &Surface,
    ) {
        self.invalidate_test(surface);
        // Replace the old selection without flushing its controls into the imported draft.
        self.active = None;
        self.entries = draft_entries(services, local_position, keys);
        surface.http_consent.replace(None);
        surface.loading_service.set(true);
        for field in [self.name, self.base, self.model, self.key] {
            set_text(field, "");
        }
        surface.loading_service.set(false);
        surface.key_edited.set(false);
        self.rebuild_list(0);
        self.enable_controls();
    }

    fn enable_controls(&self) {
        let active = self.selected_online();
        for field in [
            self.name,
            self.base,
            self.model,
            self.key,
            self.thinking,
            self.remove,
            self.test,
        ] {
            enable(field, active);
        }
        enable(self.up, self.active.is_some_and(|i| i > 0));
        enable(
            self.down,
            self.active.is_some_and(|i| i + 1 < self.entries.len()),
        );
    }

    fn show_details(&self, surface: &Surface) {
        let online = self.selected_online();
        unsafe {
            for control in self.online_labels.into_iter().chain([
                self.name,
                self.base,
                self.model,
                self.key,
                self.thinking,
                self.test,
                self.test_status,
            ]) {
                ShowWindow(control, if online { SW_SHOWNA } else { SW_HIDE });
            }
            for control in [self.local_title, self.local_help] {
                ShowWindow(control, if online { SW_HIDE } else { SW_SHOWNA });
            }
            update_http_option(
                self.http_consent,
                self.online_help,
                online,
                &get_text(self.base),
                surface,
            );
        }
    }

    fn selected_online(&self) -> bool {
        matches!(
            self.active.map(|index| &self.entries[index]),
            Some(Entry::Online(_))
        )
    }

    fn rebuild_list(&self, selection: usize) {
        unsafe {
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            for (i, entry) in self.entries.iter().enumerate() {
                let name = match entry {
                    Entry::Online(draft) => &draft.service.name,
                    Entry::Local => tr("本地英译中"),
                };
                SendMessageW(self.list, LB_ADDSTRING, 0, row(i, name).as_ptr() as isize);
            }
            SendMessageW(self.list, LB_SETCURSEL, selection, 0);
        }
    }

    fn flush(&mut self, surface: &Surface) {
        if let Some(Entry::Online(draft)) = self.active.and_then(|idx| self.entries.get_mut(idx)) {
            draft.service.name = get_text(self.name).trim().into();
            draft.service.base = get_text(self.base).trim().trim_end_matches('/').into();
            draft.service.trusted_http_base = (config::requires_http_consent(&draft.service.base)
                && grant_matches(
                    &draft.service.base,
                    surface.http_consent.borrow().as_deref(),
                ))
            .then(|| draft.service.base.clone());
            draft.service.model = get_text(self.model).trim().into();
            draft.service.thinking = ThinkingLevel::ALL
                .get(sel(self.thinking))
                .copied()
                .unwrap_or_default();
            draft.key = Some(get_text(self.key).trim().into());
            draft.key_edited = surface.key_edited.get();
        }
    }

    fn show(&mut self, selected: Option<usize>, surface: &Surface) -> Result<(), String> {
        self.active = selected.filter(|i| *i < self.entries.len());
        let mut result = Ok(());
        surface.loading_service.set(true);
        if let Some(Entry::Online(draft)) =
            self.active.and_then(|index| self.entries.get_mut(index))
        {
            if draft.key.is_none() {
                draft.key = Some(
                    config::read_service_key(&draft.service).unwrap_or_else(|_| {
                        result = Err("无法读取这项服务的密钥。可重新输入并保存。".into());
                        String::new()
                    }),
                );
            }
            set_text(self.name, &draft.service.name);
            set_text(self.base, &draft.service.base);
            set_text(self.model, &draft.service.model);
            set_sel(
                self.thinking,
                ThinkingLevel::ALL
                    .iter()
                    .position(|&level| level == draft.service.thinking)
                    .unwrap_or(0),
            );
            set_text(self.key, draft.key.as_deref().unwrap_or_default());
            surface.key_edited.set(draft.key_edited);
            surface
                .http_consent
                .replace(draft.service.trusted_http_base.clone());
        } else {
            for field in [self.name, self.base, self.model, self.key] {
                set_text(field, "");
            }
            surface.key_edited.set(false);
            surface.http_consent.replace(None);
        }
        surface.loading_service.set(false);
        self.enable_controls();
        self.show_details(surface);
        result
    }

    pub fn read_selection(&mut self, surface: &Surface) -> Result<(), String> {
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        let target = usize::try_from(index)
            .ok()
            .filter(|i| *i < self.entries.len());
        if self.active != target {
            self.invalidate_test(surface);
            self.flush(surface);
            self.show(target, surface)?;
        } else {
            self.show_details(surface);
        }
        Ok(())
    }

    pub fn command(&mut self, id: usize, surface: &Surface) -> Result<(), String> {
        if id == SERVICE_LIST {
            return self.read_selection(surface);
        }
        self.invalidate_test(surface);
        self.flush(surface);
        let index = self.active;
        let target = match (id, index) {
            (ADD_SERVICE, _) => {
                let service = OnlineService {
                    id: config::new_service_id(),
                    name: tr("新服务").into(),
                    base: String::new(),
                    model: String::new(),
                    thinking: Default::default(),
                    trusted_http_base: None,
                };
                let slot = if matches!(self.entries.last(), Some(Entry::Local)) {
                    self.entries.len() - 1
                } else {
                    self.entries.len()
                };
                self.entries.insert(
                    slot,
                    Entry::Online(Draft {
                        service,
                        key: Some(String::new()),
                        key_edited: false,
                    }),
                );
                slot
            }
            (REMOVE_SERVICE, Some(i)) if self.selected_online() => {
                self.entries.remove(i);
                i.min(self.entries.len() - 1)
            }
            (MOVE_SERVICE_UP, Some(i)) if i > 0 => {
                self.entries.swap(i - 1, i);
                i - 1
            }
            (MOVE_SERVICE_DOWN, Some(i)) if i + 1 < self.entries.len() => {
                self.entries.swap(i, i + 1);
                i + 1
            }
            _ => return Ok(()),
        };
        self.rebuild_list(target);
        let result = self.show(Some(target), surface);
        unsafe {
            match id {
                ADD_SERVICE => {
                    SetFocus(self.name);
                    SendMessageW(self.name, EM_SETSEL, 0, -1);
                }
                _ => {
                    SetFocus(self.list);
                }
            }
        }
        result
    }

    pub fn local_position(&self) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Entry::Local))
            .filter(|i| i + 1 < self.entries.len())
    }

    pub fn invalidate_test(&self, surface: &Surface) {
        unsafe { invalidate_test(self.window, surface) }
    }

    pub fn begin_test(
        &mut self,
        surface: &Surface,
    ) -> Option<(Arc<AtomicBool>, OnlineService, String)> {
        if surface.service_test.borrow().is_some() {
            return None;
        }
        self.flush(surface);
        let Entry::Online(draft) = self.entries.get(self.active?)? else {
            return None;
        };
        if let Err(error) = draft.service.completions_url() {
            set_message(self.test_status, &error);
            return None;
        }
        if draft.service.model.is_empty() {
            set_message(self.test_status, "请输入模型名称后再测试。");
            return None;
        }
        let token = Arc::new(AtomicBool::new(false));
        surface.service_test.replace(Some(token.clone()));
        enable(self.test, false);
        set_message(self.test_status, "正在测试…");
        Some((
            token,
            draft.service.clone(),
            draft.key.clone().unwrap_or_default(),
        ))
    }

    pub fn finish_test(
        &self,
        surface: &Surface,
        token: &Arc<AtomicBool>,
        result: Result<(), String>,
    ) {
        if !surface
            .service_test
            .borrow()
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, token))
        {
            return;
        }
        surface.service_test.take();
        enable(self.test, true);
        let message = if token.load(Ordering::Acquire) {
            ""
        } else {
            match &result {
                Ok(()) => "测试成功，服务已返回响应。",
                Err(message) => message,
            }
        };
        set_message(self.test_status, message);
    }

    pub fn values(&mut self, surface: &Surface) -> (Vec<OnlineService>, Vec<(String, String)>) {
        self.flush(surface);
        let mut services = Vec::new();
        let mut keys = Vec::new();
        for entry in &self.entries {
            if let Entry::Online(draft) = entry {
                services.push(draft.service.clone());
                if draft.key_edited {
                    keys.push((
                        draft.service.id.clone(),
                        draft.key.clone().unwrap_or_default(),
                    ));
                }
            }
        }
        (services, keys)
    }
}

unsafe fn invalidate_test(window: HWND, surface: &Surface) {
    if let Some(token) = surface.service_test.take() {
        token.store(true, Ordering::Release);
        enable(GetDlgItem(window, TEST_SERVICE as i32), true);
    }
    let status = GetDlgItem(window, TEST_STATUS as i32);
    if !status.is_null() && GetWindowTextLengthW(status) > 0 {
        set_text(status, "");
    }
}

fn grant_matches(base: &str, grant: Option<&str>) -> bool {
    grant.is_some_and(|address| {
        address.trim().trim_end_matches('/') == base.trim().trim_end_matches('/')
    })
}

unsafe fn update_http_option(check: HWND, help: HWND, online: bool, base: &str, surface: &Surface) {
    let required = online && config::requires_http_consent(base);
    let checked = required && grant_matches(base, surface.http_consent.borrow().as_deref());
    SendMessageW(check, BM_SETCHECK, checked as usize, 0);
    ShowWindow(check, if required { SW_SHOWNA } else { SW_HIDE });
    ShowWindow(
        help,
        if online && !required {
            SW_SHOWNA
        } else {
            SW_HIDE
        },
    );
}

pub(super) unsafe fn http_consent_clicked(window: HWND, surface: &Surface) {
    invalidate_test(window, surface);
    let check = GetDlgItem(window, HTTP_CONSENT as i32);
    let base = get_text(GetDlgItem(window, BASE as i32));
    let grant = (SendMessageW(check, BM_GETCHECK, 0, 0) != 0
        && config::requires_http_consent(&base))
    .then(|| base.trim().trim_end_matches('/').to_owned());
    surface.http_consent.replace(grant);
}

// Process edit notifications synchronously: an endpoint change must invalidate even
// a just-typed key before another key event, a list switch or a save can run.
pub(super) unsafe fn edit_changed(window: HWND, field: usize, surface: &Surface) {
    if surface.loading_service.get() {
        return;
    }
    if matches!(field, NAME | BASE | MODEL | KEY | THINKING) {
        invalidate_test(window, surface);
    }
    match field {
        BASE => {
            surface.loading_service.set(true);
            set_text(GetDlgItem(window, KEY as i32), "");
            surface.loading_service.set(false);
            surface.key_edited.set(false);
            let base = GetDlgItem(window, BASE as i32);
            update_http_option(
                GetDlgItem(window, HTTP_CONSENT as i32),
                GetDlgItem(window, ONLINE_HELP as i32),
                (GetWindowLongW(base, GWL_STYLE) as u32 & WS_VISIBLE) != 0,
                &get_text(base),
                surface,
            );
        }
        KEY => surface.key_edited.set(true),
        NAME => {
            let list = GetDlgItem(window, SERVICE_LIST as i32);
            let i = SendMessageW(list, LB_GETCURSEL, 0, 0);
            if let Ok(index) = usize::try_from(i) {
                let entry = row(index, &get_text(GetDlgItem(window, NAME as i32)));
                let top = SendMessageW(list, LB_GETTOPINDEX, 0, 0);
                SendMessageW(list, LB_DELETESTRING, index, 0);
                SendMessageW(list, LB_INSERTSTRING, index, entry.as_ptr() as isize);
                SendMessageW(list, LB_SETCURSEL, index, 0);
                SendMessageW(list, LB_SETTOPINDEX, top as usize, 0);
            }
        }
        _ => (),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_form() -> Form {
        static REGISTER: std::sync::Once = std::sync::Once::new();
        unsafe {
            REGISTER.call_once(|| {
                super::super::register(std::ptr::null_mut(), Some(DefWindowProcW)).unwrap()
            });
            Form::new("服务编辑回归", 700, 486).unwrap()
        }
    }

    #[test]
    fn api_test_tracks_only_the_active_online_draft_and_rejects_stale_results() {
        let profiles = ["first", "second"].map(|id| OnlineService {
            id: id.into(),
            name: id.into(),
            base: format!("https://{id}.example.test"),
            model: "fixture".into(),
            thinking: Default::default(),
            trusted_http_base: None,
        });
        let keys = HashMap::from([
            ("first".into(), "first-fixture".into()),
            ("second".into(), "second-fixture".into()),
        ]);
        let form = test_form();
        unsafe {
            let general = form.label("其他设置反馈", [0, 0, 100, 30]);
            let mut editor = ServiceEditor::new(&form, &[], 0);
            editor.stage_import(&profiles, 2, &keys, &form.surface);
            editor.read_selection(&form.surface).unwrap();
            set_text(editor.base, "https://draft.example.test");
            set_text(editor.model, "unsaved-model");
            set_text(editor.key, "unsaved-key");
            let (first, service, key) = editor.begin_test(&form.surface).unwrap();
            assert_eq!(
                (service.base.as_str(), service.model.as_str(), key.as_str()),
                ("https://draft.example.test", "unsaved-model", "unsaved-key")
            );
            assert!(editor.begin_test(&form.surface).is_none());
            assert_ne!(
                GetWindowLongW(editor.test, GWL_STYLE) as u32 & WS_DISABLED,
                0
            );
            set_text(editor.name, "新草稿");
            assert!(first.load(Ordering::Acquire));
            assert_eq!(get_text(editor.test_status), "");
            assert_eq!(
                GetWindowLongW(editor.test, GWL_STYLE) as u32 & WS_DISABLED,
                0
            );

            let (second, _, _) = editor.begin_test(&form.surface).unwrap();
            editor.finish_test(&form.surface, &first, Err("旧请求".into()));
            assert_eq!(get_text(editor.test_status), "正在测试…");
            SendMessageW(editor.list, LB_SETCURSEL, 1, 0);
            editor.read_selection(&form.surface).unwrap();
            assert!(second.load(Ordering::Acquire));
            let (current, _, current_key) = editor.begin_test(&form.surface).unwrap();
            assert_eq!(current_key, "second-fixture");
            editor.finish_test(&form.surface, &second, Ok(()));
            editor.finish_test(&form.surface, &current, Err("模拟服务繁忙".into()));
            assert_eq!(get_text(editor.test_status), "模拟服务繁忙");
            assert_eq!(get_text(general), "其他设置反馈");
            set_text(editor.model, "");
            assert!(editor.begin_test(&form.surface).is_none());
            assert!(get_text(editor.test_status).contains("模型"));
            set_text(editor.model, "fixture");
            set_text(editor.base, "http://draft.example.test");
            assert!(editor.begin_test(&form.surface).is_none());
            assert!(get_text(editor.test_status).contains("HTTP"));
            SendMessageW(editor.http_consent, BM_CLICK, 0, 0);
            let (http, _, anonymous) = editor.begin_test(&form.surface).unwrap();
            assert!(anonymous.is_empty());
            SendMessageW(editor.http_consent, BM_CLICK, 0, 0);
            assert!(http.load(Ordering::Acquire));
            set_text(editor.base, "https://draft.example.test");
            let (before_local, _, _) = editor.begin_test(&form.surface).unwrap();
            SendMessageW(editor.list, LB_SETCURSEL, 2, 0);
            editor.read_selection(&form.surface).unwrap();
            assert!(before_local.load(Ordering::Acquire));
            assert!(editor.begin_test(&form.surface).is_none());
            for h in [editor.test, editor.test_status] {
                assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & WS_VISIBLE, 0);
            }
            SendMessageW(editor.list, LB_SETCURSEL, 0, 0);
            editor.read_selection(&form.surface).unwrap();
            let (before_import, _, _) = editor.begin_test(&form.surface).unwrap();
            editor.stage_import(&profiles, 2, &keys, &form.surface);
            assert!(before_import.load(Ordering::Acquire));
            editor.read_selection(&form.surface).unwrap();
            let (complete, _, _) = editor.begin_test(&form.surface).unwrap();
            editor.finish_test(&form.surface, &complete, Ok(()));
            assert!(get_text(editor.test_status).contains("测试成功"));
            assert_eq!(get_text(general), "其他设置反馈");
            let (before_close, _, _) = editor.begin_test(&form.surface).unwrap();
            drop(form);
            assert!(before_close.load(Ordering::Acquire));
        }
    }

    #[test]
    fn thinking_is_per_service_and_changing_it_invalidates_the_running_test() {
        let form = test_form();
        unsafe {
            let mut editor = ServiceEditor::new(&form, &[], 0);
            editor.command(ADD_SERVICE, &form.surface).unwrap();
            assert_eq!(sel(editor.thinking), 0);
            set_text(editor.base, "https://one.example.test/v1");
            set_text(editor.model, "one-model");
            set_sel(editor.thinking, 1);
            let (started, s, _) = editor.begin_test(&form.surface).unwrap();
            assert_eq!(s.thinking, ThinkingLevel::Low);
            set_sel(editor.thinking, 3);
            SendMessageW(
                form.hwnd,
                WM_COMMAND,
                THINKING | ((CBN_SELCHANGE as usize) << 16),
                editor.thinking as isize,
            );
            assert!(started.load(Ordering::Acquire));
            editor.finish_test(&form.surface, &started, Ok(()));
            assert_eq!(get_text(editor.test_status), "");
            editor.command(ADD_SERVICE, &form.surface).unwrap();
            assert_eq!(sel(editor.thinking), 0);
            set_text(editor.base, "https://two.example.test/v1");
            set_text(editor.model, "two-model");
            set_sel(editor.thinking, 4);
            editor.command(MOVE_SERVICE_UP, &form.surface).unwrap();
            let services = editor.values(&form.surface).0;
            assert_eq!(
                services.iter().map(|s| s.thinking).collect::<Vec<_>>(),
                [ThinkingLevel::ServiceDefault, ThinkingLevel::High]
            );
            let keys = services
                .iter()
                .map(|s| (s.id.clone(), String::new()))
                .collect();
            editor.stage_import(&services, 2, &keys, &form.surface);
            editor.read_selection(&form.surface).unwrap();
            assert_eq!(sel(editor.thinking), 4);
            editor.command(REMOVE_SERVICE, &form.surface).unwrap();
            assert_eq!(sel(editor.thinking), 3);
            editor.command(REMOVE_SERVICE, &form.surface).unwrap();
            assert_eq!(
                GetWindowLongW(editor.thinking, GWL_STYLE) as u32 & WS_VISIBLE,
                0
            );
        }
    }

    #[test]
    fn http_consent_is_visible_only_when_needed_and_stays_bound_to_one_service_and_address() {
        let first = "http://provider.example.test/first";
        let other = "http://provider.example.test/other";
        let mut profiles = ["one", "two"].map(|id| OnlineService {
            id: id.into(),
            name: id.into(),
            base: first.into(),
            model: "sample".into(),
            thinking: Default::default(),
            trusted_http_base: None,
        });
        profiles[0].trusted_http_base = Some(format!("{first}/"));
        let imported_keys =
            HashMap::from([("one".into(), String::new()), ("two".into(), String::new())]);
        let form = test_form();
        unsafe {
            let mut editor = ServiceEditor::new(&form, &[], 0);
            editor.stage_import(&profiles, 2, &imported_keys, &form.surface);
            editor.read_selection(&form.surface).unwrap();
            let check = editor.http_consent;
            let checked = || SendMessageW(check, BM_GETCHECK, 0, 0) != 0;
            let visible = || GetWindowLongW(check, GWL_STYLE) as u32 & WS_VISIBLE != 0;
            assert!(visible() && checked());
            set_text(editor.base, &format!("{first}/"));
            assert!(checked());
            set_text(editor.base, other);
            assert!(!checked());
            assert!(editor.values(&form.surface).0[0].completions_url().is_err());

            SendMessageW(check, BM_CLICK, 0, 0);
            assert!(checked());
            let updated = editor.values(&form.surface).0;
            assert_eq!(updated[0].trusted_http_base.as_deref(), Some(other));
            assert!(updated[0].completions_url().is_ok());
            SendMessageW(editor.list, LB_SETCURSEL, 1, 0);
            editor.read_selection(&form.surface).unwrap();
            set_text(editor.base, other);
            assert!(visible() && !checked());
            SendMessageW(editor.list, LB_SETCURSEL, 2, 0);
            editor.read_selection(&form.surface).unwrap();
            assert!(!visible());
            SendMessageW(editor.list, LB_SETCURSEL, 0, 0);
            editor.read_selection(&form.surface).unwrap();
            assert!(visible() && checked());
            SendMessageW(check, BM_CLICK, 0, 0);
            assert!(editor.values(&form.surface).0[0]
                .trusted_http_base
                .is_none());
            for safe in [
                "https://provider.example.test/other",
                "http://localhost/sample",
            ] {
                set_text(editor.base, safe);
                assert!(!visible() && !checked());
            }

            profiles[0].base = other.into();
            editor.stage_import(&profiles, 0, &imported_keys, &form.surface);
            assert!(editor.values(&form.surface).0[0]
                .trusted_http_base
                .is_none());
        }
    }

    #[test]
    fn imported_keys_follow_their_services_with_the_local_entry_in_between() {
        let profiles = ["one", "two"].map(|id| OnlineService {
            id: id.into(),
            name: id.into(),
            base: format!("https://{id}.example.test"),
            model: "test".into(),
            thinking: Default::default(),
            trusted_http_base: None,
        });
        let keys = HashMap::from([
            ("two".into(), String::new()),
            ("one".into(), "example-only".into()),
        ]);
        let entries = draft_entries(&profiles, 1, &keys);
        let [Entry::Online(first), Entry::Local, Entry::Online(second)] = entries.as_slice() else {
            panic!("imported service order changed");
        };
        assert!(first.key_edited && second.key_edited);
        assert_eq!(first.key.as_deref(), Some("example-only"));
        assert_eq!(second.key.as_deref(), Some(""));
    }

    #[test]
    fn changing_the_endpoint_invalidates_the_key_before_switch_or_save() {
        unsafe {
            let form = test_form();
            let services = ["one", "two"].map(|name| OnlineService {
                id: name.into(),
                name: name.into(),
                base: format!("https://{name}.example.test/v1"),
                model: "test".into(),
                thinking: Default::default(),
                trusted_http_base: None,
            });
            let mut editor = ServiceEditor::new(&form, &services, services.len());
            for entry in &mut editor.entries {
                if let Entry::Online(draft) = entry {
                    draft.key = Some("existing-test-value".into());
                }
            }
            editor.read_selection(&form.surface).unwrap();
            assert_eq!(get_text(editor.key), "existing-test-value");
            assert!(editor.values(&form.surface).1.is_empty());

            set_text(editor.key, "typing-before-endpoint");
            set_text(editor.base, "https://replacement.example.test/v1");
            assert!(get_text(editor.key).is_empty());
            assert!(editor.values(&form.surface).1.is_empty());
            set_text(editor.key, "typing-after-endpoint");
            SendMessageW(editor.list, LB_SETCURSEL, 1, 0);
            editor.read_selection(&form.surface).unwrap();
            assert_eq!(get_text(editor.key), "existing-test-value");
            SendMessageW(editor.list, LB_SETCURSEL, 0, 0);
            editor.read_selection(&form.surface).unwrap();
            assert_eq!(get_text(editor.key), "typing-after-endpoint");
            assert_eq!(
                editor.values(&form.surface).1,
                [("one".into(), "typing-after-endpoint".into())]
            );

            set_text(editor.key, "");
            assert_eq!(
                editor.values(&form.surface).1,
                [("one".into(), String::new())]
            );
            // Local starts last, can move through the list, and cannot be removed.
            let local = services.len();
            assert_eq!(
                SendMessageW(editor.list, LB_GETCOUNT, 0, 0),
                (local + 1) as isize
            );
            SendMessageW(editor.list, LB_SETCURSEL, local, 0);
            editor.read_selection(&form.surface).unwrap();
            assert!(!editor.selected_online());
            editor.command(MOVE_SERVICE_UP, &form.surface).unwrap();
            assert_eq!(editor.local_position(), Some(1));
            editor.command(MOVE_SERVICE_UP, &form.surface).unwrap();
            assert_eq!(editor.local_position(), Some(0));
            editor.command(REMOVE_SERVICE, &form.surface).unwrap();
            assert_eq!(editor.values(&form.surface).0.len(), local);
            assert_eq!(editor.local_position(), Some(0));
            editor.command(MOVE_SERVICE_DOWN, &form.surface).unwrap();
            editor.command(MOVE_SERVICE_DOWN, &form.surface).unwrap();
            assert_eq!(editor.local_position(), None);
            editor.command(ADD_SERVICE, &form.surface).unwrap();
            assert_eq!(editor.active, Some(local));
            assert_eq!(
                SendMessageW(editor.list, LB_GETCOUNT, 0, 0),
                (local + 2) as isize
            );
        }
    }
}
