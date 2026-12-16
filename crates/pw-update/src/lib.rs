//! 命令行和桌面共用的签名更新。

use chrono::Utc;
use data_encoding::BASE64;
use minisign_verify::{PublicKey, Signature};
use reqwest::Response;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncWriteExt;

mod install;
mod open;
#[cfg(test)]
mod tests;
pub use install::install;
pub use open::open_repo;

macro_rules! repo {
    () => {
        "https://github.com/liu052100/1e9-PassWord"
    };
}

/// 项目的 GitHub 仓库地址（关于页展示，清单中的安装包地址也在它下面）。
pub const REPO_URL: &str = repo!();

// tauri signer generate 生成的 .pub 全文（minisign 钥匙编号 C9CC7B6902F73047）。私钥备份在 pw，换钥匙要同时改这里。
const UPDATE_PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEM5Q0M3QjY5MDJGNzMwNDcKUldSSE1QY0NhWHZNeVY5VnRtNFd3R0hlY3Uva3A3d0ExMklkMjZOd0VQeDdxWTM1eE9jQU9WVU0K";
const MANIFEST: &str = concat!(repo!(), "/releases/latest/download/latest.json");
const PREFIX: &str = concat!(repo!(), "/releases/download/");
const MANIFEST_LIMIT: u64 = 64 * 1024;
const PACKAGE_LIMIT: u64 = 200 * 1024 * 1024;
const TEMP_PREFIX: &str = "pw-update-";
const BAD_SIGNATURE: &str = "安装包签名验证失败，没有安装";
const TOO_LARGE: &str = "更新文件过大，已停止下载";

#[derive(Deserialize)]
struct Manifest {
    version: String,
    notes: Option<String>,
    pub_date: Option<String>,
    platforms: HashMap<String, Asset>,
}

#[derive(Clone, Deserialize)]
pub struct Asset {
    url: String,
    #[serde(skip)]
    mirror_url: Option<String>,
    signature: String,
    #[serde(skip)]
    version: String,
}

impl Asset {
    fn validate(&self) -> Result<Signature, String> {
        // 同时检查原始地址与解析后地址，拒绝通过 .. 离开发布目录。
        if !self.url.starts_with(PREFIX)
            || self.url.contains('\\')
            || self
                .url
                .split('/')
                .any(|part| part.replace("%2e", ".").replace("%2E", ".") == "..")
            || !reqwest::Url::parse(&self.url).is_ok_and(|url| url.as_str().starts_with(PREFIX))
        {
            return Err("安装包下载地址不受信任".into());
        }
        decode(&self.signature)
            .filter(|s| s.starts_with("untrusted comment: ") && s.lines().count() == 4)
            .and_then(|s| Signature::decode(&s).ok())
            .ok_or_else(|| "更新清单缺少签名或签名格式错误".into())
    }
}

/// 只向界面返回版本信息，下载地址和签名始终来自本次检查。
#[derive(Serialize)]
pub struct UpdateInfo {
    pub current: String,
    pub latest: Option<String>,
    pub available: bool,
    pub notes: Option<String>,
    pub pub_date: Option<String>,
    pub checked_at: String,
    pub error: Option<String>,
    #[serde(skip)]
    asset: Option<Asset>,
}

impl UpdateInfo {
    /// 桌面确认和安装分两次查清单，禁止把之前的确认用于另一个版本。
    pub fn confirmed_asset(&self, expected_version: &str) -> Result<&Asset, String> {
        if self.error.is_none() && self.latest.as_deref() != Some(expected_version) {
            return Err("发现的新版本已变化，请重新检查后再确认".into());
        }
        self.asset()
    }

    pub fn asset(&self) -> Result<&Asset, String> {
        self.asset.as_ref().ok_or_else(|| {
            self.error
                .clone()
                .unwrap_or_else(|| "没有可用的更新".into())
        })
    }
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Progress {
    pub stage: &'static str,
    pub downloaded: u64,
    pub total: Option<u64>,
}

fn source(url: &str) -> &'static str {
    if url == MANIFEST || url.starts_with(PREFIX) {
        "GitHub"
    } else {
        "更新服务器"
    }
}

async fn fetch(url: &str, timeout: Duration) -> Result<Response, String> {
    // 默认跟随 GitHub 的下载重定向，https_only 也约束每一次跳转。
    let client = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(10))
        .timeout(timeout)
        .user_agent(concat!("1e9pw/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|_| "无法初始化更新连接")?;
    client.get(url).send().await.map_err(|e| {
        if e.is_timeout() {
            format!("连接 {} 超时", source(url))
        } else {
            format!("无法连接 {}，请检查网络", source(url))
        }
    })
}

fn successful(response: Response, url: &str) -> Result<Response, String> {
    if !response.status().is_success() {
        return Err(format!(
            "下载更新失败，{} 返回 HTTP {}",
            source(url),
            response.status().as_u16()
        ));
    }
    Ok(response)
}

fn checked_size(n: u64, added: usize, limit: u64) -> Result<u64, String> {
    n.checked_add(added as u64)
        .filter(|&size| size <= limit)
        .ok_or_else(|| TOO_LARGE.into())
}

fn report_due(bytes: u64, elapsed: Duration) -> bool {
    bytes >= 256 * 1024 || elapsed >= Duration::from_millis(100)
}

async fn receive(
    mut response: Response,
    limit: u64,
    mut out: impl tokio::io::AsyncWrite + Unpin,
    mut progress: impl FnMut(Progress),
) -> Result<Progress, String> {
    let total = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok()?.parse().ok());
    if total.is_some_and(|len| len > limit) {
        return Err(TOO_LARGE.into());
    }
    let mut state = Progress {
        stage: "download",
        downloaded: 0,
        total,
    };
    progress(state);
    let mut last = (0, Instant::now());
    while let Some(chunk) = response.chunk().await.map_err(|_| "更新下载中断或超时")? {
        state.downloaded = checked_size(state.downloaded, chunk.len(), limit)?;
        out.write_all(&chunk)
            .await
            .map_err(|_| "写入更新文件失败")?;
        if report_due(state.downloaded - last.0, last.1.elapsed()) {
            progress(state);
            last = (state.downloaded, Instant::now());
        }
    }
    out.flush().await.map_err(|_| "写入更新文件失败")?;
    if total.is_some_and(|n| n != state.downloaded) {
        return Err("更新文件下载不完整".into());
    }
    if last.0 != state.downloaded {
        progress(state);
    }
    Ok(state)
}

fn cleanup(tmp: &Path, now: SystemTime) {
    let Ok(entries) = std::fs::read_dir(tmp) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(suffix) = name.to_str().and_then(|s| s.strip_prefix(TEMP_PREFIX)) else {
            continue;
        };
        if suffix.len() != 6 || !suffix.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        if !meta.is_dir() {
            continue;
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
            if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                continue;
            }
        }
        let age = meta
            .modified()
            .ok()
            .and_then(|t| now.duration_since(t).ok());
        if age.is_some_and(|d| d > Duration::from_secs(86400)) {
            // 只移除安装包和空目录，不递归删除其他文件。
            let _ = std::fs::remove_file(entry.path().join(INSTALLER));
            let _ = std::fs::remove_dir(entry.path());
        }
    }
}

pub async fn check(current: &str, mirror: Option<&str>) -> UpdateInfo {
    let _ = tokio::task::spawn_blocking(|| cleanup(&std::env::temp_dir(), SystemTime::now())).await;
    check_with(
        current,
        std::env::consts::OS,
        std::env::consts::ARCH,
        &Utc::now().to_rfc3339(),
        mirror,
        fetch,
    )
    .await
}

async fn check_with(
    current: &str,
    os: &str,
    arch: &str,
    now: &str,
    mirror: Option<&str>,
    get: impl AsyncFn(&str, Duration) -> Result<Response, String>,
) -> UpdateInfo {
    let mut info = UpdateInfo {
        current: current.into(),
        latest: None,
        available: false,
        notes: None,
        pub_date: None,
        checked_at: now.into(),
        error: None,
        asset: None,
    };
    let result: Result<(), String> = async {
        let platform = match (os, arch) {
            ("windows", "x86_64") => "windows-x86_64",
            ("linux", "x86_64") => "linux-x86_64-deb",
            _ => return Err("当前平台不支持自动更新".into()),
        };
        let current = Version::parse(current).map_err(|_| "当前版本号无效")?;
        let mirror = mirror
            .and_then(|s| reqwest::Url::parse(s).ok())
            .filter(|url| {
                url.scheme() == "https" && url.query().is_none() && url.fragment().is_none()
            });
        let root = mirror
            .as_ref()
            .map(|url| url.as_str().trim_end_matches('/'));
        let load = async |url: &str| -> Result<_, String> {
            let mut data = Vec::new();
            let response = successful(get(url, Duration::from_secs(15)).await?, url)?;
            receive(response, MANIFEST_LIMIT, &mut data, |_| {}).await?;
            let mut manifest: Manifest =
                serde_json::from_slice(&data).map_err(|_| "更新清单格式错误或缺少签名")?;
            let version = Version::parse(&manifest.version).map_err(|_| "更新清单版本号无效")?;
            if !version.pre.is_empty() {
                return Ok(None);
            }
            let asset = manifest
                .platforms
                .remove(platform)
                .ok_or("更新清单缺少当前平台的安装包")?;
            asset.validate()?;
            Ok(Some((version, manifest, asset)))
        };
        let selected = if let Some(root) = root {
            let url = format!("{root}/updates/latest.json");
            // 两份同时取，但以 GitHub 的为准；只有 GitHub 取不到时才用同步服务器上的。
            // 镜像清单坏了或版本对不上不会挡住 GitHub 上正常的更新。
            let (github, mirrored) = tokio::join!(load(MANIFEST), load(&url));
            match (github, mirrored) {
                (Ok(g), _) => g,
                (Err(_), Ok(Some(m))) => Some(m),
                (Err(e), _) => return Err(e),
            }
        } else {
            load(MANIFEST).await?
        };
        let Some((version, manifest, mut asset)) = selected else {
            return Ok(());
        };
        asset.mirror_url =
            root.map(|base| format!("{base}/updates/download/{}", &asset.url[PREFIX.len()..]));
        asset.version = manifest.version.clone();
        info.latest = Some(manifest.version);
        info.notes = manifest.notes;
        info.pub_date = manifest.pub_date;
        info.available = version.cmp_precedence(&current).is_gt();
        info.asset = info.available.then_some(asset);
        Ok(())
    }
    .await;
    info.error = result.err();
    info
}

fn decode(text: &str) -> Option<String> {
    String::from_utf8(BASE64.decode(text.trim().as_bytes()).ok()?).ok()
}

pub fn require_public_key() -> Result<(), String> {
    public_key(UPDATE_PUBKEY).map(|_| ())
}

fn public_key(text: &str) -> Result<PublicKey, String> {
    if text.trim().is_empty() {
        return Err("这个版本没有内置更新公钥，不能自动更新".into());
    }
    decode(text)
        .filter(|s| s.starts_with("untrusted comment: ") && s.lines().count() == 2)
        .and_then(|s| PublicKey::decode(&s).ok())
        .ok_or_else(|| "内置更新公钥格式错误".into())
}

/// 构造和文件路径都留在本 crate，调用方只能把验签成功的文件交给 install。
pub struct Verified {
    dir: tempfile::TempDir,
    progress: Progress,
}

const INSTALLER: &str = if cfg!(windows) {
    "update.exe"
} else {
    "update.deb"
};

impl Verified {
    fn path(&self) -> PathBuf {
        self.dir.path().join(INSTALLER)
    }
}

pub async fn download(asset: &Asset, progress: impl FnMut(Progress)) -> Result<Verified, String> {
    download_with(asset, UPDATE_PUBKEY, &std::env::temp_dir(), progress, fetch).await
}

async fn download_with(
    asset: &Asset,
    key: &str,
    tmp: &Path,
    mut progress: impl FnMut(Progress),
    get: impl AsyncFn(&str, Duration) -> Result<Response, String>,
) -> Result<Verified, String> {
    let Some(mirror) = &asset.mirror_url else {
        return download_from(asset, &asset.url, key, tmp, progress, &get).await;
    };
    // 镜像和 GitHub 同时下，先下完且验签通过的那份胜出，另一份随即取消（临时目录随之删除）。
    // 同步服务器带宽可能比用户到 GitHub 的线路还慢，固定先后会拖慢一部分用户。
    // 两路进度只报下得多的那一路，进度条不来回跳；“校验”阶段不报，免得一路校验时另一路的下载进度又把它盖回去
    // （校验只要零点几秒，结果马上就出来）。
    // 用 Mutex 而不是 RefCell：桌面的 Tauri 命令要求整个 future 可跨线程。
    let shown = std::sync::Mutex::new((&mut progress, 0u64));
    let report = |p: Progress| {
        let mut shown = shown.lock().unwrap_or_else(|e| e.into_inner());
        if p.stage == "download" && p.downloaded >= shown.1 {
            shown.1 = p.downloaded;
            (shown.0)(p);
        }
    };
    let from_mirror = download_from(asset, mirror, key, tmp, &report, &get);
    let from_github = download_from(asset, &asset.url, key, tmp, &report, &get);
    tokio::pin!(from_mirror, from_github);
    tokio::select! {
        r = &mut from_mirror => match r {
            Ok(v) => Ok(v),
            Err(_) => from_github.await,
        },
        r = &mut from_github => match r {
            Ok(v) => Ok(v),
            Err(e) => from_mirror.await.map_err(|_| e),
        },
    }
}

async fn download_from(
    asset: &Asset,
    url: &str,
    key: &str,
    tmp: &Path,
    mut progress: impl FnMut(Progress),
    get: &impl AsyncFn(&str, Duration) -> Result<Response, String>,
) -> Result<Verified, String> {
    let key = public_key(key)?;
    let sig = asset.validate()?;
    let version = asset.version.clone();
    let response = successful(get(url, Duration::from_secs(600)).await?, url)?;
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder
        .prefix(TEMP_PREFIX)
        .rand_bytes(6)
        .tempdir_in(tmp)
        .map_err(|_| "无法创建更新临时目录")?;
    let mut file = tokio::fs::File::options()
        .create_new(true)
        .write(true)
        .read(true)
        .open(dir.path().join(INSTALLER))
        .await
        .map_err(|_| "无法创建安装包文件")?;
    let state = receive(response, PACKAGE_LIMIT, &mut file, &mut progress).await?;
    progress(Progress {
        stage: "verify",
        ..state
    });
    let mut file = file.into_std().await;
    tokio::task::spawn_blocking(move || {
        use std::io::Seek;
        let mut verifier = key.verify_stream(&sig).map_err(|_| BAD_SIGNATURE)?;
        file.rewind().map_err(|_| "无法读取安装包")?;
        let mut buffer = [0; 64 * 1024];
        loop {
            let len = file.read(&mut buffer).map_err(|_| "无法读取安装包")?;
            if len == 0 {
                break;
            }
            verifier.update(&buffer[..len]);
        }
        verifier.finalize().map_err(|_| BAD_SIGNATURE)?;
        let mut versions = sig
            .trusted_comment()
            .split('\t')
            .filter_map(|s| s.strip_prefix("version:"));
        if versions.next() != Some(version.as_str()) || versions.next().is_some() {
            return Err("安装包签名缺少版本号或与更新清单不一致，没有安装");
        }
        Ok(())
    })
    .await
    .map_err(|_| "验证安装包任务异常结束")??;
    Ok(Verified {
        dir,
        progress: Progress {
            stage: "install",
            ..state
        },
    })
}
