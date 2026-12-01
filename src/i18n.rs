use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicU8, Ordering},
    OnceLock,
};
use windows_sys::Win32::Globalization::GetUserDefaultUILanguage;

pub const PREFERENCES: &[(&str, &str)] = &[
    ("system", "跟随系统"),
    ("zh-Hans", "简体中文"),
    ("zh-Hant", "繁體中文"),
    ("en", "English"),
    ("ja", "日本語"),
];
const LANGUAGES: [&str; 4] = ["zh-Hans", "zh-Hant", "en", "ja"];
static ACTIVE: AtomicU8 = AtomicU8::new(0);

fn system_language(id: u16) -> &'static str {
    match id & 0x3ff {
        0x04 if matches!(id, 0x0404 | 0x0c04 | 0x1404 | 0x7c04) => "zh-Hant",
        0x04 => "zh-Hans",
        0x11 => "ja",
        _ => "en",
    }
}

pub fn apply(preference: &str) {
    let index = LANGUAGES
        .iter()
        .position(|&id| id == preference)
        .unwrap_or_else(|| {
            let locale = system_language(unsafe { GetUserDefaultUILanguage() });
            LANGUAGES.iter().position(|&id| id == locale).unwrap()
        });
    ACTIVE.store(index as u8, Ordering::Relaxed);
}

pub fn language() -> &'static str {
    LANGUAGES[ACTIVE.load(Ordering::Relaxed) as usize]
}

const RESOURCES: [&str; 4] = [
    include_str!("i18n/core.tsv"),
    include_str!("i18n/settings.tsv"),
    include_str!("i18n/popup.tsv"),
    include_str!("i18n/backend.tsv"),
];

struct Catalog {
    entries: HashMap<&'static str, [&'static str; 4]>,
    // Only application-authored notices pass through the template matcher.
    templates: Vec<(&'static str, Vec<&'static str>)>,
}

fn catalog() -> &'static Catalog {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    CATALOG.get_or_init(|| {
        let mut entries = HashMap::new();
        let mut templates = Vec::new();
        for line in RESOURCES
            .iter()
            .flat_map(|s| s.lines())
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let mut parts = line.split('\t').map(|s| {
                // A few multiline notices are stored as one TSV record. Intern
                // those fields once, with the same lifetime as the catalog.
                if s.contains(r"\n") {
                    &*Box::leak(
                        s.replace(r"\r\n", "\r\n")
                            .replace(r"\n", "\n")
                            .into_boxed_str(),
                    )
                } else {
                    s
                }
            });
            if let (Some(key), Some(hant), Some(en), Some(ja)) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                if entries.contains_key(key) {
                    continue;
                }
                if key.contains("{0}") {
                    let mut pieces = Vec::new();
                    let mut rest = key;
                    for i in 0..10 {
                        let marker = format!("{{{i}}}");
                        let Some((prefix, suffix)) = rest.split_once(&marker) else {
                            break;
                        };
                        pieces.push(prefix);
                        rest = suffix;
                    }
                    pieces.push(rest);
                    templates.push((key, pieces));
                }
                entries.insert(key, [key, hant, en, ja]);
            }
        }
        // A detailed notice should match before a shorter general template.
        templates.sort_by_key(|(_, pieces)| {
            std::cmp::Reverse(pieces.iter().map(|p| p.len()).sum::<usize>())
        });
        Catalog { entries, templates }
    })
}

pub fn tr(text: &str) -> &str {
    let index = ACTIVE.load(Ordering::Relaxed) as usize;
    if index == 0 {
        return text;
    }
    catalog()
        .entries
        .get(text)
        .map_or(text, |translations| translations[index])
}

fn interpolate(pattern: &str, args: &[&str]) -> String {
    let mut output = String::with_capacity(pattern.len());
    let mut rest = pattern;
    while let Some(index) = rest.find('{') {
        output.push_str(&rest[..index]);
        rest = &rest[index..];
        let bytes = rest.as_bytes();
        if bytes.len() >= 3 && bytes[1].is_ascii_digit() && bytes[2] == b'}' {
            if let Some(value) = args.get((bytes[1] - b'0') as usize) {
                output.push_str(value);
                rest = &rest[3..];
                continue;
            }
        }
        output.push('{');
        rest = &rest[1..];
    }
    output.push_str(rest);
    output
}

pub fn format(key: &str, args: &[&str]) -> String {
    interpolate(tr(key), args)
}

fn captures<'a>(text: &'a str, pieces: &[&str]) -> Option<Vec<&'a str>> {
    let (first, remaining) = pieces.split_first()?;
    let (last, middle) = remaining.split_last()?;
    let mut rest = text.strip_prefix(first)?.strip_suffix(last)?;
    let mut args = Vec::with_capacity(remaining.len());
    for delimiter in middle {
        if delimiter.is_empty() {
            return None;
        }
        let (value, tail) = rest.split_once(delimiter)?;
        args.push(value);
        rest = tail;
    }
    args.push(rest);
    Some(args)
}

/// Localize an application message. OCR output, translations and field values
/// must be rendered verbatim through their own display paths.
pub fn message(text: &str) -> String {
    let index = ACTIVE.load(Ordering::Relaxed) as usize;
    if index == 0 {
        return text.to_owned();
    }
    let catalog = catalog();
    if let Some(row) = catalog.entries.get(text) {
        return row[index].into();
    }
    for (key, pieces) in &catalog.templates {
        if let Some(args) = captures(text, pieces) {
            return interpolate(catalog.entries[key][index], &args);
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_windows_languages_and_keeps_interpolated_values_opaque() {
        assert_eq!(system_language(0x0804), "zh-Hans");
        assert_eq!(system_language(0x0c04), "zh-Hant");
        assert_eq!(system_language(0x0411), "ja");
        assert_eq!(system_language(0x040c), "en");
        let args = captures("仓库 my/{1} 返回 404。", &["仓库 ", " 返回 ", "。"]).unwrap();
        assert_eq!(interpolate("{1} from {0}", &args), "404 from my/{1}");
    }

    #[test]
    fn catalogs_have_four_complete_columns_and_matching_placeholders() {
        for row in RESOURCES
            .iter()
            .flat_map(|s| s.lines())
            .filter(|s| !s.is_empty() && !s.starts_with('#'))
        {
            let cols: Vec<_> = row.split('\t').collect();
            assert_eq!(cols.len(), 4, "{row}");
            assert!(cols.iter().all(|s| !s.trim().is_empty()), "{row}");
            for i in 0..10 {
                let marker = format!("{{{i}}}");
                assert!(
                    cols[1..]
                        .iter()
                        .all(|s| s.contains(&marker) == cols[0].contains(&marker)),
                    "{row}"
                );
            }
        }
    }
}
