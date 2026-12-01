use super::{read_credential, save, write_credential, Config};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use url::{Host, Url};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnlineService {
    pub id: String,
    pub name: String,
    pub base: String,
    pub model: String,
}

impl OnlineService {
    pub(super) fn legacy(base: &str, model: &str) -> Self {
        let base = base.trim().trim_end_matches('/');
        let name = Url::parse(base)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned))
            .unwrap_or_else(|| "原有翻译服务".into());
        Self {
            id: legacy_id(base),
            name,
            base: base.into(),
            model: model.trim().into(),
        }
    }

    fn credential_target(&self) -> String {
        let base = self.base.trim().trim_end_matches('/');
        // A migrated profile can use its original Windows credential *only* at its original URL.
        if self.id == legacy_id(base) {
            return format!("SnipText/{base}");
        }
        let mut hash = Sha256::new();
        hash.update(self.id.as_bytes());
        hash.update([0]);
        hash.update(base.as_bytes());
        format!("SnipText/service/{:x}", hash.finalize())
    }
}

fn legacy_id(base: &str) -> String {
    format!("legacy-{:x}", Sha256::digest(base.as_bytes()))
}

pub fn new_service_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "s-{time:x}-{:x}-{:x}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn validate_services(services: &[OnlineService]) -> Result<(), String> {
    let mut ids = HashSet::new();
    for (index, service) in services.iter().enumerate() {
        if service.id.is_empty()
            || !service
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            || !ids.insert(&service.id)
        {
            return Err(format!(
                "第 {} 个翻译服务的标识无效，请删除后重新添加。",
                index + 1
            ));
        }
        if service.name.trim().is_empty() || service.name.chars().any(char::is_control) {
            return Err(format!("请填写第 {} 个翻译服务的名称。", index + 1));
        }
        if service.model.trim().is_empty() || service.model.chars().any(char::is_control) {
            return Err(format!("请填写「{}」的模型名称。", service.name));
        }
        let url = Url::parse(service.base.trim())
            .map_err(|_| format!("请填写「{}」的完整 API 地址。", service.name))?;
        let local = match url.host() {
            Some(Host::Domain(host)) => host == "localhost",
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            None => false,
        };
        if url.host().is_none()
            || !(url.scheme() == "https" || (url.scheme() == "http" && local))
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || service.base.chars().any(char::is_control)
        {
            return Err(format!(
                "请为「{}」填写 HTTPS API 地址。本机服务也支持 HTTP。",
                service.name
            ));
        }
    }
    Ok(())
}

pub fn read_service_key(service: &OnlineService) -> Result<String, String> {
    read_credential(&service.credential_target())
}

pub fn save_with_service_keys(
    next: &Config,
    old: &Config,
    edits: &HashMap<String, String>,
) -> Result<(), String> {
    persist(next, old, edits, read_credential, write_credential, save)
}

fn persist(
    next: &Config,
    old: &Config,
    edits: &HashMap<String, String>,
    mut read: impl FnMut(&str) -> Result<String, String>,
    mut write: impl FnMut(&str, &str) -> Result<(), String>,
    save_file: impl FnOnce(&Config) -> Result<(), String>,
) -> Result<(), String> {
    validate_services(&next.online_services)?;
    let previous_targets: HashSet<_> = old
        .online_services
        .iter()
        .map(OnlineService::credential_target)
        .collect();
    let mut retained = HashSet::new();
    let mut changes = Vec::new();
    for service in &next.online_services {
        let target = service.credential_target();
        retained.insert(target.clone());
        if let Some(key) = edits.get(&service.id) {
            if key.chars().any(char::is_control) {
                return Err(format!(
                    "「{}」的密钥含有换行等无效字符，请重新粘贴。",
                    service.name
                ));
            }
            changes.push((target, key.trim()));
        } else if !previous_targets.contains(&target) {
            // A new profile or endpoint starts without a secret until the user provides one.
            changes.push((target, ""));
        }
    }
    for target in previous_targets.difference(&retained) {
        changes.push((target.clone(), ""));
    }
    let mut writes = Vec::new();
    for (target, desired) in changes {
        let original = read(&target)?;
        if original != desired {
            writes.push((target, original, desired));
        }
    }

    let mut completed = 0;
    let result = (|| {
        for (target, _, key) in &writes {
            write(target, key)?;
            completed += 1;
        }
        save_file(next)
    })();
    if let Err(error) = result {
        let mut restored = true;
        for (target, original, _) in writes[..completed].iter().rev() {
            if write(target, original).is_err() {
                restored = false;
            }
        }
        return if restored {
            Err(error)
        } else {
            Err(format!("{error} 请在翻译设置中重新核对密钥。"))
        };
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::decode;
    use std::cell::{Cell, RefCell};

    fn profile(id: &str, base: &str) -> OnlineService {
        OnlineService {
            id: id.into(),
            name: format!("服务 {id}"),
            base: base.into(),
            model: "chat".into(),
        }
    }

    #[test]
    fn legacy_migration_binds_the_existing_key_to_only_its_original_profile_and_url() {
        let cfg = decode(br#"{"base":"https://old.example/v1/","model":"original"}"#).unwrap();
        let legacy = &cfg.online_services[0];
        assert_eq!(legacy.name, "old.example");
        assert_eq!(legacy.model, "original");
        let target = "SnipText/https://old.example/v1";
        assert_eq!(legacy.credential_target(), target);
        assert_ne!(profile("other", &legacy.base).credential_target(), target);
        let moved = OnlineService {
            base: "https://new.example/v1".into(),
            ..legacy.clone()
        };
        assert_ne!(moved.credential_target(), target);
        assert_eq!(
            decode(&serde_json::to_vec(&cfg).unwrap())
                .unwrap()
                .online_services,
            cfg.online_services
        );
        assert!(
            decode(br#"{"online_services":[],"base":"https://old.example"}"#)
                .unwrap()
                .online_services
                .is_empty()
        );
        assert!(decode(br#"{"base":"","model":""}"#)
            .unwrap()
            .online_services
            .is_empty());
        assert_eq!(
            decode(b"{}").unwrap().online_services,
            Config::default().online_services
        );
    }

    #[test]
    fn migration_never_supplies_a_missing_endpoint_or_model() {
        assert!(Config::default().online_services.is_empty());
        for source in [
            r#"{}"#,
            r#"{"model":"user-model"}"#,
            r#"{"base":"   ","model":"user-model"}"#,
        ] {
            assert!(decode(source.as_bytes())
                .unwrap()
                .online_services
                .is_empty());
        }
        for source in [
            r#"{"base":"https://saved.example/v1"}"#,
            r#"{"base":"https://saved.example/v1","model":"  "}"#,
        ] {
            let list = decode(source.as_bytes()).unwrap().online_services;
            assert_eq!(list.len(), 1);
            assert_eq!(list[0].name, "saved.example");
            assert_eq!(list[0].model, "");
            assert_eq!(
                list[0].credential_target(),
                "SnipText/https://saved.example/v1"
            );
        }
    }

    #[test]
    fn existing_list_preserves_user_names_and_order_even_with_legacy_fields() {
        let mut first = profile("1", "https://second.example");
        let mut second = profile("2", "https://first.example");
        first.name = "工作备用".into();
        second.name = "个人服务".into();
        let expected = vec![first, second];
        let serialized = serde_json::json!({
            "base": "https://old.example",
            "model": "unused",
            "online_services": expected,
        });
        assert_eq!(
            decode(&serde_json::to_vec(&serialized).unwrap())
                .unwrap()
                .online_services,
            expected
        );
    }

    #[test]
    fn credentials_are_independent_and_removed_or_moved_services_do_not_retain_keys() {
        let first = profile("first", "https://api.example/v1");
        let second = profile("second", &first.base);
        let original = Config {
            online_services: vec![first.clone(), second.clone()],
            ..Config::default()
        };
        let mut next = original.clone();
        next.online_services.reverse();
        next.online_services[1].base = "https://new.example/v1".into();
        let edits = HashMap::from([(second.id.clone(), "new-second-secret".into())]);
        let initial = HashMap::from([
            (first.credential_target(), "first-secret".to_owned()),
            (second.credential_target(), "second-secret".to_owned()),
        ]);
        let store = RefCell::new(initial);
        let read = |target: &str| Ok(store.borrow().get(target).cloned().unwrap_or_default());
        let write = |target: &str, key: &str| {
            if key.is_empty() {
                store.borrow_mut().remove(target);
            } else {
                store.borrow_mut().insert(target.into(), key.into());
            }
            Ok(())
        };
        persist(&next, &original, &edits, read, write, |cfg| {
            let encoded = serde_json::to_string(cfg).unwrap();
            assert!(!encoded.contains("secret"));
            assert_eq!(
                decode(encoded.as_bytes()).unwrap().online_services,
                next.online_services
            );
            Ok(())
        })
        .unwrap();
        assert_eq!(store.borrow().len(), 1);
        assert_eq!(
            read(&second.credential_target()).unwrap(),
            "new-second-secret"
        );
        assert_eq!(
            read(&next.online_services[1].credential_target()).unwrap(),
            ""
        );
        let empty = Config {
            online_services: vec![],
            ..next.clone()
        };
        persist(&empty, &next, &HashMap::new(), read, write, |_| Ok(())).unwrap();
        assert!(store.borrow().is_empty());
    }

    #[test]
    fn credential_or_file_failure_restores_all_prior_secrets() {
        let old = Config {
            online_services: vec![
                profile("a", "https://a.example"),
                profile("b", "https://b.example"),
            ],
            ..Config::default()
        };
        let keys = HashMap::from([("a".into(), "aa".into()), ("b".into(), "bb".into())]);
        let previous: HashMap<_, _> = old
            .online_services
            .iter()
            .map(|s| (s.credential_target(), s.id.clone()))
            .collect();
        for fail_during_write in [true, false] {
            let store = RefCell::new(previous.clone());
            let attempts = Cell::new(0);
            let result = persist(
                &old,
                &old,
                &keys,
                |target| Ok(store.borrow()[target].clone()),
                |target, key| {
                    attempts.set(attempts.get() + 1);
                    if fail_during_write && attempts.get() == 2 {
                        return Err("credential unavailable".into());
                    }
                    store.borrow_mut().insert(target.into(), key.into());
                    Ok(())
                },
                |_| Err("disk full".into()),
            );
            assert!(result.is_err());
            assert_eq!(*store.borrow(), previous);
        }
    }

    #[test]
    fn accepts_local_endpoints_and_distinct_ids_and_rejects_invalid_profiles() {
        assert_ne!(new_service_id(), new_service_id());
        let local = profile("a", "http://[::1]:8000/v1");
        assert!(validate_services(std::slice::from_ref(&local)).is_ok());
        assert!(validate_services(&[local.clone(), local]).is_err());
        for base in [
            "http://example.org",
            "https://name:password@example.org",
            "https://example.org?key=secret",
        ] {
            assert!(validate_services(&[profile("s", base)]).is_err());
        }
    }
}
