use super::appearance::{Appearance, TextRole};
use super::{SettingsPage, SETTINGS_NAVIGATION};
use std::{
    cell::{Cell, RefCell},
    mem, ptr,
    sync::{atomic::AtomicBool, Arc},
};
use windows_sys::Win32::{
    Foundation::*,
    Graphics::Gdi::*,
    UI::{
        Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, WM_MOUSELEAVE},
        Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT},
        Shell::*,
        WindowsAndMessaging::*,
    },
};

pub(super) struct Child {
    pub hwnd: HWND,
    pub rect: [i32; 4],
    pub role: TextRole,
    pub page: Option<SettingsPage>,
    push: Option<bool>,
    hot: Cell<bool>,
}

impl Child {
    pub fn new(hwnd: HWND, rect: [i32; 4], role: TextRole, page: Option<SettingsPage>) -> Self {
        Self {
            hwnd,
            rect,
            role,
            page,
            push: None,
            hot: Cell::new(false),
        }
    }
}

pub(super) struct Surface {
    style: RefCell<Appearance>,
    dpi: Cell<u32>,
    nav_hot: Cell<Option<u32>>,
    pub loading_service: Cell<bool>,
    pub key_edited: Cell<bool>,
    pub http_consent: RefCell<Option<String>>,
    pub service_test: RefCell<Option<Arc<AtomicBool>>>,
    pub children: RefCell<Vec<Child>>,
}

impl Surface {
    pub fn new() -> Self {
        Self {
            style: RefCell::new(Appearance::new(96)),
            dpi: Cell::new(96),
            nav_hot: Cell::new(None),
            loading_service: Cell::new(false),
            key_edited: Cell::new(false),
            http_consent: RefCell::new(None),
            service_test: RefCell::new(None),
            children: RefCell::new(Vec::new()),
        }
    }

    pub unsafe fn attach(&self, hwnd: HWND) -> Result<(), String> {
        // Form holds this Surface in a Box until after DestroyWindow.
        if SetWindowSubclass(
            hwnd,
            Some(settings_surface_proc),
            1,
            self as *const Self as usize,
        ) == 0
        {
            return Err("设置窗口未能创建，请重新打开设置。".into());
        }
        Ok(())
    }

    pub unsafe fn add(&self, child: Child) {
        let font = self.style.borrow().font(child.role);
        SendMessageW(child.hwnd, WM_SETFONT, font as usize, 0);
        self.children.borrow_mut().push(child);
    }

    pub unsafe fn set_role(&self, hwnd: HWND, role: TextRole) {
        if let Some(child) = self
            .children
            .borrow_mut()
            .iter_mut()
            .find(|child| child.hwnd == hwnd)
        {
            child.role = role;
        }
        let font = self.style.borrow().font(role);
        SendMessageW(hwnd, WM_SETFONT, font as usize, 0);
    }

    pub fn caption_color(&self) -> Option<COLORREF> {
        self.style.borrow().caption_color()
    }

    pub unsafe fn mark_push(&self, hwnd: HWND, primary: bool) {
        if let Some(child) = self
            .children
            .borrow_mut()
            .iter_mut()
            .find(|child| child.hwnd == hwnd)
        {
            child.push = Some(primary);
        }
        SetWindowSubclass(
            hwnd,
            Some(push_button_proc),
            1,
            self as *const Self as usize,
        );
    }

    pub unsafe fn attach_nav(&self, hwnd: HWND) {
        SetWindowSubclass(
            hwnd,
            Some(nav_list_proc),
            1,
            self as *const Self as usize,
        );
    }

    pub unsafe fn refresh(&self, hwnd: HWND, dpi: u32) {
        self.dpi.set(dpi);
        let old = self.style.replace(Appearance::new(dpi));
        if let Some(color) = self.caption_color() {
            super::set_caption_color(hwnd, color);
        }
        for child in self.children.borrow().iter() {
            let font = self.style.borrow().font(child.role);
            SendMessageW(child.hwnd, WM_SETFONT, font as usize, 0);
        }
        let navigation = GetDlgItem(hwnd, SETTINGS_NAVIGATION as i32);
        if !navigation.is_null() {
            let height = self.style.borrow().nav_height();
            SendMessageW(navigation, LB_SETITEMHEIGHT, 0, height as isize);
        }
        drop(old);
        RedrawWindow(
            hwnd,
            ptr::null(),
            ptr::null_mut(),
            RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN,
        );
    }
}

unsafe extern "system" fn settings_surface_proc(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let surface = &*(data as *const Surface);
    if super::hotkey_recorder::handle_message(hwnd, message, w, l) {
        return 0;
    }
    match message {
        WM_COMMAND
            if (w >> 16) as u32 == EN_CHANGE
                || (w & 0xffff == super::services::THINKING
                    && (w >> 16) as u32 == CBN_SELCHANGE) =>
        {
            super::services::edit_changed(hwnd, w & 0xffff, surface);
        }
        WM_COMMAND
            if w & 0xffff == super::services::HTTP_CONSENT && (w >> 16) as u32 == BN_CLICKED =>
        {
            super::services::http_consent_clicked(hwnd, surface);
        }
        WM_ERASEBKGND => {
            let mut client = mem::zeroed();
            GetClientRect(hwnd, &mut client);
            let sidebar = 176 * surface.dpi.get() as i32 / 96;
            surface
                .style
                .borrow()
                .paint_background(w as HDC, client, sidebar);
            let top = super::SETTINGS_FOOTER_TOP * surface.dpi.get() as i32 / 96;
            let thickness = surface.dpi.get().div_ceil(96).max(1) as i32;
            let rule = RECT {
                left: sidebar,
                top,
                right: client.right,
                bottom: top + thickness,
            };
            surface.style.borrow().paint_rule(w as HDC, rule);
            return 1;
        }
        WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
            let role = surface
                .children
                .borrow()
                .iter()
                .find(|child| child.hwnd == l as HWND)
                .map_or(TextRole::Body, |child| child.role);
            return surface.style.borrow().color_static(w as HDC, role) as LRESULT;
        }
        WM_CTLCOLORLISTBOX if GetDlgCtrlID(l as HWND) == SETTINGS_NAVIGATION as i32 => {
            return surface.style.borrow().sidebar_brush() as LRESULT;
        }
        WM_MEASUREITEM if w == SETTINGS_NAVIGATION && l != 0 => {
            (*(l as *mut MEASUREITEMSTRUCT)).itemHeight =
                surface.style.borrow().nav_height() as u32;
            return 1;
        }
        WM_DRAWITEM if l != 0 => {
            let item = &*(l as *const DRAWITEMSTRUCT);
            if w == SETTINGS_NAVIGATION {
                let hot = surface.nav_hot.get() == Some(item.itemID);
                if surface.style.borrow().draw_navigation(item, hot) {
                    return 1;
                }
            } else {
                let button = surface
                    .children
                    .borrow()
                    .iter()
                    .find(|child| child.hwnd == item.hwndItem)
                    .and_then(|child| child.push.map(|primary| (primary, child.hot.get())));
                if let Some((primary, hot)) = button {
                    if surface.style.borrow().draw_button(item, primary, hot) {
                        return 1;
                    }
                }
            }
        }
        WM_THEMECHANGED | WM_SYSCOLORCHANGE | WM_SETTINGCHANGE => {
            let result = DefSubclassProc(hwnd, message, w, l);
            surface.refresh(hwnd, surface.dpi.get());
            return result;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(settings_surface_proc), id);
        }
        _ => (),
    }
    DefSubclassProc(hwnd, message, w, l)
}

unsafe extern "system" fn push_button_proc(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let surface = &*(data as *const Surface);
    match message {
        WM_MOUSEMOVE => {
            if let Some(child) = surface
                .children
                .borrow()
                .iter()
                .find(|child| child.hwnd == hwnd)
            {
                if !child.hot.get() {
                    child.hot.set(true);
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                    InvalidateRect(hwnd, ptr::null(), 0);
                }
            }
        }
        WM_MOUSELEAVE => {
            if let Some(child) = surface
                .children
                .borrow()
                .iter()
                .find(|child| child.hwnd == hwnd)
            {
                child.hot.set(false);
                InvalidateRect(hwnd, ptr::null(), 0);
            }
        }
        WM_SHOWWINDOW if w == 0 => {
            if let Some(child) = surface
                .children
                .borrow()
                .iter()
                .find(|child| child.hwnd == hwnd)
            {
                child.hot.set(false);
            }
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(push_button_proc), id);
        }
        _ => (),
    }
    DefSubclassProc(hwnd, message, w, l)
}

unsafe fn invalidate_nav_item(hwnd: HWND, index: u32) {
    let mut rect: RECT = mem::zeroed();
    if SendMessageW(hwnd, LB_GETITEMRECT, index as usize, &mut rect as *mut RECT as isize) >= 0 {
        InvalidateRect(hwnd, &rect, 0);
    }
}

unsafe extern "system" fn nav_list_proc(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let surface = &*(data as *const Surface);
    match message {
        WM_MOUSEMOVE => {
            let hit = SendMessageW(hwnd, LB_ITEMFROMPOINT, 0, l);
            let next = if (hit >> 16) == 0 {
                Some((hit & 0xffff) as u32)
            } else {
                None
            };
            let prev = surface.nav_hot.replace(next);
            if prev != next {
                if prev.is_none() && next.is_some() {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    TrackMouseEvent(&mut track);
                }
                if let Some(old) = prev {
                    invalidate_nav_item(hwnd, old);
                }
                if let Some(cur) = next {
                    invalidate_nav_item(hwnd, cur);
                }
            }
        }
        WM_MOUSELEAVE => {
            if let Some(old) = surface.nav_hot.replace(None) {
                invalidate_nav_item(hwnd, old);
            }
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(nav_list_proc), id);
        }
        _ => (),
    }
    DefSubclassProc(hwnd, message, w, l)
}
