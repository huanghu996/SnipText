use base64::Engine;
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::ptr::null;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use url::Url;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE,
};

const ASSET_NAME: &str = "SnipText-windows-x64.exe";
const MAX_BYTES: u64 = 256 * 1024 * 1024;
static SERIAL: AtomicU64 = AtomicU64::new(0);

pub struct Staged {
    pub version: String,
    path: PathBuf,
    sha: String,
    owned: bool,
}

impl Drop for Staged {
    fn drop(&mut self) {
        if self.owned {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    id: u64,
    size: u64,
    state: String,
    digest: Option<String>,
}

pub(crate) fn repo_name(input: &str) -> Result<&str, String> {
    let repo = input.trim();
    let mut parts = repo.split('/');
    let (owner, project) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let good = |s: &str| {
        !s.is_empty()
            && s != "."
            && s != ".."
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !good(owner) || !good(project) || parts.next().is_some() {
        return Err("请输入可信公开仓库，格式为 owner/repo。".into());
    }
    Ok(repo)
}

fn release_asset(
    release: Release,
    current: &Version,
) -> Result<Option<(Version, Asset, String)>, String> {
    if release.draft || release.prerelease {
        return Ok(None);
    }
    let tag = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    let version = Version::parse(tag).map_err(|_| "GitHub Release 标签不是有效的语义版本。")?;
    if !version.pre.is_empty() || !version.cmp_precedence(current).is_gt() {
        return Ok(None);
    }
    let asset = release
        .assets
        .into_iter()
        .find(|asset| asset.name == ASSET_NAME && asset.state == "uploaded")
        .ok_or_else(|| format!("新版没有发布 {ASSET_NAME}。"))?;
    if asset.id == 0 || asset.size == 0 || asset.size > MAX_BYTES {
        return Err("发布资产大小或标识无效。".into());
    }
    let sha = asset
        .digest
        .as_deref()
        .and_then(|d| d.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("该发布资产缺少 GitHub 提供的 SHA-256 摘要。")?
        .to_ascii_lowercase();
    Ok(Some((version, asset, sha)))
}

fn http_error(error: ureq::Error) -> String {
    match error {
        ureq::Error::Status(404, _) => "GitHub 仓库或正式发行版不存在。".into(),
        ureq::Error::Status(403 | 429, _) => "GitHub 限制了此次请求，请稍后再试。".into(),
        ureq::Error::Status(code, _) => format!("GitHub 更新请求失败（HTTP {code}）。"),
        ureq::Error::Transport(_) => "无法连接 GitHub 更新服务或连接已超时。".into(),
    }
}

pub(crate) fn trusted_download(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some(
                "api.github.com"
                    | "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
                    | "github-releases.githubusercontent.com"
            )
        )
}

fn get_asset(agent: &ureq::Agent, repo: &str, asset: &Asset) -> Result<ureq::Response, String> {
    // Construct the GitHub asset endpoint from the trusted repository and the
    // numeric ID instead of accepting a release-authored link.
    let mut url = Url::parse(&format!(
        "https://api.github.com/repos/{repo}/releases/assets/{}",
        asset.id
    ))
    .map_err(|_| "更新仓库地址无效。")?;
    for _ in 0..6 {
        if !trusted_download(&url) {
            return Err("更新下载跳转到了未受信任的地址。".into());
        }
        let response = agent
            .get(url.as_str())
            .set("Accept", "application/octet-stream")
            .call()
            .map_err(http_error)?;
        match response.status() {
            200 => return Ok(response),
            301 | 302 | 303 | 307 | 308 => {
                let location = response
                    .header("Location")
                    .ok_or("GitHub 下载跳转缺少地址。")?;
                url = url
                    .join(location)
                    .map_err(|_| "GitHub 下载跳转地址无效。")?;
            }
            code => return Err(format!("GitHub 返回了意外的下载状态 {code}。")),
        }
    }
    Err("GitHub 下载跳转次数过多。".into())
}

fn transfer(reader: &mut impl Read, file: &mut File, size: u64, sha: &str) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut bytes = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let count = reader.read(&mut bytes).map_err(|_| "读取更新文件失败。")?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > size {
            return Err("更新下载大小不匹配。".into());
        }
        file.write_all(&bytes[..count])
            .map_err(|_| "无法写入更新，请检查目录权限和可用空间。")?;
        hash.update(&bytes[..count]);
    }
    if total != size || format!("{:x}", hash.finalize()) != sha {
        return Err("更新下载完整性校验失败，已保留当前版本。".into());
    }
    file.sync_all().map_err(|_| "无法将更新文件保存到磁盘。")?;
    if !is_x64_executable(file).unwrap_or(false) {
        return Err("更新资产不是 Windows x64 可执行文件。".into());
    }
    Ok(())
}

fn is_x64_executable(file: &mut File) -> io::Result<bool> {
    let mut dos = [0u8; 64];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut dos)?;
    if &dos[..2] != b"MZ" {
        return Ok(false);
    }
    file.seek(SeekFrom::Start(
        u32::from_le_bytes(dos[60..64].try_into().unwrap()) as u64,
    ))?;
    let mut pe = [0u8; 26];
    file.read_exact(&mut pe)?;
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    Ok(&pe[..6] == b"PE\0\0\x64\x86"
        && flags & 0x0002 != 0
        && flags & 0x2000 == 0
        && u16::from_le_bytes([pe[24], pe[25]]) == 0x020b)
}

fn nonce() -> String {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!(
        "{:x}-{:x}-{:x}",
        std::process::id(),
        timestamp,
        SERIAL.fetch_add(1, Ordering::Relaxed)
    )
}

pub fn check_and_stage(repo: &str) -> Result<Option<Staged>, String> {
    let repo = repo_name(repo)?;
    let agent = ureq::AgentBuilder::new()
        .user_agent(concat!("SnipText/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Duration::from_secs(8))
        .timeout(Duration::from_secs(120))
        .redirects(0)
        .build();
    let endpoint = format!("https://api.github.com/repos/{repo}/releases/latest");
    let metadata = agent
        .get(&endpoint)
        .set("Accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(20))
        .call()
        .map_err(http_error)?;
    if metadata.status() != 200 {
        return Err("GitHub 仓库发生跳转，请核对仓库名称。".into());
    }
    let release = serde_json::from_reader(metadata.into_reader().take(2 * 1024 * 1024))
        .map_err(|_| "无法读取 GitHub 发行信息。")?;
    let current = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| "当前程序版本无效。")?;
    let Some((version, asset, sha)) = release_asset(release, &current)? else {
        return Ok(None);
    };
    if std::env::var("SNIPTEXT_REJECTED_UPDATE").ok().as_deref() == Some(&sha) {
        return Err("该版本未能正常启动，已恢复旧版。本次运行不会再次安装它。".into());
    }
    let exe = std::env::current_exe().map_err(|_| "无法定位当前程序。")?;
    let path = exe.with_file_name(format!("sniptext-update-{}.staged", nonce()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|_| "程序目录不可写，无法自动安装更新。")?;
    let staged = Staged {
        version: version.to_string(),
        path,
        sha,
        owned: true,
    };
    let download = get_asset(&agent, repo, &asset).and_then(|response| {
        transfer(
            &mut response.into_reader(),
            &mut file,
            asset.size,
            &staged.sha,
        )
    });
    drop(file);
    download?;
    Ok(Some(staged))
}

fn wide(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(Some(0)).collect()
}

struct Event(HANDLE);
impl Drop for Event {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

pub fn signal_startup_ready() {
    let Ok(name) = std::env::var("SNIPTEXT_READY_EVENT") else {
        return;
    };
    if !name.starts_with("Local\\SnipText-ready-")
        || name.len() > 120
        || std::env::var("SNIPTEXT_EXPECT_VERSION").ok().as_deref()
            != Some(env!("CARGO_PKG_VERSION"))
    {
        return;
    }
    let raw = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide(&name).as_ptr()) };
    if !raw.is_null() {
        let event = Event(raw);
        unsafe {
            SetEvent(event.0);
        }
    }
}

pub fn install(mut staged: Staged) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|_| "无法定位当前程序。")?;
    if staged.path.parent() != exe.parent() {
        return Err("更新与程序目录不一致。".into());
    }
    let name = format!("Local\\SnipText-prepare-{}", nonce());
    let raw = unsafe { CreateEventW(null(), 1, 0, wide(&name).as_ptr()) };
    if raw.is_null() {
        return Err("无法创建更新助手通信事件。".into());
    }
    let event = Event(raw);
    let ps = Path::new(&std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录。")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let code = include_str!("../scripts/update-helper.ps1");
    let bytes: Vec<u8> = code.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    let payload = base64::engine::general_purpose::STANDARD.encode(bytes);
    let mut helper = Command::new(ps)
        .args([
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &payload,
        ])
        .env("SNIPTEXT_UPDATE_TARGET", &exe)
        .env("SNIPTEXT_UPDATE_STAGE", &staged.path)
        .env("SNIPTEXT_UPDATE_DIGEST", &staged.sha)
        .env("SNIPTEXT_UPDATE_VERSION", &staged.version)
        .env("SNIPTEXT_UPDATE_PARENT", std::process::id().to_string())
        .env("SNIPTEXT_PREPARE_EVENT", &name)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .spawn()
        .map_err(|_| "无法启动 Windows 更新助手。")?;
    if unsafe { WaitForSingleObject(event.0, 12000) } != WAIT_OBJECT_0 {
        let _ = helper.kill();
        let _ = helper.wait();
        return Err("更新助手未能接手。请检查程序目录权限或 PowerShell 策略。".into());
    }
    staged.owned = false;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: ASSET_NAME.into(),
                id: 123,
                size: 512,
                state: "uploaded".into(),
                digest: Some(format!("sha256:{}", "a".repeat(64))),
            }],
        }
    }

    #[test]
    fn selects_newer_stable_release_and_requires_github_digest() {
        let current = Version::parse("1.5.2").unwrap();
        assert_eq!(
            release_asset(release("v1.12.0"), &current)
                .unwrap()
                .unwrap()
                .0
                .to_string(),
            "1.12.0"
        );
        for tag in ["v1.5.2", "1.5.2+rebuild", "v1.3.8", "v2.0.0-rc.1"] {
            assert!(
                release_asset(release(tag), &current).unwrap().is_none(),
                "{tag}"
            );
        }
        let mut draft = release("v3.0.0");
        draft.draft = true;
        assert!(release_asset(draft, &current).unwrap().is_none());
        let mut invalid = release("v3.0.0");
        invalid.assets[0].digest = None;
        assert!(release_asset(invalid, &current).is_err());
        let mut missing = release("v3.0.0");
        missing.assets[0].name = "SnipText-macos.zip".into();
        assert!(release_asset(missing, &current).is_err());
    }

    #[test]
    fn enforces_exact_hosts_https_and_repository_shape() {
        assert!(repo_name("trusted-owner/app").is_ok());
        for name in [
            "https://github.com/owner/app",
            "../app",
            "owner/../app",
            "owner/app?redirect",
        ] {
            assert!(repo_name(name).is_err());
        }
        for url in [
            "http://github.com/a",
            "https://github.com:8000/a",
            "https://github.com.evil.invalid/a",
            "https://github.com@other.invalid/a",
            "https://evil@github.com/a",
        ] {
            assert!(!trusted_download(&Url::parse(url).unwrap()));
        }
        assert!(trusted_download(
            &Url::parse("https://release-assets.githubusercontent.com/signed").unwrap()
        ));
    }

    #[test]
    fn checks_sha_length_and_cpu_architecture_before_install() {
        let mut bytes = vec![0u8; 512];
        bytes[..2].copy_from_slice(b"MZ");
        bytes[60..64].copy_from_slice(&128u32.to_le_bytes());
        bytes[128..134].copy_from_slice(b"PE\0\0\x64\x86");
        bytes[150] = 2;
        bytes[152..154].copy_from_slice(&0x020bu16.to_le_bytes());
        let sha = format!("{:x}", Sha256::digest(&bytes));
        let path = std::env::temp_dir().join(format!("sniptext-update-test-{}.tmp", nonce()));
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let cleanup = Staged {
            path,
            version: String::new(),
            sha: String::new(),
            owned: true,
        };
        assert!(transfer(&mut bytes.as_slice(), &mut file, 512, &sha).is_ok());
        file.rewind().unwrap();
        assert!(transfer(&mut bytes.as_slice(), &mut file, 512, &"0".repeat(64)).is_err());
        file.rewind().unwrap();
        assert!(transfer(&mut bytes.as_slice(), &mut file, 511, &sha).is_err());
        bytes[132] = 0x4c;
        let sha = format!("{:x}", Sha256::digest(&bytes));
        file.rewind().unwrap();
        assert!(transfer(&mut bytes.as_slice(), &mut file, 512, &sha).is_err());
        drop(file);
        drop(cleanup);
    }
}
