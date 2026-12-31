//! User-initiated updates only. No timer, HTTP client or network work on startup.
//! The CLI can fetch a package but cannot open it, nor can IPC or a script.
use semver::Version;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[cfg(test)]
mod tests;

pub const RELEASES: &str = "https://github.com/siroio/vcat/releases";
const API: &str = "https://api.github.com/repos/siroio/vcat/releases?per_page=30";
#[cfg(windows)]
const SUFFIX: &str = "windows-x64-setup.exe";
#[cfg(target_os = "macos")]
const SUFFIX: &str = "macos-arm64.dmg";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: Version,
    pub size: u64,
    digest: [u8; 32],
}

pub fn cli(download: bool) -> Result<String, String> {
    let beta = vcat_controls::Config::load()?.options.include_prereleases;
    match check(beta)? {
        Some(release) if download => Ok(release.download()?.display().to_string()),
        Some(release) => Ok(format!("v{} {}", release.version, release.url())),
        None => Ok(concat!("v", env!("CARGO_PKG_VERSION"), " up to date").into()),
    }
}

pub fn check(beta: bool) -> Result<Option<Release>, String> {
    let installed = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|e| e.to_string())?;
    check_from(&installed, beta)
}

fn check_from(installed: &Version, beta: bool) -> Result<Option<Release>, String> {
    const LIMIT: u64 = 4 * 1024 * 1024;
    let bytes = get(API, LIMIT, 20, |read| {
        let mut bytes = Vec::new();
        read.take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() as u64 > LIMIT {
            return Err("更新情報が大きすぎます".into());
        }
        Ok(bytes)
    })?;
    select(&bytes, installed, beta)
}

fn select(bytes: &[u8], installed: &Version, beta: bool) -> Result<Option<Release>, String> {
    let releases: Vec<Value> =
        serde_json::from_slice(bytes).map_err(|_| "GitHub の更新情報を読み取れません")?;
    if releases.iter().any(|item| {
        !item["tag_name"].is_string()
            || !item["draft"].is_boolean()
            || !item["prerelease"].is_boolean()
    }) {
        return Err("GitHub の更新情報が不完全です。もう一度確認してください".into());
    }
    let candidate = releases
        .iter()
        .filter_map(|item| {
            if item["draft"].as_bool()? {
                return None;
            }
            let tag = item["tag_name"].as_str()?.strip_prefix('v')?;
            let version = Version::parse(tag).ok()?;
            let preview = item["prerelease"].as_bool()? || !version.pre.is_empty();
            (version.build.is_empty()
                && (beta || !preview)
                && version.cmp_precedence(installed).is_gt())
            .then_some((version, item))
        })
        .max_by(|(a, _), (b, _)| a.cmp_precedence(b));
    let Some((version, item)) = candidate else {
        return Ok(None);
    };

    let invalid = "配布ファイルを確認できません。リリースページをご確認ください";
    let filename = format!("vcat-{version}-{SUFFIX}");
    let mut assets = item["assets"]
        .as_array()
        .ok_or(invalid)?
        .iter()
        .filter(|a| a["name"].as_str() == Some(&filename));
    let asset = assets.next().ok_or(invalid)?;
    let digest = asset["digest"]
        .as_str()
        .and_then(|v| v.strip_prefix("sha256:"))
        .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or(invalid)?;
    let mut sha256 = [0u8; 32];
    for (i, value) in sha256.iter_mut().enumerate() {
        *value = u8::from_str_radix(&digest[i * 2..i * 2 + 2], 16).map_err(|_| invalid)?;
    }
    let release = Release {
        version,
        size: asset["size"]
            .as_u64()
            .filter(|n| (1..=256 * 1024 * 1024).contains(n))
            .ok_or(invalid)?,
        digest: sha256,
    };
    if assets.next().is_some()
        || asset["state"] != "uploaded"
        || asset["browser_download_url"] != release.url()
    {
        return Err(invalid.into());
    }
    Ok(Some(release))
}

impl Release {
    fn filename(&self) -> String {
        format!("vcat-{}-{SUFFIX}", self.version)
    }

    fn url(&self) -> String {
        format!("{RELEASES}/download/v{}/{}", self.version, self.filename())
    }

    fn copy_checked(&self, input: impl Read, mut out: impl Write) -> Result<(), String> {
        let mut reader = input.take(self.size + 1);
        let mut hash = Sha256::new();
        let mut buf = [0u8; 32 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(io_error)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n]).map_err(io_error)?;
        }
        if reader.limit() != 1 || hash.finalize().as_slice() != self.digest {
            return Err("サイズまたは SHA-256 が一致しません。更新を中止しました".into());
        }
        Ok(())
    }

    fn verify(&self, path: &Path) -> Result<(), String> {
        if path.file_name() != Some(std::ffi::OsStr::new(&self.filename()))
            || !path.symlink_metadata().map_err(io_error)?.is_file()
        {
            return Err("更新ファイルの場所が無効です".into());
        }
        self.copy_checked(fs::File::open(path).map_err(io_error)?, std::io::sink())
    }

    fn store(&self, dir: &Path, input: impl Read) -> Result<PathBuf, String> {
        let dest = dir.join(self.filename());
        // A crash or another download must never block the next attempt.
        // Only remove the exact file successfully created by this process.
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(|e| e.to_string())?
            .as_nanos();
        let temp = dest.with_added_extension(format!("{}-{stamp}.part", std::process::id()));
        let mut file = fs::File::create_new(&temp).map_err(io_error)?;
        let result = (|| {
            self.copy_checked(input, &mut file)?;
            file.sync_all().map_err(io_error)?;
            drop(file);
            mark_download(&temp)?;
            // Avoid replacing a file if two players finish simultaneously.
            fs::hard_link(&temp, &dest).map_err(io_error)?;
            Ok(dest)
        })();
        let _ = fs::remove_file(temp);
        result
    }

    fn fetch(&self, dir: &Path) -> Result<PathBuf, String> {
        get(&self.url(), self.size, 180, |input| self.store(dir, input))
    }

    pub fn download(&self) -> Result<PathBuf, String> {
        #[cfg(windows)]
        let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
        #[cfg(target_os = "macos")]
        let base = std::env::var_os("HOME").map(|p| PathBuf::from(p).join("Library/Caches"));
        let dir = base
            .filter(|d| d.is_absolute())
            .ok_or("保存先が見つかりません")?
            .join("vcat")
            .join("updates");
        fs::create_dir_all(&dir).map_err(io_error)?;
        let cached = dir.join(self.filename());
        if cached.try_exists().map_err(io_error)? {
            self.verify(&cached)?;
            mark_download(&cached)?;
            return Ok(cached);
        }
        self.fetch(&dir)
    }

    pub fn open(&self, path: &Path) -> Result<(), String> {
        self.verify(path)?;
        mark_download(path)?;
        open_installer(path)
    }
}

fn io_error(error: std::io::Error) -> String {
    error.to_string()
}

// The OS already ships curl on the supported platforms. Never search PATH,
// take configuration from .curlrc, or pass remote data through a shell.
fn get<T>(
    url: &str,
    max_bytes: u64,
    timeout: u32,
    read: impl FnOnce(&mut dyn Read) -> Result<T, String>,
) -> Result<T, String> {
    let mut command = curl()?;
    let mut child = command
        .args([
            "-q",
            "--proto",
            "=https",
            "--proto-redir",
            "=https",
            "--location",
            "--max-redirs",
            "5",
            "--fail",
            "--silent",
            "--connect-timeout",
            "8",
            "--max-time",
            &timeout.to_string(),
            "--max-filesize",
            &max_bytes.to_string(),
            "--user-agent",
            concat!("vcat/", env!("CARGO_PKG_VERSION")),
            "--url",
            url,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("curl を起動できません: {e}"))?;
    let result = read(&mut child.stdout.take().expect("piped stdout"));
    if result.is_err() {
        let _ = child.kill();
    }
    let exit = child.wait().map_err(io_error)?;
    if let Some(code @ (6 | 7 | 22 | 28 | 35 | 60)) = exit.code() {
        return Err(format!(
            "GitHub に接続できません。時間をおいて再試行してください (curl {code})"
        ));
    }
    let value = result?;
    if !exit.success() {
        return Err("ダウンロードが中断されました".into());
    }
    Ok(value)
}

#[cfg(windows)]
fn curl() -> Result<Command, String> {
    use std::os::windows::{ffi::OsStringExt, process::CommandExt};
    use windows::Win32::System::{
        SystemInformation::GetSystemDirectoryW, Threading::CREATE_NO_WINDOW,
    };
    let mut dir = [0u16; 512];
    // SAFETY: the windowing bindings pass the size of the provided UTF-16 buffer.
    let n = unsafe { GetSystemDirectoryW(Some(&mut dir)) } as usize;
    if n == 0 || n >= dir.len() {
        return Err("Windows のシステムフォルダーが見つかりません".into());
    }
    let dir = PathBuf::from(std::ffi::OsString::from_wide(&dir[..n]));
    let mut command = Command::new(dir.join("curl.exe"));
    command.current_dir(dir).creation_flags(CREATE_NO_WINDOW.0);
    Ok(command)
}

#[cfg(windows)]
fn mark_download(path: &Path) -> Result<(), String> {
    let mut zone = path.as_os_str().to_owned();
    zone.push(":Zone.Identifier");
    fs::write(zone, b"[ZoneTransfer]\r\nZoneId=3\r\n").map_err(io_error)
}

#[cfg(windows)]
fn open_installer(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{
        Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL},
        core::{PCWSTR, w},
    };
    let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    // SAFETY: the terminated path remains valid for the call. Use the normal
    // Windows open verb so the OS can prompt before opening the package.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(name.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("セットアップを開けませんでした".into())
    }
}

#[cfg(target_os = "macos")]
fn curl() -> Result<Command, String> {
    Ok(Command::new("/usr/bin/curl"))
}

#[cfg(target_os = "macos")]
fn mark_download(path: &Path) -> Result<(), String> {
    // Mark the disk image as an Internet download before exposing it to Finder.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| e.to_string())?
        .as_secs();
    let status = Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", &format!("0083;{now:x};vcat;")])
        .arg(path)
        .status()
        .map_err(io_error)?;
    if !status.success() {
        return Err("ダウンロード元を記録できませんでした".into());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn open_installer(path: &Path) -> Result<(), String> {
    if Command::new("/usr/bin/open")
        .arg(path)
        .status()
        .map_err(io_error)?
        .success()
    {
        Ok(())
    } else {
        Err("ディスクイメージを開けませんでした".into())
    }
}
