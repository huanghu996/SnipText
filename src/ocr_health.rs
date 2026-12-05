use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs,
    io::{Read, Write},
    os::windows::{ffi::OsStringExt, fs::MetadataExt},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};
use windows_sys::{
    core::w,
    Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ},
};

pub(crate) const UNAVAILABLE: &str =
    "文字识别暂时不可用。请检查网络连接，右键托盘图标，选择「检查并修复文字识别」。";
// SHA-256 of the 16 file digests, in sorted relative-name order, from the
// verified upstream RapidOCR-json v0.2.0 package used by our installer.
const PAYLOAD: &str = "a4472a51bbf0f64e6f5e0219d8e5a9e8a07e5c8b4c639df1138da802e347af19";
// Requests arriving during the same failed repair share that failure. An
// explicit retry after it has finished can try the network immediately.
static CHECK: Mutex<Option<(PathBuf, Instant)>> = Mutex::new(None);

#[derive(Clone, Serialize, Deserialize, PartialEq)]
struct Fingerprint {
    path: PathBuf,
    metadata: String,
}

#[derive(Default, Serialize, Deserialize)]
struct Status {
    active: Option<Fingerprint>,
    rejected: Vec<Fingerprint>,
    failed: bool,
}

fn root() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("SnipText/components/ocr"))
}

pub(crate) fn engine(skip: Option<&Path>) -> Result<PathBuf, String> {
    engine_with_report(skip, false, &mut |_| ())
}

pub(crate) fn engine_with_report(
    skip: Option<&Path>,
    full_check: bool,
    report: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    let cache = root().ok_or(UNAVAILABLE)?;
    let mut local = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            local.push(dir.join("ocr"));
        }
    }
    if let Some(dir) = registered_installation() {
        local.push(dir.join("ocr"));
    }
    if let Some(local_appdata) = env::var_os("LOCALAPPDATA") {
        local.push(PathBuf::from(local_appdata).join("Programs/SnipText/ocr"));
    }
    check_reporting(
        &local,
        &cache,
        skip,
        crate::ocr_download::restore,
        full_check,
        report,
    )
}

fn registered_installation() -> Option<PathBuf> {
    let mut buffer = vec![0u16; 32768];
    let mut size = (buffer.len() * 2) as u32;
    let result = unsafe {
        RegGetValueW(HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\{7DBAA9F7-1A02-4C08-AC94-82E681EE2861}_is1"),
            w!("InstallLocation"), RRF_RT_REG_SZ, std::ptr::null_mut(), buffer.as_mut_ptr().cast(), &mut size)
    };
    if result != 0 {
        return None;
    }
    let count = buffer.iter().position(|&c| c == 0)?;
    let path = PathBuf::from(OsString::from_wide(&buffer[..count]));
    path.is_absolute().then_some(path)
}

pub(crate) fn log(detail: &str) {
    if let Some(cache) = root() {
        diagnostic(&cache, detail);
    }
}

fn diagnostic(cache: &Path, detail: &str) {
    let _ = fs::create_dir_all(cache);
    let path = cache.join("diagnostic.log");
    let rotate = path.metadata().is_ok_and(|m| m.len() > 32 * 1024);
    if let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .append(!rotate)
        .truncate(rotate)
        .open(path)
    {
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = writeln!(
            file,
            "{timestamp} {}",
            detail.chars().take(1600).collect::<String>()
        );
    }
}

fn read_status(cache: &Path) -> Status {
    let file = fs::File::open(cache.join("health.json"));
    file.ok()
        .and_then(|f| serde_json::from_reader(f.take(64 * 1024)).ok())
        .unwrap_or_default()
}

fn write_status(cache: &Path, status: &Status) {
    let write = || -> Result<(), String> {
        fs::create_dir_all(cache).map_err(|e| e.to_string())?;
        let temporary = cache.join(format!(".health-{}.tmp", std::process::id()));
        let mut file = fs::File::create(&temporary).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut file, status).map_err(|e| e.to_string())?;
        file.sync_all().map_err(|e| e.to_string())?;
        drop(file);
        fs::rename(temporary, cache.join("health.json")).map_err(|e| e.to_string())
    };
    if let Err(e) = write() {
        diagnostic(cache, &format!("health state write: {e}"));
    }
}

pub(crate) fn mark_failed(directory: &Path, why: &str) {
    let Some(cache) = root() else {
        return;
    };
    let _guard = CHECK.lock().unwrap_or_else(|e| e.into_inner());
    diagnostic(&cache, why);
    let mut state = read_status(&cache);
    if state
        .active
        .as_ref()
        .is_some_and(|active| active.path == directory)
    {
        state.failed = true;
        write_status(&cache, &state);
    }
}

fn required_files() -> &'static [String] {
    static FILES: OnceLock<Vec<String>> = OnceLock::new();
    FILES.get_or_init(|| {
        let mut names: BTreeSet<_> = ["RapidOCR-json.exe".to_owned()].into();
        for lang in ["en", "zh-Hans", "zh-Hant", "ja", "ko", "ru"] {
            for (_, name) in crate::ocr::model_profile(lang).expect("shipped OCR language") {
                names.insert(format!("models/{name}"));
            }
        }
        names.into_iter().collect()
    })
}

fn inspect(dir: &Path, files: &[String]) -> Result<Fingerprint, String> {
    let mut hash = Sha256::new();
    hash.update(PAYLOAD);
    for name in files {
        let metadata = dir
            .join(name)
            .metadata()
            .map_err(|e| format!("{name}: {e}"))?;
        if !metadata.is_file() || metadata.len() == 0 {
            return Err(format!("missing or empty: {name}"));
        }
        hash.update(metadata.len().to_le_bytes());
        hash.update(metadata.creation_time().to_le_bytes());
        hash.update(metadata.last_write_time().to_le_bytes());
    }
    Ok(Fingerprint {
        path: dir.into(),
        metadata: format!("{:x}", hash.finalize()),
    })
}

fn validate(dir: &Path, files: &[String], report: &mut dyn FnMut(&str)) -> Result<(), String> {
    report("正在校验引擎和语言模型的 SHA-256…");
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 32 * 1024];
    for name in files {
        let mut file = fs::File::open(dir.join(name)).map_err(|e| format!("open {name}: {e}"))?;
        let mut digest = Sha256::new();
        loop {
            let n = file
                .read(&mut buffer)
                .map_err(|e| format!("read {name}: {e}"))?;
            if n == 0 {
                break;
            }
            digest.update(&buffer[..n]);
        }
        hash.update(digest.finalize());
    }
    if format!("{:x}", hash.finalize()) != PAYLOAD {
        return Err("OCR component digest mismatch".into());
    }
    report("文件校验通过，正在用内置样图试读…");
    crate::ocr::probe(dir)?;
    report("样图识别成功，引擎可以正常运行。");
    Ok(())
}

// The table model is optional: a missing model only disables that feature,
// so it never fails the check.
fn report_models(directory: &Path, report: &mut dyn FnMut(&str)) {
    report(if crate::table::installed(directory) {
        "表格模型：已安装。"
    } else {
        "表格模型：未安装，表格识别将跳过。"
    });
}

fn cache_child(cache: &Path, candidate: &Path) -> Option<PathBuf> {
    let name = candidate.file_name()?;
    if !name.to_str()?.starts_with("ocr-v0.1.1-") {
        return None;
    }
    let parent = candidate.parent()?;
    // The downloader uses canonical Windows paths (including the extended-length
    // prefix). Compare the real parents, then persist a consistent display path.
    if parent != cache && parent.canonicalize().ok()? != cache.canonicalize().ok()? {
        return None;
    }
    let path = cache.join(name);
    let metadata = fs::symlink_metadata(&path).ok()?;
    if !metadata.is_dir()
        || metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
    {
        return None;
    }
    Some(path)
}

#[cfg(test)]
pub(crate) fn check_in(
    local: &[PathBuf],
    cache: &Path,
    skip: Option<&Path>,
    restore: impl FnOnce(&Path) -> Result<PathBuf, String>,
) -> Result<PathBuf, String> {
    check_reporting(local, cache, skip, restore, false, &mut |_| ())
}

fn check_reporting(
    local: &[PathBuf],
    cache: &Path,
    skip: Option<&Path>,
    restore: impl FnOnce(&Path) -> Result<PathBuf, String>,
    full_check: bool,
    report: &mut dyn FnMut(&str),
) -> Result<PathBuf, String> {
    report("正在检查识别引擎、语言模型和字典…");
    let started = Instant::now();
    let mut last_failure = CHECK.lock().unwrap_or_else(|e| e.into_inner());
    if last_failure
        .as_ref()
        .is_some_and(|(path, at)| path == cache && *at >= started)
    {
        return Err(UNAVAILABLE.into());
    }
    let files = required_files();
    let mut state = read_status(cache);
    let mut candidates = local.to_vec();
    if let Some(active) = &state.active {
        if let Some(path) = cache_child(cache, &active.path) {
            candidates.push(path);
        }
    }
    if let Ok(dirs) = fs::read_dir(cache) {
        let mut cached: Vec<_> = dirs
            .flatten()
            .filter_map(|e| cache_child(cache, &e.path()))
            .collect();
        cached.sort();
        candidates.extend(cached.into_iter().rev());
    }
    let mut seen = BTreeSet::new();
    let mut found_invalid = false;
    for path in candidates {
        if !seen.insert(path.clone()) || !path.is_dir() {
            continue;
        }
        let fingerprint = match inspect(&path, files) {
            Ok(fingerprint) => fingerprint,
            Err(error) => {
                found_invalid = true;
                if let Some(file) = files.iter().find(|name| error.contains(name.as_str())) {
                    report(&format!("组件文件缺失或无法读取：{file}"));
                }
                // A partial portable copy may precede a healthy installation.
                // Avoid rewriting its diagnostic on every subsequent shortcut.
                if state
                    .active
                    .as_ref()
                    .is_none_or(|active| active.path == path)
                    || state.failed
                {
                    diagnostic(cache, &format!("{}: {error}", path.display()));
                }
                continue;
            }
        };
        if Some(path.as_path()) == skip {
            remember_rejected(&mut state, fingerprint);
            continue;
        }
        if !full_check && !state.failed {
            if state.active.as_ref() == Some(&fingerprint) && !state.rejected.contains(&fingerprint)
            {
                report_models(&path, report);
                report("组件文件未变更，沿用已通过的校验和样图试读。");
                *last_failure = None;
                return Ok(path);
            }
            if state.rejected.contains(&fingerprint) {
                continue;
            }
        }
        match validate(&path, files, report) {
            Ok(()) => {
                if state.failed
                    || state.active.as_ref() != Some(&fingerprint)
                    || !state.rejected.is_empty()
                {
                    accept(cache, &mut state, fingerprint);
                }
                report_models(&path, report);
                report(if found_invalid {
                    "已改用本机通过检查的组件。"
                } else {
                    "组件正常，本次无需修复。"
                });
                *last_failure = None;
                return Ok(path);
            }
            Err(error) => {
                found_invalid = true;
                report("发现损坏或无法运行的组件，继续查找可用副本。");
                diagnostic(cache, &format!("{}: {error}", path.display()));
                remember_rejected(&mut state, fingerprint);
            }
        }
    }
    report("没有可用的本机组件，正在下载并校验官方修复包…");
    let repair = || -> Result<Fingerprint, String> {
        let restored = restore(cache)?;
        report("修复包已解压，正在检查新副本。");
        let path = cache_child(cache, &restored).ok_or("unexpected repaired directory")?;
        let fingerprint = inspect(&path, files)?;
        validate(&path, files, report)?;
        Ok(fingerprint)
    };
    match repair() {
        Ok(fingerprint) => {
            report_models(&fingerprint.path, report);
            report("已恢复引擎、语言模型和字典，并启用了新副本。");
            let path = fingerprint.path.clone();
            accept(cache, &mut state, fingerprint);
            *last_failure = None;
            Ok(path)
        }
        Err(error) => {
            report("修复未完成。请检查网络和磁盘空间后重试，或运行完整安装包。");
            diagnostic(cache, &format!("OCR repair failed: {error}"));
            state.failed = true;
            write_status(cache, &state);
            *last_failure = Some((cache.into(), Instant::now()));
            Err(UNAVAILABLE.into())
        }
    }
}

fn remember_rejected(state: &mut Status, fingerprint: Fingerprint) {
    state.rejected.retain(|old| old.path != fingerprint.path);
    if state.rejected.len() >= 8 {
        state.rejected.remove(0);
    }
    state.rejected.push(fingerprint);
}

fn accept(cache: &Path, state: &mut Status, fingerprint: Fingerprint) {
    state.rejected.retain(|old| old.path != fingerprint.path);
    state.active = Some(fingerprint);
    state.failed = false;
    write_status(cache, state);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary(label: &str) -> PathBuf {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        env::temp_dir().join(format!(
            "sniptext-health-{label}-{}-{nonce}",
            std::process::id()
        ))
    }

    #[test]
    fn offline_failure_keeps_diagnostics_out_of_user_message_and_allows_retry() {
        let cache = temporary("offline");
        let unavailable = |_: &Path| Err("fixture transport: private diagnostic".into());
        let mut report = Vec::new();
        assert_eq!(
            check_reporting(&[], &cache, None, unavailable, true, &mut |step| report
                .push(step.to_owned()))
            .unwrap_err(),
            UNAVAILABLE
        );
        assert!(report.first().unwrap().contains("正在检查"));
        assert!(report.iter().any(|step| step.contains("修复包")));
        assert!(report.last().unwrap().contains("修复未完成"));
        assert!(!report
            .iter()
            .any(|step| step.contains("private diagnostic")));
        assert!(read_status(&cache).failed);
        assert!(fs::read_to_string(cache.join("diagnostic.log"))
            .unwrap()
            .contains("private diagnostic"));
        let mut attempts = 0;
        let error = check_in(&[], &cache, None, |_| {
            attempts += 1;
            Err("still offline".into())
        })
        .unwrap_err();
        assert_eq!(error, UNAVAILABLE);
        assert_eq!(attempts, 1);
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[ignore = "Requires the released OCR assets in dist/ocr"]
    fn official_payload_is_checked_once_and_works_offline() {
        let cache = temporary("offline-ready");
        let local = [Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr")];
        let no_network =
            |_: &Path| -> Result<PathBuf, String> { panic!("healthy OCR used the network") };
        assert_eq!(
            check_in(&local, &cache, None, no_network).unwrap(),
            local[0]
        );
        let state_file = cache.join("health.json");
        let modified = state_file.metadata().unwrap().modified().unwrap();
        let mut report = Vec::new();
        assert_eq!(
            check_reporting(&local, &cache, None, no_network, false, &mut |step| report
                .push(step.to_owned()))
            .unwrap(),
            local[0]
        );
        assert!(report.last().unwrap().contains("未变更"));
        report.clear();
        check_reporting(&local, &cache, None, no_network, true, &mut |step| {
            report.push(step.to_owned())
        })
        .unwrap();
        let details = report
            .iter()
            .skip(1)
            .map(String::as_str)
            .collect::<Vec<_>>();
        assert_eq!(
            details,
            [
                "正在校验引擎和语言模型的 SHA-256…",
                "文件校验通过，正在用内置样图试读…",
                "样图识别成功，引擎可以正常运行。",
                "表格模型：已安装。",
                "组件正常，本次无需修复。",
            ]
        );
        assert_eq!(state_file.metadata().unwrap().modified().unwrap(), modified);
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[ignore = "Requires the released OCR assets in dist/ocr"]
    fn first_repair_accepts_canonical_windows_path_and_reuses_it_offline() {
        let cache = temporary("canonical");
        let expected = cache.join("ocr-v0.1.1-canonical-fixture");
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/ocr");
        let mut report = Vec::new();
        let selected = check_reporting(
            &[],
            &cache,
            None,
            |_| {
                fs::create_dir_all(expected.join("models")).unwrap();
                for name in required_files() {
                    let from = source.join(name);
                    let to = expected.join(name);
                    if fs::hard_link(&from, &to).is_err() {
                        fs::copy(from, to).unwrap();
                    }
                }
                let canonical = expected.canonicalize().unwrap();
                assert_ne!(canonical, expected);
                Ok(canonical)
            },
            true,
            &mut |step| report.push(step.to_owned()),
        )
        .unwrap();
        assert!(report.iter().any(|step| step.contains("修复包已解压")));
        assert!(report.last().unwrap().contains("启用了新副本"));
        assert_eq!(selected, expected);
        assert_eq!(read_status(&cache).active.unwrap().path, expected);
        assert_eq!(
            check_in(&[], &cache, None, |_| panic!("repeated repair")).unwrap(),
            expected
        );
        fs::remove_dir_all(cache).unwrap();
    }

    #[test]
    #[ignore = "After publication, set SNIPTEXT_VERIFY_PUBLIC_OCR=1 to fetch the release into an isolated cache"]
    fn published_release_repairs_empty_cache_and_works_offline() {
        if env::var("SNIPTEXT_VERIFY_PUBLIC_OCR").as_deref() != Ok("1") {
            return;
        }
        let cache = temporary("published-asset");
        let result = check_in(&[], &cache, None, crate::ocr_download::restore);
        if let Err(error) = &result {
            panic!(
                "{error}; test diagnostics: {}",
                cache.join("diagnostic.log").display()
            );
        }
        let repaired = result.unwrap();
        assert_eq!(read_status(&cache).active.unwrap().path, repaired);
        assert_eq!(
            check_in(&[], &cache, None, |_| panic!(
                "network attempted on offline reuse"
            ))
            .unwrap(),
            repaired
        );
        crate::ocr::probe(&repaired).unwrap();
        fs::remove_dir_all(cache).unwrap();
    }
}
