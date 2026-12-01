#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Language {
    SimplifiedChinese,
    English,
    TraditionalChinese,
    Japanese,
    Korean,
    French,
    German,
    Spanish,
    Russian,
}

impl Language {
    pub const ALL: &'static [Self] = &[
        Self::SimplifiedChinese,
        Self::English,
        Self::TraditionalChinese,
        Self::Japanese,
        Self::Korean,
        Self::French,
        Self::German,
        Self::Spanish,
        Self::Russian,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "简体中文",
            Self::TraditionalChinese => "繁体中文",
            Self::English => "英语",
            Self::Japanese => "日语",
            Self::Korean => "韩语",
            Self::French => "法语",
            Self::German => "德语",
            Self::Spanish => "西班牙语",
            Self::Russian => "俄语",
        }
    }

    pub fn short_label(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "简中",
            Self::TraditionalChinese => "繁中",
            Self::Spanish => "西语",
            _ => self.label(),
        }
    }

    pub(super) fn prompt_name(self) -> &'static str {
        match self {
            Self::SimplifiedChinese => "Simplified Chinese",
            Self::English => "English",
            Self::TraditionalChinese => "Traditional Chinese",
            Self::Japanese => "Japanese",
            Self::Korean => "Korean",
            Self::French => "French",
            Self::German => "German",
            Self::Spanish => "Spanish",
            Self::Russian => "Russian",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LanguagePair {
    pub source: Language,
    pub target: Language,
}

impl LanguagePair {
    pub(super) const EN_ZH: Self = Self {
        source: Language::English,
        target: Language::SimplifiedChinese,
    };

    pub fn reversed(self) -> Self {
        Self {
            source: self.target,
            target: self.source,
        }
    }

    pub fn detect(text: &str) -> Self {
        Self::infer(text, Language::English)
    }

    pub fn detect_for_ocr(text: &str, ocr_language: &str) -> Self {
        let hint = match ocr_language {
            "zh-Hant" => Language::TraditionalChinese,
            "ja" => Language::Japanese,
            "ko" => Language::Korean,
            "ru" => Language::Russian,
            "zh-Hans" => Language::SimplifiedChinese,
            _ => return Self::detect(text),
        };
        Self::infer(text, hint)
    }

    fn infer(text: &str, hint: Language) -> Self {
        use Language::*;
        let (mut han, mut kana, mut hangul, mut cyrillic, mut latin) = (0usize, 0, 0, 0, 0);
        let mut word = 0;
        for c in text.chars() {
            if is_latin_letter(c) {
                // A technical name such as "JavaScript" should not outweigh
                // a surrounding sentence just because it has many letters.
                if word < 2 {
                    latin += 1;
                    word += 1;
                }
                continue;
            }
            if matches!(c, '\u{0300}'..='\u{036f}') {
                continue;
            }
            word = 0;
            if !c.is_alphabetic() {
                continue;
            }
            match c as u32 {
                0x3400..=0x4dbf
                | 0x4e00..=0x9fff
                | 0xf900..=0xfaff
                | 0x20000..=0x2fa1f
                | 0x30000..=0x3347f => han += 1,
                0x3040..=0x30ff | 0x31f0..=0x31ff | 0xff66..=0xff9f => kana += 1,
                0x1100..=0x11ff
                | 0x3130..=0x318f
                | 0xa960..=0xa97f
                | 0xac00..=0xd7ff
                | 0xffa0..=0xffdc => hangul += 1,
                0x0400..=0x052f | 0xa640..=0xa69f => cyrillic += 1,
                _ => (),
            }
        }
        let cjk = han + kana + hangul;
        let source = if cjk > 0 && cjk >= latin && cjk >= cyrillic {
            if kana > 0 && kana >= hangul {
                Japanese
            } else if hangul > 0 {
                Korean
            } else if matches!(hint, TraditionalChinese | Japanese | Korean) {
                hint
            } else {
                SimplifiedChinese
            }
        } else if cyrillic > 0 && cyrillic >= latin {
            Russian
        } else if latin > 0 {
            English
        } else {
            hint
        };
        let target = if matches!(source, SimplifiedChinese | TraditionalChinese) {
            English
        } else {
            SimplifiedChinese
        };
        Self { source, target }
    }
}

pub(super) fn is_latin_letter(c: char) -> bool {
    c.is_alphabetic()
        && matches!(c, 'a'..='z' | 'A'..='Z' | '\u{00c0}'..='\u{024f}' | '\u{1e00}'..='\u{1eff}' | '\u{fb00}'..='\u{fb06}' | '\u{ff21}'..='\u{ff3a}' | '\u{ff41}'..='\u{ff5a}')
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn common_mixed_ocr_and_pure_scripts_select_the_expected_direction() {
        use Language::*;
        for (text, source, target) in [
            ("请按 Ctrl+C 复制", SimplifiedChinese, English),
            ("Press Enter 键 to continue", English, SimplifiedChinese),
            (
                "打开 JavaScript 设置 2025 / 60%",
                SimplifiedChinese,
                English,
            ),
            ("English sentences.", English, SimplifiedChinese),
            ("ページを保存 123", Japanese, SimplifiedChinese),
            ("파일 열기", Korean, SimplifiedChinese),
            ("Сохранить файл", Russian, SimplifiedChinese),
            ("标点 1/2...!", SimplifiedChinese, English),
        ] {
            assert_eq!(
                LanguagePair::detect(text),
                LanguagePair { source, target },
                "{text}"
            );
        }
        assert_eq!(
            LanguagePair::detect_for_ocr("設定", "zh-Hant").source,
            TraditionalChinese
        );
        assert_eq!(LanguagePair::detect_for_ocr("設定", "ja").source, Japanese);
        assert_eq!(
            LanguagePair::detect_for_ocr("123 / 456", "ru").source,
            Russian
        );
        assert_eq!(LanguagePair::detect_for_ocr("Open", "ja").source, English);
        assert_eq!(LanguagePair::detect("123 / 456"), LanguagePair::EN_ZH);
        assert_eq!(
            LanguagePair::EN_ZH.reversed().reversed(),
            LanguagePair::EN_ZH
        );
    }
}
