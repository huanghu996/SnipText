use super::*;
use crate::translate::TranslationSource;
use windows_sys::Win32::{
    System::SystemServices::{SS_ENDELLIPSIS, SS_NOPREFIX, SS_NOTIFY},
    UI::Controls::{
        InitCommonControlsEx, ICC_BAR_CLASSES, INITCOMMONCONTROLSEX, TOOLTIPS_CLASSW, TTF_IDISHWND,
        TTF_SUBCLASS, TTF_TRANSPARENT, TTM_ACTIVATE, TTM_ADDTOOLW, TTM_POP, TTM_SETMAXTIPWIDTH,
        TTM_UPDATETIPTEXTW, TTS_ALWAYSTIP, TTS_NOPREFIX, TTTOOLINFOW,
    },
};

const SOURCE_LABEL: i32 = 109;

#[derive(Default)]
pub(super) struct Attribution {
    pub label: Cell<HWND>,
    tooltip: Cell<HWND>,
    // The tooltip can retain lpszText until the next text change.
    caption: RefCell<Vec<u16>>,
}

impl Attribution {
    unsafe fn tool(&self, owner: HWND, text: *mut u16) -> TTTOOLINFOW {
        TTTOOLINFOW {
            // The V2 size works with both common-controls versions; older
            // controls reject the otherwise unused lpReserved field.
            cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS | TTF_TRANSPARENT,
            hwnd: owner,
            uId: self.label.get() as usize,
            lpszText: text,
            ..zeroed()
        }
    }

    pub unsafe fn prepare(&self, owner: HWND) -> bool {
        let instance = GetModuleHandleW(null());
        let label = CreateWindowExW(
            0,
            w!("STATIC"),
            w!(""),
            WS_CHILD | SS_NOTIFY | SS_NOPREFIX | SS_ENDELLIPSIS,
            0,
            0,
            1,
            1,
            owner,
            SOURCE_LABEL as HMENU,
            instance,
            null(),
        );
        if label.is_null() {
            return false;
        }
        self.label.set(label);
        if SetWindowSubclass(label, Some(child_proc), 1, owner as usize) == 0 {
            return false;
        }
        let common = INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES,
        };
        InitCommonControlsEx(&common);
        let tooltip = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            TOOLTIPS_CLASSW,
            null(),
            WS_POPUP | TTS_ALWAYSTIP | TTS_NOPREFIX,
            0,
            0,
            0,
            0,
            owner,
            null_mut(),
            instance,
            null(),
        );
        if tooltip.is_null() {
            return true;
        }
        let info = self.tool(owner, w!("").cast_mut());
        if SendMessageW(tooltip, TTM_ADDTOOLW, 0, &info as *const _ as LPARAM) != 0 {
            self.tooltip.set(tooltip);
        } else {
            DestroyWindow(tooltip);
        }
        true
    }

    pub fn set(&self, source: Option<&TranslationSource>) {
        let label = self.label.get();
        if label.is_null() || (source.is_none() && !self.present()) {
            return;
        }
        let text = source
            .map(|s| crate::i18n::format("来源：{0}", &[s.label()]))
            .unwrap_or_default();
        let caption = crate::config::wide(&text);
        unsafe {
            SetWindowTextW(label, caption.as_ptr());
            if !self.tooltip.get().is_null() {
                SendMessageW(self.tooltip.get(), TTM_POP, 0, 0);
                let info = self.tool(GetParent(label), caption.as_ptr().cast_mut());
                SendMessageW(
                    self.tooltip.get(),
                    TTM_UPDATETIPTEXTW,
                    0,
                    &info as *const _ as LPARAM,
                );
            }
            self.caption.replace(caption);
            if source.is_none() {
                ShowWindow(label, SW_HIDE);
            }
        }
    }

    pub fn present(&self) -> bool {
        self.caption.borrow().len() > 1
    }

    pub fn reserved(&self, dpi: u32) -> i32 {
        if self.present() {
            px(22, dpi)
        } else {
            0
        }
    }

    pub unsafe fn position(&self, rect: RECT, font: HFONT, dpi: u32) {
        let label = self.label.get();
        let (width, height) = size(rect);
        SendMessageW(label, WM_SETFONT, font as WPARAM, 0);
        SetWindowPos(
            label,
            null_mut(),
            rect.left,
            rect.top,
            width.max(1),
            height,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_SHOWWINDOW,
        );
        if self.tooltip.get().is_null() {
            return;
        }
        let dc = GetDC(label);
        if !dc.is_null() {
            let old = SelectObject(dc, font);
            let mut extent = zeroed();
            let caption = self.caption.borrow();
            GetTextExtentPoint32W(
                dc,
                caption.as_ptr(),
                (caption.len() - 1) as i32,
                &mut extent,
            );
            SelectObject(dc, old);
            ReleaseDC(label, dc);
            SendMessageW(
                self.tooltip.get(),
                TTM_SETMAXTIPWIDTH,
                0,
                px(430, dpi) as LPARAM,
            );
            SendMessageW(
                self.tooltip.get(),
                TTM_ACTIVATE,
                (extent.cx > width) as WPARAM,
                0,
            );
        }
    }

    pub unsafe fn close(&self) {
        let tip = self.tooltip.replace(null_mut());
        if !tip.is_null() && IsWindow(tip) != 0 {
            DestroyWindow(tip);
        }
        self.caption.take();
        self.label.set(null_mut());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Controls::TTM_GETTEXTW;

    #[test]
    fn clipped_and_accessible_labels_keep_the_original_service_name() {
        unsafe {
            let owner = CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                GetModuleHandleW(null()),
                null(),
            );
            assert!(!owner.is_null());
            let attribution = Attribution::default();
            assert!(attribution.prepare(owner));
            let tooltip = attribution.tooltip.get();
            assert!(!tooltip.is_null());
            let name = "API & 二号 && {0}".repeat(15);
            attribution.set(Some(&TranslationSource::Online(name.clone())));
            let mut tip_text = vec![0; attribution.caption.borrow().len() + 1];
            let mut info = attribution.tool(owner, tip_text.as_mut_ptr());
            SendMessageW(
                tooltip,
                TTM_GETTEXTW,
                tip_text.len(),
                &mut info as *mut _ as LPARAM,
            );
            let length = tip_text.iter().position(|&unit| unit == 0).unwrap();
            assert!(String::from_utf16(&tip_text[..length])
                .unwrap()
                .ends_with(&name));
            let label = attribution.label.get();
            let mut caption = vec![0; tip_text.len()];
            assert_eq!(
                GetWindowTextW(label, caption.as_mut_ptr(), caption.len() as i32) as usize,
                length
            );
            assert_eq!(&caption[..length], &tip_text[..length]);

            DestroyWindow(attribution.tooltip.replace(null_mut()));
            attribution.set(Some(&TranslationSource::Online("B".into())));
            assert!(attribution.present());
            attribution.set(None);
            assert!(!attribution.present());
            assert_eq!(GetWindowTextLengthW(label), 0);
            attribution.close();
            DestroyWindow(owner);
        }
    }
}
