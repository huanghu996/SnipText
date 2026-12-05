use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{GetLastError, ERROR_NOT_FOUND},
    Security::Credentials::*,
    Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH},
    UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN},
};
mod services;
pub use services::{
    new_service_id, read_service_key, requires_http_consent, save_with_service_keys,
    validate_services, OnlineService, ThinkingLevel,
};

pub const ACTIONS: [&str; 3] = ["截图", "OCR 并复制", "截图翻译"];
pub const MAX_ONLINE_CONCURRENCY: u32 = 8;
pub const MIN_OCR_TIMEOUT_SECS: u32 = 5;
pub const MAX_OCR_TIMEOUT_SECS: u32 = 120;
pub const MAX_TRANSLATION_PROMPT_CHARS: usize = 2000;
pub const LANGUAGES: [(&str, &str); 6] = [
    ("zh-Hans", "中英文（默认）"),
    ("en", "英语专用"),
    ("zh-Hant", "繁體中文"),
    ("ja", "日本語"),
    ("ko", "한국어"),
    ("ru", "Русский"),
];

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(default)]
pub struct Config {
    #[serde(default = "previous_ui_language")]
    pub ui_language: String,
    pub keys: [String; 3],
    pub toolbar_buttons: [bool; 5],
    pub screenshot_directory: Option<PathBuf>,
    pub language: String,
    pub ocr_auto_copy: bool,
    pub ocr_tables: bool,
    #[serde(deserialize_with = "read_ocr_timeout")]
    pub ocr_timeout_secs: u32,
    pub warm_ocr: bool,
    pub warm_tables: bool,
    pub offline: bool,
    pub stream_translation: bool,
    #[serde(deserialize_with = "read_translation_prompt")]
    pub translation_system_prompt: String,
    #[serde(deserialize_with = "read_preview_delay")]
    pub local_preview_delay_secs: u32,
    #[serde(deserialize_with = "read_online_concurrency")]
    pub online_concurrency: u32,
    pub online_services: Vec<OnlineService>,
    pub local_translation_position: Option<usize>,
    pub autostart: bool,
    pub auto_update: bool,
    pub update_repo: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            ui_language: "system".into(),
            keys: ["Alt+A".into(), "Alt+S".into(), "Alt+Q".into()],
            toolbar_buttons: [true; 5],
            screenshot_directory: None,
            language: "zh-Hans".into(),
            ocr_auto_copy: true,
            ocr_tables: true,
            ocr_timeout_secs: 15,
            warm_ocr: true,
            warm_tables: true,
            offline: false,
            stream_translation: true,
            translation_system_prompt: String::new(),
            local_preview_delay_secs: 3,
            online_concurrency: 1,
            online_services: Vec::new(),
            local_translation_position: None,
            autostart: true,
            auto_update: true,
            update_repo: "huanghu996/SnipText".into(),
        }
    }
}

// Layouts saved before the interface language selector used Simplified Chinese.
fn previous_ui_language() -> String {
    "zh-Hans".into()
}

fn read_preview_delay<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    u32::deserialize(d).map(|seconds| seconds.min(60))
}

fn read_ocr_timeout<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    u32::deserialize(d).map(|seconds| seconds.clamp(MIN_OCR_TIMEOUT_SECS, MAX_OCR_TIMEOUT_SECS))
}

fn read_translation_prompt<'de, D: serde::Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    String::deserialize(d).map(|text| text.chars().take(MAX_TRANSLATION_PROMPT_CHARS).collect())
}

fn read_online_concurrency<'de, D: serde::Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    i64::deserialize(d).map(|n| n.clamp(1, i64::from(MAX_ONLINE_CONCURRENCY)) as u32)
}

impl Config {
    pub fn local_position(&self) -> usize {
        let count = self.online_services.len();
        self.local_translation_position.unwrap_or(count).min(count)
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

pub(crate) fn multiline_wide(text: &str) -> Vec<u16> {
    let mut result = Vec::with_capacity(text.len().saturating_add(1));
    let mut after_cr = false;
    for unit in text.encode_utf16() {
        match unit {
            10 if after_cr => (),
            13 | 10 => result.extend_from_slice(&[13, 10]),
            0 => result.push(0xfffd),
            _ => result.push(unit),
        }
        after_cr = unit == 13;
    }
    result.push(0);
    result
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Chord {
    pub modifiers: u32,
    pub key: u32,
}

impl Chord {
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut modifiers = 0;
        let mut key = None;
        for token in s.split('+').map(|v| v.trim().to_ascii_uppercase()) {
            let modifier = match token.as_str() {
                "ALT" => MOD_ALT,
                "CTRL" | "CONTROL" => MOD_CONTROL,
                "SHIFT" => MOD_SHIFT,
                "WIN" => MOD_WIN,
                _ => 0,
            };
            if modifier != 0 {
                if modifiers & modifier != 0 {
                    return Err("组合键中有重复的修饰键。".into());
                }
                modifiers |= modifier;
                continue;
            }
            let vk = match token.as_str() {
                "SPACE" => 0x20,
                "PRINTSCREEN" | "PRTSC" => 0x2c,
                v if v.len() == 1 && v.as_bytes()[0].is_ascii_alphanumeric() => {
                    v.as_bytes()[0] as u32
                }
                v if v.starts_with('F') => v[1..]
                    .parse::<u32>()
                    .ok()
                    .filter(|n| (1..=24).contains(n))
                    .map(|n| 0x6f + n)
                    .ok_or_else(|| "功能键范围为 F1 到 F24。".to_string())?,
                _ => {
                    return Err(format!(
                        "无法识别快捷键「{s}」。例如 Alt+A 或 Ctrl+Shift+F8。"
                    ))
                }
            };
            if key.replace(vk).is_some() {
                return Err("请仅指定一个主键。".into());
            }
        }
        let key = key.ok_or("组合键缺少字母、数字或功能键。")?;
        if modifiers == 0 && key != 0x2c && !(0x70..=0x87).contains(&key) {
            return Err("字母、数字和空格需要配合 Alt、Ctrl、Shift 或 Win。".into());
        }
        Ok(Self { modifiers, key })
    }
}

pub fn chords(cfg: &Config) -> Result<[Chord; 3], (usize, String)> {
    let [a, b, c] = &cfg.keys;
    let parsed = [
        Chord::parse(a).map_err(|e| (0, e))?,
        Chord::parse(b).map_err(|e| (1, e))?,
        Chord::parse(c).map_err(|e| (2, e))?,
    ];
    for (index, chord) in parsed.iter().enumerate() {
        if let Some(other) = parsed[..index]
            .iter()
            .position(|previous| previous == chord)
        {
            return Err((
                index,
                crate::i18n::format(
                    "「{0}」和「{1}」的快捷键重复了，请换一个。",
                    &[
                        crate::i18n::tr(ACTIONS[index]),
                        crate::i18n::tr(ACTIONS[other]),
                    ],
                ),
            ));
        }
    }
    Ok(parsed)
}

fn location() -> Result<PathBuf, String> {
    std::env::var_os("LOCALAPPDATA")
        .map(|p| PathBuf::from(p).join("SnipText").join("settings.json"))
        .ok_or_else(|| "无法找到当前用户的本地配置目录。".into())
}

pub fn load() -> Result<(Config, bool), String> {
    load_from(&location()?)
}

fn load_from(path: &Path) -> Result<(Config, bool), String> {
    match fs::read(path) {
        Ok(bytes) => decode(&bytes)
            .map(|cfg| (cfg, false))
            .map_err(|e| format!("读取设置失败：{e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Older installations can have component data but no saved preferences.
            let first_launch = !path
                .parent()
                .unwrap()
                .try_exists()
                .map_err(|e| format!("读取设置目录失败：{e}"))?;
            let cfg = Config::default();
            save_to(path, &cfg)?;
            Ok((cfg, first_launch))
        }
        Err(e) => Err(format!("读取设置失败：{e}")),
    }
}

fn decode(bytes: &[u8]) -> serde_json::Result<Config> {
    let fields: serde_json::Value = serde_json::from_slice(bytes)?;
    let legacy = fields.get("online_services").is_none() && fields.get("base").is_some();
    if legacy {
        #[derive(Deserialize)]
        struct LegacyTranslation {
            base: Option<String>,
            model: Option<String>,
        }
        let old: LegacyTranslation = serde_json::from_value(fields.clone())?;
        let mut cfg: Config = serde_json::from_value(fields)?;
        if let Some(base) = old.base.filter(|s| !s.trim().is_empty()) {
            cfg.online_services.push(OnlineService::legacy(
                &base,
                old.model.as_deref().unwrap_or_default(),
            ));
        }
        return Ok(cfg);
    }
    serde_json::from_value(fields)
}

pub fn save(cfg: &Config) -> Result<(), String> {
    save_to(&location()?, cfg)
}

fn save_to(path: &Path, cfg: &Config) -> Result<(), String> {
    fs::create_dir_all(path.parent().unwrap()).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("new");
    let bytes = serde_json::to_vec_pretty(cfg).map_err(|e| e.to_string())?;
    fs::write(&tmp, bytes).map_err(|e| format!("写入设置失败：{e}"))?;
    let source = wide(&tmp.to_string_lossy());
    let dest = wide(&path.to_string_lossy());
    if unsafe {
        MoveFileExW(
            source.as_ptr(),
            dest.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        return Err(format!("保存设置失败：{}", std::io::Error::last_os_error()));
    }
    Ok(())
}

fn read_credential(target: &str) -> Result<String, String> {
    let target = wide(target);
    let mut value = ptr::null_mut();
    unsafe {
        if CredReadW(target.as_ptr(), CRED_TYPE_GENERIC, 0, &mut value) == 0 {
            return if GetLastError() == ERROR_NOT_FOUND {
                Ok(String::new())
            } else {
                Err(format!(
                    "读取 Windows 凭据失败：{}",
                    std::io::Error::last_os_error()
                ))
            };
        }
        let data = if (*value).CredentialBlobSize == 0 {
            Vec::new()
        } else {
            std::slice::from_raw_parts(
                (*value).CredentialBlob,
                (*value).CredentialBlobSize as usize,
            )
            .to_vec()
        };
        CredFree(value.cast());
        String::from_utf8(data).map_err(|_| "API 密钥格式无效。".into())
    }
}

fn write_credential(target: &str, secret: &str) -> Result<(), String> {
    let mut target = wide(target);
    unsafe {
        if secret.is_empty() {
            if CredDeleteW(target.as_ptr(), CRED_TYPE_GENERIC, 0) != 0
                || GetLastError() == ERROR_NOT_FOUND
            {
                return Ok(());
            }
        } else {
            let mut cred: CREDENTIALW = std::mem::zeroed();
            cred.Type = CRED_TYPE_GENERIC;
            cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
            cred.TargetName = target.as_mut_ptr();
            cred.CredentialBlob = secret.as_ptr() as *mut u8;
            cred.CredentialBlobSize = secret.len() as u32;
            if CredWriteW(&cred, 0) != 0 {
                return Ok(());
            }
        }
    }
    Err(format!(
        "保存 Windows 凭据失败：{}",
        std::io::Error::last_os_error()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multiline_wide_preserves_mixed_scripts_and_normalizes_only_linebreaks_and_nul() {
        let input = "\n简中\r繁中\r\n日本語😀\0\r\r\n\n";
        let expected: Vec<u16> = "\r\n简中\r\n繁中\r\n日本語😀�\r\n\r\n\r\n"
            .encode_utf16()
            .chain([0])
            .collect();
        assert_eq!(multiline_wide(input), expected);
        assert_eq!(multiline_wide(""), vec![0]);
    }

    #[test]
    fn only_a_new_profile_initializes_windows_startup() {
        let dir = std::env::temp_dir().join(new_service_id());
        let path = dir.join("settings.json");
        assert!(load_from(&path).unwrap().1);
        assert!(!load_from(&path).unwrap().1);
        // Existing users can have only component data, with no settings file.
        fs::remove_file(&path).unwrap();
        assert!(!load_from(&path).unwrap().1);
        fs::write(&path, "invalid").unwrap();
        assert!(load_from(&path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "invalid");
        fs::remove_file(path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn defaults_and_conflicts() {
        let mut cfg = Config::default();
        assert_eq!(cfg.language, "zh-Hans");
        assert_eq!(cfg.ui_language, "system");
        assert_eq!(cfg.local_preview_delay_secs, 3);
        assert_eq!(cfg.online_concurrency, 1);
        assert!(cfg.ocr_auto_copy);
        assert!(cfg.ocr_tables);
        assert!(cfg.warm_ocr && cfg.warm_tables);
        assert!(cfg.stream_translation);
        assert!(cfg.translation_system_prompt.is_empty());
        let saved: Config = serde_json::from_str(r#"{"language":"en"}"#).unwrap();
        assert_eq!(saved.language, "en");
        assert_eq!(saved.ui_language, "zh-Hans");
        assert_eq!(saved.local_preview_delay_secs, 3);
        assert_eq!(saved.online_concurrency, 1);
        assert!(saved.ocr_auto_copy);
        assert!(saved.ocr_tables);
        assert!(saved.warm_ocr && saved.warm_tables);
        assert!(saved.stream_translation);
        assert!(saved.translation_system_prompt.is_empty());
        cfg.translation_system_prompt = "Use formal wording.\nKeep names as-is.".into();
        let restored = decode(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(restored.translation_system_prompt, cfg.translation_system_prompt);
        let long = "字".repeat(MAX_TRANSLATION_PROMPT_CHARS + 50);
        let clamped = decode(format!(r#"{{"translation_system_prompt":"{long}"}}"#).as_bytes()).unwrap();
        assert_eq!(
            clamped.translation_system_prompt.chars().count(),
            MAX_TRANSLATION_PROMPT_CHARS
        );
        cfg.translation_system_prompt.clear();
        cfg.stream_translation = false;
        assert!(
            !decode(&serde_json::to_vec(&cfg).unwrap())
                .unwrap()
                .stream_translation
        );
        cfg.stream_translation = true;
        cfg.ocr_auto_copy = false;
        assert!(!decode(&serde_json::to_vec(&cfg).unwrap()).unwrap().ocr_auto_copy);
        cfg.ocr_auto_copy = true;
        cfg.ocr_tables = false;
        assert!(!decode(&serde_json::to_vec(&cfg).unwrap()).unwrap().ocr_tables);
        cfg.ocr_tables = true;
        for (input, expected) in [(-3, 1), (0, 1), (1, 1), (4, 4), (8, 8), (60, 8)] {
            let loaded = decode(format!(r#"{{"online_concurrency":{input}}}"#).as_bytes()).unwrap();
            assert_eq!(loaded.online_concurrency, expected);
            assert_eq!(
                decode(&serde_json::to_vec(&loaded).unwrap())
                    .unwrap()
                    .online_concurrency,
                expected
            );
        }
        for (input, expected) in [(0, 0), (7, 7), (60, 60), (86400, 60)] {
            let cfg =
                decode(format!(r#"{{"local_preview_delay_secs":{input}}}"#).as_bytes()).unwrap();
            assert_eq!(cfg.local_preview_delay_secs, expected);
        }
        for (input, expected) in [(0, 5), (15, 15), (120, 120), (600, 120)] {
            let cfg =
                decode(format!(r#"{{"ocr_timeout_secs":{input}}}"#).as_bytes()).unwrap();
            assert_eq!(cfg.ocr_timeout_secs, expected);
        }
        cfg.ui_language = "ja".into();
        let restored = decode(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert_eq!(restored.ui_language, "ja");
        assert_eq!(restored.language, "zh-Hans");
        assert_eq!(chords(&cfg).unwrap().map(|c| c.key), [65, 83, 81]);
        cfg.keys[1] = " a + ALT ".into();
        assert_eq!(chords(&cfg).unwrap_err().0, 1);
        cfg.keys = ["Alt+A".into(), "Alt+S".into(), "Ctrl+".into()];
        assert_eq!(chords(&cfg).unwrap_err().0, 2);
        assert!(Chord::parse("Shift+F24").is_ok());
        for bad in [
            "Alt+F25",
            "Ctrl+Alt",
            "A",
            "Alt++A",
            "Alt+S+Q",
            "Ctrl+Ctrl+Z",
        ] {
            assert!(Chord::parse(bad).is_err(), "{bad}");
        }
    }
    #[test]
    fn older_settings_keep_their_provider_and_show_all_toolbar_buttons() {
        let old = decode(br#"{"base":"https://example.org/v1","model":"custom","keys":["Alt+X","Alt+Y","Alt+Z"]}"#).unwrap();
        assert_eq!(old.toolbar_buttons, [true; 5]);
        assert_eq!(old.screenshot_directory, None);
        assert_eq!(
            (
                old.online_services[0].base.as_str(),
                old.online_services[0].model.as_str()
            ),
            ("https://example.org/v1", "custom")
        );
        assert_eq!(old.keys[0], "Alt+X");
        assert_eq!(old.local_position(), old.online_services.len());
        let mut reordered = old.clone();
        reordered.local_translation_position = Some(0);
        let restored = decode(&serde_json::to_vec(&reordered).unwrap()).unwrap();
        assert_eq!(restored.local_position(), 0);
        reordered.local_translation_position = Some(usize::MAX);
        assert_eq!(reordered.local_position(), reordered.online_services.len());
        let mut new = Config::default();
        assert!(new.online_services.is_empty());
        new.toolbar_buttons = [true, false, true, true, false];
        new.screenshot_directory = Some(PathBuf::from(r"D:\项目 截图"));
        let reloaded: Config = serde_json::from_slice(&serde_json::to_vec(&new).unwrap()).unwrap();
        assert_eq!(reloaded.toolbar_buttons, new.toolbar_buttons);
        assert_eq!(reloaded.screenshot_directory, new.screenshot_directory);
    }
}
