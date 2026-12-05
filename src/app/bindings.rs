//! Global Win32 hotkey registration table.
//!
//! A registration belongs to a chord rather than an action slot, so swapping
//! two actions never requires a temporary unbind.

use crate::config::Chord;
use std::collections::HashMap;
use windows_sys::Win32::{
    Foundation::HWND,
    UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT},
};

pub(super) struct Bindings {
    hwnd: HWND,
    pub(super) ids: HashMap<Chord, i32>,
    next: i32,
}

impl Bindings {
    pub(super) fn new(hwnd: HWND) -> Self {
        Self {
            hwnd,
            ids: HashMap::new(),
            next: 1,
        }
    }

    pub(super) fn add(&mut self, chord: Chord) -> Result<(), String> {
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

    pub(super) fn retain(&mut self, keep: &[Chord]) {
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
