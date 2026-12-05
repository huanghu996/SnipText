//! A keyboard hook exists only while the user is recording a shortcut.
use crate::{
    config::{wide, Chord},
    i18n::tr,
};
use std::{
    cell::RefCell,
    ptr::{null, null_mut},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

use super::ids;

const BUTTON: usize = ids::HOTKEY_BUTTON_BASE;
const EDIT: usize = ids::HOTKEY_EDIT_BASE;
const FEEDBACK: i32 = ids::FEEDBACK as i32;
const RECORD_EVENT: u32 = WM_APP + 0x375;
const TIMER: usize = 0x476;
const CHECK: usize = 1;
const UNSUPPORTED: usize = 2;
const MODIFIER_NEEDED: usize = 3;
const LOST_FOCUS: usize = 4;
const LIMIT: Duration = Duration::from_secs(15);
static NEXT: AtomicUsize = AtomicUsize::new(1);
thread_local! {static ACTIVE:RefCell<Option<Session>>=const {RefCell::new(None)};}

struct Session {
    owner: HWND,
    trigger: HWND,
    index: usize,
    token: usize,
    hook: HHOOK,
    started: Instant,
    keys: Keys,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Choice {
    Cancel,
    Chord(u32, u32),
}

struct Keys {
    // Captured presses get matching captured releases. A modifier already
    // held when recording started retains its normally delivered release.
    down: [bool; 256],
    captured: [bool; 256],
    choice: Option<Choice>,
}
impl Keys {
    fn new() -> Self {
        Self {
            down: [false; 256],
            captured: [false; 256],
            choice: None,
        }
    }
    fn modifiers(&self) -> u32 {
        [
            (MOD_CONTROL, &[VK_CONTROL, VK_LCONTROL, VK_RCONTROL][..]),
            (MOD_ALT, &[VK_MENU, VK_LMENU, VK_RMENU]),
            (MOD_SHIFT, &[VK_SHIFT, VK_LSHIFT, VK_RSHIFT]),
            (MOD_WIN, &[VK_LWIN, VK_RWIN]),
        ]
        .iter()
        .filter(|(_, keys)| keys.iter().any(|&vk| self.down[vk as usize]))
        .fold(0, |mask, (bit, _)| mask | bit)
    }

    // Return whether to consume the original event and which UI notification
    // to post. Never display or store a stream of the user's typed text.
    fn event(&mut self, vk: u32, press: bool) -> (bool, Option<usize>) {
        let i = vk as usize;
        if i >= self.down.len() {
            return (false, None);
        }
        let was_down = std::mem::replace(&mut self.down[i], press);
        if !press {
            let consumed = std::mem::replace(&mut self.captured[i], false);
            let finished =
                consumed && self.choice.is_some() && !self.captured.iter().any(|&held| held);
            return (consumed, finished.then_some(CHECK));
        }
        if was_down {
            return (self.captured[i], None);
        }
        if self.choice.is_some() {
            if !self.captured.iter().any(|&held| held) {
                return (false, None);
            }
            // Keep overlapping keys (especially Esc and Enter) away from
            // the settings dialog until the recorded gesture is released.
            self.captured[i] = true;
            if vk == VK_ESCAPE as u32 {
                self.choice = Some(Choice::Cancel);
            }
            return (true, None);
        }
        self.captured[i] = true;
        if matches!(
            vk as u16,
            VK_CONTROL
                | VK_LCONTROL
                | VK_RCONTROL
                | VK_MENU
                | VK_LMENU
                | VK_RMENU
                | VK_SHIFT
                | VK_LSHIFT
                | VK_RSHIFT
                | VK_LWIN
                | VK_RWIN
        ) {
            return (true, None);
        }
        if vk == VK_ESCAPE as u32 {
            self.choice = Some(Choice::Cancel);
            return (true, None);
        }
        let mods = self.modifiers();
        if key_name(vk).is_none() {
            return (true, Some(UNSUPPORTED));
        }
        if mods == 0 && vk != VK_SNAPSHOT as u32 && !(0x70..=0x87).contains(&vk) {
            return (true, Some(MODIFIER_NEEDED));
        }
        self.choice = Some(Choice::Chord(mods, vk));
        (true, None)
    }
}

fn key_name(vk: u32) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5a => Some(char::from_u32(vk)?.to_string()),
        0x20 => Some("Space".into()),
        0x2c => Some("PrintScreen".into()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x6f)),
        _ => None,
    }
}

fn chord_name(mods: u32, vk: u32) -> Option<String> {
    let mut text = String::new();
    for (bit, name) in [
        (MOD_CONTROL, "Ctrl+"),
        (MOD_ALT, "Alt+"),
        (MOD_SHIFT, "Shift+"),
        (MOD_WIN, "Win+"),
    ] {
        if mods & bit != 0 {
            text.push_str(name);
        }
    }
    text.push_str(&key_name(vk)?);
    (Chord::parse(&text).ok()
        == Some(Chord {
            modifiers: mods,
            key: vk,
        }))
    .then_some(text)
}

unsafe fn say(owner: HWND, msg: &str) {
    SetWindowTextW(GetDlgItem(owner, FEEDBACK), wide(tr(msg)).as_ptr());
}
unsafe fn focused(session: &Session) -> bool {
    GetForegroundWindow() == session.owner
        && GetFocus() == session.trigger
        && IsWindowVisible(session.trigger) != 0
}
fn owns(owner: HWND) -> bool {
    ACTIVE.with(|active| active.borrow().as_ref().is_some_and(|s| s.owner == owner))
}
unsafe fn end(owner: HWND) -> Option<Session> {
    if !owns(owner) {
        return None;
    }
    let session = ACTIVE.with(|active| active.borrow_mut().take())?;
    UnhookWindowsHookEx(session.hook);
    KillTimer(owner, TIMER);
    SetWindowTextW(session.trigger, wide(tr("录制")).as_ptr());
    Some(session)
}
pub(super) fn cancel(owner: HWND) {
    unsafe {
        if end(owner).is_some() {
            say(owner, "已取消录制。");
        }
    }
}
unsafe fn begin(owner: HWND, index: usize) {
    let same = ACTIVE.with(|a| {
        a.borrow()
            .as_ref()
            .is_some_and(|s| s.owner == owner && s.index == index)
    });
    cancel(owner);
    if same {
        return;
    }
    let trigger = GetDlgItem(owner, (BUTTON + index) as i32);
    SetFocus(trigger);
    let mut keys = Keys::new();
    // Snapshot only physical modifier keys, never regular text keys.
    for vk in [
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LWIN,
        VK_RWIN,
    ] {
        keys.down[vk as usize] = GetAsyncKeyState(vk as i32) < 0;
    }
    let hook = SetWindowsHookExW(
        WH_KEYBOARD_LL,
        Some(keyboard_hook),
        GetModuleHandleW(null()),
        0,
    );
    if hook.is_null() {
        say(owner, "未能录制，请手动输入快捷键。");
        return;
    }
    if SetTimer(owner, TIMER, 200, None) == 0 {
        UnhookWindowsHookEx(hook);
        say(owner, "未能录制，请手动输入快捷键。");
        return;
    }
    ACTIVE.with(|active| {
        *active.borrow_mut() = Some(Session {
            owner,
            trigger,
            index,
            token: NEXT.fetch_add(1, Ordering::Relaxed),
            hook,
            started: Instant::now(),
            keys,
        })
    });
    SetWindowTextW(trigger, wide("Esc").as_ptr());
    say(owner, "请按下并松开快捷键，按 Esc 取消。");
}

unsafe extern "system" fn keyboard_hook(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    let msg = w as u32;
    if code == HC_ACTION as i32
        && l != 0
        && matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP)
    {
        let consumed = ACTIVE.with(|active| {
            let mut state = active.borrow_mut();
            let Some(s) = state.as_mut() else {
                return false;
            };
            if !focused(s) {
                PostMessageW(s.owner, RECORD_EVENT, s.token, LOST_FOCUS as LPARAM);
                return false;
            }
            let vk = (*(l as *const KBDLLHOOKSTRUCT)).vkCode;
            let (consumed, notification) =
                s.keys.event(vk, matches!(msg, WM_KEYDOWN | WM_SYSKEYDOWN));
            if let Some(kind) = notification {
                PostMessageW(s.owner, RECORD_EVENT, s.token, kind as LPARAM);
            }
            consumed
        });
        if consumed {
            return 1;
        }
    }
    CallNextHookEx(null_mut(), code, w, l)
}

/// Route only session-specific messages. Other settings actions proceed normally.
pub(super) unsafe fn handle_message(owner: HWND, msg: u32, w: WPARAM, l: LPARAM) -> bool {
    let id = w & 0xffff;
    if msg == WM_COMMAND && (BUTTON..BUTTON + 3).contains(&id) && w >> 16 == BN_CLICKED as usize {
        begin(owner, id - BUTTON);
        return true;
    }
    if !owns(owner) {
        return false;
    }
    match msg {
        RECORD_EVENT => {
            let valid = ACTIVE.with(|a| a.borrow().as_ref().is_some_and(|s| s.token == w));
            if !valid {
                return true;
            }
            match l as usize {
                CHECK => {
                    if let Some(s) = end(owner) {
                        if let Some(Choice::Chord(mods, vk)) = s.keys.choice {
                            if let Some(text) = chord_name(mods, vk) {
                                SetWindowTextW(
                                    GetDlgItem(owner, (EDIT + s.index) as i32),
                                    wide(&text).as_ptr(),
                                );
                                say(owner, "快捷键已录制，保存后生效。");
                            }
                        } else {
                            say(owner, "已取消录制。");
                        }
                    }
                }
                UNSUPPORTED => say(
                    owner,
                    "请使用字母、数字、空格、PrintScreen 或 F1–F24。按 Esc 取消。",
                ),
                MODIFIER_NEEDED => say(owner, "字母、数字和空格需要配合 Ctrl、Alt、Shift 或 Win。"),
                LOST_FOCUS => cancel(owner),
                _ => (),
            }
            return true;
        }
        WM_TIMER if w == TIMER => {
            let (focus, expired) = ACTIVE.with(|a| {
                let session = a.borrow();
                let s = session.as_ref().unwrap();
                (focused(s), s.started.elapsed() >= LIMIT)
            });
            if expired {
                end(owner);
                say(owner, "录制已超时，可重新录制。");
            } else if !focus {
                cancel(owner);
            }
            return true;
        }
        WM_ACTIVATE if w & 0xffff == WA_INACTIVE as usize => cancel(owner),
        WM_ACTIVATEAPP if w == 0 => cancel(owner),
        WM_CLOSE | WM_DESTROY | WM_NCDESTROY => {
            end(owner);
        }
        WM_COMMAND
            if w >> 16 == BN_CLICKED as usize
                || id == super::SETTINGS_NAVIGATION
                || w >> 16 == EN_SETFOCUS as usize =>
        {
            cancel(owner)
        }
        _ => (),
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_once_swallows_its_releases_and_keeps_preexisting_modifiers_balanced() {
        let mut keys = Keys::new();
        keys.down[VK_RCONTROL as usize] = true;
        for vk in [VK_LSHIFT, VK_RSHIFT] {
            assert_eq!(keys.event(vk as _, true), (true, None));
        }
        assert_eq!(keys.event(VK_LSHIFT as _, false), (true, None));
        assert_eq!(keys.event(0x41, true), (true, None));
        assert_eq!(keys.event(0x41, true), (true, None));
        assert_eq!(keys.event(0x41, false), (true, None));
        assert_eq!(keys.event(VK_RCONTROL as _, false), (false, None));
        assert_eq!(keys.event(VK_RSHIFT as _, false), (true, Some(CHECK)));
        assert_eq!(
            keys.choice,
            Some(Choice::Chord(MOD_CONTROL | MOD_SHIFT, 0x41))
        );
    }

    #[test]
    fn unsupported_and_bare_keys_are_retryable_and_escape_discards_them() {
        let mut keys = Keys::new();
        assert_eq!(keys.event(0x41, true), (true, Some(MODIFIER_NEEDED)));
        assert_eq!(keys.event(0x41, false), (true, None));
        assert_eq!(keys.event(VK_LEFT as _, true), (true, Some(UNSUPPORTED)));
        assert_eq!(keys.event(VK_LEFT as _, false), (true, None));
        assert_eq!(keys.choice, None);
        assert_eq!(keys.event(VK_ESCAPE as _, true), (true, None));
        assert_eq!(keys.event(VK_ESCAPE as _, false), (true, Some(CHECK)));
        assert_eq!(keys.choice, Some(Choice::Cancel));
    }

    #[test]
    fn escape_can_cancel_until_the_recorded_keys_are_released() {
        let mut keys = Keys::new();
        keys.event(VK_LCONTROL as _, true);
        keys.event(0x42, true);
        keys.event(0x42, false);
        assert_eq!(keys.event(VK_ESCAPE as _, true), (true, None));
        assert_eq!(keys.event(VK_ESCAPE as _, false), (true, None));
        assert_eq!(keys.event(VK_LCONTROL as _, false), (true, Some(CHECK)));
        assert_eq!(keys.choice, Some(Choice::Cancel));
        // A separate subsequent press belongs to the normal UI.
        assert_eq!(keys.event(VK_RETURN as _, true), (false, None));
    }

    #[test]
    fn recorded_names_round_trip_through_the_existing_config_parser() {
        for (mods, vk, expected) in [
            (0, 0x2c, "PrintScreen"),
            (0, 0x87, "F24"),
            (MOD_WIN | MOD_ALT, 0x20, "Alt+Win+Space"),
            (MOD_CONTROL, 0x37, "Ctrl+7"),
            (MOD_ALT, 0x51, "Alt+Q"),
        ] {
            assert_eq!(chord_name(mods, vk).as_deref(), Some(expected));
        }
        for (mods, vk) in [(0, 0x42), (0, 0x20), (MOD_CONTROL, VK_LEFT as _)] {
            assert!(chord_name(mods, vk).is_none());
        }
    }
}
