use crate::ocr_download::Archive;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::time::Duration;
use zip::CompressionMethod;

const SOURCE: &str =
    "https://github.com/huanghu996/SnipText/releases/download/v0.1.4/offline-en-zh-x64.zip";
const SHA: &str = "b3bc3d73ca26628fa39d8bc16786e99c9ac5c591fca85c68984df49c19f36480";
const BYTES: u64 = 97_447_277;
const CACHE_PREFIX: &str = "en-zh-b3bc3d73";
const UNAVAILABLE: &str =
    "这台电脑缺少完整的离线英译中组件。请联网后重新翻译一次，或运行新版完整安装包。";
static REPAIR: Mutex<Weak<Repair>> = Mutex::new(Weak::new());

#[derive(Default)]
struct Repair {
    result: Mutex<Option<Result<PathBuf, String>>>,
    done: Condvar,
}

fn manifest() -> &'static [(&'static str, u64)] {
    static FILES: OnceLock<Vec<(&str, u64)>> = OnceLock::new();
    FILES.get_or_init(|| {
        include_str!("../offline/files.sha256")
            .lines()
            .map(|line| {
                let mut fields = line.split('\t');
                let _digest = fields.next().unwrap();
                let size = fields.next().unwrap().parse().unwrap();
                (fields.next().unwrap(), size)
            })
            .collect()
    })
}

fn archive() -> Archive<'static> {
    Archive {
        source: SOURCE,
        bytes: BYTES,
        sha: SHA,
        files: manifest(),
        prefix: "offline/",
        compression: CompressionMethod::Deflated,
    }
}

fn complete(directory: &Path) -> bool {
    manifest().iter().all(|(file, size)| {
        fs::metadata(directory.join(file)).is_ok_and(|meta| meta.is_file() && meta.len() == *size)
    })
}

/// Installed copies use the bundled model directly. Only an older exe-only upgrade
/// without the model needs the repair cache, which never overwrites its installation.
pub(crate) fn directory(cancelled: &dyn Fn() -> bool) -> Result<PathBuf, String> {
    if cancelled() {
        return Err(crate::translate::CANCELLED.into());
    }
    let exe = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
    let bundled = exe.parent().ok_or(UNAVAILABLE)?.join("offline");
    if complete(&bundled) {
        return Ok(bundled);
    }
    let cache = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(UNAVAILABLE)?)
        .join("SnipText/components/translation");
    if let Some(installed) = cached(&cache) {
        return Ok(installed);
    }
    shared_repair(&REPAIR, cancelled, move || {
        // Recheck after winning the race to prepare the component.
        if let Some(installed) = cached(&cache) {
            return Ok(installed);
        }
        archive()
            .restore(&cache, CACHE_PREFIX)
            .map_err(|_| UNAVAILABLE.into())
    })
}

fn shared_repair(
    gate: &Mutex<Weak<Repair>>,
    cancelled: &dyn Fn() -> bool,
    restore: impl FnOnce() -> Result<PathBuf, String> + Send + 'static,
) -> Result<PathBuf, String> {
    let mut active = gate.lock().unwrap_or_else(|e| e.into_inner());
    if cancelled() {
        return Err(crate::translate::CANCELLED.into());
    }
    let running = active
        .upgrade()
        .filter(|repair| repair.result.lock().unwrap_or_else(|e| e.into_inner()).is_none());
    let repair = if let Some(active) = running {
        active
    } else {
        let repair = Arc::new(Repair::default());
        let worker = Arc::clone(&repair);
        std::thread::Builder::new()
            .name("offline-components".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(restore))
                    .unwrap_or_else(|_| Err(UNAVAILABLE.into()));
                *worker.result.lock().unwrap_or_else(|e| e.into_inner()) = Some(result);
                worker.done.notify_all();
            })
            .map_err(|_| UNAVAILABLE)?;
        *active = Arc::downgrade(&repair);
        repair
    };
    drop(active);
    let mut result = repair.result.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if cancelled() {
            return Err(crate::translate::CANCELLED.into());
        }
        if let Some(result) = &*result {
            return result.clone();
        }
        (result, _) = repair
            .done
            .wait_timeout(result, Duration::from_millis(60))
            .unwrap_or_else(|e| e.into_inner());
    }
}

fn cached(cache: &Path) -> Option<PathBuf> {
    let prefix = format!("{CACHE_PREFIX}-");
    fs::read_dir(cache.canonicalize().ok()?)
        .ok()?
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(&prefix))
                && complete(&entry.path())
        })
        .map(|entry| entry.path())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelled_translations_leave_one_shared_component_repair_and_a_later_retry() {
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        };
        use std::time::Instant;
        let gate = Mutex::new(Weak::new());
        let cancel = AtomicBool::new(false);
        let attempts = Arc::new(AtomicUsize::new(0));
        let (start, started) = mpsc::channel();
        let (release, released) = mpsc::channel();
        std::thread::scope(|scope| {
            let count = Arc::clone(&attempts);
            let launch = scope.spawn(|| {
                shared_repair(&gate, &|| cancel.load(Ordering::Acquire), move || {
                    count.fetch_add(1, Ordering::Relaxed);
                    start.send(()).unwrap();
                    released.recv_timeout(Duration::from_secs(3)).unwrap();
                    Err(UNAVAILABLE.into())
                })
            });
            started.recv_timeout(Duration::from_secs(1)).unwrap();
            let follow =
                scope.spawn(|| shared_repair(&gate, &|| false, || panic!("duplicate repair")));
            let deadline = Instant::now() + Duration::from_secs(1);
            while gate.lock().unwrap().strong_count() < 3 {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let at = Instant::now();
            cancel.store(true, Ordering::Release);
            assert_eq!(
                launch.join().unwrap().unwrap_err(),
                crate::translate::CANCELLED
            );
            eprintln!(
                "cancelled component waiter returned after {:?}",
                at.elapsed()
            );
            assert!(at.elapsed() < Duration::from_millis(400));
            release.send(()).unwrap();
            assert_eq!(follow.join().unwrap().unwrap_err(), UNAVAILABLE);
        });
        assert_eq!(attempts.load(Ordering::Relaxed), 1);
        let path = shared_repair(&gate, &|| false, || Ok(PathBuf::from("fixture"))).unwrap();
        assert_eq!(path, PathBuf::from("fixture"));
    }

    #[test]
    fn offline_manifest_contains_runtime_models_packages_and_licenses() {
        let files = manifest();
        assert_eq!(files.len(), 78);
        assert_eq!(files.iter().map(|(_, size)| size).sum::<u64>(), 163_446_949);
        for required in [
            "runtime/python.exe",
            "model/model.bin",
            "worker.py",
            "licenses/model-LICENSE.txt",
            "packages/ctranslate2/ctranslate2.dll",
        ] {
            assert!(files.iter().any(|(name, _)| *name == required));
        }
    }

    #[test]
    #[ignore = "requires the prepared offline release asset in dist"]
    fn verifies_and_installs_real_offline_zip_to_a_private_directory() {
        let cache = std::env::temp_dir().join(format!(
            "SnipText-test-offline-{}",
            crate::config::new_service_id()
        ));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/offline-en-zh-x64.zip");
        let installed = archive().install_test_archive(&cache, &source).unwrap();
        assert!(complete(&installed));
        let published = cache.join(format!("{CACHE_PREFIX}-fixture"));
        fs::rename(installed, &published).unwrap();
        assert_eq!(cached(&cache), Some(published.canonicalize().unwrap()));
        fs::remove_dir_all(cache).unwrap();
    }
}
