//! RichEdit 4.1+ COM/TOM adapter and text-measurement helpers.
//!
//! `windows-sys` 0.59 omits these messages and TOM interfaces. RTF is loaded
//! through `ITextDocument::Open` because `EM_STREAMIN` crashes inside
//! `msftedit.dll` on some Windows builds, and `EN_REQUESTRESIZE` never fires
//! on them, so content metrics are queried via `EM_POSFROMCHAR` instead.

use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::OnceLock;
use windows_sys::core::{w, GUID};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
use windows_sys::Win32::UI::Controls::{EM_GETLINECOUNT, EM_LINESCROLL, EM_SETSEL};
use windows_sys::Win32::UI::Shell::SHCreateMemStream;
use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_USER};

const EM_GETOLEINTERFACE: u32 = WM_USER + 60;
const EM_LINEINDEX: u32 = 0x00BB;
const EM_LINELENGTH: u32 = 0x00C1;
const EM_POSFROMCHAR: u32 = WM_USER + 38;
const EM_EXGETSEL: u32 = WM_USER + 52;
pub(super) const EM_GETSELTEXT: u32 = WM_USER + 62;

const TOM_RTF: i32 = 1;
const VT_UNKNOWN: u16 = 13;
const IID_ITEXT_DOCUMENT: GUID = GUID {
    data1: 0x8CC497C0,
    data2: 0xA1DF,
    data3: 0x11CE,
    data4: [0x80, 0x98, 0x00, 0xAA, 0x00, 0x47, 0xBE, 0x5D],
};

#[repr(C)]
struct Variant {
    kind: u16,
    reserved: [u16; 3],
    value: usize,
    second: usize,
}

#[repr(C)]
struct OleVtbl {
    query_interface:
        unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct TextDocumentVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
    // ITextDocument derives from IDispatch, so these include GetTypeInfoCount,
    // GetTypeInfo, GetIDsOfNames, Invoke, GetName, GetSelection, GetStoryCount,
    // GetStoryRanges, GetSaved, SetSaved, GetDefaultTabStop, SetDefaultTabStop
    // and New ahead of Open.
    dispatch_to_new: [usize; 13],
    open: unsafe extern "system" fn(*mut c_void, *const Variant, i32, i32) -> i32,
}

#[repr(C)]
struct CharRange {
    min: i32,
    max: i32,
}

unsafe fn release_interface(unknown: *mut c_void) {
    unsafe {
        if !unknown.is_null() {
            let vtable = *(unknown as *mut *const OleVtbl);
            ((*vtable).release)(unknown);
        }
    }
}

pub(super) unsafe fn open_rtf(body: HWND, rtf: &[u8]) -> bool {
    unsafe {
        let mut ole: *mut c_void = null_mut();
        if SendMessageW(
            body,
            EM_GETOLEINTERFACE,
            0,
            &mut ole as *mut *mut c_void as isize,
        ) == 0
            || ole.is_null()
        {
            return false;
        }
        let mut opened = false;
        let mut doc: *mut c_void = null_mut();
        let vtable = *(ole as *mut *const OleVtbl);
        if ((*vtable).query_interface)(ole, &IID_ITEXT_DOCUMENT, &mut doc) >= 0 && !doc.is_null() {
            let stream = SHCreateMemStream(rtf.as_ptr(), rtf.len() as u32);
            if !stream.is_null() {
                let variant = Variant {
                    kind: VT_UNKNOWN,
                    reserved: [0; 3],
                    value: stream as usize,
                    second: 0,
                };
                let vtable = *(doc as *mut *const TextDocumentVtbl);
                opened = ((*vtable).open)(doc, &variant, TOM_RTF, 1200) >= 0;
                release_interface(stream);
            }
            release_interface(doc);
        }
        release_interface(ole);
        opened
    }
}

pub(super) fn rich_edit() -> bool {
    static READY: OnceLock<bool> = OnceLock::new();
    *READY.get_or_init(|| unsafe { !LoadLibraryW(w!("Msftedit.dll")).is_null() })
}

// The RTF writer always ends with one empty base-size paragraph, so the top
// of the second-to-last line is the bottom of the real content. EM_POSFROMCHAR
// reports layout positions for lines scrolled out of view as well.
pub(super) unsafe fn content_height(body: HWND) -> i32 {
    unsafe {
        SendMessageW(body, EM_SETSEL, 0, 0);
        SendMessageW(body, EM_LINESCROLL, 0, -i32::MAX as isize);
        let count = SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32;
        if count < 2 {
            return 0;
        }
        let index = SendMessageW(body, EM_LINEINDEX, (count - 2) as usize, 0);
        if index < 0 {
            return 0;
        }
        let position = SendMessageW(body, EM_POSFROMCHAR, index as usize, 0);
        ((position >> 16) as u16 as i16).max(0) as i32
    }
}

// Width in device pixels of the longest laid-out line. A line only reaches
// the control width when it wraps there, so probing at the widest allowed
// size tells how much width the content actually wants.
pub(super) unsafe fn content_width(body: HWND) -> i32 {
    unsafe {
        SendMessageW(body, EM_SETSEL, 0, 0);
        SendMessageW(body, EM_LINESCROLL, 0, -i32::MAX as isize);
        let count = SendMessageW(body, EM_GETLINECOUNT, 0, 0) as i32;
        let mut right = 0;
        for line in 0..count {
            let index = SendMessageW(body, EM_LINEINDEX, line as usize, 0) as i32;
            if index < 0 {
                continue;
            }
            let length = SendMessageW(body, EM_LINELENGTH, index as usize, 0) as i32;
            if length <= 0 {
                continue;
            }
            let position =
                SendMessageW(body, EM_POSFROMCHAR, (index + length - 1) as usize, 0);
            let x = (position & 0xffff) as u16 as i16 as i32;
            right = right.max(x);
        }
        right
    }
}

// The character range highlighted in the body, if any.
pub(super) unsafe fn selection(body: HWND) -> Option<(i32, i32)> {
    unsafe {
        if body.is_null() {
            return None;
        }
        let mut range = CharRange { min: 0, max: 0 };
        SendMessageW(body, EM_EXGETSEL, 0, &mut range as *mut CharRange as isize);
        (range.min < range.max).then_some((range.min, range.max))
    }
}
