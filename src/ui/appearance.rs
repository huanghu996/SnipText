use std::mem::{size_of, zeroed};
use windows_sys::Win32::{
    Foundation::{COLORREF, RECT},
    Graphics::Gdi::*,
    UI::{
        Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW},
        Controls::{
            DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_NOFOCUSRECT, ODS_SELECTED, ODT_BUTTON,
            ODT_LISTBOX,
        },
        HiDpi::SystemParametersInfoForDpi,
        WindowsAndMessaging::*,
    },
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum TextRole {
    Body,
    Heading,
    Section,
    Sidebar,
    Hint,
}

#[derive(Clone, Copy)]
pub(crate) struct ButtonColors {
    pub(crate) fill: COLORREF,
    pub(crate) hover: COLORREF,
    pub(crate) pressed: COLORREF,
    pub(crate) border: COLORREF,
    pub(crate) disabled_fill: COLORREF,
    pub(crate) disabled_text: COLORREF,
    pub(crate) primary: COLORREF,
    pub(crate) primary_hover: COLORREF,
    pub(crate) primary_pressed: COLORREF,
    pub(crate) primary_text: COLORREF,
}

/// Shared Fluent button palette so every owner-drawn surface matches Settings.
pub(crate) fn fluent_button_colors() -> (ButtonColors, COLORREF) {
    let palette = Palette::current();
    (palette.buttons, palette.text)
}

// Win32 has no segmented control, so the popup draws the Fluent one itself
// from the same palette.
pub(crate) struct SegmentedColors {
    pub(crate) container: COLORREF,
    pub(crate) border: COLORREF,
    pub(crate) selected: COLORREF,
    pub(crate) selected_border: COLORREF,
    pub(crate) hover: COLORREF,
    pub(crate) text: COLORREF,
    pub(crate) muted: COLORREF,
}

pub(crate) fn segmented_colors() -> SegmentedColors {
    let palette = Palette::current();
    SegmentedColors {
        container: palette.buttons.hover,
        border: palette.buttons.border,
        selected: palette.content,
        selected_border: palette.buttons.border,
        hover: palette.buttons.pressed,
        text: palette.text,
        muted: palette.text_secondary,
    }
}

#[derive(Clone, Copy)]
struct Palette {
    custom: bool,
    content: COLORREF,
    sidebar: COLORREF,
    text: COLORREF,
    text_secondary: COLORREF,
    divider: COLORREF,
    nav_hover: COLORREF,
    selected: COLORREF,
    selected_text: COLORREF,
    accent: COLORREF,
    buttons: ButtonColors,
}

const fn rgb(r: u32, g: u32, b: u32) -> COLORREF {
    r | (g << 8) | (b << 16)
}

impl Palette {
    fn current() -> Self {
        unsafe {
            let mut contrast: HIGHCONTRASTW = zeroed();
            contrast.cbSize = size_of::<HIGHCONTRASTW>() as u32;
            SystemParametersInfoW(
                SPI_GETHIGHCONTRAST,
                contrast.cbSize,
                (&mut contrast as *mut HIGHCONTRASTW).cast(),
                0,
            );
            let content = GetSysColor(COLOR_WINDOW);
            let text = GetSysColor(COLOR_WINDOWTEXT);
            if contrast.dwFlags & HCF_HIGHCONTRASTON != 0 || content != rgb(255, 255, 255) {
                let selected_text = GetSysColor(COLOR_HIGHLIGHTTEXT);
                return Self {
                    custom: false,
                    content,
                    sidebar: content,
                    text,
                    text_secondary: GetSysColor(COLOR_GRAYTEXT),
                    divider: text,
                    nav_hover: GetSysColor(COLOR_BTNFACE),
                    selected: GetSysColor(COLOR_HIGHLIGHT),
                    selected_text,
                    accent: selected_text,
                    buttons: ButtonColors {
                        fill: GetSysColor(COLOR_BTNFACE),
                        hover: GetSysColor(COLOR_BTNFACE),
                        pressed: GetSysColor(COLOR_BTNFACE),
                        border: GetSysColor(COLOR_BTNSHADOW),
                        disabled_fill: content,
                        disabled_text: GetSysColor(COLOR_GRAYTEXT),
                        primary: GetSysColor(COLOR_HIGHLIGHT),
                        primary_hover: GetSysColor(COLOR_HIGHLIGHT),
                        primary_pressed: GetSysColor(COLOR_HIGHLIGHT),
                        primary_text: selected_text,
                    },
                };
            }
            Self {
                custom: true,
                content,
                sidebar: rgb(243, 245, 248),
                text,
                text_secondary: rgb(100, 110, 124),
                divider: rgb(210, 216, 225),
                nav_hover: rgb(233, 237, 243),
                selected: rgb(218, 232, 251),
                selected_text: rgb(21, 57, 105),
                accent: rgb(34, 99, 179),
                buttons: ButtonColors {
                    fill: rgb(253, 253, 253),
                    hover: rgb(246, 248, 250),
                    pressed: rgb(238, 241, 245),
                    border: rgb(205, 211, 220),
                    disabled_fill: rgb(250, 251, 252),
                    disabled_text: rgb(178, 186, 197),
                    primary: rgb(34, 99, 179),
                    primary_hover: rgb(28, 87, 158),
                    primary_pressed: rgb(23, 73, 135),
                    primary_text: rgb(255, 255, 255),
                },
            }
        }
    }
}

fn px(value: i32, dpi: u32) -> i32 {
    ((i64::from(value) * i64::from(dpi.clamp(48, 768)) + 48) / 96) as i32
}

pub(crate) fn localize_message_face(face: &mut [u16; 32], language: &str) {
    let preferred = match language {
        "zh-Hans" => "Microsoft YaHei UI",
        "zh-Hant" => "Microsoft JhengHei UI",
        "ja" => "Yu Gothic UI",
        _ => return,
    };
    let end = face
        .iter()
        .position(|&unit| unit == 0)
        .unwrap_or(face.len());
    let name = String::from_utf16_lossy(&face[..end]);
    // GDI can map the Chinese UI text in a default Latin font to a serif face.
    let default_latin = [
        "Segoe UI",
        "Segoe UI Variable",
        "Segoe UI Variable Text",
        "Tahoma",
        "MS Shell Dlg",
        "MS Shell Dlg 2",
        "Microsoft Sans Serif",
    ];
    if default_latin
        .iter()
        .any(|default| name.eq_ignore_ascii_case(default))
    {
        face.fill(0);
        for (dest, unit) in face.iter_mut().zip(preferred.encode_utf16()) {
            *dest = unit;
        }
    }
}

pub struct Appearance {
    dpi: u32,
    palette: Palette,
    content: HBRUSH,
    sidebar: HBRUSH,
    fonts: [HFONT; 5],
}

impl Appearance {
    pub fn new(dpi: u32) -> Self {
        unsafe {
            let dpi = if dpi == 0 { 96 } else { dpi };
            let palette = Palette::current();
            let mut metrics: NONCLIENTMETRICSW = zeroed();
            metrics.cbSize = size_of::<NONCLIENTMETRICSW>() as u32;
            if SystemParametersInfoForDpi(
                SPI_GETNONCLIENTMETRICS,
                metrics.cbSize,
                (&mut metrics as *mut NONCLIENTMETRICSW).cast(),
                0,
                dpi,
            ) == 0
            {
                GetObjectW(
                    GetStockObject(DEFAULT_GUI_FONT),
                    size_of::<LOGFONTW>() as i32,
                    (&mut metrics.lfMessageFont as *mut LOGFONTW).cast(),
                );
            }
            let mut base = metrics.lfMessageFont;
            localize_message_face(&mut base.lfFaceName, crate::i18n::language());
            let fonts = [
                (14, 0, false),
                (23, 8, true),
                (15, 1, true),
                (22, 7, true),
                (12, 0, false),
            ]
            .map(|(minimum, extra, bold)| {
                let mut font = base;
                font.lfHeight = -(base.lfHeight.abs() + px(extra, dpi)).max(px(minimum, dpi));
                if bold {
                    font.lfWeight = font.lfWeight.max(FW_SEMIBOLD as i32);
                }
                CreateFontIndirectW(&font)
            });
            Self {
                dpi,
                palette,
                content: CreateSolidBrush(palette.content),
                sidebar: CreateSolidBrush(palette.sidebar),
                fonts,
            }
        }
    }

    pub fn font(&self, role: TextRole) -> HFONT {
        let font = self.fonts[role as usize];
        if font.is_null() {
            unsafe { GetStockObject(DEFAULT_GUI_FONT) }
        } else {
            font
        }
    }

    pub fn nav_height(&self) -> i32 {
        px(42, self.dpi)
    }

    pub fn sidebar_brush(&self) -> HBRUSH {
        if self.sidebar.is_null() {
            unsafe { GetSysColorBrush(COLOR_WINDOW) }
        } else {
            self.sidebar
        }
    }

    pub fn content_brush(&self) -> HBRUSH {
        if self.content.is_null() {
            unsafe { GetSysColorBrush(COLOR_WINDOW) }
        } else {
            self.content
        }
    }

    pub fn color_static(&self, dc: HDC, role: TextRole) -> HBRUSH {
        let sidebar = role == TextRole::Sidebar;
        unsafe {
            SetTextColor(
                dc,
                if role == TextRole::Hint {
                    self.palette.text_secondary
                } else {
                    self.palette.text
                },
            );
            SetBkMode(dc, TRANSPARENT as i32);
            SetBkColor(
                dc,
                if sidebar {
                    self.palette.sidebar
                } else {
                    self.palette.content
                },
            );
        }
        if sidebar {
            self.sidebar_brush()
        } else {
            self.content_brush()
        }
    }

    pub fn caption_color(&self) -> Option<COLORREF> {
        self.palette.custom.then_some(self.palette.sidebar)
    }

    pub fn paint_background(&self, dc: HDC, client: RECT, sidebar_right: i32) {
        let split = sidebar_right.clamp(client.left, client.right.max(client.left));
        unsafe {
            FillRect(
                dc,
                &RECT {
                    right: split,
                    ..client
                },
                self.sidebar_brush(),
            );
            FillRect(
                dc,
                &RECT {
                    left: split,
                    ..client
                },
                self.content_brush(),
            );
        }
        self.paint_rule(
            dc,
            RECT {
                left: split,
                right: (split + px(1, self.dpi).max(1)).min(client.right),
                ..client
            },
        );
    }

    pub fn paint_rule(&self, dc: HDC, rect: RECT) {
        unsafe {
            let previous = SetDCBrushColor(dc, self.palette.divider);
            FillRect(dc, &rect, GetStockObject(DC_BRUSH));
            SetDCBrushColor(dc, previous);
        }
    }

    pub fn draw_navigation(&self, item: &DRAWITEMSTRUCT, hot: bool) -> bool {
        if item.CtlType != ODT_LISTBOX || item.hDC.is_null() {
            return false;
        }
        let dc = item.hDC;
        let selected = item.itemState & ODS_SELECTED != 0;
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return false;
            }
            FillRect(dc, &item.rcItem, self.sidebar_brush());
            let gap = px(2, self.dpi);
            let row = RECT {
                left: item.rcItem.left + gap,
                right: item.rcItem.right - gap,
                top: item.rcItem.top + gap,
                bottom: item.rcItem.bottom - gap,
            };
            if selected {
                SelectObject(dc, GetStockObject(NULL_PEN));
                SelectObject(dc, GetStockObject(DC_BRUSH));
                SetDCBrushColor(dc, self.palette.selected);
                let curve = px(12, self.dpi);
                RoundRect(dc, row.left, row.top, row.right, row.bottom, curve, curve);
                SetDCBrushColor(dc, self.palette.accent);
                let x = row.left + px(7, self.dpi);
                let mid = row.top + (row.bottom - row.top) / 2;
                let h = px(8, self.dpi);
                let w = px(3, self.dpi).max(2);
                RoundRect(dc, x, mid - h, x + w, mid + h, w, w);
            } else if hot {
                SelectObject(dc, GetStockObject(NULL_PEN));
                SelectObject(dc, GetStockObject(DC_BRUSH));
                SetDCBrushColor(dc, self.palette.nav_hover);
                let curve = px(12, self.dpi);
                RoundRect(dc, row.left, row.top, row.right, row.bottom, curve, curve);
            }
            // Read the native list's accessible string, including its real length.
            if item.itemID != u32::MAX {
                let index = item.itemID as usize;
                let len = SendMessageW(item.hwndItem, LB_GETTEXTLEN, index, 0);
                if len >= 0 {
                    let mut label = vec![0u16; len as usize + 1];
                    let count = SendMessageW(
                        item.hwndItem,
                        LB_GETTEXT,
                        index,
                        label.as_mut_ptr() as isize,
                    );
                    if count > 0 {
                        SelectObject(
                            dc,
                            self.font(if selected {
                                TextRole::Section
                            } else {
                                TextRole::Body
                            }),
                        );
                        SetTextColor(
                            dc,
                            if selected {
                                self.palette.selected_text
                            } else {
                                self.palette.text
                            },
                        );
                        SetBkMode(dc, TRANSPARENT as i32);
                        let mut bounds = RECT {
                            left: row.left + px(21, self.dpi),
                            right: row.right - px(8, self.dpi),
                            ..row
                        };
                        DrawTextW(
                            dc,
                            label.as_ptr(),
                            count as i32,
                            &mut bounds,
                            DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                    }
                }
            }
            if item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS {
                let focus = RECT {
                    left: row.left + gap,
                    top: row.top + gap,
                    right: row.right - gap,
                    bottom: row.bottom - gap,
                };
                DrawFocusRect(dc, &focus);
            }
            RestoreDC(dc, saved);
        }
        true
    }

    pub fn draw_button(&self, item: &DRAWITEMSTRUCT, primary: bool, hot: bool) -> bool {
        if item.CtlType != ODT_BUTTON || item.hDC.is_null() {
            return false;
        }
        let dc = item.hDC;
        let pressed = item.itemState & ODS_SELECTED != 0;
        let disabled = item.itemState & ODS_DISABLED != 0;
        let focused = item.itemState & (ODS_FOCUS | ODS_NOFOCUSRECT) == ODS_FOCUS;
        let colors = self.palette.buttons;
        let (fill, border) = if disabled {
            (colors.disabled_fill, colors.border)
        } else if primary {
            let tone = if pressed {
                colors.primary_pressed
            } else if hot {
                colors.primary_hover
            } else {
                colors.primary
            };
            (tone, tone)
        } else if pressed {
            (colors.pressed, colors.border)
        } else if hot {
            (colors.hover, colors.border)
        } else {
            (colors.fill, colors.border)
        };
        unsafe {
            let saved = SaveDC(dc);
            if saved == 0 {
                return false;
            }
            FillRect(dc, &item.rcItem, self.content_brush());
            SelectObject(dc, GetStockObject(DC_BRUSH));
            SelectObject(dc, GetStockObject(DC_PEN));
            SetDCBrushColor(dc, fill);
            SetDCPenColor(dc, border);
            let curve = px(8, self.dpi);
            RoundRect(
                dc,
                item.rcItem.left,
                item.rcItem.top,
                item.rcItem.right,
                item.rcItem.bottom,
                curve,
                curve,
            );
            if focused {
                let inset = px(3, self.dpi);
                SelectObject(dc, GetStockObject(NULL_BRUSH));
                SetDCPenColor(
                    dc,
                    if primary {
                        colors.primary_text
                    } else {
                        self.palette.accent
                    },
                );
                RoundRect(
                    dc,
                    item.rcItem.left + inset,
                    item.rcItem.top + inset,
                    item.rcItem.right - inset,
                    item.rcItem.bottom - inset,
                    curve,
                    curve,
                );
            }
            let mut label = [0u16; 256];
            let length = GetWindowTextW(item.hwndItem, label.as_mut_ptr(), label.len() as i32);
            if length > 0 {
                SelectObject(dc, self.font(TextRole::Body));
                SetBkMode(dc, TRANSPARENT as i32);
                SetTextColor(
                    dc,
                    if disabled {
                        colors.disabled_text
                    } else if primary {
                        colors.primary_text
                    } else {
                        self.palette.text
                    },
                );
                let mut text = item.rcItem;
                DrawTextW(
                    dc,
                    label.as_ptr(),
                    length,
                    &mut text,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            RestoreDC(dc, saved);
        }
        true
    }
}

impl Drop for Appearance {
    fn drop(&mut self) {
        unsafe {
            for object in self
                .fonts
                .into_iter()
                .chain([self.content, self.sidebar])
            {
                if !object.is_null() {
                    DeleteObject(object);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_latin_fonts_use_the_chinese_ui_face_and_custom_fonts_survive() {
        fn face(name: &str) -> [u16; 32] {
            let mut units = [0; 32];
            for (dest, unit) in units.iter_mut().zip(name.encode_utf16()) {
                *dest = unit;
            }
            units
        }
        for (chosen, language, expected) in [
            ("Segoe UI", "zh-Hans", "Microsoft YaHei UI"),
            ("MS Shell Dlg 2", "zh-Hans", "Microsoft YaHei UI"),
            ("Segoe UI", "zh-Hant", "Microsoft JhengHei UI"),
            ("Segoe UI", "ja", "Yu Gothic UI"),
            ("Segoe UI", "en", "Segoe UI"),
            ("Atkinson Hyperlegible", "ja", "Atkinson Hyperlegible"),
            ("微软雅黑", "zh-Hans", "微软雅黑"),
        ] {
            let mut font = face(chosen);
            localize_message_face(&mut font, language);
            assert_eq!(font, face(expected));
        }
    }
    use std::ptr::null_mut;

    #[test]
    fn split_selection_and_keyboard_focus_render_at_two_scales() {
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            let mut info: BITMAPINFO = zeroed();
            info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
            info.bmiHeader.biWidth = 360;
            info.bmiHeader.biHeight = -110;
            info.bmiHeader.biPlanes = 1;
            info.bmiHeader.biBitCount = 32;
            let mut bits = null_mut();
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            assert!(!dc.is_null() && !bitmap.is_null());
            let previous = SelectObject(dc, bitmap);
            let bounds = RECT {
                left: 0,
                top: 0,
                right: 360,
                bottom: 110,
            };
            for dpi in [96, 192] {
                let style = Appearance::new(dpi);
                let split = px(130, dpi);
                style.paint_background(dc, bounds, split);
                assert_eq!(GetPixel(dc, 0, 0), style.palette.sidebar);
                assert_eq!(GetPixel(dc, split, 0), style.palette.divider);
                assert_eq!(GetPixel(dc, split + 5, 0), style.palette.content);
                let mut item = DRAWITEMSTRUCT {
                    CtlType: ODT_LISTBOX,
                    itemID: u32::MAX,
                    itemState: ODS_SELECTED,
                    hDC: dc,
                    rcItem: RECT {
                        right: split,
                        bottom: style.nav_height(),
                        ..bounds
                    },
                    ..zeroed()
                };
                assert!(style.draw_navigation(&item, false));
                let y = style.nav_height() / 2;
                assert_eq!(GetPixel(dc, px(10, dpi), y), style.palette.accent);
                assert_eq!(GetPixel(dc, px(50, dpi), y), style.palette.selected);
                let focus_y = 2 * px(2, dpi);
                let before: Vec<_> = (18..45).map(|x| GetPixel(dc, x, focus_y)).collect();
                item.itemState |= ODS_FOCUS;
                style.draw_navigation(&item, false);
                let after: Vec<_> = (18..45).map(|x| GetPixel(dc, x, focus_y)).collect();
                assert_ne!(before, after);
                item.itemState |= ODS_NOFOCUSRECT;
                style.draw_navigation(&item, false);
                assert!((18..45)
                    .zip(before)
                    .all(|(x, expected)| GetPixel(dc, x, focus_y) == expected));
                item.itemState = 0;
                assert!(style.draw_navigation(&item, true));
                assert_eq!(GetPixel(dc, px(50, dpi), y), style.palette.nav_hover);
            }
            SelectObject(dc, previous);
            DeleteObject(bitmap);
            DeleteDC(dc);
        }
    }
}
