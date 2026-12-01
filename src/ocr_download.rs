use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use url::Url;
use zip::{CompressionMethod, ZipArchive};

const SOURCE: &str =
    "https://github.com/huanghu996/SnipText/releases/download/v0.1.1/SnipText-ocr-x64.zip";
const SHA256: &str = "f7138b1fe73c54d15b3e229fa87765bd27ba184a187e0255954959afcdbe6daf";
const ARCHIVE_BYTES: u64 = 85_063_059;
const FILES: &[(&str, u64)] = &[
    ("RapidOCR-json.exe", 16_849_920),
    ("licenses/nlohmann-json-LICENSE.txt", 1076),
    ("licenses/ONNXRuntime-LICENSE.txt", 1073),
    ("licenses/ONNXRuntime-ThirdPartyNotices.txt", 299_762),
    ("licenses/OpenCV-LICENSE.txt", 11_358),
    ("licenses/PaddleOCR-LICENSE.txt", 11_438),
    ("licenses/RapidOCR-json-LICENSE.txt", 1067),
    ("licenses/RapidOcrOnnx-LICENSE.txt", 11_357),
    ("models/ch_PP-OCRv3_det_infer.onnx", 2_432_880),
    ("models/ch_PP-OCRv4_det_infer.onnx", 4_745_517),
    ("models/ch_ppocr_mobile_v2.0_cls_infer.onnx", 585_532),
    ("models/dict_chinese_cht.txt", 33_443),
    ("models/dict_chinese.txt", 26_249),
    ("models/dict_cyrillic.txt", 410),
    ("models/dict_en.txt", 190),
    ("models/dict_japan.txt", 17_332),
    ("models/dict_korean.txt", 14_480),
    ("models/rec_ch_PP-OCRv4_infer.onnx", 10_857_958),
    ("models/rec_chinese_cht_PP-OCRv3_infer.onnx", 11_169_672),
    ("models/rec_cyrillic_PP-OCRv3_infer.onnx", 8_989_549),
    ("models/rec_en_PP-OCRv3_infer.onnx", 8_971_646),
    ("models/rec_japan_PP-OCRv3_infer.onnx", 10_107_837),
    ("models/rec_korean_PP-OCRv3_infer.onnx", 9_920_119),
];
static SERIAL: AtomicU64 = AtomicU64::new(0);

fn nonce() -> String {
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}-{time:x}-{:x}",
        std::process::id(),
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}

struct Working {
    dir: PathBuf,
    final_path: PathBuf,
    lease: Option<File>,
}

impl Working {
    fn new(cache: &Path, final_prefix: &str) -> io::Result<Self> {
        fs::create_dir_all(cache)?;
        let cache = cache.canonicalize()?;
        clean_interrupted(&cache);
        let id = nonce();
        let dir = cache.join(format!(".repair-{id}.working"));
        fs::create_dir(&dir)?;
        let mut work = Working {
            dir,
            final_path: cache.join(format!("{final_prefix}-{id}")),
            lease: None,
        };
        work.lease = Some(
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .share_mode(0)
                .open(work.dir.join("lease"))?,
        );
        Ok(work)
    }
}

impl Drop for Working {
    fn drop(&mut self) {
        drop(self.lease.take());
        // Only this newly created private workspace is disposable. Published
        // directories, even an older copy, belong to the component manager.
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn clean_interrupted(cache: &Path) {
    let Ok(list) = fs::read_dir(cache) else {
        return;
    };
    for entry in list.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(id) = name
            .strip_prefix(".repair-")
            .and_then(|s| s.strip_suffix(".working"))
        else {
            continue;
        };
        let mut parts = id.split('-');
        if !(0..3).all(|_| {
            parts
                .next()
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }) || parts.next().is_some()
            || path.parent() != Some(cache)
        {
            continue;
        }
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.is_dir() || meta.file_attributes() & 0x400 != 0 {
            continue;
        } // reparse point
          // The Windows exclusive file handle is released when the owning app
          // terminates, even if it was killed halfway through the download.
        if let Ok(lease) = OpenOptions::new()
            .read(true)
            .share_mode(0)
            .open(path.join("lease"))
        {
            drop(lease);
            let _ = fs::remove_dir_all(&path);
        }
    }
}

pub(crate) struct Archive<'a> {
    pub source: &'a str,
    pub bytes: u64,
    pub sha: &'a str,
    pub prefix: &'a str,
    pub compression: CompressionMethod,
    pub files: &'a [(&'a str, u64)],
}

impl Archive<'_> {
    pub fn restore(&self, cache: &Path, final_prefix: &str) -> Result<PathBuf, String> {
        let work =
            Working::new(cache, final_prefix).map_err(|e| format!("创建组件缓存失败：{e}"))?;
        let archive = work.dir.join("download.zip");
        download(&archive, self.source, self.bytes)?;
        self.install(&work, &archive)
    }

    #[cfg(test)]
    pub(crate) fn install_test_archive(
        &self,
        cache: &Path,
        file: &Path,
    ) -> Result<PathBuf, String> {
        let work = Working::new(cache, "test").map_err(|e| e.to_string())?;
        self.install(&work, file)
    }
}

pub(crate) fn restore(cache_root: &Path) -> Result<PathBuf, String> {
    Archive {
        source: SOURCE,
        bytes: ARCHIVE_BYTES,
        sha: SHA256,
        prefix: "",
        compression: CompressionMethod::Stored,
        files: FILES,
    }
    .restore(cache_root, "ocr-v0.1.1")
}

fn get(
    agent: &ureq::Agent,
    source: &str,
    offset: u64,
    deadline: Instant,
) -> Result<ureq::Response, String> {
    let mut url = Url::parse(source).map_err(|_| "组件下载地址无效。")?;
    for _ in 0..6 {
        if !crate::update::trusted_download(&url) {
            return Err("组件下载跳转到未受信任的站点。".into());
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("组件下载超时。".into());
        }
        let mut request = agent
            .get(url.as_str())
            .set("Accept", "application/octet-stream")
            .set("Accept-Encoding", "identity")
            .timeout(remaining);
        if offset > 0 {
            request = request.set("Range", &format!("bytes={offset}-"));
        }
        let response = request.call().map_err(|error| match error {
            ureq::Error::Status(status, _) => {
                format!("GitHub 下载组件资源失败（HTTP {status}）。")
            }
            ureq::Error::Transport(error) => {
                format!("连接 GitHub 组件下载服务失败（{:?}）。", error.kind())
            }
        })?;
        match response.status() {
            200 | 206 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                url = url
                    .join(response.header("Location").ok_or("GitHub 跳转缺少地址。")?)
                    .map_err(|_| "GitHub 下载跳转地址无效。")?;
            }
            status => return Err(format!("组件下载状态异常（HTTP {status}）。")),
        }
    }
    Err("组件下载跳转次数过多。".into())
}

fn download(path: &Path, source: &str, archive_bytes: u64) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .user_agent(concat!("SnipText/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Duration::from_secs(10))
        .redirects(0)
        .build();
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("无法写入组件下载缓存：{e}"))?;
    let deadline = Instant::now() + Duration::from_secs(300);
    let mut last_error = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400 * attempt));
        }
        let offset = file.stream_position().map_err(|e| e.to_string())?;
        if offset == archive_bytes {
            return file
                .sync_all()
                .map_err(|e| format!("保存组件资源失败：{e}"));
        }
        if offset > archive_bytes {
            return Err("组件下载体积超过固定发行包。".into());
        }
        let response = match get(&agent, source, offset, deadline) {
            Ok(response) => response,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        let expected = if response.status() == 206 {
            let range = format!("bytes {offset}-{}/{}", archive_bytes - 1, archive_bytes);
            if response.header("Content-Range") != Some(range.as_str()) {
                return Err("组件下载分段与预期不符。".into());
            }
            archive_bytes - offset
        } else {
            // A proxy may ignore Range. Start that successful full body at zero.
            file.set_len(0)
                .and_then(|_| file.rewind())
                .map_err(|e| e.to_string())?;
            archive_bytes
        };
        let mut input = response.into_reader().take(expected + 1);
        match io::copy(&mut input, &mut file) {
            Ok(n) if n == expected => {
                file.sync_all()
                    .map_err(|e| format!("保存组件资源失败：{e}"))?;
                return Ok(());
            }
            Ok(n) if n > expected => return Err("组件下载体积超过固定发行包。".into()),
            Ok(_) => last_error = "组件资源下载中断。".into(),
            Err(error) => last_error = format!("传输组件资源失败：{error}"),
        }
    }
    Err(last_error)
}

impl Archive<'_> {
    fn install(&self, work: &Working, archive: &Path) -> Result<PathBuf, String> {
        let mut file = File::open(archive).map_err(|e| e.to_string())?;
        if file.metadata().map_err(|e| e.to_string())?.len() != self.bytes {
            return Err("组件资源包大小不匹配。".into());
        }
        let mut hash = Sha256::new();
        io::copy(&mut file, &mut hash).map_err(|e| e.to_string())?;
        if format!("{:x}", hash.finalize()) != self.sha {
            return Err("组件资源包 SHA-256 完整性校验失败。".into());
        }
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut zip = ZipArchive::new(file).map_err(|e| format!("组件资源包格式无效：{e}"))?;
        if zip.len() != self.files.len() {
            return Err("组件资源包文件清单不匹配。".into());
        }
        let unpacked = work.dir.join("files");
        fs::create_dir(&unpacked).map_err(|e| e.to_string())?;
        let mut seen = HashSet::new();
        for i in 0..zip.len() {
            let mut member = zip.by_index(i).map_err(|e| e.to_string())?;
            // Never derive an output path from the archive. Only the compiled-in
            // relative path is joined. Exact sizes also bound actual output bytes.
            let path_in_archive = member
                .name_raw()
                .strip_prefix(self.prefix.as_bytes())
                .ok_or("组件包的目录结构不正确。")?;
            let &(name, bytes) = self
                .files
                .iter()
                .find(|(name, _)| name.as_bytes() == path_in_archive)
                .ok_or("组件资源包含意外文件或路径。")?;
            if !seen.insert(name)
                || member.size() != bytes
                || member.compression() != self.compression
                || member
                    .unix_mode()
                    .is_some_and(|mode| mode & 0o170000 != 0o100000)
            {
                return Err(format!("组件文件属性或大小异常：{name}"));
            }
            let output = unpacked.join(name);
            fs::create_dir_all(output.parent().unwrap()).map_err(|e| e.to_string())?;
            let mut writer = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(output)
                .map_err(|e| e.to_string())?;
            let copied = io::copy(&mut (&mut member).take(bytes + 1), &mut writer)
                .map_err(|e| e.to_string())?;
            if copied != bytes {
                return Err(format!("组件文件大小不符：{name}"));
            }
        }
        fs::rename(&unpacked, &work.final_path).map_err(|e| format!("发布组件缓存失败：{e}"))?;
        Ok(work.final_path.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use zip::{write::SimpleFileOptions, ZipWriter};

    fn install(
        work: &Working,
        archive: &Path,
        bytes: u64,
        sha: &str,
        files: &[(&str, u64)],
    ) -> Result<PathBuf, String> {
        Archive {
            source: SOURCE,
            bytes,
            sha,
            prefix: "",
            compression: CompressionMethod::Stored,
            files,
        }
        .install(work, archive)
    }

    const FIXTURE: &[(&str, u64)] = &[("RapidOCR-json.exe", 4), ("models/test.onnx", 3)];
    struct TestCache(PathBuf);
    impl TestCache {
        fn new() -> Self {
            Self(std::env::temp_dir().join(format!("sniptext-ocr-test-{}", nonce())))
        }
    }
    impl Drop for TestCache {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn fixture(work: &Working, name: &str, content: &[u8]) -> (PathBuf, u64, String) {
        let path = work.dir.join("fixture.zip");
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .unix_permissions(0o644);
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        zip.start_file(FIXTURE[0].0, options).unwrap();
        zip.write_all(b"test").unwrap();
        zip.start_file(name, options).unwrap();
        zip.write_all(content).unwrap();
        drop(zip.finish().unwrap());
        let bytes = fs::read(&path).unwrap();
        (
            path,
            bytes.len() as u64,
            format!("{:x}", Sha256::digest(&bytes)),
        )
    }

    #[test]
    fn publishes_new_verified_directory_and_preserves_previous_files() {
        let cache = TestCache::new();
        let mut installed = Vec::new();
        for _ in 0..2 {
            let work = Working::new(&cache.0, "ocr-test").unwrap();
            let (fixture_path, size, digest) = fixture(&work, FIXTURE[1].0, b"ocr");
            let path = install(&work, &fixture_path, size, &digest, FIXTURE).unwrap();
            assert_eq!(fs::read(path.join(FIXTURE[1].0)).unwrap(), b"ocr");
            assert_eq!(fs::read(path.join(FIXTURE[0].0)).unwrap(), b"test");
            installed.push(path);
        }
        assert_ne!(installed[0], installed[1]);
        assert!(installed[0].join(FIXTURE[0].0).is_file());
        assert_eq!(fs::read_dir(&cache.0).unwrap().count(), 2);
    }

    #[test]
    fn rejects_wrong_digest_and_leaves_no_cache_directory() {
        let cache = TestCache::new();
        let work = Working::new(&cache.0, "ocr-test").unwrap();
        let (fixture_path, size, _) = fixture(&work, FIXTURE[1].0, b"ocr");
        let error = install(&work, &fixture_path, size, SHA256, FIXTURE).unwrap_err();
        assert!(error.contains("SHA-256"));
        assert!(!work.final_path.exists());
        drop(work);
        assert_eq!(fs::read_dir(&cache.0).unwrap().count(), 0);
    }

    #[test]
    fn rejects_unexpected_names_and_unexpected_expansion_with_valid_digests() {
        let cache = TestCache::new();
        for (name, content) in [
            ("../escaped", &b"ocr"[..]),
            (FIXTURE[1].0, &b"oversize"[..]),
        ] {
            let work = Working::new(&cache.0, "ocr-test").unwrap();
            let (fixture_path, size, digest) = fixture(&work, name, content);
            assert!(install(&work, &fixture_path, size, &digest, FIXTURE).is_err());
            assert!(!work.dir.join("escaped").exists());
            assert!(!work.final_path.exists());
        }
        assert_eq!(fs::read_dir(&cache.0).unwrap().count(), 0);
    }

    #[test]
    fn cleans_abandoned_staging_and_keeps_live_or_unrelated_directories() {
        let cache = TestCache::new();
        let work = Working::new(&cache.0, "ocr-test").unwrap();
        let abandoned = cache.0.join(".repair-ab-ba-1.working");
        let unrelated = cache.0.join(".repair-user.working");
        for dir in [&abandoned, &unrelated] {
            fs::create_dir(dir).unwrap();
            fs::write(dir.join("lease"), b"").unwrap();
        }
        let _next = Working::new(&cache.0, "ocr-test").unwrap();
        assert!(!abandoned.exists());
        assert!(unrelated.is_dir());
        assert!(work.dir.is_dir());
    }

    #[test]
    #[ignore = "requires the prepared 85 MB release asset in dist"]
    fn verifies_and_extracts_real_release_zip() {
        let cache = TestCache::new();
        let work = Working::new(&cache.0, "ocr-test").unwrap();
        let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("dist/SnipText-ocr-x64.zip");
        let engine = install(&work, &archive, ARCHIVE_BYTES, SHA256, FILES).unwrap();
        for (relative, bytes) in FILES {
            assert_eq!(engine.join(relative).metadata().unwrap().len(), *bytes);
        }
    }
}
