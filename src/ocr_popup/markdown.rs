//! Markdown → RTF for the result popup.
//!
//! pulldown-cmark parses the Markdown; RichEdit paints the formatted text.
//! Everything runs offline inside this process.

use std::fmt::Write as _;

use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};

pub(super) struct Look {
    pub face: String,
    /// Body font height in device pixels.
    pub px: i32,
    pub dpi: u32,
    /// Largest table width in device pixels (a quarter of the monitor); a
    /// wider table is scaled down instead of stretching the popup.
    pub table_max: i32,
}

pub(super) fn to_rtf(text: &str, look: &Look) -> Vec<u8> {
    let mut writer = Writer {
        look,
        base: half_points(look.px, look.dpi),
        out: String::new(),
        blocks: Vec::new(),
        lists: Vec::new(),
        table: None,
        link: None,
        cell_saved: None,
        cell_plain: None,
        prefix_dirty: false,
        fresh: false,
        ended: false,
    };
    writer.header();
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    for event in Parser::new_ext(text, options) {
        writer.event(event);
    }
    writer
        .out
        .push_str(&format!("\\pard\\f0\\fs{}\\par", writer.base));
    writer.out.push('}');
    writer.out.into_bytes()
}

fn half_points(px: i32, dpi: u32) -> i32 {
    (f64::from(px.max(1)) * 144.0 / f64::from(dpi.clamp(48, 768))).round().max(8.0) as i32
}

enum Block {
    Paragraph { in_cell: bool },
    Heading,
    Item { marker: Option<String>, started: bool },
    Quote,
    Code,
    Cell,
    Other,
}

enum ListState {
    Bullet,
    Ordered(u64),
}

struct LinkState {
    dest: String,
    label: String,
}

struct Cell {
    fragment: String,
    plain: String,
}

struct TableBuf {
    header_mode: bool,
    header: Vec<Cell>,
    rows: Vec<Vec<Cell>>,
    current: Vec<Cell>,
}

struct Writer<'a> {
    look: &'a Look,
    base: i32,
    out: String,
    blocks: Vec<Block>,
    lists: Vec<ListState>,
    table: Option<TableBuf>,
    link: Option<LinkState>,
    /// Outer output parked while a table cell is being captured.
    cell_saved: Option<String>,
    cell_plain: Option<String>,
    /// A paragraph prefix must be re-emitted before the next inline content.
    prefix_dirty: bool,
    /// The current paragraph prefix has no content yet.
    fresh: bool,
    /// The last emitted construct already closed its paragraph.
    ended: bool,
}

impl Writer<'_> {
    fn header(&mut self) {
        self.out.push_str("{\\rtf1\\ansi\\ansicpg936\\uc1\\deff0\n");
        self.out.push_str("{\\fonttbl{\\f0\\fnil\\fcharset134 ");
        escape_into(&mut self.out, &self.look.face);
        self.out
            .push_str(";}{\\f1\\fmodern\\fcharset0 Consolas;}}\n");
        self.out.push_str(
            "{\\colortbl;\\red205\\green211\\blue220;\\red244\\green246\\blue249;\
             \\red112\\green118\\blue128;}\n",
        );
        let base = self.base;
        let _ = write!(self.out, "\\viewkind4\\f0\\fs{base}\\pard\n");
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(text) => self.text(&text),
            Event::Code(code) => {
                self.ensure_prefix();
                if let Some(plain) = self.cell_plain.as_mut() {
                    plain.push_str(&code);
                }
                if let Some(label) = self.link.as_mut() {
                    label.label.push_str(&code);
                }
                self.out.push_str("{\\f1 ");
                escape_into(&mut self.out, &code);
                self.out.push('}');
            }
            Event::SoftBreak | Event::HardBreak => {
                self.ensure_prefix();
                self.out.push_str("\\line ");
            }
            Event::Rule => {
                self.out
                    .push_str("\\pard\\brdrb\\brdrs\\brdrw6\\brdrcf1\\par\n");
                self.ended = true;
            }
            Event::TaskListMarker(done) => {
                self.ensure_prefix();
                self.out.push_str(if done { "[x] " } else { "[ ] " });
            }
            _ => {}
        }
    }

    fn start(&mut self, tag: Tag) {
        match tag {
            Tag::Paragraph => {
                if matches!(self.blocks.last(), Some(Block::Cell)) {
                    self.blocks.push(Block::Paragraph { in_cell: true });
                } else {
                    self.prefix_paragraph();
                    self.blocks.push(Block::Paragraph { in_cell: false });
                }
            }
            Tag::Heading { level, .. } => {
                self.heading_prefix(level);
                self.blocks.push(Block::Heading);
            }
            Tag::BlockQuote(_) => self.blocks.push(Block::Quote),
            Tag::CodeBlock(_) => self.blocks.push(Block::Code),
            Tag::List(start) => self.lists.push(match start {
                Some(first) => ListState::Ordered(first),
                None => ListState::Bullet,
            }),
            Tag::Item => {
                let marker = match self.lists.last_mut() {
                    Some(ListState::Ordered(next)) => {
                        let marker = format!("{}.", next);
                        *next += 1;
                        Some(marker)
                    }
                    _ => None,
                };
                self.blocks.push(Block::Item {
                    marker,
                    started: false,
                });
            }
            Tag::Table(_) => {
                self.table = Some(TableBuf {
                    header_mode: false,
                    header: Vec::new(),
                    rows: Vec::new(),
                    current: Vec::new(),
                });
            }
            Tag::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    table.header_mode = true;
                }
            }
            Tag::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    table.current.clear();
                }
            }
            Tag::TableCell => {
                self.cell_saved = Some(std::mem::take(&mut self.out));
                self.cell_plain = Some(String::new());
                self.blocks.push(Block::Cell);
            }
            Tag::Emphasis => {
                self.ensure_prefix();
                self.out.push_str("{\\i ");
            }
            Tag::Strong => {
                self.ensure_prefix();
                self.out.push_str("{\\b ");
            }
            Tag::Strikethrough => {
                self.ensure_prefix();
                self.out.push_str("{\\strike ");
            }
            Tag::Link { dest_url, .. } => {
                self.link = Some(LinkState {
                    dest: dest_url.to_string(),
                    label: String::new(),
                });
            }
            _ => self.blocks.push(Block::Other),
        }
    }

    fn end(&mut self, end: TagEnd) {
        match end {
            TagEnd::Paragraph => {
                let in_cell = matches!(self.blocks.pop(), Some(Block::Paragraph { in_cell: true }));
                if !in_cell && !self.ended {
                    self.out.push_str("\\par\n");
                }
                self.ended = true;
                self.prefix_dirty = false;
                self.fresh = false;
            }
            TagEnd::Heading(_) => {
                self.out.push_str("\\b0\\par\n");
                self.blocks.pop();
                self.ended = true;
            }
            TagEnd::BlockQuote(_) => {
                self.blocks.pop();
                if !self.ended {
                    self.out.push_str("\\par\n");
                }
                self.ended = true;
            }
            TagEnd::CodeBlock => {
                self.blocks.pop();
                self.ended = true;
            }
            TagEnd::List(_) => {
                self.lists.pop();
            }
            TagEnd::Item => {
                self.blocks.pop();
                if !self.ended {
                    self.out.push_str("\\par\n");
                }
                self.ended = true;
                self.fresh = false;
            }
            TagEnd::Table => self.emit_table(),
            TagEnd::TableHead => {
                if let Some(table) = self.table.as_mut() {
                    if !table.current.is_empty() {
                        table.header = std::mem::take(&mut table.current);
                    }
                    table.header_mode = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(table) = self.table.as_mut() {
                    let cells = std::mem::take(&mut table.current);
                    if table.header_mode {
                        table.header = cells;
                    } else {
                        table.rows.push(cells);
                    }
                }
            }
            TagEnd::TableCell => {
                self.blocks.pop();
                let fragment = std::mem::replace(&mut self.out, self.cell_saved.take().unwrap_or_default());
                let plain = self.cell_plain.take().unwrap_or_default();
                if let Some(table) = self.table.as_mut() {
                    table.current.push(Cell { fragment, plain });
                }
            }
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => self.out.push('}'),
            TagEnd::Link => {
                if let Some(link) = self.link.take() {
                    if !link.dest.is_empty() && link.dest != link.label {
                        self.out.push_str("{\\cf3 (");
                        escape_into(&mut self.out, &link.dest);
                        self.out.push_str(")}");
                    }
                }
            }
            _ => {
                self.blocks.pop();
            }
        }
    }

    fn text(&mut self, text: &str) {
        if matches!(self.blocks.last(), Some(Block::Code)) {
            self.code_text(text);
            return;
        }
        self.ensure_prefix();
        if let Some(plain) = self.cell_plain.as_mut() {
            plain.push_str(text);
        }
        if let Some(label) = self.link.as_mut() {
            label.label.push_str(text);
        }
        escape_into(&mut self.out, text);
    }

    fn code_text(&mut self, text: &str) {
        let base = self.base;
        let mut lines: Vec<&str> = text.split('\n').collect();
        if text.ends_with('\n') {
            lines.pop();
        }
        for line in lines {
            let _ = write!(self.out, "\\pard\\li0\\f1\\fs{base}\\highlight2 ");
            escape_into(&mut self.out, line);
            self.out.push_str("\\highlight0\\f0\\par\n");
        }
        self.ended = true;
    }

    fn marker_into(out: &mut String, marker: Option<&str>) {
        match marker {
            Some(marker) => {
                escape_into(out, marker);
                out.push_str("\\tab ");
            }
            None => out.push_str("\\u8226?\\tab "),
        }
    }

    fn prefix_paragraph(&mut self) {
        let base = self.base;
        match self.blocks.last_mut() {
            Some(Block::Item { marker, started }) => {
                let first = !*started;
                *started = true;
                let _ = write!(self.out, "\\pard\\li360\\fi-360\\tx360\\f0\\fs{base} ");
                if first {
                    Self::marker_into(&mut self.out, marker.as_deref());
                }
            }
            Some(Block::Quote) => {
                let _ = write!(self.out, "\\pard\\li360\\sa120\\f0\\fs{base}\\cf3 ");
            }
            _ => {
                let _ = write!(self.out, "\\pard\\sa120\\f0\\fs{base} ");
            }
        }
        self.ended = false;
        self.fresh = true;
        self.prefix_dirty = false;
    }

    fn ensure_prefix(&mut self) {
        if let Some(Block::Item { marker, started }) = self.blocks.last_mut() {
            if !*started {
                *started = true;
                let base = self.base;
                let _ = write!(self.out, "\\pard\\li360\\fi-360\\tx360\\f0\\fs{base} ");
                Self::marker_into(&mut self.out, marker.as_deref());
            }
        }
        if self.prefix_dirty {
            self.prefix_dirty = false;
            let base = self.base;
            let _ = write!(self.out, "\\pard\\sa120\\f0\\fs{base} ");
        }
        self.ended = false;
        self.fresh = false;
    }

    fn heading_prefix(&mut self, level: HeadingLevel) {
        let level = (level as usize).max(1);
        let factor = [1.6, 1.4, 1.25, 1.15, 1.08, 1.0][level.saturating_sub(1).min(5)];
        let size = ((self.base as f32 * factor).round() as i32).max(self.base);
        let (before, after) = if level <= 2 { (160, 70) } else { (120, 50) };
        let _ = write!(self.out, "\\pard\\sb{before}\\sa{after}\\f0\\fs{size}\\b ");
        self.ended = false;
        self.fresh = true;
    }

    fn emit_table(&mut self) {
        let Some(table) = self.table.take() else {
            return;
        };
        let columns = table.header.len().max(1);
        if table.header.is_empty() && table.rows.is_empty() {
            return;
        }
        // Fit every column to its widest cell, then cap the whole table at a
        // quarter of the monitor so wide tables wrap instead of stretching.
        let mut widest = vec![0i32; columns];
        for row in std::iter::once(&table.header).chain(table.rows.iter()) {
            for (column, cell) in row.iter().enumerate().take(columns) {
                widest[column] = widest[column].max(text_width(self.look, &cell.plain));
            }
        }
        let padding = 240;
        let desired: Vec<i64> = widest
            .iter()
            .map(|&width| i64::from(self.twips(width).max(120) + padding))
            .collect();
        let cap = i64::from(self.twips(self.look.table_max.max(240)));
        let total: i64 = desired.iter().sum();
        let mut positions = Vec::with_capacity(columns);
        let mut cumulative = 0i64;
        for width in &desired {
            cumulative += if total > cap { width * cap / total.max(1) } else { *width };
            positions.push(cumulative.clamp(0, i64::from(i32::MAX)) as i32);
        }
        for i in 1..columns {
            if positions[i] <= positions[i - 1] {
                positions[i] = positions[i - 1] + 240;
            }
        }
        self.table_row(&table.header, &positions, true);
        for row in &table.rows {
            self.table_row(row, &positions, false);
        }
        self.ended = true;
    }

    fn table_row(&mut self, cells: &[Cell], positions: &[i32], bold: bool) {
        self.out.push_str("\\trowd\\trgaph108\\trleft0");
        for position in positions {
            self.out.push_str(
                "\\clvertalc\\clbrdrt\\brdrs\\brdrw6\\brdrcf1\\clbrdrl\\brdrs\\brdrw6\\brdrcf1\
                 \\clbrdrb\\brdrs\\brdrw6\\brdrcf1\\clbrdrr\\brdrs\\brdrw6\\brdrcf1",
            );
            let _ = write!(self.out, "\\cellx{position}");
        }
        let base = self.base;
        for column in 0..positions.len() {
            let _ = write!(self.out, "\\pard\\intbl\\f0\\fs{base}");
            if bold {
                self.out.push_str("\\b");
            }
            self.out.push(' ');
            if let Some(cell) = cells.get(column) {
                self.out.push_str(&cell.fragment);
            }
            if bold {
                self.out.push_str("\\b0");
            }
            self.out.push_str("\\cell");
        }
        self.out.push_str("\\row\n");
    }

    fn twips(&self, px: i32) -> i32 {
        ((i64::from(px) * 1440) / i64::from(self.look.dpi.clamp(48, 768))) as i32
    }
}

fn escape_into(out: &mut String, text: &str) {
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '{' => out.push_str("\\{"),
            '}' => out.push_str("\\}"),
            '\t' => out.push_str("\\tab "),
            '\r' | '\n' => {}
            c if (c as u32) < 0x20 => {}
            c if (c as u32) < 0x7f => out.push(c),
            c => {
                let _ = write!(out, "\\u{}?", c as i32);
            }
        }
    }
}

// Text extent of one table cell in device pixels; full-width glyphs take
// one em so CJK cells do not come out half width.
fn text_width(look: &Look, text: &str) -> i32 {
    use windows_sys::Win32::Foundation::SIZE;
    use windows_sys::Win32::Graphics::Gdi::{
        CreateFontW, DeleteObject, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject,
    };
    const DEFAULT_CHARSET: u32 = 1;
    let em = look.px.max(1);
    let face: Vec<u16> = look.face.encode_utf16().chain([0]).collect();
    unsafe {
        let font = CreateFontW(
            -em, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, 0, 0, 0, 0, face.as_ptr(),
        );
        if font.is_null() {
            return 0;
        }
        let dc = GetDC(std::ptr::null_mut());
        if dc.is_null() {
            DeleteObject(font);
            return 0;
        }
        let previous = SelectObject(dc, font);
        let mut width = 0i32;
        let mut run: Vec<u16> = Vec::new();
        let flush = |run: &mut Vec<u16>| -> i32 {
            if run.is_empty() {
                return 0;
            }
            let mut size = std::mem::zeroed::<SIZE>();
            GetTextExtentPoint32W(dc, run.as_ptr(), run.len() as i32, &mut size);
            run.clear();
            size.cx
        };
        for c in text.chars() {
            if wide(c) {
                width += flush(&mut run) + em;
            } else {
                let mut units = [0u16; 2];
                run.extend_from_slice(c.encode_utf16(&mut units));
            }
        }
        width += flush(&mut run);
        SelectObject(dc, previous);
        ReleaseDC(std::ptr::null_mut(), dc);
        DeleteObject(font);
        width
    }
}

fn wide(c: char) -> bool {
    let code = c as u32;
    matches!(code,
        0x1100..=0x11FF | 0x2E80..=0x303E | 0x3040..=0x9FFF |
        0xA960..=0xA97F | 0xAC00..=0xD7FF | 0xF900..=0xFAFF |
        0xFE30..=0xFE4F | 0xFF00..=0xFF60 | 0xFFE0..=0xFFE6)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn look(px: i32) -> Look {
        Look {
            face: "Segoe UI".into(),
            px,
            dpi: 96,
            table_max: 480,
        }
    }

    fn rtf(text: &str, look: &Look) -> String {
        String::from_utf8(to_rtf(text, look)).unwrap()
    }

    #[test]
    fn pipe_tables_become_rtf_rows_and_keep_escaped_pipes() {
        let out = rtf(
            "| a \\| b | c |\n| --- | :---: |\n| 1 | 2 |",
            &look(16),
        );
        assert_eq!(out.matches("\\trowd").count(), 2);
        assert_eq!(out.matches("\\cellx").count(), 4);
        assert!(out.contains("a | b"));
        assert_eq!(out.matches("\\row\n").count(), 2);
    }

    #[test]
    fn dollar_text_stays_plain_and_does_not_render_pictures() {
        let out = rtf("$E=mc^2$", &look(16));
        assert!(!out.contains("\\pngblip"));
        assert!(out.contains("E=mc^2"));
    }

    #[test]
    fn headings_lists_and_emphasis_use_rtf_controls() {
        let out = rtf("# 标题\n- 第一项\n1. 第二项\n**粗体** 与 `code`", &look(16));
        assert!(out.contains("\\b \\u26631?\\u39064?"));
        assert!(out.contains("\\li360"));
        assert!(out.contains("\\u8226?"));
        assert!(out.contains("1.\\tab"));
        assert!(out.contains("{\\b \\u31895?\\u20307?}"));
        assert!(out.contains("{\\f1 code}"));
    }

    #[test]
    fn non_ascii_text_is_encoded_with_unicode_escapes() {
        let out = rtf("表格\n\n下一段", &look(16));
        assert!(out.contains("\\u34920?\\u26684?"));
        assert_eq!(out.matches("\\par\n").count(), 2);
    }
}
