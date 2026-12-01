//! Portable encrypted copies of the saved settings and their Windows credentials.
use crate::config::{self, Config, OnlineService};
use base64::{engine::general_purpose::STANDARD, Engine};
use ring::{
    aead, pbkdf2,
    rand::{SecureRandom, SystemRandom},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::num::NonZeroU32;
use std::path::Path;

const FORMAT: &str = "SnipText encrypted configuration";
const VERSION: u32 = 1;
const MAX_FILE: usize = 4 * 1024 * 1024;
const ROUNDS: NonZeroU32 = NonZeroU32::new(600_000).unwrap();
// Version 1 fixes the algorithms and work factor. Files cannot select weaker settings.
const AAD: &[u8] = b"SnipText/snipconfig/v1/AES-256-GCM/PBKDF2-HMAC-SHA256/600000";
const MALFORMED: &str = "这不是有效的 SnipText 加密配置文件。";
const OPEN_FAILED: &str = "无法解密。请检查口令，或确认配置文件完整。";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    format: String,
    version: u32,
    salt: String,
    nonce: String,
    ciphertext: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Payload {
    settings: Config,
    service_keys: HashMap<String, String>,
}

fn derive_key(password: &str, salt: &[u8; 16]) -> Result<aead::LessSafeKey, String> {
    if password.is_empty() {
        return Err("请输入配置文件的加密口令。".into());
    }
    let mut bytes = [0u8; 32];
    pbkdf2::derive(
        pbkdf2::PBKDF2_HMAC_SHA256,
        ROUNDS,
        salt,
        password.as_bytes(),
        &mut bytes,
    );
    let key = aead::UnboundKey::new(&aead::AES_256_GCM, &bytes);
    bytes.fill(0);
    key.map(aead::LessSafeKey::new)
        .map_err(|_| "无法准备配置文件加密。".into())
}

pub fn export(path: &Path, cfg: &Config, password: &str) -> Result<(), String> {
    export_using(path, cfg, password, config::read_service_key)
}

fn export_using(
    path: &Path,
    cfg: &Config,
    password: &str,
    mut load_key: impl FnMut(&OnlineService) -> Result<String, String>,
) -> Result<(), String> {
    if password.is_empty() {
        return Err("请先输入配置文件的加密口令。".into());
    }
    let mut salt = [0; 16];
    let mut nonce = [0; 12];
    let rng = SystemRandom::new();
    rng.fill(&mut salt)
        .and_then(|_| rng.fill(&mut nonce))
        .map_err(|_| "无法生成加密所需的随机数据。")?;
    let mut keys = HashMap::new();
    for service in &cfg.online_services {
        let key = load_key(service).map_err(|_| {
            "有服务的密钥无法从 Windows 凭据管理器读取。请在翻译设置中重新保存密钥，再导出。"
        })?;
        keys.insert(service.id.clone(), key);
    }
    let mut data = serde_json::to_vec(&Payload {
        settings: cfg.clone(),
        service_keys: keys,
    })
    .map_err(|_| "无法打包当前设置。")?;
    if data.len() > MAX_FILE {
        return Err("配置文件过大，无法导出。".into());
    }
    derive_key(password, &salt)?
        .seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(AAD),
            &mut data,
        )
        .map_err(|_| "配置文件加密失败。")?;
    let envelope = Envelope {
        format: FORMAT.into(),
        version: VERSION,
        salt: STANDARD.encode(salt),
        nonce: STANDARD.encode(nonce),
        ciphertext: STANDARD.encode(data),
    };
    let bytes = serde_json::to_vec(&envelope).map_err(|_| "无法写入加密配置文件。")?;
    if bytes.len() > MAX_FILE {
        return Err("配置文件过大，无法导出。".into());
    }
    replace_atomically(path, &bytes)
}

fn replace_atomically(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or("请选择配置文件的保存位置。")?;
    let (temp, mut file) = loop {
        let temp = parent.join(format!(".snipconfig-{}.tmp", config::new_service_id()));
        match File::create_new(&temp) {
            Ok(file) => break (temp, file),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(_) => return Err("无法在此文件夹创建配置文件，请换一个位置。".into()),
        }
    };
    let write = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    if write.and_then(|_| fs::rename(&temp, path)).is_err() {
        let _ = fs::remove_file(temp);
        return Err("配置文件未保存成功。请检查磁盘空间和文件是否被占用。".into());
    }
    Ok(())
}

pub fn import(path: &Path, password: &str) -> Result<(Config, HashMap<String, String>), String> {
    let mut bytes = Vec::new();
    File::open(path)
        .map_err(|_| "无法打开这个配置文件。")?
        .take(MAX_FILE as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "配置文件读取失败。")?;
    if bytes.len() > MAX_FILE {
        return Err("配置文件过大，无法导入。".into());
    }
    let envelope: Envelope = serde_json::from_slice(&bytes).map_err(|_| MALFORMED)?;
    if envelope.format != FORMAT {
        return Err(MALFORMED.into());
    }
    if envelope.version != VERSION {
        return Err("这个配置文件的版本暂不支持。请确认两台电脑都使用最新版。".into());
    }
    let salt = decode_fixed(&envelope.salt)?;
    let nonce = decode_fixed(&envelope.nonce)?;
    let mut encrypted = STANDARD
        .decode(&envelope.ciphertext)
        .map_err(|_| MALFORMED)?;
    if encrypted.len() < aead::AES_256_GCM.tag_len() {
        return Err(MALFORMED.into());
    }
    let data = derive_key(password, &salt)?
        .open_in_place(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(AAD),
            &mut encrypted,
        )
        .map_err(|_| OPEN_FAILED)?;
    let payload: Payload = serde_json::from_slice(data).map_err(|_| MALFORMED)?;
    let cfg = payload.settings;
    config::validate_services(&cfg.online_services)?;
    config::chords(&cfg).map_err(|(_, reason)| reason)?;
    crate::update::repo_name(&cfg.update_repo)?;
    if !cfg.toolbar_buttons.contains(&true)
        || cfg.online_services.len() != payload.service_keys.len()
        || cfg.online_services.iter().any(|service| {
            payload
                .service_keys
                .get(&service.id)
                .is_none_or(|key| key.chars().any(char::is_control))
        })
    {
        return Err("配置文件中的设置或服务密钥不完整。".into());
    }
    Ok((cfg, payload.service_keys))
}

fn decode_fixed<const N: usize>(input: &str) -> Result<[u8; N], String> {
    STANDARD
        .decode(input)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or_else(|| MALFORMED.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(std::path::PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(config::new_service_id());
            fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn file(&self) -> std::path::PathBuf {
            self.0.join("中文 设置.snipconfig")
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn sample() -> Config {
        let service = OnlineService {
            id: "work".into(),
            name: "工作用途".into(),
            base: "https://custom.example/v1".into(),
            model: "user-model".into(),
            thinking: config::ThinkingLevel::Low,
            trusted_http_base: None,
        };
        Config {
            keys: ["Ctrl+1".into(), "Ctrl+2".into(), "Ctrl+3".into()],
            local_translation_position: Some(1),
            local_preview_delay_secs: 8,
            online_concurrency: 4,
            online_services: vec![
                service.clone(),
                OnlineService {
                    id: "anon".into(),
                    base: "http://second.example.test/v1".into(),
                    trusted_http_base: Some("http://second.example.test/v1".into()),
                    ..service
                },
            ],
            screenshot_directory: Some(std::path::PathBuf::from(r"D:\中文 目录")),
            language: "ja".into(),
            autostart: false,
            ..Config::default()
        }
    }
    #[test]
    fn encrypted_round_trip_preserves_config_key_isolation_and_anonymous_services() {
        let directory = Temp::new();
        let file = directory.file();
        let cfg = sample();
        let export_demo = || {
            export_using(&file, &cfg, "异地 🔑", |s| {
                Ok(if s.id == "work" {
                    "secret-test".into()
                } else {
                    String::new()
                })
            })
            .unwrap()
        };
        export_demo();
        let first = fs::read_to_string(&file).unwrap();
        for key in [
            "secret-test",
            "custom.example",
            "user-model",
            "异地",
            "工作用途",
        ] {
            assert!(!first.contains(key));
        }
        export_demo();
        assert_ne!(fs::read_to_string(&file).unwrap(), first);
        let (restored, keys) = import(&file, "异地 🔑").unwrap();
        assert_eq!(
            serde_json::to_value(restored).unwrap(),
            serde_json::to_value(cfg).unwrap()
        );
        assert_eq!(keys["work"], "secret-test");
        assert_eq!(keys["anon"], "");
    }

    #[test]
    fn wrong_password_and_tampering_are_rejected_without_returning_secrets() {
        let directory = Temp::new();
        let file = directory.file();
        export_using(&file, &sample(), "correct", |_| Ok("sensitive".into())).unwrap();
        assert_eq!(import(&file, "typo").unwrap_err(), OPEN_FAILED);
        let mut envelope: Envelope = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let mut bytes = STANDARD.decode(envelope.ciphertext).unwrap();
        bytes[0] ^= 1;
        envelope.ciphertext = STANDARD.encode(bytes);
        fs::write(&file, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert_eq!(import(&file, "correct").unwrap_err(), OPEN_FAILED);
        envelope.version += 1;
        fs::write(&file, serde_json::to_vec(&envelope).unwrap()).unwrap();
        assert!(import(&file, "correct").unwrap_err().contains("版本"));
    }

    #[test]
    fn missing_credentials_preserve_previous_file_and_import_rejects_plaintext_and_large_files() {
        let directory = Temp::new();
        let file = directory.file();
        fs::write(&file, b"previous").unwrap();
        assert!(export_using(&file, &sample(), "correct", |_| Err(
            "private diagnostic".into()
        ))
        .is_err());
        assert_eq!(fs::read(&file).unwrap(), b"previous");
        assert!(export_using(&file, &sample(), "", |_| panic!("must not read keys")).is_err());
        fs::write(&file, serde_json::to_vec(&sample()).unwrap()).unwrap();
        assert_eq!(import(&file, "correct").unwrap_err(), MALFORMED);
        File::create(&file)
            .unwrap()
            .set_len(MAX_FILE as u64 + 1)
            .unwrap();
        assert!(import(&file, "correct").unwrap_err().contains("过大"));
    }
}
