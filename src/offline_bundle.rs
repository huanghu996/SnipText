use crate::ocr_download::Archive;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use zip::CompressionMethod;

const SOURCE: &str =
    "https://github.com/huanghu996/SnipText/releases/download/v0.1.4/offline-en-zh-x64.zip";
const SHA: &str = "b3bc3d73ca26628fa39d8bc16786e99c9ac5c591fca85c68984df49c19f36480";
const BYTES: u64 = 97_447_277;
const CACHE_PREFIX: &str = "en-zh-b3bc3d73";
const UNAVAILABLE: &str =
    "这台电脑缺少完整的离线英译中组件。请联网后重新翻译一次，或运行新版完整安装包。";
static REPAIR: Mutex<()> = Mutex::new(());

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
pub(crate) fn directory() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|_| UNAVAILABLE)?;
    let bundled = exe.parent().ok_or(UNAVAILABLE)?.join("offline");
    if complete(&bundled) {
        return Ok(bundled);
    }
    let _guard = REPAIR.lock().map_err(|_| UNAVAILABLE)?;
    let cache = PathBuf::from(std::env::var_os("LOCALAPPDATA").ok_or(UNAVAILABLE)?)
        .join("SnipText/components/translation");
    if let Some(installed) = cached(&cache) {
        return Ok(installed);
    }
    archive()
        .restore(&cache, CACHE_PREFIX)
        .map_err(|_| UNAVAILABLE.into())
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
