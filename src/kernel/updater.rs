use super::{
    read_kernel_version, read_kernel_version_with_env, KernelArchive, KernelInfo, KernelKind,
    KernelPlatform,
};
use anyhow::{bail, Context, Result};
use reqwest::Client;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::constants::proxy::{MEOW_TAG, MIHOMO_TAG, VPCORE_TAG};

const MAX_ARCHIVE_SIZE: u64 = 150 * 1024 * 1024;
const MAX_ARCHIVE_ENTRIES: usize = 512;
const MAX_ENTRY_UNCOMPRESSED_SIZE: u64 = 256 * 1024 * 1024;
const MAX_TOTAL_UNCOMPRESSED_SIZE: u64 = 512 * 1024 * 1024;
const MAX_ZIP_COMPRESSION_RATIO: u64 = 100;
const RELEASE_CACHE_TTL: Duration = Duration::from_secs(24 * 3600);
static INSTALL_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn is_sharing_violation(err: &std::io::Error) -> bool {
    err.raw_os_error() == Some(32)
}

fn retry_io_on_sharing<T>(mut op: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    const BACKOFF_MS: [u64; 5] = [150, 300, 500, 800, 1200];
    let mut attempt = 0usize;
    loop {
        match op() {
            Ok(val) => return Ok(val),
            Err(err) if is_sharing_violation(&err) && attempt < BACKOFF_MS.len() => {
                std::thread::sleep(Duration::from_millis(BACKOFF_MS[attempt]));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

fn write_file_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    retry_io_on_sharing(|| {
        let mut file = std::fs::File::create(path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })
    .with_context(|| format!("写入内核文件 {} 失败", path.display()))
}

fn should_try_next_candidate_after_install_error(
    cancelled: &AtomicBool,
    error: &anyhow::Error,
) -> bool {
    if cancelled.load(Ordering::Relaxed) {
        return false;
    }
    for cause in error.chain() {
        if let Some(io_err) = cause.downcast_ref::<std::io::Error>() {
            if is_sharing_violation(io_err)
                || matches!(
                    io_err.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
                )
            {
                return false;
            }
        }
    }
    true
}

struct StagingCleanup(PathBuf);

impl Drop for StagingCleanup {
    fn drop(&mut self) {
        if self.0.is_dir() {
            let _ = std::fs::remove_dir_all(&self.0);
        } else {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

struct AuxTransaction {
    staged: PathBuf,
    target: PathBuf,
    backup: PathBuf,
    had_previous: bool,
    replaced: bool,
}

/// Roll back even when the async installation future is cancelled or dropped.
/// On Unix the old executable stays at its normal path until the atomic rename.
struct KernelInstallTransaction {
    target: PathBuf,
    backup: PathBuf,
    had_previous: bool,
    replacing: bool,
    finished: bool,
    aux: Vec<AuxTransaction>,
}

impl KernelInstallTransaction {
    #[cfg(test)]
    fn begin(target: &Path, backup: &Path) -> Result<Self> {
        Self::begin_with_aux(target, backup, &[])
    }

    fn begin_with_aux(
        target: &Path,
        backup: &Path,
        aux_pairs: &[(PathBuf, PathBuf)],
    ) -> Result<Self> {
        let had_previous = target.is_file();
        if had_previous {
            #[cfg(unix)]
            {
                let pending =
                    backup.with_extension(format!("backup-staging-{}", uuid::Uuid::new_v4()));
                let result = (|| -> Result<()> {
                    std::fs::copy(target, &pending).context("备份旧内核失败")?;
                    std::fs::File::open(&pending)?.sync_all()?;
                    std::fs::rename(&pending, backup).context("保存旧内核备份失败")?;
                    Ok(())
                })();
                let _ = std::fs::remove_file(&pending);
                result?;
            }
            #[cfg(not(unix))]
            {
                if backup.exists() {
                    retry_io_on_sharing(|| std::fs::remove_file(backup))
                        .context("清理旧内核备份失败")?;
                }
                retry_io_on_sharing(|| std::fs::rename(target, backup))
                    .context("备份旧内核失败")?;
            }
        }
        let mut aux = Vec::with_capacity(aux_pairs.len());
        let mut setup_err: Option<anyhow::Error> = None;
        for (staged_aux, target_aux) in aux_pairs {
            let backup_aux = target_aux.with_file_name(format!(
                "{}.backup",
                target_aux
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("aux")
            ));
            let prev = target_aux.is_file();
            if prev {
                if let Err(e) = (|| -> Result<()> {
                    if backup_aux.exists() {
                        retry_io_on_sharing(|| std::fs::remove_file(&backup_aux))?;
                    }
                    #[cfg(unix)]
                    {
                        std::fs::copy(target_aux, &backup_aux)?;
                    }
                    #[cfg(not(unix))]
                    {
                        retry_io_on_sharing(|| std::fs::rename(target_aux, &backup_aux))?;
                    }
                    Ok(())
                })() {
                    setup_err =
                        Some(e.context(format!("备份辅助文件 {} 失败", target_aux.display())));
                    break;
                }
            }
            aux.push(AuxTransaction {
                staged: staged_aux.clone(),
                target: target_aux.clone(),
                backup: backup_aux,
                had_previous: prev,
                replaced: false,
            });
        }
        let mut tx = Self {
            target: target.into(),
            backup: backup.into(),
            had_previous,
            replacing: false,
            finished: false,
            aux,
        };
        if let Some(err) = setup_err {
            let _ = tx.rollback();
            return Err(err);
        }
        Ok(tx)
    }

    fn apply_aux(&mut self) -> Result<()> {
        for item in &mut self.aux {
            #[cfg(unix)]
            {
                std::fs::rename(&item.staged, &item.target)
                    .or_else(|_| std::fs::copy(&item.staged, &item.target).map(|_| ()))
                    .with_context(|| format!("安装辅助文件 {} 失败", item.target.display()))?;
                item.replaced = true;
            }
            #[cfg(not(unix))]
            {
                if item.target.exists() {
                    retry_io_on_sharing(|| std::fs::remove_file(&item.target))?;
                    item.replaced = true;
                }
                retry_io_on_sharing(|| {
                    std::fs::rename(&item.staged, &item.target)
                        .or_else(|_| std::fs::copy(&item.staged, &item.target).map(|_| ()))
                })
                .with_context(|| format!("安装辅助文件 {} 失败", item.target.display()))?;
                item.replaced = true;
            }
        }
        Ok(())
    }

    fn rollback(&mut self) -> Result<()> {
        if self.finished {
            return Ok(());
        }
        let mut first_err: Option<anyhow::Error> = None;
        for item in self.aux.iter().rev() {
            if item.had_previous {
                if item.replaced {
                    #[cfg(not(unix))]
                    if item.target.exists() {
                        let _ = retry_io_on_sharing(|| std::fs::remove_file(&item.target));
                    }
                    if let Err(e) =
                        retry_io_on_sharing(|| std::fs::rename(&item.backup, &item.target))
                    {
                        if first_err.is_none() {
                            first_err = Some(anyhow::Error::new(e));
                        }
                    }
                } else {
                    #[cfg(unix)]
                    if item.backup.is_file() {
                        let _ = std::fs::remove_file(&item.backup);
                    }
                    #[cfg(not(unix))]
                    if !item.target.exists() && item.backup.is_file() {
                        let _ = retry_io_on_sharing(|| std::fs::rename(&item.backup, &item.target));
                    }
                }
            } else if item.replaced && item.target.is_file() {
                let _ = retry_io_on_sharing(|| std::fs::remove_file(&item.target));
            }
        }
        if self.had_previous {
            #[cfg(not(unix))]
            if self.target.exists() {
                retry_io_on_sharing(|| std::fs::remove_file(&self.target))
                    .context("移除未完成的新内核失败")?;
            }
            retry_io_on_sharing(|| std::fs::rename(&self.backup, &self.target))
                .with_context(|| format!("恢复旧内核失败，备份仍位于 {}", self.backup.display()))?;
        } else if self.replacing && self.target.is_file() {
            retry_io_on_sharing(|| std::fs::remove_file(&self.target))
                .context("移除未完成的新内核失败")?;
        }
        self.finished = true;
        if let Some(err) = first_err {
            return Err(err.context("恢复辅助文件失败"));
        }
        Ok(())
    }

    fn commit(&mut self) {
        self.finished = true;
    }
}

impl Drop for KernelInstallTransaction {
    fn drop(&mut self) {
        if let Err(error) = self.rollback() {
            tracing::error!(%error, "kernel installation rollback failed");
        }
    }
}

async fn replace_staged_kernel(
    transaction: &mut KernelInstallTransaction,
    staging: &Path,
    cancelled: &AtomicBool,
) -> Result<bool> {
    const RETRY_DELAYS_MS: [u64; 5] = [250, 400, 600, 900, 1200];
    let mut last_failure = String::from("未知替换失败");
    for round in 0..=RETRY_DELAYS_MS.len() {
        ensure_not_cancelled(cancelled)?;
        transaction.replacing = true;
        // These files are in the same directory. On Unix rename replaces the
        // destination atomically; copying onto the live path would truncate it.
        match std::fs::rename(staging, &transaction.target) {
            Ok(()) => return Ok(false),
            Err(error) => {
                let failure = rename_failure_detail(&error);
                #[cfg(unix)]
                {
                    last_failure = failure;
                }
                #[cfg(not(unix))]
                {
                    // Windows Defender / 杀软在刚跑完 `staging -v` 后常短暂持有读取锁 (os error 32)：
                    // 前两轮先等它松口直接 rename，避免一上来 copy 留下残留 staging exe。
                    if is_sharing_violation(&error) && round < 2 {
                        last_failure = failure;
                    } else {
                        match std::fs::copy(staging, &transaction.target) {
                            Ok(_) => return Ok(true),
                            Err(copy_err) => {
                                last_failure = format!(
                                    "{failure}；尝试覆盖失败：{}",
                                    copy_failure_detail(&copy_err)
                                );
                            }
                        }
                    }
                }
            }
        }
        if let Some(&delay_ms) = RETRY_DELAYS_MS.get(round) {
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
        }
    }
    bail!("替换内核失败：{last_failure}")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelReleaseInfo {
    pub kind: KernelKind,
    pub current_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_available: bool,
    pub asset_name: Option<String>,
    pub message: String,
    #[serde(default)]
    pub from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelUpdateResult {
    pub kind: KernelKind,
    pub version: String,
    pub path: PathBuf,
    pub backup_path: Option<PathBuf>,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KernelUpdateStage {
    Checking,
    Downloading,
    Verifying,
    Extracting,
    Installing,
}

impl KernelUpdateStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Checking => "检查版本",
            Self::Downloading => "下载",
            Self::Verifying => "校验",
            Self::Extracting => "解压",
            Self::Installing => "安装",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelUpdateProgress {
    pub kind: KernelKind,
    pub stage: KernelUpdateStage,
    pub downloaded: u64,
    pub total: u64,
    pub bytes_per_second: f64,
    pub message: String,
}

impl KernelUpdateProgress {
    pub fn fraction(&self) -> f32 {
        if self.total == 0 {
            0.0
        } else {
            (self.downloaded as f64 / self.total as f64).clamp(0.0, 1.0) as f32
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KernelHistoryEntry {
    pub tag_name: String,
    pub published_at: Option<String>,
    pub prerelease: bool,
    pub asset_name: String,
    pub asset_size: u64,
    pub has_sha256: bool,
    pub is_current: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<GithubAsset>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    published_at: Option<String>,
    /// 内置兜底 Release 用的标记：不是"最新"，是"已知能下下来、SHA-256 核对过"的那一版。
    #[serde(default)]
    fallback: bool,
    /// 标记是否来自本地离线缓存
    #[serde(default)]
    from_cache: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GithubAsset {
    name: String,
    browser_download_url: String,
    size: u64,
    digest: Option<String>,
}

/// 一条可用的下载通道：label 用来说清"这次是走哪条路拿到的"。
#[derive(Debug, Clone)]
pub struct Transport {
    pub label: String,
    /// 查 Release / 读 JSON 用：4 秒连不上、15 秒读不到就放弃，换下一条通道。
    /// 这是用户 2026-10 要的"快速失败"语义，别把它放宽。
    client: Client,
    /// 下 22MB 资产用：只放宽到"连接 10 秒、没有逐次读超时"。
    /// 理由有实测：WSL 出境到 ghfast 的 TLS 握手要 7 秒上下，同一个资产整趟 36.6 秒，
    /// 而 4 秒的连接预算让预备下载在第 5 秒就报 `error sending request` —— 元数据那套
    /// 快失败对这个量级的传输是错的，但我不想因此牺牲元数据的快失败，所以分成两个 client。
    stream_client: Client,
}

#[derive(Debug, Clone)]
pub struct KernelUpdater {
    transports: Vec<Transport>,
    root: PathBuf,
}

/// 内核下载/查版本的代理候选：**应用内代理 → Windows 系统代理 → 直连**，和 Gist 发现同一套。
/// 之前只认应用内代理，所以你用 v2rayN 之类外部代理时，内核下载是纯直连（实测 0.116 MB/s）。
/// 脱敏代理 URL（去掉 user:pass@ 与 query/fragment），避免代理凭据写进日志或 UI 通道标签。
pub fn redact_proxy_url(raw: &str) -> String {
    if let Ok(mut parsed) = url::Url::parse(raw.trim()) {
        let _ = parsed.set_username("");
        let _ = parsed.set_password(None);
        parsed.set_query(None);
        parsed.set_fragment(None);
        return parsed.to_string().trim_end_matches('/').to_string();
    }
    let without_query = raw.trim().split(['?', '#']).next().unwrap_or("");
    if let Some((scheme, rest)) = without_query.split_once("://") {
        let host_part = rest.rsplit_once('@').map(|(_, h)| h).unwrap_or(rest);
        format!("{scheme}://{host_part}")
    } else {
        without_query.to_string()
    }
}

pub fn proxy_candidates(app_proxy: Option<&str>) -> Vec<Option<String>> {
    proxy_candidates_with_system(app_proxy, crate::system_proxy::current_system_proxy_url())
}

pub fn proxy_candidates_with_system(
    app_proxy: Option<&str>,
    system_proxy: Option<String>,
) -> Vec<Option<String>> {
    let mut chain: Vec<Option<String>> = Vec::new();
    if let Some(url) = app_proxy.map(str::trim).filter(|url| !url.is_empty()) {
        chain.push(Some(url.to_string()));
    }
    if let Some(url) = system_proxy {
        if !chain.contains(&Some(url.clone())) {
            chain.push(Some(url));
        }
    }
    if !chain.contains(&None) {
        chain.push(None);
    }
    chain
}

/// gh-proxy / ghfast 两个镜像前缀。它们只代理 `github.com` 的文件直链，**不代理
/// `api.github.com`**，所以查版本永远走代理候选或直连。
pub const ASSET_MIRROR_PREFIXES: [(&str, &str); 2] = [
    ("gh-proxy", "https://gh-proxy.com/"),
    ("ghfast", "https://ghfast.top/"),
];

/// 选定的下载方式对应的一组 URL（含自动备用镜像）。
pub fn candidate_urls_for(source: KernelSource, direct_url: &str) -> Vec<(String, String)> {
    match source {
        KernelSource::GhProxy => vec![
            (
                asset_url_for(KernelSource::GhProxy, direct_url),
                "gh-proxy 镜像".to_string(),
            ),
            (
                asset_url_for(KernelSource::GhFast, direct_url),
                "ghfast 镜像 (备用)".to_string(),
            ),
        ],
        KernelSource::GhFast => vec![
            (
                asset_url_for(KernelSource::GhFast, direct_url),
                "ghfast 镜像".to_string(),
            ),
            (
                asset_url_for(KernelSource::GhProxy, direct_url),
                "gh-proxy 镜像 (备用)".to_string(),
            ),
        ],
        KernelSource::Official => vec![(
            asset_url_for(KernelSource::Official, direct_url),
            "官方直连".to_string(),
        )],
        KernelSource::Proxy => vec![(
            asset_url_for(KernelSource::Proxy, direct_url),
            "走代理".to_string(),
        )],
        KernelSource::Local => vec![],
    }
}

/// 选定的下载方式对应的那一个 URL —— 一次只有一条连接，不再并发抢跑。
pub fn asset_url_for(source: KernelSource, direct_url: &str) -> String {
    match source.prefix() {
        Some(prefix) => format!("{prefix}{direct_url}"),
        None => direct_url.to_string(),
    }
}

/// 内核下载走哪条路（存在 `settings.kernel_source`，「下载内核」弹框里选）。
/// 五种方式都是"一条路走到底"：不同时开几条连接抢跑。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KernelSource {
    /// 只走 gh-proxy.com 前缀
    GhProxy,
    /// 只走 ghfast.top 前缀
    GhFast,
    /// 只用 GitHub 原链、不经任何代理
    Official,
    /// 只走代理（应用内代理 → 系统代理），用官方原链
    Proxy,
    /// 从本地 zip 安装，不联网
    Local,
}

pub struct SourceOption {
    pub id: &'static str,
    pub label: &'static str,
    pub hint: &'static str,
    pub source: KernelSource,
}

/// 弹框里按这个顺序列五种方式；文案带上实测速度，免得凭感觉选。
/// 顺序就是推荐顺序：ghfast 排第一（它是默认值）。
pub const SOURCE_OPTIONS: [SourceOption; 5] = [
    SourceOption {
        id: "ghfast",
        label: "ghfast 镜像（默认）",
        hint: "只连 https://ghfast.top/ 前缀，一条连接下到底（实测 8.13 MB/s；2026-10-14 那家 gh-proxy 停在 18.6/22.5MB 时它 36.8 秒完整下完、SHA-256 一致）",
        source: KernelSource::GhFast,
    },
    SourceOption {
        id: "gh-proxy",
        label: "gh-proxy 镜像",
        hint: "只连 https://gh-proxy.com/ 前缀，一条连接下到底（曾实测 4.87 MB/s，但 2026-10-14 实测会把 22MB 掐断在 18.6MB —— 别当默认）",
        source: KernelSource::GhProxy,
    },
    SourceOption {
        id: "official",
        label: "官方直连",
        hint: "只用 GitHub 原链、不经任何代理（实测 0.12 MB/s，22MB 会被 90 秒超时掐成半截）",
        source: KernelSource::Official,
    },
    SourceOption {
        id: "proxy",
        label: "走代理",
        hint: "应用内代理 → 系统代理 依次试（一次只跑一条），只连官方原链；代理没在跑时直接报没有可用通道",
        source: KernelSource::Proxy,
    },
    SourceOption {
        id: "local",
        label: "本地文件导入",
        hint: "从你已有的 zip 安装，完全不联网；找不到对应官方资产时无法校验 SHA-256",
        source: KernelSource::Local,
    },
];

pub fn source_from_id(id: &str) -> KernelSource {
    SOURCE_OPTIONS
        .iter()
        .find(|option| option.id == id)
        .map(|option| option.source)
        // 认不出来的存值（旧的 "race" 三家并发抢跑那一版、手改过的）落到现在的默认那家。
        .unwrap_or(KernelSource::GhFast)
}

impl KernelSource {
    pub fn id(self) -> &'static str {
        match self {
            Self::GhProxy => "gh-proxy",
            Self::GhFast => "ghfast",
            Self::Official => "official",
            Self::Proxy => "proxy",
            Self::Local => "local",
        }
    }

    pub fn label(self) -> &'static str {
        SOURCE_OPTIONS
            .iter()
            .find(|option| option.source == self)
            .map(|option| option.label)
            .unwrap_or("ghfast 镜像（默认）")
    }

    fn prefix(self) -> Option<&'static str> {
        ASSET_MIRROR_PREFIXES
            .iter()
            .find(|(name, _)| *name == self.id())
            .map(|(_, prefix)| *prefix)
    }

    /// 这个方式允许哪些通道下标。
    fn allows(self, transport_label: &str) -> bool {
        let direct = transport_label == "直连";
        match self {
            // 镜像站本身就在国内，走代理纯属绕路；本地导入根本不联网。
            Self::GhProxy | Self::GhFast | Self::Official => direct,
            Self::Proxy => !direct,
            Self::Local => true,
        }
    }
}

async fn fetch_json<T: DeserializeOwned>(client: &Client, url: &str) -> Result<T> {
    fetch_json_with_timeout(client, url, std::time::Duration::from_secs(8)).await
}

async fn fetch_json_with_timeout<T: DeserializeOwned>(
    client: &Client,
    url: &str,
    total_timeout: std::time::Duration,
) -> Result<T> {
    let response = client
        .get(url)
        .timeout(total_timeout)
        .send()
        .await
        .map_err(|error| anyhow::anyhow!("{error:#}"))?
        .error_for_status()?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| anyhow::anyhow!("读取响应体失败: {error:#}"))?;
    serde_json::from_slice::<T>(&bytes).map_err(|error| anyhow::anyhow!("解析 JSON 失败: {error}"))
}

impl KernelUpdater {
    pub fn new(root: PathBuf, app_proxy: Option<&str>) -> Result<Self> {
        let mut transports = Vec::new();
        for candidate in proxy_candidates(app_proxy) {
            // 同一个通道要两个 client（见 `Transport` 上那段注释），而 reqwest 的
            // `ClientBuilder` 不是 Clone，所以代理与 UA 这些共同项对折两遍。
            let mut metadata = Client::builder()
                .user_agent("vproxy/0.1 kernel-updater")
                .http1_only()
                .connect_timeout(std::time::Duration::from_secs(6))
                .read_timeout(std::time::Duration::from_secs(15));
            let mut streaming = Client::builder()
                .user_agent("vproxy/0.1 kernel-updater")
                .http1_only()
                .connect_timeout(std::time::Duration::from_secs(10));
            // 刻意不调 read_timeout：reqwest 默认就没有逐次读超时。
            let label = match candidate.as_deref() {
                Some(url) => {
                    let proxy = reqwest::Proxy::all(url)?;
                    metadata = metadata.proxy(proxy.clone());
                    streaming = streaming.proxy(proxy);
                    let safe_url = redact_proxy_url(url);
                    if app_proxy.is_some() && Some(url) == app_proxy {
                        format!("应用内代理 {safe_url}")
                    } else {
                        format!("系统代理 {safe_url}")
                    }
                }
                None => {
                    metadata = metadata.no_proxy();
                    streaming = streaming.no_proxy();
                    "直连".to_string()
                }
            };
            transports.push(Transport {
                label,
                client: metadata.build()?,
                stream_client: streaming.build()?,
            });
        }
        Ok(Self { transports, root })
    }

    pub async fn check(&self, info: &KernelInfo) -> Result<KernelReleaseInfo> {
        let release = self.fetch_release(info.kind).await?;
        let asset_name = info.kind.asset_name(&release.tag_name);
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == asset_name)
            .with_context(|| format!("官方 Release 未找到资产 {asset_name}"))?;
        require_sha256(asset)?;
        let update_available = match info.version.as_deref() {
            Some(current) => {
                let current_clean = crate::kernel::clean_kernel_version(current);
                let remote_clean = crate::kernel::clean_kernel_version(&release.tag_name);
                if version_matches(current, &release.tag_name) {
                    false
                } else {
                    crate::app_update::version_is_newer(remote_clean, current_clean)
                }
            }
            None => true,
        };

        let is_downgrade = info
            .version
            .as_deref()
            .map(|current| {
                !version_matches(current, &release.tag_name)
                    && !crate::app_update::version_is_newer(
                        crate::kernel::clean_kernel_version(&release.tag_name),
                        crate::kernel::clean_kernel_version(current),
                    )
            })
            .unwrap_or(false);

        let cache_hint = if release.from_cache {
            "（离线缓存）"
        } else if release.fallback {
            "（内置兜底）"
        } else {
            ""
        };

        let message = if update_available {
            format!(
                "{} 可更新至 {}{}",
                info.kind.display_name(),
                release.tag_name,
                cache_hint
            )
        } else if is_downgrade {
            format!(
                "{} 当前版本高于检查到的版本（{}{}）",
                info.kind.display_name(),
                release.tag_name,
                cache_hint
            )
        } else if release.from_cache || release.fallback {
            // 在线检查失败时拿缓存/兜底凑数，绝不能谎报"已是最新"——离线信息可能
            // 早已过期（本次事故：缓存 v1.7.7 → 用户装完官方 1.7.7 还以为更新坏了）。
            // 如实告知不可靠，引导用户重试在线检查。
            format!(
                "{} 在线检查失败（GitHub API 限流/网络受限），以下依据离线信息 {tag}，可能过期——请稍后重试「检查更新」",
                info.kind.display_name(),
                tag = release.tag_name,
            )
        } else {
            format!("{} 已是最新版本{}", info.kind.display_name(), cache_hint)
        };

        Ok(KernelReleaseInfo {
            kind: info.kind,
            current_version: info.version.clone(),
            latest_version: Some(release.tag_name.clone()),
            update_available,
            asset_name: Some(asset.name.clone()),
            message,
            from_cache: release.from_cache,
        })
    }

    /// 更新/安装内核。`source` 决定走哪条路；`local_file` 只在 [`KernelSource::Local`] 下用。
    pub async fn update<F>(
        &self,
        kind: KernelKind,
        source: KernelSource,
        local_file: Option<&Path>,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        match source {
            KernelSource::Local => {
                self.install_local(kind, local_file, cancelled, progress)
                    .await
            }
            _ => {
                self.update_from_network(kind, source, cancelled, progress)
                    .await
            }
        }
    }

    /// 拉取指定内核的历史发布版本列表（过滤草稿和不含当前平台资产的版本）。
    pub async fn list_history(
        &self,
        kind: KernelKind,
        current_version: Option<&str>,
        per_page: usize,
    ) -> Result<Vec<KernelHistoryEntry>> {
        let releases = self.fetch_history_releases(kind, per_page).await?;
        Ok(build_history_entries(kind, releases, current_version))
    }

    /// 按指定 tag 下载并安装历史/指定版本内核，完整复用 SHA-256 校验、暂存验证与原子替换回滚链路。
    pub async fn install_tag<F>(
        &self,
        kind: KernelKind,
        tag: &str,
        source: KernelSource,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        ensure_not_cancelled(cancelled)?;
        progress(KernelUpdateProgress {
            kind,
            stage: KernelUpdateStage::Checking,
            downloaded: 0,
            total: 0,
            bytes_per_second: 0.0,
            message: format!("正在获取 {} {tag} 发布信息", kind.display_name()),
        });
        let (release, transport_index) = self.fetch_tag_with_transport(kind, tag).await?;
        self.install_from_release(kind, &release, transport_index, source, cancelled, progress)
            .await
    }

    async fn install_local<F>(
        &self,
        kind: KernelKind,
        local_file: Option<&Path>,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        let path = local_file.ok_or_else(|| anyhow::anyhow!("请先选择要导入的内核压缩包"))?;
        ensure_not_cancelled(cancelled)?;
        progress(KernelUpdateProgress {
            kind,
            stage: KernelUpdateStage::Checking,
            downloaded: 0,
            total: 0,
            bytes_per_second: 0.0,
            message: format!("正在读取本地文件 {}", path.display()),
        });
        let bytes = tokio::fs::read(path)
            .await
            .with_context(|| format!("读取本地文件失败: {}", path.display()))?;
        if bytes.is_empty() || bytes.len() as u64 > MAX_ARCHIVE_SIZE {
            bail!("本地压缩包大小异常: {} bytes", bytes.len());
        }
        // 收集所有匹配的官方摘要（最新/历史/兜底，覆盖 Xray 等文件名无版本号的资产）及同目录 .sha256；
        // 任一候选摘要验证通过即接受并关联对应 tag，全都不匹配则拒绝。
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_string);
        let mut candidates: Vec<(String, Option<String>)> = Vec::new();
        if let Some(ref name) = file_name {
            if let Ok(release) = self.fetch_release(kind).await {
                if let Some(hash) = release
                    .assets
                    .iter()
                    .find(|asset| &asset.name == name)
                    .and_then(|asset| require_sha256(asset).ok())
                {
                    candidates.push((hash.to_string(), Some(release.tag_name)));
                }
            }
            if let Ok(history) = self.fetch_history_releases(kind, 30).await {
                for release in history {
                    if let Some(hash) = release
                        .assets
                        .iter()
                        .find(|asset| &asset.name == name)
                        .and_then(|asset| require_sha256(asset).ok())
                    {
                        candidates.push((hash.to_string(), Some(release.tag_name)));
                    }
                }
            }
            if let Some(release) = fallback_release(kind) {
                if let Some(hash) = release
                    .assets
                    .iter()
                    .find(|asset| &asset.name == name)
                    .and_then(|asset| require_sha256(asset).ok())
                {
                    candidates.push((hash.to_string(), Some(release.tag_name)));
                }
            }
        }
        let sidecar_path = PathBuf::from(format!("{}.sha256", path.display()));
        if let Ok(raw) = tokio::fs::read_to_string(&sidecar_path).await {
            let candidate = raw.split_whitespace().next().unwrap_or_default().trim();
            if candidate.len() == 64 && candidate.chars().all(|c| c.is_ascii_hexdigit()) {
                candidates.push((candidate.to_string(), None));
            }
        }
        let expected_tag: Option<String>;
        if !candidates.is_empty() {
            progress(KernelUpdateProgress {
                kind,
                stage: KernelUpdateStage::Verifying,
                downloaded: bytes.len() as u64,
                total: bytes.len() as u64,
                bytes_per_second: 0.0,
                message: "本地文件匹配到官方/sidecar 摘要，正在校验 SHA-256".into(),
            });
            let matched = candidates
                .into_iter()
                .find(|(hash, _)| verify_sha256(&bytes, hash).is_ok());
            match matched {
                Some((_, tag)) => expected_tag = tag,
                None => bail!("SHA-256 校验失败（与官方发布及同目录 .sha256 均不匹配）"),
            }
        } else if std::env::var("VPROXY_ALLOW_UNVERIFIED_LOCAL_KERNEL")
            .ok()
            .as_deref()
            == Some("1")
        {
            expected_tag = None;
            progress(KernelUpdateProgress {
                kind,
                stage: KernelUpdateStage::Verifying,
                downloaded: bytes.len() as u64,
                total: bytes.len() as u64,
                bytes_per_second: 0.0,
                message: "本地导入：已启用 VPROXY_ALLOW_UNVERIFIED_LOCAL_KERNEL，跳过 SHA-256 校验"
                    .into(),
            });
        } else {
            bail!(
                "本地内核文件对不上官方 SHA-256 摘要（且同目录无有效 .sha256 文件），已拒绝未校验导入"
            );
        }
        // 本地导入的容器格式按**文件名的后缀**判，不能按当前平台默认：
        // 他在 Linux 上手拖一个 .zip 进来是完全可能的，反过来也一样。
        let format = KernelArchive::from_asset_name(
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default(),
        )
        .ok_or_else(|| anyhow::anyhow!("本地内核文件只认 .zip、.gz、.tar.gz 三种容器"))?;
        self.install_bytes(
            kind,
            bytes,
            expected_tag.as_deref(),
            format,
            cancelled,
            progress,
        )
        .await
    }

    async fn update_from_network<F>(
        &self,
        kind: KernelKind,
        source: KernelSource,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        ensure_not_cancelled(cancelled)?;
        progress(KernelUpdateProgress {
            kind,
            stage: KernelUpdateStage::Checking,
            downloaded: 0,
            total: 0,
            bytes_per_second: 0.0,
            message: format!(
                "正在检查 {} 官方 Release（依次试代理与直连）",
                kind.display_name()
            ),
        });
        let (release, transport_index) = self.fetch_release_with_transport(kind).await?;
        self.install_from_release(kind, &release, transport_index, source, cancelled, progress)
            .await
    }

    async fn install_from_release<F>(
        &self,
        kind: KernelKind,
        release: &GithubRelease,
        transport_index: usize,
        source: KernelSource,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        if release.fallback {
            progress(KernelUpdateProgress {
                kind,
                stage: KernelUpdateStage::Checking,
                downloaded: 0,
                total: 0,
                bytes_per_second: 0.0,
                message: format!(
                    "{} 官方 Release 查不到也没有缓存，改用内置兜底版本 {}",
                    kind.display_name(),
                    release.tag_name
                ),
            });
        }
        crate::startup_log(&format!(
            "[内核] {} Release 来源={} tag={} 取到版本用的通道 #{transport_index}",
            kind.display_name(),
            if release.fallback {
                "内置兜底"
            } else {
                "api.github.com/本地缓存"
            },
            release.tag_name
        ));
        let candidates = kind.asset_candidates(&release.tag_name);
        let mut install_failures = Vec::new();

        for candidate_name in &candidates {
            ensure_not_cancelled(cancelled)?;
            let Some(asset) = release
                .assets
                .iter()
                .find(|asset| &asset.name == candidate_name)
                .cloned()
            else {
                continue;
            };

            let expected_hash = match require_sha256(&asset) {
                Ok(h) => h.to_string(),
                Err(e) => {
                    install_failures.push(format!("{candidate_name}: {e}"));
                    continue;
                }
            };

            crate::startup_log(&format!(
                "[内核] {} 目标资产 {} / {} 字节，SHA-256 期望 {}…（下载方式 {}）",
                kind.display_name(),
                asset.name,
                asset.size,
                &expected_hash[..expected_hash.len().min(12)],
                source.label()
            ));
            if asset.size == 0 || asset.size > MAX_ARCHIVE_SIZE {
                install_failures.push(format!("{candidate_name}: 压缩包大小异常"));
                continue;
            }

            let bytes = match self
                .download_asset(kind, &asset, source, transport_index, cancelled, progress)
                .await
            {
                Ok(b) => b,
                Err(e) => {
                    install_failures.push(format!("{candidate_name} 下载失败: {e}"));
                    continue;
                }
            };

            if bytes.len() as u64 != asset.size {
                let msg = format!("下载大小不一致: 期望 {}，实际 {}", asset.size, bytes.len());
                crate::startup_log(&format!(
                    "[内核] {} {candidate_name} {msg}",
                    kind.display_name()
                ));
                install_failures.push(format!("{candidate_name}: {msg}"));
                continue;
            }

            crate::startup_log(&format!(
                "[内核] {} 下载完成 {} 字节，开始校验 SHA-256",
                kind.display_name(),
                bytes.len()
            ));
            progress(KernelUpdateProgress {
                kind,
                stage: KernelUpdateStage::Verifying,
                downloaded: asset.size,
                total: asset.size,
                bytes_per_second: 0.0,
                message: "正在校验 SHA-256".into(),
            });
            ensure_not_cancelled(cancelled)?;
            if let Err(error) = verify_sha256(&bytes, &expected_hash) {
                crate::startup_log(&format!(
                    "[内核] {} {candidate_name} {error}",
                    kind.display_name()
                ));
                install_failures.push(format!("{candidate_name}: {error}"));
                continue;
            }
            crate::startup_log(&format!(
                "[内核] {} {candidate_name} SHA-256 校验通过",
                kind.display_name()
            ));

            let archive_format = match KernelArchive::from_asset_name(&asset.name) {
                Some(f) => f,
                None => {
                    install_failures.push(format!("{candidate_name}: 容器格式认不出来"));
                    continue;
                }
            };

            match self
                .install_bytes(
                    kind,
                    bytes,
                    Some(release.tag_name.as_str()),
                    archive_format,
                    cancelled,
                    progress,
                )
                .await
            {
                Ok(result) => return Ok(result),
                Err(error) => {
                    ensure_not_cancelled(cancelled)?;
                    install_failures.push(format!("{candidate_name}: {error:#}"));
                    if !should_try_next_candidate_after_install_error(cancelled, &error) {
                        crate::startup_log(&format!(
                            "[内核] {} 资产 {} 安装遇到本机文件/权限错误，停止继续重下其他变体: {error:#}",
                            kind.display_name(),
                            asset.name
                        ));
                        break;
                    }
                    crate::startup_log(&format!(
                        "[内核] {} 资产 {} 落地验证失败: {error:#}，若有备选变体则尝试下一个...",
                        kind.display_name(),
                        asset.name
                    ));
                    progress(KernelUpdateProgress {
                        kind,
                        stage: KernelUpdateStage::Downloading,
                        downloaded: 0,
                        total: 0,
                        bytes_per_second: 0.0,
                        message: format!("{} 运行失败，正在尝试兼容版内核...", asset.name),
                    });
                }
            }
        }

        bail!(
            "安装 {} 失败：{}",
            kind.display_name(),
            install_failures.join("；")
        )
    }

    /// 校验过字节之后的统一落地：解压到暂存 → 跑一次拿版本 → 备份旧内核 → 替换 → 失败回滚。
    /// `expected_tag` 是官方版本号，本地导入且对不上资产时传 None（只要求内核能报版本）。
    async fn install_bytes<F>(
        &self,
        kind: KernelKind,
        bytes: Vec<u8>,
        expected_tag: Option<&str>,
        format: KernelArchive,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<KernelUpdateResult>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        // GUI and API updates share these paths. A second installation must
        // not delete the first one's staging file or rollback snapshot.
        let installation = INSTALL_LOCK.lock().await;
        let total = bytes.len() as u64;
        let kind_dir = self.root.join(kind.directory_name());
        let target = kind_dir.join(kind.executable_name());
        let staging_dir = kind_dir.join(format!("staging-{}", uuid::Uuid::new_v4()));
        let staging = staging_dir.join(kind.executable_name());
        let staging_cleanup = Arc::new(StagingCleanup(staging_dir.clone()));
        let legacy_staging = kind_dir.join(format!(".{}.staging", kind.executable_name()));
        let backup = kind_dir.join(format!("{}.backup", kind.executable_name()));
        tokio::fs::create_dir_all(&staging_dir)
            .await
            .with_context(|| format!("创建内核暂存目录 {} 失败", staging_dir.display()))?;
        // Each invocation has its own staging directory. A cancelled blocking
        // extractor may still be finishing; never reuse its pathname.
        let _ = tokio::fs::remove_file(&legacy_staging).await;
        let staging_for_extract = staging.clone();
        let extraction_cleanup = staging_cleanup.clone();
        progress(KernelUpdateProgress {
            kind,
            stage: KernelUpdateStage::Extracting,
            downloaded: total,
            total,
            bytes_per_second: 0.0,
            message: "正在解压并验证暂存内核".into(),
        });
        ensure_not_cancelled(cancelled)?;
        crate::startup_log(&format!(
            "[内核] {} 解压到暂存 {}",
            kind.display_name(),
            staging.display()
        ));
        let (extracted, _installation) = tokio::task::spawn_blocking(move || {
            // Keep both the cleanup and install lock in the blocking task.
            // Dropping its async caller cannot race another extraction of
            // auxiliary files such as Xray's shared geodata.
            let _cleanup = extraction_cleanup;
            let extracted = extract_executable(&bytes, format, kind, &staging_for_extract);
            (extracted, installation)
        })
        .await?;
        extracted?;
        let staged_sha256 = sha256_file(&staging)?;

        // 这一步是整个"预备"最容易被外因（虚拟机 CPU / 杀软）打掉的地方，
        // 所以三种结果都写进 startup.log —— VM 上没有控制台，文件是唯一看得见的证据。
        let mut staged = read_kernel_version(kind, &staging).await;
        match &staged {
            Ok(Some(line)) => crate::startup_log(&format!("[内核] 暂存内核报版本: {line}")),
            Ok(None) => crate::startup_log("[内核] 暂存内核运行了但没打印任何版本行"),
            Err(error) => crate::startup_log(&format!("[内核] 暂存内核探测失败: {error}")),
        }
        // 第一枪没响就用 Go 的 CPU 特性总开关再打一枪：能分清"虚拟机 CPUID 撒谎"
        // 和"杀软挂钩 / 环境问题"这两种完全不同的下场。
        let mut compat_only = false;
        if !matches!(staged, Ok(Some(_))) {
            let second =
                read_kernel_version_with_env(kind, &staging, &crate::kernel::GODEBUG_COMPAT).await;
            match &second {
                Ok(Some(line)) => {
                    compat_only = true;
                    crate::startup_log(&format!(
                        "[内核] {} 只有带 GODEBUG=cpu.all=off 才跑得起来: {line} —— 这台机器的 CPUID 不可信，启动内核时也得带上（第一次报错见上一行）",
                        kind.display_name()
                    ));
                    staged = second;
                }
                Ok(None) => {
                    crate::startup_log("[内核] 带 GODEBUG=cpu.all=off 运行了但没有打印任何版本行");
                }
                Err(err) => {
                    crate::startup_log(&format!(
                        "[内核] 带 GODEBUG=cpu.all=off 仍然跑不起来: {err} —— 更像杀软挂钩或访客环境问题。手动验证：把下面这个文件另存为 x.exe 后运行 x.exe -v"
                    ));
                    crate::startup_log(&format!("[内核] 暂存文件: {}", staging.display()));
                }
            }
        }
        let staged_version = match staged {
            Ok(Some(v)) => v,
            Ok(None) => {
                let _ = tokio::fs::remove_file(&staging).await;
                bail!("{} 暂存内核未返回版本", kind.display_name());
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&staging).await;
                return Err(e);
            }
        };
        if let Some(tag) = expected_tag {
            if !version_matches(&staged_version, tag) {
                crate::startup_log(&format!(
                    "[内核] {} 暂存版本 {staged_version} 对不上期望的 {tag}，丢弃暂存文件",
                    kind.display_name()
                ));
                let _ = tokio::fs::remove_file(&staging).await;
                bail!("暂存内核版本不匹配: {staged_version}");
            }
        }

        ensure_not_cancelled(cancelled)?;
        let current_staged_sha = sha256_file(&staging)?;
        if !current_staged_sha.eq_ignore_ascii_case(&staged_sha256) {
            bail!("暂存内核在探测后发生了变化，中止安装");
        }
        let mut aux_pairs = Vec::new();
        for aux_name in ["geoip.dat", "geosite.dat", "wintun.dll"] {
            let staged_aux = staging_dir.join(aux_name);
            if staged_aux.is_file() {
                aux_pairs.push((staged_aux, kind_dir.join(aux_name)));
            }
        }
        crate::startup_log(&format!(
            "[内核] {} 准备替换正式路径 {}（旧文件备份为 {}）",
            kind.display_name(),
            target.display(),
            backup.display()
        ));
        progress(KernelUpdateProgress {
            kind,
            stage: KernelUpdateStage::Installing,
            downloaded: total,
            total,
            bytes_per_second: 0.0,
            message: "正在备份并替换内核".into(),
        });
        ensure_not_cancelled(cancelled)?;
        // `write_file_synced` 已在解压落盘时完成 `sync_all()`；这里不再对刚跑完 `-v` 的
        // 暂存 exe 重新以 `.write(true)` 打开，否则会直接撞上 Windows Defender 实时扫描锁 (os error 32)。
        let mut transaction =
            KernelInstallTransaction::begin_with_aux(&target, &backup, &aux_pairs)?;
        let backup_path = transaction.had_previous.then(|| backup.clone());
        let install_result = async {
            let used_copy = replace_staged_kernel(&mut transaction, &staging, cancelled).await?;
            if used_copy {
                let _ = tokio::fs::remove_file(&staging).await;
            }
            transaction.apply_aux()?;
            ensure_not_cancelled(cancelled)?;
            let verified = if compat_only {
                read_kernel_version_with_env(kind, &target, &crate::kernel::GODEBUG_COMPAT).await?
            } else {
                read_kernel_version(kind, &target).await?
            };
            match verified {
                Some(version) if version == staged_version => Ok(()),
                _ => bail!("新内核验证未返回预期版本"),
            }
        }
        .await;
        if let Err(error) = install_result {
            return match transaction.rollback() {
                Ok(()) => Err(error).context("内核安装未完成，已回滚"),
                Err(rollback_error) => {
                    Err(error).context(format!("内核安装未完成；{rollback_error:#}"))
                }
            };
        }
        transaction.commit();

        crate::startup_log(&format!(
            "[内核] {} 安装完成: {}（版本 {}，备份 {}）",
            kind.display_name(),
            target.display(),
            staged_version,
            backup_path
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "没有旧内核可备份".to_string())
        ));
        let mut message = format!("{} 已更新至 {}", kind.display_name(), staged_version);
        if compat_only {
            // 界面上不能只说"成功"：这台机器的内核要靠 CPU 兼容开关才跑得起来。
            message.push_str("（这台机器需要 CPU 兼容模式，启动内核还要加 GODEBUG=cpu.all=off）");
        }
        Ok(KernelUpdateResult {
            kind,
            version: staged_version.clone(),
            path: target,
            backup_path,
            message,
        })
    }

    /// 并发竞速下载：镜像与官方原链按序尝试，主通道失败/停滞自动尝试备用通道。
    /// 一条通道全失败才换下一条；`preferred` 是查版本时先赢的那条通道。
    async fn download_asset<F>(
        &self,
        kind: KernelKind,
        asset: &GithubAsset,
        source: KernelSource,
        preferred: usize,
        cancelled: &AtomicBool,
        progress: &F,
    ) -> Result<Vec<u8>>
    where
        F: Fn(KernelUpdateProgress) + Send + Sync,
    {
        ensure_not_cancelled(cancelled)?;
        let mut order = self.transport_order(source)?;
        order.sort_by_key(|index| if *index == preferred { 0 } else { 1 });
        let candidates = candidate_urls_for(source, &asset.browser_download_url);
        let mut failures = Vec::new();
        // 一次只有一条连接在跑：主通道或镜像停滞/失败才试下一个，进度天然单调递增。
        for index in order {
            let transport = &self.transports[index];
            for (url, source_label) in &candidates {
                ensure_not_cancelled(cancelled)?;
                let label = format!("{}·{}", transport.label, source_label);
                match Self::stream_asset(
                    &transport.stream_client,
                    url.clone(),
                    label.clone(),
                    kind,
                    asset.name.clone(),
                    asset.size,
                    cancelled,
                    progress,
                )
                .await
                {
                    Ok(bytes) => return Ok(bytes),
                    Err(error) => {
                        failures.push(format!("{label}: {error}"));
                        crate::startup_log(&format!(
                            "[内核下载] {label} 失败: {error}，尝试备用通道..."
                        ));
                        progress(KernelUpdateProgress {
                            kind,
                            stage: KernelUpdateStage::Downloading,
                            downloaded: 0,
                            total: asset.size,
                            bytes_per_second: 0.0,
                            message: format!("{label} 失败：{error}，正在切换通道..."),
                        });
                    }
                }
            }
        }
        bail!("下载 {} 失败：{}", asset.name, failures.join("；"))
    }

    /// 单条连接的流式下载。长度不够或传输停滞超过 12 秒就判失败自动换线。
    #[allow(clippy::too_many_arguments)]
    async fn stream_asset(
        client: &Client,
        url: String,
        label: String,
        kind: KernelKind,
        name: String,
        expected: u64,
        cancelled: &AtomicBool,
        progress: &(dyn Fn(KernelUpdateProgress) + Send + Sync),
    ) -> Result<Vec<u8>> {
        const CONNECT_AND_HEADER_TIMEOUT: Duration = Duration::from_secs(12);
        const CHUNK_IDLE_TIMEOUT: Duration = Duration::from_secs(12);

        let response = match tokio::time::timeout(
            CONNECT_AND_HEADER_TIMEOUT,
            client
                .get(&url)
                .header(reqwest::header::ACCEPT_ENCODING, "identity")
                .send(),
        )
        .await
        {
            Ok(Ok(response)) => match response.error_for_status() {
                Ok(response) => response,
                Err(error) => bail!("HTTP 失败: {error}"),
            },
            Ok(Err(error)) => bail!("{error:#}"),
            Err(_) => bail!("连接或响应头超时 (12s)"),
        };

        let mut response = response;
        let started = std::time::Instant::now();
        let capacity = (expected as usize).min(MAX_ARCHIVE_SIZE as usize);
        let mut bytes: Vec<u8> = Vec::with_capacity(capacity);
        loop {
            if cancelled.load(Ordering::Relaxed) {
                bail!("已取消");
            }
            match tokio::time::timeout(CHUNK_IDLE_TIMEOUT, response.chunk()).await {
                Ok(Ok(Some(chunk))) => {
                    bytes.extend_from_slice(&chunk);
                    if bytes.len() as u64 > MAX_ARCHIVE_SIZE {
                        bail!("下载内容超过安全大小限制");
                    }
                    let elapsed = started.elapsed().as_secs_f64().max(0.001);
                    let own = bytes.len() as u64;
                    let percent = if expected > 0 {
                        ((own as f64 / expected as f64) * 100.0).clamp(0.0, 100.0) as u32
                    } else {
                        0
                    };
                    let mb_down = own as f64 / 1024.0 / 1024.0;
                    let mb_total = expected as f64 / 1024.0 / 1024.0;
                    let speed_kbs = (own as f64 / elapsed) / 1024.0;
                    let speed_str = if speed_kbs >= 1024.0 {
                        format!("{:.2} MB/s", speed_kbs / 1024.0)
                    } else {
                        format!("{:.1} KB/s", speed_kbs)
                    };
                    progress(KernelUpdateProgress {
                        kind,
                        stage: KernelUpdateStage::Downloading,
                        downloaded: own,
                        total: expected,
                        bytes_per_second: own as f64 / elapsed,
                        message: format!(
                            "正在下载 {name} {percent}% ({mb_down:.1}MB / {mb_total:.1}MB, {speed_str}) · {label}"
                        ),
                    });
                }
                Ok(Ok(None)) => {
                    if (bytes.len() as u64) < expected {
                        bail!("只下到 {} / {} 字节（连接过早中断）", bytes.len(), expected);
                    }
                    return Ok(bytes);
                }
                Ok(Err(error)) => bail!("下载中断: {error}"),
                Err(_) => bail!("下载停滞（超过 12 秒未收到任何新数据）"),
            }
        }
    }

    /// 这个下载方式允许哪些通道（按 label 判定，"直连"就是不经代理那一条）。
    fn transport_order(&self, source: KernelSource) -> Result<Vec<usize>> {
        let order: Vec<usize> = self
            .transports
            .iter()
            .enumerate()
            .filter(|(_, transport)| source.allows(&transport.label))
            .map(|(index, _)| index)
            .collect();
        if order.is_empty() {
            bail!(
                "「{}」没有可用通道：应用内代理未运行、系统代理也没设置",
                source.label()
            );
        }
        Ok(order)
    }

    async fn fetch_release(&self, kind: KernelKind) -> Result<GithubRelease> {
        Ok(self.fetch_release_with_transport(kind).await?.0)
    }

    /// 查版本按通道**依次**试（实测 `api.github.com` 裸连 3.0s、走代理 0.44s）。这一步跟
    /// 「下载方式」无关：镜像站不代理 `api.github.com`，代理候选又总归更快，所以统一按
    /// 应用内代理 → 系统代理 → 直连 排队，任一时刻仍只有一条连接。返回成功那条的下标，
    /// 让后面的下载优先走同一条通道（只是排序提示，下载仍受所选方式的通道限制）。
    async fn fetch_release_with_transport(
        &self,
        kind: KernelKind,
    ) -> Result<(GithubRelease, usize)> {
        let order: Vec<usize> = (0..self.transports.len()).collect();
        let url = format!(
            "https://api.github.com/repos/{}/releases/latest",
            kind.github_repository()
        );
        let mut failures = Vec::new();
        for index in order {
            let transport = &self.transports[index];
            match fetch_json::<GithubRelease>(&transport.client, &url).await {
                Ok(mut release) => {
                    release.from_cache = false;
                    let cache_path = self.release_cache_path(kind);
                    if let Some(parent) = cache_path.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    if let Ok(bytes) = serde_json::to_vec(&release) {
                        let _ = tokio::fs::write(cache_path, bytes).await;
                    }
                    return Ok((release, index));
                }
                Err(error) => failures.push(format!("{}: {error}", transport.label)),
            }
        }
        let remote_error = anyhow::anyhow!("{}", failures.join("；"));
        // 退到本地缓存：上一次成功查到的 Release 会写在那儿（带 TTL 校验，避免永久使用陈旧元数据）。
        if let Ok(bytes) = read_fresh_cache(&self.release_cache_path(kind), RELEASE_CACHE_TTL).await
        {
            if let Ok(mut release) = serde_json::from_slice::<GithubRelease>(&bytes) {
                release.from_cache = true;
                return Ok((release, 0));
            }
        }
        // 新装的机器上缓存也不存在，而 `api.github.com` 在这边是间歇被掐的（镜像站又
        // 不代理它）。这时用内置兜底版本，别让"预备状态"卡在查不到版本号上。
        fallback_release(kind)
            .map(|mut release| {
                release.from_cache = false;
                (release, 0)
            })
            .with_context(|| {
                format!(
                    "读取 {} 官方 Release 失败且没有本地缓存: {remote_error}",
                    kind.display_name()
                )
            })
    }

    fn release_cache_path(&self, kind: KernelKind) -> PathBuf {
        self.root
            .join(".release-cache")
            .join(format!("{}.json", kind.directory_name()))
    }

    fn history_cache_path(&self, kind: KernelKind) -> PathBuf {
        self.root
            .join(".release-cache")
            .join(format!("{}-history.json", kind.directory_name()))
    }

    async fn fetch_history_releases(
        &self,
        kind: KernelKind,
        per_page: usize,
    ) -> Result<Vec<GithubRelease>> {
        let per_page = per_page.clamp(1, 50);
        let url = format!(
            "https://api.github.com/repos/{}/releases?per_page={per_page}",
            kind.github_repository()
        );
        let mut failures = Vec::new();
        for transport in &self.transports {
            // sing-box 等内核单次多版本列表即便经 gzip 仍有数百 KB，给 30 秒完整读完正文，避免 8 秒截断
            match fetch_json_with_timeout::<Vec<GithubRelease>>(
                &transport.client,
                &url,
                std::time::Duration::from_secs(30),
            )
            .await
            {
                Ok(mut list) => {
                    for r in &mut list {
                        r.from_cache = false;
                    }
                    let cache_path = self.history_cache_path(kind);
                    if let Some(parent) = cache_path.parent() {
                        let _ = tokio::fs::create_dir_all(parent).await;
                    }
                    if let Ok(bytes) = serde_json::to_vec(&list) {
                        let _ = tokio::fs::write(cache_path, bytes).await;
                    }
                    return Ok(list);
                }
                Err(error) => failures.push(format!("{}: {error}", transport.label)),
            }
        }
        let remote_error = anyhow::anyhow!("{}", failures.join("；"));
        if let Ok(bytes) = read_fresh_cache(&self.history_cache_path(kind), RELEASE_CACHE_TTL).await
        {
            if let Ok(mut list) = serde_json::from_slice::<Vec<GithubRelease>>(&bytes) {
                for r in &mut list {
                    r.from_cache = true;
                }
                return Ok(list);
            }
        }
        bail!(
            "获取 {} 历史版本列表失败: {remote_error}",
            kind.display_name()
        )
    }

    async fn fetch_tag_with_transport(
        &self,
        kind: KernelKind,
        tag: &str,
    ) -> Result<(GithubRelease, usize)> {
        let encoded_tag =
            percent_encoding::utf8_percent_encode(tag, percent_encoding::NON_ALPHANUMERIC);
        let url = format!(
            "https://api.github.com/repos/{}/releases/tags/{encoded_tag}",
            kind.github_repository()
        );
        let mut failures = Vec::new();
        for (index, transport) in self.transports.iter().enumerate() {
            match fetch_json::<GithubRelease>(&transport.client, &url).await {
                Ok(mut release) => {
                    release.from_cache = false;
                    return Ok((release, index));
                }
                Err(error) => failures.push(format!("{}: {error}", transport.label)),
            }
        }
        if let Ok(bytes) = read_fresh_cache(&self.history_cache_path(kind), RELEASE_CACHE_TTL).await
        {
            if let Ok(list) = serde_json::from_slice::<Vec<GithubRelease>>(&bytes) {
                if let Some(mut found) = list.into_iter().find(|r| r.tag_name == tag) {
                    found.from_cache = true;
                    return Ok((found, 0));
                }
            }
        }
        bail!(
            "获取 {} 版本 {tag} 信息失败: {}",
            kind.display_name(),
            failures.join("；")
        )
    }
}

/// 内置兜底 Release：只在"查不到最新 Release + 本地也没有缓存"时用。
///
/// 哈希是**按资产**的，不是按版本号的：同一个 v1.19.32，Windows 的 `.zip` 和 Linux 的
/// `.gz` 是两个完全不同的字节流，套错号就是"下得来但校验必挂"。
/// 两组数字都实测过（2026-10-15）：
/// - Windows：走 gh-proxy 2.5 秒下完 22,492,402 字节，算出的 SHA-256 与 GitHub `digest` 一致；
/// - Linux：走 ghfast 36.6 秒下完 22,846,526 字节，`sha256sum` 与 GitHub `digest` 逐字符一致，
///   解出来 61,993,086 字节的静态 ELF，`chmod +x` 后 `-v` 退出码 0。
///
/// 代价是版本号会慢慢落后；更新它只改下面这几行常量。
fn fallback_release(kind: KernelKind) -> Option<GithubRelease> {
    if kind == KernelKind::Meow {
        // meow v0.3.x 时代没有兜底元数据；Windows 资产实测过（2026-10-24：
        // 走本地代理 2 秒下完 6,923,117 字节，SHA-256 本地计算，解包后
        // `meow --version` 输出 0.26.1）。Linux/macOS 暂无兜底，走在线查询。
        let (name, digest, size) = match KernelPlatform::current() {
            KernelPlatform::Windows => (
                format!("meow-{MEOW_TAG}-x86_64-pc-windows-msvc.zip"),
                "sha256:c212a27184973bd1eb1c8c713d919da0eaa2daaf2695afb7b73ca61705ea97a9",
                6_923_117_u64,
            ),
            KernelPlatform::Linux => (
                format!("meow-{MEOW_TAG}-x86_64-unknown-linux-gnu.tar.gz"),
                "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                0_u64,
            ),
            KernelPlatform::MacOS => (
                format!("meow-{MEOW_TAG}-aarch64-apple-darwin.tar.gz"),
                "sha256:0000000000000000000000000000000000000000000000000000000000000000",
                0_u64,
            ),
        };
        if size == 0 {
            // 未实测的平台没有兜底元数据，宁缺毋滥（避免套错号校验必挂）
            return None;
        }
        return Some(GithubRelease {
            tag_name: MEOW_TAG.to_string(),
            assets: vec![GithubAsset {
                name: name.clone(),
                browser_download_url: format!(
                    "https://github.com/meow-rs/meow-rs/releases/download/{MEOW_TAG}/{name}"
                ),
                size,
                digest: Some(digest.to_string()),
            }],
            fallback: true,
            from_cache: false,
            ..Default::default()
        });
    }

    if kind == KernelKind::VpCore {
        // 实测（v1.7.10 官方 Release，GitHub API assets 核对）：
        // Windows zip 8,580,610 字节；Linux musl 8,217,161；macOS darwin 7,155,575。
        // VPCORE_TAG 随每次 VP-Core 发版同步 bump，否则兜底会装回旧版。
        let (name, digest, size) = match KernelPlatform::current() {
            KernelPlatform::Windows => (
                format!("vpcore-{VPCORE_TAG}-x86_64-pc-windows-msvc.zip"),
                "sha256:1846a1951b8eafda631bd888c1d771a3cdf666f715fd268f9fd06a373096bb80",
                8_580_610_u64,
            ),
            KernelPlatform::Linux => (
                format!("vpcore-{VPCORE_TAG}-x86_64-unknown-linux-musl.tar.gz"),
                "sha256:10dcd64cb4e3a349b960c1751415bda6dd0fa76ffca3ac3863769ffa95911939",
                8_217_161_u64,
            ),
            KernelPlatform::MacOS => (
                format!("vpcore-{VPCORE_TAG}-aarch64-apple-darwin.tar.gz"),
                "sha256:e13fbd33fbcda8e54755bf5d2e5f609da6001eb16aef75e47f402aadce80ba68",
                7_155_575_u64,
            ),
        };
        return Some(GithubRelease {
            tag_name: VPCORE_TAG.to_string(),
            assets: vec![GithubAsset {
                name: name.clone(),
                browser_download_url: format!(
                    "https://github.com/mateo-ki/vp_core/releases/download/{VPCORE_TAG}/{name}"
                ),
                size,
                digest: Some(digest.to_string()),
            }],
            fallback: true,
            from_cache: false,
            ..Default::default()
        });
    }

    if kind != KernelKind::Mihomo {
        return None;
    }
    Some(mihomo_fallback_release(
        KernelPlatform::current(),
        std::env::consts::ARCH,
    ))
}

fn mihomo_fallback_release(platform: KernelPlatform, arch: &str) -> GithubRelease {
    let assets = match platform {
        KernelPlatform::Windows => vec![
            (
                format!("mihomo-windows-amd64-{MIHOMO_TAG}.zip"),
                "sha256:1ac84e795b5b915446e20139677fb6cc013a0778e876e8d4c96f994750b4c4a3",
                22_492_402_u64,
            ),
            (
                format!("mihomo-windows-amd64-compatible-{MIHOMO_TAG}.zip"),
                "sha256:974a4d7ad69aed27aa2e8f91d61113573c14dadb14562c63e58effabf59816f0",
                22_525_067_u64,
            ),
        ],
        KernelPlatform::Linux => vec![
            (
                format!("mihomo-linux-amd64-{MIHOMO_TAG}.gz"),
                "sha256:8451100836c9eda194331c2babfad490b2faf30cebc1a04b0e76fd8ac2d35d10",
                22_846_526_u64,
            ),
            (
                format!("mihomo-linux-amd64-compatible-{MIHOMO_TAG}.gz"),
                "sha256:ba3ce607747a07f948fc35780e108a4a7c7f552a38b9bd4d115f313ebcb89c20",
                22_877_876_u64,
            ),
        ],
        KernelPlatform::MacOS if arch == "aarch64" => vec![(
            format!("mihomo-darwin-arm64-{MIHOMO_TAG}.gz"),
            "sha256:3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652",
            20_756_622_u64,
        )],
        KernelPlatform::MacOS => vec![
            (
                format!("mihomo-darwin-amd64-{MIHOMO_TAG}.gz"),
                "sha256:b7de9fc46af2ca985ecfb302a6362170e04ff2023dee1e82addc54133e669bc9",
                22_276_968_u64,
            ),
            (
                format!("mihomo-darwin-amd64-compatible-{MIHOMO_TAG}.gz"),
                "sha256:18b382df77bded2ad0fb3db27db5636cb15b20729d5ba995a357eeb9b46bf507",
                22_302_953_u64,
            ),
        ],
    };
    GithubRelease {
        tag_name: MIHOMO_TAG.to_string(),
        assets: assets
            .into_iter()
            .map(|(name, digest, size)| GithubAsset {
                browser_download_url: format!(
                    "https://github.com/MetaCubeX/mihomo/releases/download/{MIHOMO_TAG}/{name}"
                ),
                name,
                size,
                digest: Some(digest.to_string()),
            })
            .collect(),
        fallback: true,
        from_cache: false,
        ..Default::default()
    }
}

/// 暂存内核的文件名：**必须以 `.exe` 结尾、且不带前导点**。
///
/// 上一版叫 `.mihomo.exe.staging` —— 点开头 + 不以 .exe 结尾，杀软很愿意把它当
/// 数据文件处理；2026-10-08 在 VirtualBox 上遇到的正是"下载校验全过、一运行就
/// 0xC0000005 且零输出"，所以先把这个我们自己造成的变量消掉。
#[cfg(test)]
fn staging_name(kind: KernelKind) -> String {
    let stem = kind.executable_name().trim_end_matches(".exe");
    let attempt = uuid::Uuid::new_v4();
    // Linux 上没有"杀软把无扩展名文件当数据文件"这回事，硬加 `.exe` 反而会做出一个
    // 名叫 `mihomo.exe` 的 ELF（之后排查"为什么这文件不能执行"时极其误导）。
    if cfg!(windows) {
        format!("{stem}.staging-{attempt}.exe")
    } else {
        format!("{stem}.staging-{attempt}")
    }
}

/// 改名被拒时日志里必须带上系统错误码：2026-10-23 那台装在 `C:\Apps\VPN Parser` 的机器三次自动
/// 下载全卡在改名这一步，而 startup.log 只剩最外层那句 context，os code 整条丢了。
fn rename_failure_detail(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("{error}（os code {code}）"),
        None => error.to_string(),
    }
}

/// 复制也被拒时的详情：同样必须带上系统错误码（理由见 `rename_failure_detail`）。
#[cfg(not(unix))]
fn copy_failure_detail(error: &std::io::Error) -> String {
    match error.raw_os_error() {
        Some(code) => format!("复制兜底也失败: {error}（os code {code}）"),
        None => format!("复制兜底也失败: {error}"),
    }
}

fn ensure_not_cancelled(cancelled: &AtomicBool) -> Result<()> {
    if cancelled.load(Ordering::Relaxed) {
        bail!("内核下载已取消");
    }
    Ok(())
}

fn build_history_entries(
    kind: KernelKind,
    releases: Vec<GithubRelease>,
    current_version: Option<&str>,
) -> Vec<KernelHistoryEntry> {
    let mut entries = Vec::new();
    for release in releases {
        if release.draft {
            continue;
        }
        let candidates = kind.asset_candidates(&release.tag_name);
        let Some(asset) = candidates
            .iter()
            .find_map(|name| release.assets.iter().find(|a| &a.name == name))
        else {
            continue;
        };
        let published_at = release
            .published_at
            .as_deref()
            .and_then(|d| d.split('T').next())
            .map(str::to_string);
        let is_current = current_version.is_some_and(|cur| version_matches(cur, &release.tag_name));
        entries.push(KernelHistoryEntry {
            tag_name: release.tag_name.clone(),
            published_at,
            prerelease: release.prerelease,
            asset_name: asset.name.clone(),
            asset_size: asset.size,
            has_sha256: require_sha256(asset).is_ok(),
            is_current,
        });
    }
    entries
}

fn require_sha256(asset: &GithubAsset) -> Result<&str> {
    let digest = asset
        .digest
        .as_deref()
        .context("GitHub 资产缺少 SHA-256 摘要")?;
    digest
        .strip_prefix("sha256:")
        .filter(|value| value.len() == 64 && value.chars().all(|ch| ch.is_ascii_hexdigit()))
        .context("GitHub 资产 SHA-256 摘要格式无效")
}

async fn read_fresh_cache(path: &Path, ttl: Duration) -> Result<Vec<u8>> {
    let meta = tokio::fs::metadata(path).await?;
    let modified = meta.modified()?;
    let age = modified
        .elapsed()
        .map_err(|_| anyhow::anyhow!("本地元数据缓存时间戳异常（位于未来）"))?;
    if age > ttl {
        bail!("本地元数据缓存已超过有效期 ({}h)", ttl.as_secs() / 3600);
    }
    Ok(tokio::fs::read(path).await?)
}

fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path)
        .with_context(|| format!("打开 {} 计算 SHA-256 失败", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

fn verify_sha256(bytes: &[u8], expected: &str) -> Result<()> {
    let actual = format!("{:x}", Sha256::digest(bytes));
    if !actual.eq_ignore_ascii_case(expected) {
        bail!("SHA-256 校验失败");
    }
    Ok(())
}

fn version_matches(output: &str, tag: &str) -> bool {
    let version = tag.trim_start_matches('v');
    output
        .split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '.'))
        .any(|part| part.trim_start_matches('v') == version)
}

/// 按容器格式取出内核可执行文件。三种格式都支持，因为三家在 Linux 上发的东西不一样。
/// `target` 是暂存路径；解完统一补可执行位（Linux 上 `fs::write` 不会自己给 `+x`，
/// 少了这一步后面"跑一下拿版本"直接 Permission denied）。
fn extract_executable(
    archive: &[u8],
    format: KernelArchive,
    kind: KernelKind,
    target: &Path,
) -> Result<()> {
    match format {
        KernelArchive::Zip => extract_from_zip(archive, kind, target),
        KernelArchive::Gz => extract_from_gz(archive, kind, target),
        KernelArchive::TarGz => extract_from_tar_gz(archive, kind, target),
    }?;
    mark_executable(target)?;
    Ok(())
}

fn read_bounded_entry(reader: impl Read, entry_name: &str) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut limited = reader.take(MAX_ENTRY_UNCOMPRESSED_SIZE + 1);
    limited.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_ENTRY_UNCOMPRESSED_SIZE {
        bail!(
            "压缩包条目 {entry_name} 解压体积超过安全上限 ({} MiB)",
            MAX_ENTRY_UNCOMPRESSED_SIZE / 1024 / 1024
        );
    }
    Ok(bytes)
}

/// mihomo 的 Linux 资产是 **gzip 压的单个可执行文件**，没有目录：解出来就是它本身。
fn extract_from_gz(archive: &[u8], kind: KernelKind, target: &Path) -> Result<()> {
    let decoder = flate2::read::GzDecoder::new(Cursor::new(archive));
    let bytes = read_bounded_entry(decoder, kind.executable_name())
        .with_context(|| format!("解开 {} 的 .gz 失败", kind.executable_name()))?;
    if bytes.is_empty() {
        bail!("{} 的 .gz 解出来是空的", kind.executable_name());
    }
    write_file_synced(target, &bytes)?;
    Ok(())
}

/// sing-box 的 Linux 资产是 `.tar.gz`：先解 gzip，再在 tar 条目里找那个可执行文件。
fn extract_from_tar_gz(archive: &[u8], kind: KernelKind, target: &Path) -> Result<()> {
    let decoder =
        flate2::read::GzDecoder::new(Cursor::new(archive)).take(MAX_TOTAL_UNCOMPRESSED_SIZE + 1);
    let mut tar = tar::Archive::new(decoder);
    let mut found = false;
    for (entry_idx, entry) in tar.entries().context("打开内核 TAR 失败")?.enumerate() {
        if entry_idx >= MAX_ARCHIVE_ENTRIES {
            bail!("TAR 条目数量超过安全上限 ({MAX_ARCHIVE_ENTRIES})");
        }
        let entry = entry?;
        let path = entry.path()?.to_path_buf();
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        if !kind.matches_archive_executable(&file_name) || !entry.header().entry_type().is_file() {
            continue;
        }
        let bytes = read_bounded_entry(entry, &file_name)?;
        write_file_synced(target, &bytes)?;
        found = true;
        break;
    }
    if found {
        Ok(())
    } else {
        bail!("TAR 中未找到 {}", kind.executable_name())
    }
}

#[cfg(unix)]
fn mark_executable(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

#[cfg(not(unix))]
fn mark_executable(_path: &Path) -> Result<()> {
    Ok(())
}

fn extract_from_zip(archive: &[u8], kind: KernelKind, target: &Path) -> Result<()> {
    let mut zip = zip::ZipArchive::new(Cursor::new(archive)).context("打开内核 ZIP 失败")?;
    if zip.len() > MAX_ARCHIVE_ENTRIES {
        bail!(
            "ZIP 条目数量 ({}) 超过安全上限 ({MAX_ARCHIVE_ENTRIES})",
            zip.len()
        );
    }
    let mut executable_found = false;
    let mut total_uncompressed = 0u64;
    let mut seen_targets = std::collections::HashSet::new();
    for index in 0..zip.len() {
        let entry = zip.by_index(index)?;
        if entry.is_dir() {
            continue;
        }
        if entry
            .unix_mode()
            .is_some_and(|mode| (mode & 0o170000) == 0o120000)
        {
            bail!("ZIP 中包含不安全的符号链接条目: {}", entry.name());
        }
        let Some(path) = entry.enclosed_name() else {
            continue;
        };
        let Some(file_name) = path
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_string)
        else {
            continue;
        };
        let normalized_aux = file_name.to_ascii_lowercase();
        let is_executable = kind.matches_archive_executable(&file_name);
        let is_xray_data = kind == KernelKind::Xray
            && matches!(normalized_aux.as_str(), "geoip.dat" | "geosite.dat");
        let is_wintun_dll = (kind == KernelKind::VpCore || kind == KernelKind::Meow)
            && normalized_aux == "wintun.dll";
        if !is_executable && !is_xray_data && !is_wintun_dll {
            continue;
        }
        if entry.size() > MAX_ENTRY_UNCOMPRESSED_SIZE {
            bail!("ZIP 条目 {file_name} 声明体积过大: {} 字节", entry.size());
        }
        if entry.size() > 1024 * 1024
            && entry.compressed_size() > 0
            && (entry.size() / entry.compressed_size()) > MAX_ZIP_COMPRESSION_RATIO
        {
            bail!("ZIP 条目 {file_name} 压缩比异常（疑似解压炸弹）");
        }
        let dedup_key = if is_executable {
            "__executable__".to_string()
        } else {
            normalized_aux.clone()
        };
        if !seen_targets.insert(dedup_key) {
            bail!("ZIP 中存在重复的目标条目: {file_name}");
        }
        let bytes = read_bounded_entry(entry, &file_name)?;
        total_uncompressed = total_uncompressed.saturating_add(bytes.len() as u64);
        if total_uncompressed > MAX_TOTAL_UNCOMPRESSED_SIZE {
            bail!(
                "ZIP 解压总大小超过安全上限 ({} MiB)",
                MAX_TOTAL_UNCOMPRESSED_SIZE / 1024 / 1024
            );
        }
        if is_executable {
            write_file_synced(target, &bytes)?;
            executable_found = true;
        } else if let Some(parent) = target.parent() {
            write_file_synced(&parent.join(&normalized_aux), &bytes)?;
        }
    }
    if executable_found {
        Ok(())
    } else {
        bail!("ZIP 中未找到 {}", kind.executable_name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn install_test_directory() -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "vproxy-kernel-transaction-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir(&root).unwrap();
        root
    }

    #[cfg(unix)]
    #[test]
    fn transaction_keeps_old_kernel_at_normal_path_before_replacement() {
        let root = install_test_directory();
        let target = root.join("mihomo");
        let backup = root.join("mihomo.backup");
        std::fs::write(&target, b"old kernel").unwrap();
        let transaction = KernelInstallTransaction::begin(&target, &backup).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"old kernel");
        assert_eq!(std::fs::read(&backup).unwrap(), b"old kernel");
        drop(transaction);
        assert_eq!(std::fs::read(&target).unwrap(), b"old kernel");
        // ZIP 内含同名目录条目（如 `mihomo/`）时必须跳过目录，不得产出 0 字节文件或触发重复报错。
        let mut with_dir = zip::ZipWriter::new(Cursor::new(Vec::new()));
        with_dir.add_directory("mihomo/", options).unwrap();
        with_dir.start_file("mihomo/mihomo", options).unwrap();
        with_dir.write_all(b"real-bin").unwrap();
        let with_dir_bytes = with_dir.finish().unwrap().into_inner();
        let bin_target = root.join("mihomo-extracted");
        extract_from_zip(&with_dir_bytes, KernelKind::Mihomo, &bin_target).unwrap();
        assert_eq!(std::fs::read(&bin_target).unwrap(), b"real-bin");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn transaction_rolls_back_when_cancelled_after_backup() {
        let root = install_test_directory();
        let target = root.join("mihomo");
        let backup = root.join("mihomo.backup");
        let staging = root.join("mihomo-staging");
        std::fs::write(&target, b"old kernel").unwrap();
        std::fs::write(&staging, b"new kernel").unwrap();
        let mut transaction = KernelInstallTransaction::begin(&target, &backup).unwrap();
        let error = replace_staged_kernel(&mut transaction, &staging, &AtomicBool::new(true))
            .await
            .unwrap_err();
        assert!(error.to_string().contains("已取消"));
        drop(transaction);
        assert_eq!(std::fs::read(&target).unwrap(), b"old kernel");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn transaction_drop_restores_old_kernel_after_replacement() {
        let root = install_test_directory();
        let target = root.join("mihomo");
        let backup = root.join("mihomo.backup");
        let staging = root.join("mihomo-staging");
        std::fs::write(&target, b"old kernel").unwrap();
        std::fs::write(&staging, b"new kernel").unwrap();
        let mut transaction = KernelInstallTransaction::begin(&target, &backup).unwrap();
        replace_staged_kernel(&mut transaction, &staging, &AtomicBool::new(false))
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"new kernel");
        // Equivalent to dropping the update future during version validation.
        drop(transaction);
        assert_eq!(std::fs::read(&target).unwrap(), b"old kernel");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn failed_replacement_preserves_old_kernel() {
        let root = install_test_directory();
        let target = root.join("mihomo");
        let backup = root.join("mihomo.backup");
        std::fs::write(&target, b"old kernel").unwrap();
        let mut transaction = KernelInstallTransaction::begin(&target, &backup).unwrap();
        assert!(replace_staged_kernel(
            &mut transaction,
            &root.join("missing"),
            &AtomicBool::new(false)
        )
        .await
        .is_err());
        transaction.rollback().unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"old kernel");
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    fn test_kernel_archive(script: &[u8]) -> Vec<u8> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        archive
            .start_file("mihomo", zip::write::SimpleFileOptions::default())
            .unwrap();
        archive.write_all(script).unwrap();
        archive.finish().unwrap().into_inner()
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn failed_final_version_validation_restores_executable_old_kernel() {
        let root = install_test_directory();
        let kind_dir = root.join("mihomo");
        std::fs::create_dir(&kind_dir).unwrap();
        let target = kind_dir.join("mihomo");
        let old = b"#!/bin/sh\necho 'Mihomo Meta v1.0.0'\n";
        std::fs::write(&target, old).unwrap();
        mark_executable(&target).unwrap();
        // It passes staging validation but fails at the installed path.
        let new =
            b"#!/bin/sh\ncase \"$0\" in *staging*) echo 'Mihomo Meta v2.0.0';; *) exit 1;; esac\n";
        let updater = KernelUpdater::new(root.clone(), None).unwrap();
        let result = updater
            .install_bytes(
                KernelKind::Mihomo,
                test_kernel_archive(new),
                Some("v2.0.0"),
                KernelArchive::Zip,
                &AtomicBool::new(false),
                &|_| {},
            )
            .await;
        assert!(result.unwrap_err().to_string().contains("已回滚"));
        assert_eq!(std::fs::read(&target).unwrap(), old);
        assert!(read_kernel_version(KernelKind::Mihomo, &target)
            .await
            .unwrap()
            .unwrap()
            .contains("v1.0.0"));
        // ZIP 内含同名目录条目（如 `mihomo/`）时必须跳过目录，不得产出 0 字节文件或触发重复报错。
        let mut with_dir = zip::ZipWriter::new(Cursor::new(Vec::new()));
        with_dir.add_directory("mihomo/", options).unwrap();
        with_dir.start_file("mihomo/mihomo", options).unwrap();
        with_dir.write_all(b"real-bin").unwrap();
        let with_dir_bytes = with_dir.finish().unwrap().into_inner();
        let bin_target = root.join("mihomo-extracted");
        extract_from_zip(&with_dir_bytes, KernelKind::Mihomo, &bin_target).unwrap();
        assert_eq!(std::fs::read(&bin_target).unwrap(), b"real-bin");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn successful_install_keeps_new_kernel_and_old_backup() {
        let root = install_test_directory();
        let kind_dir = root.join("mihomo");
        std::fs::create_dir(&kind_dir).unwrap();
        let target = kind_dir.join("mihomo");
        let old = b"#!/bin/sh\necho 'Mihomo Meta v1.0.0'\n";
        std::fs::write(&target, old).unwrap();
        mark_executable(&target).unwrap();
        let new = b"#!/bin/sh\necho 'Mihomo Meta v2.0.0'\n";
        let updater = KernelUpdater::new(root.clone(), None).unwrap();
        let result = updater
            .install_bytes(
                KernelKind::Mihomo,
                test_kernel_archive(new),
                Some("v2.0.0"),
                KernelArchive::Zip,
                &AtomicBool::new(false),
                &|_| {},
            )
            .await
            .unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), new);
        assert_eq!(std::fs::read(result.backup_path.unwrap()).unwrap(), old);
        // ZIP 内含同名目录条目（如 `mihomo/`）时必须跳过目录，不得产出 0 字节文件或触发重复报错。
        let mut with_dir = zip::ZipWriter::new(Cursor::new(Vec::new()));
        with_dir.add_directory("mihomo/", options).unwrap();
        with_dir.start_file("mihomo/mihomo", options).unwrap();
        with_dir.write_all(b"real-bin").unwrap();
        let with_dir_bytes = with_dir.finish().unwrap().into_inner();
        let bin_target = root.join("mihomo-extracted");
        extract_from_zip(&with_dir_bytes, KernelKind::Mihomo, &bin_target).unwrap();
        assert_eq!(std::fs::read(&bin_target).unwrap(), b"real-bin");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn rename_failure_detail_keeps_the_os_error_code() {
        let text = rename_failure_detail(&std::io::Error::from_raw_os_error(5));
        assert!(text.contains("os code 5"), "{text}");
        let other = rename_failure_detail(&std::io::Error::other("别的"));
        assert!(!other.contains("os code"), "{other}");
    }
    #[test]
    fn matches_release_tag_in_version_output() {
        assert!(version_matches(
            "Mihomo Meta v1.19.29 windows amd64",
            "v1.19.29"
        ));
        assert!(version_matches("Xray 26.3.27 (Xray)", "v26.3.27"));
        assert!(!version_matches("sing-box version 1.13.13", "v1.13.14"));
    }

    #[test]
    fn semver_comparison_prevents_downgrade_update_prompt() {
        // 本地为 1.6.0，远端旧缓存为 v1.5.1
        let current = "vpcore 1.6.0";
        let remote_cache = "v1.5.1";
        let cur_clean = crate::kernel::clean_kernel_version(current);
        let rem_clean = crate::kernel::clean_kernel_version(remote_cache);
        assert!(!version_matches(current, remote_cache));
        assert!(
            !crate::app_update::version_is_newer(rem_clean, cur_clean),
            "旧版本不能当作新版本推荐更新"
        );

        // 本地为 1.6.0，远端发布了 v1.6.1
        let remote_new = "v1.6.1";
        let rem_new_clean = crate::kernel::clean_kernel_version(remote_new);
        assert!(!version_matches(current, remote_new));
        assert!(
            crate::app_update::version_is_newer(rem_new_clean, cur_clean),
            "新版本应正确识别为可更新"
        );
    }

    /// 兜底 Release 必须是"照原样下得回来、哈希对得上"的那种：资产名要符合内核
    /// 自己的命名规则，摘要要能过 `require_sha256`（否则下载后校验会立刻失败）。
    #[test]
    fn fallback_release_is_self_consistent() {
        let release = fallback_release(KernelKind::Mihomo).expect("mihomo 有兜底版本");
        assert!(release.fallback);
        let macos_arm64 = KernelPlatform::current() == KernelPlatform::MacOS
            && std::env::consts::ARCH == "aarch64";
        assert_eq!(release.assets.len(), if macos_arm64 { 1 } else { 2 });
        let asset = &release.assets[0];
        assert_eq!(asset.name, KernelKind::Mihomo.asset_name(&release.tag_name));
        if !macos_arm64 {
            let compat = &release.assets[1];
            assert!(compat.name.contains("compatible"));
        }
        // 大小/容器要跟着平台走：这两个号分别是 Windows 的 .zip 和 Linux 的 .gz，
        // 写死任何一个都会在另一个平台上变成"下得来但校验必挂"。
        let (want_size, want_suffix) = match KernelPlatform::current() {
            KernelPlatform::Windows => (22_492_402, ".zip"),
            KernelPlatform::Linux => (22_846_526, ".gz"),
            KernelPlatform::MacOS if macos_arm64 => (20_756_622, ".gz"),
            KernelPlatform::MacOS => (22_276_968, ".gz"),
        };
        assert_eq!(asset.size, want_size, "兜底大小要对得上当前平台的资产");
        assert!(
            asset.name.ends_with(want_suffix),
            "当前平台要的是 {want_suffix}，实际资产名 {}",
            asset.name
        );
        assert_eq!(
            asset.browser_download_url,
            format!(
                "https://github.com/MetaCubeX/mihomo/releases/download/{}/{}",
                release.tag_name, asset.name
            )
        );
        let digest = require_sha256(asset).expect("摘要格式要能过校验");
        assert_eq!(digest.len(), 64, "SHA-256 十六进制是 64 位");
        assert!(
            fallback_release(KernelKind::Xray).is_none(),
            "只兜底 mihomo：别的内核没实测过哈希，不许编一个版本号"
        );
    }

    #[test]
    fn mihomo_fallback_matches_macos_architecture() {
        let arm64 = mihomo_fallback_release(KernelPlatform::MacOS, "aarch64");
        assert_eq!(arm64.assets.len(), 1);
        let asset = &arm64.assets[0];
        assert_eq!(asset.name, format!("mihomo-darwin-arm64-{MIHOMO_TAG}.gz"));
        assert_eq!(asset.size, 20_756_622);
        assert_eq!(
            require_sha256(asset).unwrap(),
            "3312a6780652c622890fd4357c6a853bbf865464fd047ac7b7f52dab8de18652"
        );
        for (platform, arch) in [
            (KernelPlatform::MacOS, "aarch64"),
            (KernelPlatform::MacOS, "x86_64"),
            (KernelPlatform::Windows, "aarch64"),
            (KernelPlatform::Windows, "x86_64"),
            (KernelPlatform::Linux, "aarch64"),
            (KernelPlatform::Linux, "x86_64"),
        ] {
            let release = mihomo_fallback_release(platform, arch);
            assert_eq!(
                release
                    .assets
                    .iter()
                    .map(|a| a.name.clone())
                    .collect::<Vec<_>>(),
                KernelKind::Mihomo.asset_candidates_for_arch(platform, MIHOMO_TAG, arch)
            );
            for asset in &release.assets {
                assert_eq!(
                    asset.browser_download_url,
                    format!(
                        "https://github.com/MetaCubeX/mihomo/releases/download/{MIHOMO_TAG}/{}",
                        asset.name
                    )
                );
                assert!(require_sha256(asset).is_ok());
            }
        }
    }

    #[test]
    fn verifies_sha256_digest() {
        let expected = format!("{:x}", Sha256::digest(b"kernel"));
        assert!(verify_sha256(b"kernel", &expected).is_ok());
        assert!(verify_sha256(b"changed", &expected).is_err());
    }

    #[test]
    fn cancellation_stops_before_installation() {
        let cancelled = AtomicBool::new(true);
        assert!(ensure_not_cancelled(&cancelled)
            .unwrap_err()
            .to_string()
            .contains("已取消"));
    }

    /// 2026-10-08 VirtualBox 上撞到的那类失败：内核下得来、哈希也对，但在那台机器上
    /// 跑不起来。这条钉住两件要紧事 —— 报错要说清是哪一步，而且**坏内核不许进正式路径**
    /// （进了就是"看起来装好了，启动代理才炸"）。
    /// 暂存名的形状是这次排障的关键，钉住它：以 .exe 结尾、不前导点、不撞正式名。
    #[test]
    fn staging_files_keep_an_executable_name() {
        for kind in [
            KernelKind::Mihomo,
            KernelKind::Xray,
            KernelKind::SingBox,
            KernelKind::Meow,
            KernelKind::VpCore,
        ] {
            let name = staging_name(kind);
            assert_ne!(name, staging_name(kind), "不同更新尝试不能复用暂存路径");
            // `.exe` 结尾是 Windows 那侧针对杀软的取证结论，Linux 上反过来是负担
            // （一个叫 `mihomo.exe` 的 ELF 只会误导排障），所以按平台分别要求。
            if cfg!(windows) {
                assert!(name.ends_with(".exe"), "{name} 在 Windows 必须以 .exe 结尾");
            } else {
                assert!(!name.ends_with(".exe"), "{name} 在 Linux 不该带 .exe");
            }
            assert!(!name.starts_with('.'), "{name} 不能是隐藏文件");
            assert_ne!(name, kind.executable_name(), "不能和正式内核同名");
        }
    }

    /// 四家的资产名与容器格式都是拿 GitHub Release API 实测过写死的（2026-10-15）。
    /// 这条测试的意义：以后谁把 Linux 那套偷偷写成 `.zip`，下载会 404，这里先红。
    #[test]
    fn linux_assets_use_each_vendors_own_container() {
        let mihomo = KernelKind::Mihomo.asset_name_for(KernelPlatform::Linux, "v1.19.32");
        assert_eq!(mihomo, "mihomo-linux-amd64-v1.19.32.gz");
        assert_eq!(
            KernelArchive::from_asset_name(&mihomo),
            Some(KernelArchive::Gz),
            "mihomo 的 Linux 资产是 gzip 裸文件，不是 zip"
        );

        let sing_box = KernelKind::SingBox.asset_name_for(KernelPlatform::Linux, "v1.14.3");
        assert_eq!(sing_box, "sing-box-1.14.3-linux-amd64.tar.gz");
        assert_eq!(
            KernelArchive::from_asset_name(&sing_box),
            Some(KernelArchive::TarGz)
        );

        let xray = KernelKind::Xray.asset_name_for(KernelPlatform::Linux, "v26.3.27");
        assert_eq!(xray, "Xray-linux-64.zip");
        assert_eq!(
            KernelArchive::from_asset_name(&xray),
            Some(KernelArchive::Zip)
        );

        // 反向对照：Windows 那三行必须一个都没被 Linux 的形状污染。
        assert_eq!(
            KernelKind::Mihomo.asset_name_for(KernelPlatform::Windows, "v1.19.32"),
            "mihomo-windows-amd64-v1.19.32.zip"
        );
        assert_eq!(
            KernelKind::Xray.asset_name_for(KernelPlatform::Windows, "v26.3.27"),
            "Xray-windows-64.zip"
        );
    }

    /// 条目名判据不许只认 `.exe`：Linux 容器里的可执行文件就叫 `mihomo` / `xray` / `sing-box`。
    #[test]
    fn archive_entries_match_without_an_exe_suffix() {
        assert!(KernelKind::Mihomo.matches_archive_executable("mihomo"));
        assert!(KernelKind::Xray.matches_archive_executable("xray"));
        assert!(KernelKind::SingBox.matches_archive_executable("sing-box"));
        assert!(KernelKind::Mihomo.matches_archive_executable("mihomo-windows-amd64.exe"));
        assert!(!KernelKind::Xray.matches_archive_executable("geoip.dat"));
        assert!(!KernelKind::Xray.matches_archive_executable("wv2ray"));
    }

    #[tokio::test]
    async fn a_kernel_that_cannot_run_is_never_installed() {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("mihomo.exe", options).unwrap();
        // 不是 PE 文件：Windows 会拒绝执行，等价于"下得来但跑不了"。
        archive.write_all(b"not a windows executable").unwrap();
        let bytes = archive.finish().unwrap().into_inner();

        let root = std::env::temp_dir().join(format!("vproxy-prepare-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let updater = KernelUpdater::new(root.clone(), None).unwrap();
        let cancelled = AtomicBool::new(false);

        let error = updater
            .install_bytes(
                KernelKind::Mihomo,
                bytes,
                Some("v1.19.32"),
                KernelArchive::Zip,
                &cancelled,
                &|_| {},
            )
            .await
            .expect_err("跑不起来的内核必须报错");
        assert!(
            error.to_string().contains("执行")
                || error.to_string().contains("未返回版本")
                || error.to_string().contains("版本不匹配"),
            "错误要指出是探测这一步：{error}"
        );
        assert!(
            !root.join("mihomo").join("mihomo.exe").exists(),
            "正式路径必须还是干净的"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn xray_archive_extracts_executable_and_geo_data() {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            ("xray.exe", b"exe".as_slice()),
            ("geoip.dat", b"ip".as_slice()),
            ("geosite.dat", b"site".as_slice()),
        ] {
            archive.start_file(name, options).unwrap();
            archive.write_all(body).unwrap();
        }
        let bytes = archive.finish().unwrap().into_inner();
        let directory =
            std::env::temp_dir().join(format!("vproxy-xray-assets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let target = directory.join(staging_name(KernelKind::Xray));

        extract_executable(&bytes, KernelArchive::Zip, KernelKind::Xray, &target).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"exe");
        assert_eq!(std::fs::read(directory.join("geoip.dat")).unwrap(), b"ip");
        assert_eq!(
            std::fs::read(directory.join("geosite.dat")).unwrap(),
            b"site"
        );
        let _ = std::fs::remove_dir_all(directory);
    }

    /// mihomo 的 Linux 资产是 gzip 压的**裸可执行文件**（没有目录、没有条目名），
    /// 所以这条路径连"找哪个条目"都没有 —— 解出来就是它。真实字节我手动验过
    /// （22,846,526 → 61,993,086 的 ELF，`-v` 退出码 0），这里钉住的是分发逻辑。
    #[test]
    fn gz_archive_yields_the_single_executable() {
        use flate2::write::GzEncoder;
        use flate2::Compression;
        use std::io::Write;

        let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(b"#!/elf-ish mihomo payload").unwrap();
        let gz = encoder.finish().unwrap();

        let dir = std::env::temp_dir().join(format!("vpn-gz-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join(staging_name(KernelKind::Mihomo));
        extract_executable(&gz, KernelArchive::Gz, KernelKind::Mihomo, &target).unwrap();
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"#!/elf-ish mihomo payload"
        );

        // 反向对照：同一份字节按 ZIP 走必须失败，不许"随便挑一种解法都能过"。
        let wrong = dir.join("wrong");
        assert!(
            extract_executable(&gz, KernelArchive::Zip, KernelKind::Mihomo, &wrong).is_err(),
            "gzip 字节喂给 ZIP 分支必须报错，不能静默产出坏内核"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// sing-box 的 Linux 资产是 `.tar.gz`：里面还有别的东西（目录、许可证），
    /// 所以要按条目名挑，并且不许把目录当可执行文件收下来。
    #[test]
    fn tar_gz_archive_picks_the_executable_entry() {
        use flate2::write::GzEncoder;
        use flate2::Compression;

        let mut gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut gz);
            let payload = b"sing-box binary";
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_mode(0o755);
            header.set_size(payload.len() as u64);
            header.set_cksum();
            builder
                .append_data(&mut header, "sing-box", &payload[..])
                .unwrap();
            // 真的 sing-box tar.gz 里还有 LICENSES/ 这类目录条目：必须被跳过而不是当内核。
            builder.append_dir("LICENSES", ".").unwrap();
            builder.finish().unwrap();
        }
        let bytes = gz.finish().unwrap();

        let dir = std::env::temp_dir().join(format!("vpn-targz-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join(staging_name(KernelKind::SingBox));
        extract_executable(&bytes, KernelArchive::TarGz, KernelKind::SingBox, &target).unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"sing-box binary");

        // 反向对照：一个只含目录、没有可执行条目的 tar.gz 必须报错。
        let mut empty_gz = GzEncoder::new(Vec::new(), Compression::default());
        {
            let mut builder = tar::Builder::new(&mut empty_gz);
            builder.append_dir("only-dir", ".").unwrap();
            builder.finish().unwrap();
        }
        let empty = empty_gz.finish().unwrap();
        let wrong = dir.join("wrong");
        assert!(
            extract_executable(&empty, KernelArchive::TarGz, KernelKind::SingBox, &wrong).is_err(),
            "没有可执行条目时必须失败，不许产出空内核"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[cfg(test)]
mod source_tests {
    use super::*;

    #[test]
    fn candidate_chain_always_ends_with_direct_and_no_duplicates() {
        let chain = proxy_candidates(Some("http://127.0.0.1:9980"));
        assert_eq!(
            chain.first().unwrap().as_deref(),
            Some("http://127.0.0.1:9980")
        );
        assert!(chain.last().unwrap().is_none(), "最后一档必须是直连兜底");
        let mut deduped = chain.clone();
        deduped.dedup();
        assert_eq!(
            deduped, chain,
            "候选不能重复（系统代理和应用内代理常常是同一个）"
        );
        assert!(proxy_candidates(None).last().unwrap().is_none());
        // 空白代理地址不能当成一条通道，两者的候选链路结构一致
        let blank = proxy_candidates_with_system(Some("   "), None);
        let none = proxy_candidates_with_system(None, None);
        assert_eq!(blank.len(), none.len());
        assert_eq!(blank.last().unwrap(), none.last().unwrap());
    }

    #[test]
    fn each_download_method_resolves_to_exactly_one_url() {
        let direct =
            "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.29/mihomo-windows-amd64-v3-v1.19.29.zip";
        assert_eq!(
            asset_url_for(KernelSource::GhProxy, direct),
            format!("https://gh-proxy.com/{direct}")
        );
        assert_eq!(
            asset_url_for(KernelSource::GhFast, direct),
            format!("https://ghfast.top/{direct}")
        );
        for source in [
            KernelSource::Official,
            KernelSource::Proxy,
            KernelSource::Local,
        ] {
            assert_eq!(
                asset_url_for(source, direct),
                direct,
                "{source:?} 必须只连官方原链"
            );
        }
    }

    #[test]
    fn candidate_urls_contain_primary_and_fallback_mirrors() {
        let direct = "https://github.com/MetaCubeX/mihomo/releases/download/v1.19.29/mihomo.zip";
        let proxy_candidates = candidate_urls_for(KernelSource::GhProxy, direct);
        assert_eq!(proxy_candidates.len(), 2);
        assert!(proxy_candidates[0].0.contains("gh-proxy.com"));
        assert!(proxy_candidates[1].0.contains("ghfast.top"));

        let fast_candidates = candidate_urls_for(KernelSource::GhFast, direct);
        assert_eq!(fast_candidates.len(), 2);
        assert!(fast_candidates[0].0.contains("ghfast.top"));
        assert!(fast_candidates[1].0.contains("gh-proxy.com"));

        let official_candidates = candidate_urls_for(KernelSource::Official, direct);
        assert_eq!(official_candidates.len(), 1);
        assert_eq!(official_candidates[0].0, direct);
    }

    #[test]
    fn zip_extraction_rejects_duplicate_entries_and_rolls_back_aux_files() {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        archive.start_file("xray.exe", options).unwrap();
        archive.write_all(b"exe1").unwrap();
        archive.start_file("sub/xray.exe", options).unwrap();
        archive.write_all(b"exe2").unwrap();
        let dup_bytes = archive.finish().unwrap().into_inner();
        let root = std::env::temp_dir().join(format!("vproxy-zip-aux-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let target = root.join("xray.exe");
        let err = extract_from_zip(&dup_bytes, KernelKind::Xray, &target).unwrap_err();
        assert!(err.to_string().contains("重复"), "{err}");

        // 辅助文件事务回滚测试
        let aux_target = root.join("geoip.dat");
        let aux_staged = root.join("geoip.staged");
        std::fs::write(&target, b"old-exe").unwrap();
        std::fs::write(&aux_target, b"old-geo").unwrap();
        std::fs::write(&aux_staged, b"new-geo").unwrap();
        let mut tx = KernelInstallTransaction::begin_with_aux(
            &target,
            &root.join("xray.exe.backup"),
            &[(aux_staged, aux_target.clone())],
        )
        .unwrap();
        tx.apply_aux().unwrap();
        assert_eq!(std::fs::read(&aux_target).unwrap(), b"new-geo");
        drop(tx);
        assert_eq!(std::fs::read(&aux_target).unwrap(), b"old-geo");
        assert_eq!(std::fs::read(&target).unwrap(), b"old-exe");
        // ZIP 内含同名目录条目（如 `mihomo/`）时必须跳过目录，不得产出 0 字节文件或触发重复报错。
        let mut with_dir = zip::ZipWriter::new(Cursor::new(Vec::new()));
        with_dir.add_directory("mihomo/", options).unwrap();
        with_dir.start_file("mihomo/mihomo", options).unwrap();
        with_dir.write_all(b"real-bin").unwrap();
        let with_dir_bytes = with_dir.finish().unwrap().into_inner();
        let bin_target = root.join("mihomo-extracted");
        extract_from_zip(&with_dir_bytes, KernelKind::Mihomo, &bin_target).unwrap();
        assert_eq!(std::fs::read(&bin_target).unwrap(), b"real-bin");

        std::fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn install_local_rejects_unverified_archive_by_default() {
        let dir = std::env::temp_dir().join(format!("vproxy-local-unver-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let archive_path = dir.join("custom-unknown-kernel.zip");
        std::fs::write(&archive_path, b"dummy").unwrap();
        let updater = KernelUpdater::new(dir.clone(), None).unwrap();
        let cancelled = AtomicBool::new(false);
        let err = updater
            .install_local(KernelKind::Mihomo, Some(&archive_path), &cancelled, &|_| {})
            .await
            .unwrap_err();
        assert!(err.to_string().contains("SHA-256"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn source_ids_round_trip_and_legacy_values_fall_back() {
        for option in SOURCE_OPTIONS {
            assert_eq!(source_from_id(option.id).id(), option.id);
        }
        // 库里可能还留着旧值 "race"（三家并发抢跑那一版）：落到现在的默认 ghfast，
        // 既不是"什么都不下"，也不会让弹框因为对不上 id 而画不出选中态。
        assert_eq!(source_from_id("race"), KernelSource::GhFast);
        assert_eq!(source_from_id("没有这个"), KernelSource::GhFast);
        assert_eq!(source_from_id("").id(), "ghfast");
        // 默认值必须和弹框里排第一的那一项一致，否则"没改过设置"的人看到的选中态是错的。
        assert_eq!(
            crate::models::AppSettings::default().kernel_source,
            SOURCE_OPTIONS[0].id
        );
    }

    #[tokio::test]
    async fn transport_order_gates_proxy_versus_direct() {
        let dir = std::env::temp_dir().join(format!("vproxy-source-{}", std::process::id()));
        // 只有一个代理时：官方直连方式应该拿不到通道（而不是悄悄退回直连）
        let updater = KernelUpdater::new(dir, Some("http://127.0.0.1:9")).unwrap();
        let labels: Vec<&str> = updater
            .transports
            .iter()
            .map(|t| t.label.as_str())
            .collect();
        assert!(
            labels.iter().any(|l| l.starts_with("应用内代理")),
            "{labels:?}"
        );
        assert!(updater.transport_order(KernelSource::Proxy).is_ok());
        // 官方直连和两个镜像方式都只允许不经代理那一条（镜像站本身就在国内）
        for source in [
            KernelSource::Official,
            KernelSource::GhProxy,
            KernelSource::GhFast,
        ] {
            let only = updater.transport_order(source).unwrap();
            assert!(
                only.iter().all(|i| updater.transports[*i].label == "直连"),
                "{source:?} 拿到了代理通道：{labels:?}"
            );
        }
        // 「走代理」不许退回直连
        let proxied = updater.transport_order(KernelSource::Proxy).unwrap();
        assert!(
            proxied
                .iter()
                .all(|i| updater.transports[*i].label != "直连"),
            "{labels:?}"
        );
    }

    /// 真实网络手测：按选定的某一种方式把 mihomo 的 release 附件下一遍，打印耗时。
    /// `cargo test -- --ignored real_network_single_method --nocapture`
    #[tokio::test]
    #[ignore = "真实网络手测，要能连上 GitHub/镜像"]
    async fn real_network_single_method_reports_speed() {
        let dir = std::env::temp_dir().join(format!("vproxy-asset-one-{}", std::process::id()));
        let updater = KernelUpdater::new(dir, None).unwrap();
        let kind = KernelKind::Mihomo;
        let source = KernelSource::GhFast;
        let (release, transport) = updater.fetch_release_with_transport(kind).await.unwrap();
        let name = kind.asset_name(&release.tag_name);
        let asset = release
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .unwrap()
            .clone();
        let cancelled = AtomicBool::new(false);
        let started = std::time::Instant::now();
        let bytes = updater
            .download_asset(kind, &asset, source, transport, &cancelled, &|_| {})
            .await
            .unwrap();
        let elapsed = started.elapsed();
        println!(
            "用「{}」下载 {} 共 {} 字节，用时 {:.1}s（{:.2} MB/s），通道 #{transport} = {}",
            source.label(),
            asset.name,
            bytes.len(),
            elapsed.as_secs_f64(),
            bytes.len() as f64 / elapsed.as_secs_f64() / 1_048_576.0,
            updater.transports[transport].label,
        );
        assert_eq!(bytes.len() as u64, asset.size);
    }

    #[test]
    fn build_history_entries_filters_drafts_and_non_matching_assets() {
        let kind = KernelKind::Mihomo;
        let matching_asset = kind.asset_name("v1.19.2");
        let older_asset = kind.asset_name("v1.19.1");
        let releases = vec![
            GithubRelease {
                tag_name: "v1.19.3".to_string(),
                prerelease: false,
                draft: true,
                published_at: Some("2026-04-01T10:00:00Z".to_string()),
                assets: vec![GithubAsset {
                    name: kind.asset_name("v1.19.3"),
                    size: 1024,
                    digest: Some(format!("sha256:{}", "a".repeat(64))),
                    browser_download_url: "https://example.invalid/draft".to_string(),
                }],
                ..Default::default()
            },
            GithubRelease {
                tag_name: "Prerelease-Alpha".to_string(),
                prerelease: true,
                draft: false,
                published_at: Some("2026-03-31T08:00:00Z".to_string()),
                assets: vec![GithubAsset {
                    name: "mihomo-other-os-alpha.gz".to_string(),
                    size: 512,
                    digest: None,
                    browser_download_url: "https://example.invalid/alpha".to_string(),
                }],
                ..Default::default()
            },
            GithubRelease {
                tag_name: "v1.19.2".to_string(),
                prerelease: false,
                draft: false,
                published_at: Some("2026-03-30T12:34:56Z".to_string()),
                assets: vec![GithubAsset {
                    name: matching_asset.clone(),
                    size: 2048,
                    digest: Some(format!("sha256:{}", "b".repeat(64))),
                    browser_download_url: "https://example.invalid/v1.19.2".to_string(),
                }],
                ..Default::default()
            },
            GithubRelease {
                tag_name: "v1.19.1".to_string(),
                prerelease: true,
                draft: false,
                published_at: Some("2026-03-20".to_string()),
                assets: vec![GithubAsset {
                    name: older_asset.clone(),
                    size: 1999,
                    digest: None,
                    browser_download_url: "https://example.invalid/v1.19.1".to_string(),
                }],
                ..Default::default()
            },
        ];

        let entries = build_history_entries(kind, releases, Some("1.19.2"));
        assert_eq!(entries.len(), 2);

        assert_eq!(entries[0].tag_name, "v1.19.2");
        assert_eq!(entries[0].published_at.as_deref(), Some("2026-03-30"));
        assert!(!entries[0].prerelease);
        assert_eq!(entries[0].asset_name, matching_asset);
        assert_eq!(entries[0].asset_size, 2048);
        assert!(entries[0].has_sha256);
        assert!(entries[0].is_current);

        assert_eq!(entries[1].tag_name, "v1.19.1");
        assert_eq!(entries[1].published_at.as_deref(), Some("2026-03-20"));
        assert!(entries[1].prerelease);
        assert_eq!(entries[1].asset_name, older_asset);
        assert_eq!(entries[1].asset_size, 1999);
        assert!(!entries[1].has_sha256);
        assert!(!entries[1].is_current);
    }

    #[tokio::test]
    async fn fetch_json_with_timeout_decodes_gzip_and_reports_read_or_parse_errors() {
        use flate2::{write::GzEncoder, Compression};
        use std::io::Write;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let server = tokio::spawn(async move {
            // Case 1: gzipped valid release list
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let raw_json = br#"[{"tag_name":"v1.14.0","assets":[]}]"#;
            let mut enc = GzEncoder::new(Vec::new(), Compression::default());
            enc.write_all(raw_json).unwrap();
            let gz = enc.finish().unwrap();
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                gz.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(&gz).await.unwrap();
            drop(sock);

            // Case 2: invalid JSON
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = sock.read(&mut buf).await;
            let bad = b"not-json";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                bad.len()
            );
            sock.write_all(head.as_bytes()).await.unwrap();
            sock.write_all(bad).await.unwrap();
            drop(sock);

            // Case 3: headers sent, body stalls past short timeout
            let (mut sock, _) = listener.accept().await.unwrap();
            let _ = sock.read(&mut buf).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n[";
            sock.write_all(head.as_bytes()).await.unwrap();
            tokio::time::sleep(std::time::Duration::from_millis(400)).await;
        });

        let client = Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}");

        let list: Vec<GithubRelease> =
            fetch_json_with_timeout(&client, &base, std::time::Duration::from_secs(2))
                .await
                .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].tag_name, "v1.14.0");

        let parse_err = fetch_json_with_timeout::<Vec<GithubRelease>>(
            &client,
            &base,
            std::time::Duration::from_secs(2),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(parse_err.contains("解析 JSON 失败"), "{parse_err}");

        let read_err = fetch_json_with_timeout::<Vec<GithubRelease>>(
            &client,
            &base,
            std::time::Duration::from_millis(120),
        )
        .await
        .unwrap_err()
        .to_string();
        assert!(read_err.contains("读取响应体失败"), "{read_err}");

        server.await.unwrap();
    }

    #[tokio::test]
    #[ignore = "真实网络手测，要能连上 api.github.com"]
    async fn real_network_singbox_history_succeeds() {
        let dir = std::env::temp_dir().join(format!("vproxy-sb-hist-{}", std::process::id()));
        let updater = KernelUpdater::new(dir.clone(), Some("http://127.0.0.1:9980")).unwrap();
        let started = std::time::Instant::now();
        let entries = updater
            .list_history(KernelKind::SingBox, None, 15)
            .await
            .unwrap();
        println!(
            "sing-box history loaded {} entries in {:.2}s (first={})",
            entries.len(),
            started.elapsed().as_secs_f64(),
            entries.first().map(|e| e.tag_name.as_str()).unwrap_or("")
        );
        let _ = std::fs::remove_dir_all(&dir);
        assert!(!entries.is_empty());
    }

    #[tokio::test]
    #[ignore = "真实网络手测，依次测试 5 个内核的历史列表拉取与下载安装校验"]
    async fn real_network_all_kernels_history_download_and_verify() {
        let dir = std::env::temp_dir().join(format!("vproxy-hist-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let updater = KernelUpdater::new(dir.clone(), Some("http://127.0.0.1:9980")).unwrap();
        let cancelled = AtomicBool::new(false);

        let kinds = [
            KernelKind::Mihomo,
            KernelKind::Xray,
            KernelKind::SingBox,
            KernelKind::Meow,
            KernelKind::VpCore,
        ];
        let mut results = Vec::new();
        for kind in kinds {
            let entries = updater
                .list_history(kind, None, 15)
                .await
                .unwrap_or_else(|e| panic!("{} list_history failed: {e:#}", kind.display_name()));
            assert!(
                !entries.is_empty(),
                "{} history should not be empty",
                kind.display_name()
            );
            let sha_count = entries.iter().filter(|e| e.has_sha256).count();
            // 优先选第 2 条（真实“历史旧版”而非最新一版），若无则回退到首个带 SHA-256 的条目
            let target = entries
                .iter()
                .skip(1)
                .find(|e| e.has_sha256)
                .or_else(|| entries.iter().find(|e| e.has_sha256))
                .unwrap_or_else(|| {
                    panic!(
                        "{} has no entry with sha256 out of {} entries",
                        kind.display_name(),
                        entries.len()
                    )
                })
                .clone();

            let started = std::time::Instant::now();
            // 先按默认镜像 ghfast 测；若镜像失败再试应用内代理，并打印两者的实际表现
            let install_res = match updater
                .install_tag(
                    kind,
                    &target.tag_name,
                    KernelSource::GhFast,
                    &cancelled,
                    &|_| {},
                )
                .await
            {
                Ok(res) => ("ghfast", res),
                Err(err) => {
                    println!(
                        "[WARN] {} {} via ghfast failed: {err:#}; retrying via proxy...",
                        kind.display_name(),
                        target.tag_name
                    );
                    let res = updater
                        .install_tag(
                            kind,
                            &target.tag_name,
                            KernelSource::Proxy,
                            &cancelled,
                            &|_| {},
                        )
                        .await
                        .unwrap_or_else(|e| {
                            panic!(
                                "{} {} install failed on both ghfast and proxy: {e:#}",
                                kind.display_name(),
                                target.tag_name
                            )
                        });
                    ("proxy(fallback)", res)
                }
            };
            let (via, res) = install_res;
            let bin_path = dir.join(kind.directory_name()).join(kind.executable_name());
            assert!(
                bin_path.is_file(),
                "{} binary missing at {}",
                kind.display_name(),
                bin_path.display()
            );
            println!(
                "[OK] {:8} | entries={:2} (sha256={:2}) | tag={:<18} | via={:<15} | ver={:?} | {:.2}s",
                kind.display_name(),
                entries.len(),
                sha_count,
                target.tag_name,
                via,
                res.version,
                started.elapsed().as_secs_f64()
            );
            results.push((kind, target.tag_name, via, res.version));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(results.len(), 5);
    }

    #[test]
    fn cleanup_stale_kernel_backups_removes_timestamped_keeps_primary_and_rollback() {
        let dir =
            std::env::temp_dir().join(format!("vproxy-cleanup-backups-{}", uuid::Uuid::new_v4()));
        let vp_dir = dir.join("vpcore");
        std::fs::create_dir_all(&vp_dir).unwrap();
        let exe = vp_dir.join("vpcore.exe");
        let single_backup = vp_dir.join("vpcore.exe.backup");
        let stale_ts = vp_dir.join("vpcore.exe.backup-20261116");
        let stale_tmp = vp_dir.join(".vpcore.exe.staging");

        std::fs::write(&exe, b"main").unwrap();
        std::fs::write(&single_backup, b"bak").unwrap();
        std::fs::write(&stale_ts, b"old-ts").unwrap();
        std::fs::write(&stale_tmp, b"tmp").unwrap();

        let removed = cleanup_stale_kernel_backups(&dir);
        assert_eq!(removed, 2);
        assert!(exe.exists());
        assert!(single_backup.exists());
        assert!(!stale_ts.exists());
        assert!(!stale_tmp.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_error_classifier_stops_retrying_other_variants_on_sharing_permission_or_cancel() {
        let not_cancelled = AtomicBool::new(false);
        let cancelled = AtomicBool::new(true);

        let sharing_err = anyhow::Error::new(std::io::Error::from_raw_os_error(32))
            .context("内核安装未完成，已回滚");
        assert!(
            !should_try_next_candidate_after_install_error(&not_cancelled, &sharing_err),
            "os error 32 文件占用不应触发继续重下兼容版压缩包"
        );

        let perm_err = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "access denied",
        ));
        assert!(
            !should_try_next_candidate_after_install_error(&not_cancelled, &perm_err),
            "权限错误不应重下其他变体"
        );

        let compat_err = anyhow::anyhow!("Mihomo 暂存内核未返回版本");
        assert!(
            should_try_next_candidate_after_install_error(&not_cancelled, &compat_err),
            "CPU 指令集/版本探测失败应当继续尝试兼容版"
        );
        assert!(
            !should_try_next_candidate_after_install_error(&cancelled, &compat_err),
            "已取消时不应该再尝试任何后续资产"
        );
    }

    #[test]
    fn write_file_synced_persists_bytes() {
        let dir = std::env::temp_dir().join(format!("vproxy-sync-write-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("kernel.bin");
        write_file_synced(&file, b"payload-123").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"payload-123");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 清理 `data/kernels` 各子目录下历史遗留的带时间戳备份与未完成暂存文件（如 `*.backup-2026...`、`*.tmp`、`*.staging*`），
/// 保留主可执行文件及最近 1 份回滚用的 `*.backup` 不动。返回清理的文件数。
pub fn cleanup_stale_kernel_backups(root: &Path) -> usize {
    let mut removed = 0usize;
    let Ok(sub_dirs) = std::fs::read_dir(root) else {
        return 0;
    };
    for dir_entry in sub_dirs.flatten() {
        let dir_path = dir_entry.path();
        if !dir_path.is_dir() {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&dir_path) else {
            continue;
        };
        let entries: Vec<std::path::PathBuf> = files.flatten().map(|e| e.path()).collect();
        let has_primary = entries.iter().any(|p| {
            p.is_file()
                && p.file_name().and_then(|n| n.to_str()).is_some_and(|name| {
                    !name.contains(".backup")
                        && !name.contains(".staging")
                        && !name.ends_with(".tmp")
                        && !name.ends_with(".dat")
                        && !name.ends_with(".mmdb")
                        && !name.ends_with(".db")
                        && !name.ends_with(".json")
                })
        });
        if !has_primary {
            continue;
        }
        for file_path in entries {
            if !file_path.is_file() {
                continue;
            }
            let Some(name) = file_path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if (name.contains(".backup-") || name.contains(".staging") || name.ends_with(".tmp"))
                && std::fs::remove_file(&file_path).is_ok()
            {
                removed += 1;
            }
        }
    }
    removed
}
