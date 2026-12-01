use super::{
    enable, get_text, set_text, wide, Form, Surface, TextRole, APPLY_ZHIPU, GET_ZHIPU_KEY,
};
use crate::config::{self, OnlineService, ZHIPU_BASE, ZHIPU_MODEL};
use windows_sys::Win32::{
    Foundation::HWND,
    UI::{Controls::EM_SETSEL, Input::KeyboardAndMouse::SetFocus, WindowsAndMessaging::*},
};

pub const SERVICE_LIST: usize = 515;
const ADD_SERVICE: usize = 516;
const REMOVE_SERVICE: usize = 517;
const MOVE_SERVICE_UP: usize = 518;
pub const MOVE_SERVICE_DOWN: usize = 519;
const NAME: usize = 246;
const BASE: usize = 215;
const MODEL: usize = 216;
const KEY: usize = 217;

struct Draft {
    service: OnlineService,
    // Unvisited profiles do not read their credentials.
    key: Option<String>,
    key_edited: bool,
}

pub(super) struct ServiceEditor {
    list: HWND,
    name: HWND,
    base: HWND,
    model: HWND,
    key: HWND,
    add: HWND,
    remove: HWND,
    up: HWND,
    down: HWND,
    drafts: Vec<Draft>,
    active: Option<usize>,
}

fn row(index: usize, name: &str) -> Vec<u16> {
    let name = name.trim();
    wide(&format!(
        "{}. {}",
        index + 1,
        if name.is_empty() {
            "未命名服务"
        } else {
            name
        }
    ))
}

impl ServiceEditor {
    pub unsafe fn new(form: &Form, entries: &[OnlineService]) -> Self {
        form.title(
            "在线服务（按顺序尝试）",
            [208, 148, 460, 27],
            TextRole::Section,
        );
        let list = form.control(
            "LISTBOX",
            "",
            SERVICE_LIST,
            WS_TABSTOP | WS_VSCROLL | (LBS_NOTIFY | LBS_NOINTEGRALHEIGHT) as u32,
            [208, 190, 147, 106],
            WS_EX_CLIENTEDGE,
        );
        let add = form.button("添加", ADD_SERVICE, [208, 306, 70, 28]);
        let remove = form.button("删除", REMOVE_SERVICE, [285, 306, 70, 28]);
        let up = form.button("上移", MOVE_SERVICE_UP, [208, 343, 70, 28]);
        let down = form.button("下移", MOVE_SERVICE_DOWN, [285, 343, 70, 28]);
        let field = |label, id, y, flags| {
            form.label(label, [369, y + 5, 69, 23]);
            form.edit("", id, [439, y, 229, 28], flags | ES_AUTOHSCROLL as u32)
        };
        let name = field("名称", NAME, 190, 0);
        let base = field("API 地址", BASE, 228, 0);
        let model = field("模型", MODEL, 266, 0);
        let key = field("API 密钥", KEY, 304, ES_PASSWORD as u32);
        form.button("添加智谱预设", APPLY_ZHIPU, [369, 343, 144, 30]);
        form.button("获取智谱密钥…", GET_ZHIPU_KEY, [523, 343, 145, 30]);
        let drafts = entries
            .iter()
            .cloned()
            .map(|service| Draft {
                service,
                key: None,
                key_edited: false,
            })
            .collect();
        let editor = Self {
            list,
            name,
            base,
            model,
            key,
            add,
            remove,
            up,
            down,
            drafts,
            active: None,
        };
        editor.rebuild_list((!entries.is_empty()).then_some(0));
        editor.enable_controls();
        editor
    }

    fn enable_controls(&self) {
        let active = self.active.is_some();
        for field in [self.name, self.base, self.model, self.key, self.remove] {
            enable(field, active);
        }
        enable(self.up, self.active.is_some_and(|i| i > 0));
        enable(
            self.down,
            self.active.is_some_and(|i| i + 1 < self.drafts.len()),
        );
    }

    fn rebuild_list(&self, selection: Option<usize>) {
        unsafe {
            SendMessageW(self.list, LB_RESETCONTENT, 0, 0);
            for (i, draft) in self.drafts.iter().enumerate() {
                SendMessageW(
                    self.list,
                    LB_ADDSTRING,
                    0,
                    row(i, &draft.service.name).as_ptr() as isize,
                );
            }
            if let Some(index) = selection {
                SendMessageW(self.list, LB_SETCURSEL, index, 0);
            }
        }
    }

    fn flush(&mut self, surface: &Surface) {
        if let Some(draft) = self.active.and_then(|idx| self.drafts.get_mut(idx)) {
            draft.service.name = get_text(self.name).trim().into();
            draft.service.base = get_text(self.base).trim().trim_end_matches('/').into();
            draft.service.model = get_text(self.model).trim().into();
            draft.key = Some(get_text(self.key).trim().into());
            draft.key_edited = surface.key_edited.get();
        }
    }

    fn show(&mut self, selected: Option<usize>, surface: &Surface) -> Result<(), String> {
        self.active = selected.filter(|i| *i < self.drafts.len());
        let mut result = Ok(());
        surface.loading_service.set(true);
        if let Some(draft) = self.active.and_then(|index| self.drafts.get_mut(index)) {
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
            set_text(self.key, draft.key.as_deref().unwrap_or_default());
            surface.key_edited.set(draft.key_edited);
        } else {
            for field in [self.name, self.base, self.model, self.key] {
                set_text(field, "");
            }
            surface.key_edited.set(false);
        }
        surface.loading_service.set(false);
        self.enable_controls();
        result
    }

    pub fn read_selection(&mut self, surface: &Surface) -> Result<(), String> {
        let index = unsafe { SendMessageW(self.list, LB_GETCURSEL, 0, 0) };
        let target = usize::try_from(index)
            .ok()
            .filter(|i| *i < self.drafts.len());
        if self.active != target {
            self.flush(surface);
            self.show(target, surface)?;
        }
        Ok(())
    }

    pub fn command(&mut self, id: usize, surface: &Surface) -> Result<(), String> {
        if id == SERVICE_LIST {
            return self.read_selection(surface);
        }
        self.flush(surface);
        let index = self.active;
        let target = match (id, index) {
            (ADD_SERVICE | APPLY_ZHIPU, _) => {
                let (name, base, model) = if id == APPLY_ZHIPU {
                    ("智谱免费模型", ZHIPU_BASE, ZHIPU_MODEL)
                } else {
                    ("新服务", "", "")
                };
                let service = OnlineService {
                    id: config::new_service_id(),
                    name: name.into(),
                    base: base.into(),
                    model: model.into(),
                };
                self.drafts.push(Draft {
                    service,
                    key: Some(String::new()),
                    key_edited: false,
                });
                Some(self.drafts.len() - 1)
            }
            (REMOVE_SERVICE, Some(i)) => {
                self.drafts.remove(i);
                self.drafts.len().checked_sub(1).map(|last| i.min(last))
            }
            (MOVE_SERVICE_UP, Some(i)) if i > 0 => {
                self.drafts.swap(i - 1, i);
                Some(i - 1)
            }
            (MOVE_SERVICE_DOWN, Some(i)) if i + 1 < self.drafts.len() => {
                self.drafts.swap(i, i + 1);
                Some(i + 1)
            }
            _ => return Ok(()),
        };
        self.rebuild_list(target);
        let result = self.show(target, surface);
        unsafe {
            match id {
                ADD_SERVICE => {
                    SetFocus(self.name);
                    SendMessageW(self.name, EM_SETSEL, 0, -1);
                }
                APPLY_ZHIPU => {
                    SetFocus(self.key);
                }
                _ => {
                    SetFocus(if target.is_some() {
                        self.list
                    } else {
                        self.add
                    });
                }
            }
        }
        result
    }

    pub fn values(&mut self, surface: &Surface) -> (Vec<OnlineService>, Vec<(String, String)>) {
        self.flush(surface);
        let services = self
            .drafts
            .iter()
            .map(|draft| draft.service.clone())
            .collect();
        let keys = self
            .drafts
            .iter()
            .filter(|draft| draft.key_edited)
            .map(|draft| {
                (
                    draft.service.id.clone(),
                    draft.key.clone().unwrap_or_default(),
                )
            })
            .collect();
        (services, keys)
    }
}

// Process edit notifications synchronously: an endpoint change must invalidate even
// a just-typed key before another key event, a list switch or a save can run.
pub(super) unsafe fn edit_changed(window: HWND, field: usize, surface: &Surface) {
    if surface.loading_service.get() {
        return;
    }
    match field {
        BASE => {
            surface.loading_service.set(true);
            set_text(GetDlgItem(window, KEY as i32), "");
            surface.loading_service.set(false);
            surface.key_edited.set(false);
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

    #[test]
    fn changing_the_endpoint_invalidates_the_key_before_switch_or_save() {
        unsafe {
            super::super::register(std::ptr::null_mut(), Some(DefWindowProcW)).unwrap();
            let form = Form::new("服务编辑回归", 700, 486).unwrap();
            let services = ["one", "two"].map(|name| OnlineService {
                id: name.into(),
                name: name.into(),
                base: format!("https://{name}.example.test/v1"),
                model: "test".into(),
            });
            let mut editor = ServiceEditor::new(&form, &services);
            for draft in &mut editor.drafts {
                draft.key = Some("existing-test-value".into());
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
        }
    }
}
