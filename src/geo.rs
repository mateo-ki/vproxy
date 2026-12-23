//! 分流数据库（`geosite.dat` / `geoip.dat`）的校验与准备。
//!
//! 为什么需要这个模块：mihomo 自己的 `geo-auto-update` 只会拿配置里的 `geox-url` **直连**
//! GitHub 下载。实测这台机直连 GitHub 只有 0.116 MB/s（镜像 1.44–8.1 MB/s），11MB 的库在
//! 启动时间窗里下不完就被掐断，留下一个 130KB 的半截文件 → 内核报
//! `list cn not found in GeoSite.dat` → 起不来 → 表现成"切换节点失败"。而"要不要更新库"
//! 又取决于内核能不能起来，是个死锁。所以库的下载改由这里负责：先写临时文件、校验大小，
//! 再原子替换，内核侧关掉自动更新。
use anyhow::{anyhow, Result};
use reqwest::Client;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// geosite.dat 完整库约 11MB，低于 8MB 一定是下载中断的半截文件。
pub const MIN_GEOSITE_BYTES: u64 = 8_000_000;
/// geoip.dat 完整库约 16MB，低于 8MB 一定是下载中断的半截文件。
pub const MIN_GEOIP_BYTES: u64 = 8_000_000;

pub fn min_bytes_for_file(name: &str) -> u64 {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".mmdb") {
        MIN_MMDB_BYTES
    } else if lower.contains("geosite") {
        MIN_GEOSITE_BYTES
    } else {
        MIN_GEOIP_BYTES
    }
}

pub const GEO_FILES: [&str; 2] = ["geosite.dat", "geoip.dat"];

/// 这些镜像域名必须在内核规则里钉死直连。
///
/// 内核下载 geo 库时走的是**它自己的规则引擎**（日志里是 `[TCP] mihomo --> gh-proxy.com`），
/// 所以这些请求会被最后的 `MATCH,PROXY` 丢到代理节点上 —— 实测每次都是 10 秒
/// `net/http: TLS handshake timeout`，而同一 URL 从本机直连只要 1.4 秒。
pub const MIRROR_DIRECT_HOSTS: [&str; 4] = [
    "fastly.jsdelivr.net",
    "cdn.jsdelivr.net",
    "gh-proxy.com",
    "ghfast.top",
];

/// 下载候选，按实测速度排序：Fastly / CDN 优先，镜像与官方兜底。
/// `ghfast.top` 已同步登记在 `MIRROR_DIRECT_HOSTS` 中，直连镜像并发/对冲时不会误走代理死循环。
const UPSTREAMS: [&str; 5] = [
    "https://fastly.jsdelivr.net/gh/Loyalsoldier/v2ray-rules-dat@release/",
    "https://cdn.jsdelivr.net/gh/Loyalsoldier/v2ray-rules-dat@release/",
    "https://ghfast.top/https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/",
    "https://gh-proxy.com/https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/",
    "https://github.com/Loyalsoldier/v2ray-rules-dat/releases/latest/download/",
];

const MMDB_UPSTREAMS: [&str; 5] = [
    "https://fastly.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/",
    "https://cdn.jsdelivr.net/gh/MetaCubeX/meta-rules-dat@release/",
    "https://ghfast.top/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/",
    "https://gh-proxy.com/https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/",
    "https://github.com/MetaCubeX/meta-rules-dat/releases/latest/download/",
];

/// 启动阶段预备 Geo 规则库的硬超时预算：避免弱网/无网新机长期阻塞内核启动。
pub const STARTUP_GEO_PREP_BUDGET: Duration = Duration::from_secs(10);

/// mihomo 的 `-d` 工作目录，geo 文件就放这里。
pub fn mihomo_dir() -> PathBuf {
    crate::kernel::managed_kernel_root().join("mihomo")
}

/// 清理已损坏的 Geo 规则库文件（如被截断、解析报错的 GeoSite.dat / GeoIP.dat / Country.mmdb）
pub fn purge_corrupt_geo_files(dir: &Path) {
    for name in &[
        "geosite.dat",
        "GeoSite.dat",
        "geoip.dat",
        "GeoIP.dat",
        "Country.mmdb",
        "country.mmdb",
        "geoip.metadb",
        "geosite.dat.part",
        "geoip.dat.part",
        "Country.mmdb.part",
        "GeoSite.dat.download",
        "GeoIP.dat.download",
        "Country.mmdb.download",
    ] {
        let p = dir.join(name);
        if p.exists() {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// 每个库的"可用大小"（不足安全阈值视为没有）。
pub fn geo_state(dir: &Path) -> Vec<(&'static str, Option<u64>)> {
    GEO_FILES
        .iter()
        .copied()
        .map(|name| {
            let min_len = min_bytes_for_file(name);
            let candidate_paths = [
                dir.join(name),
                dir.join(if name == "geosite.dat" {
                    "GeoSite.dat"
                } else {
                    "GeoIP.dat"
                }),
            ];
            let usable = candidate_paths.iter().find_map(|p| {
                std::fs::metadata(p)
                    .ok()
                    .map(|meta| meta.len())
                    .filter(|len| *len >= min_len)
            });
            (name, usable)
        })
        .collect()
}

pub fn geo_ready(dir: &Path) -> bool {
    geo_state(dir).iter().all(|(_, size)| size.is_some())
}

/// meow 的 GEOIP 用 MaxMind MMDB（meta-rules-dat 的 country.mmdb），完整库约 7.6MB。
pub const MIN_MMDB_BYTES: u64 = 4_000_000;
const MMDB_METADATA_MARKER: &[u8] = b"\xab\xcd\xefMaxMind.com";

/// 校验字节切片是否为合法的 MaxMind DB：体积达标且尾部 128KB 内包含 MaxMind 元数据标记。
pub fn is_valid_mmdb_bytes(bytes: &[u8]) -> bool {
    if (bytes.len() as u64) < MIN_MMDB_BYTES {
        return false;
    }
    let tail_start = bytes.len().saturating_sub(128 * 1024);
    bytes[tail_start..]
        .windows(MMDB_METADATA_MARKER.len())
        .any(|w| w == MMDB_METADATA_MARKER)
}

/// 校验磁盘上的 `.mmdb` 文件大小达标且包含 MaxMind 元数据标记（防止把 GeoIP.dat 等错拷成 Country.mmdb）。
pub fn is_valid_mmdb_file(path: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let len = meta.len();
    if len < MIN_MMDB_BYTES {
        return false;
    }
    let read_len = len.min(128 * 1024) as usize;
    if file.seek(SeekFrom::End(-(read_len as i64))).is_err() {
        return false;
    }
    let mut tail = vec![0u8; read_len];
    if file.read_exact(&mut tail).is_err() {
        return false;
    }
    tail.windows(MMDB_METADATA_MARKER.len())
        .any(|w| w == MMDB_METADATA_MARKER)
}

/// 硬链接或复制文件：优先使用硬链接（0 额外磁盘占用，毫秒级就绪，更新时自动保持一致）；失败时回退为物理拷贝
pub fn link_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    if dst.exists() {
        let _ = std::fs::remove_file(dst);
    }
    if let Some(parent) = dst.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::hard_link(src, dst).is_err() {
        std::fs::copy(src, dst)?;
    }
    Ok(())
}

/// 将主目录中达标的 Geo 规则库（geosite.dat / geoip.dat / Country.mmdb）自动硬链接/同步分发给所有已知内核目录
pub fn sync_geo_to_all_kernels(src_dir: &Path) -> Vec<String> {
    let mut reports = Vec::new();
    let root = crate::kernel::managed_kernel_root();
    let kernel_dirs = [
        root.join("mihomo"),
        root.join("vp_core"),
        root.join("vpcore"),
        root.join("meow"),
        root.join("xray"),
    ];

    let geo_files = [
        ("geosite.dat", MIN_GEOSITE_BYTES),
        ("geoip.dat", MIN_GEOIP_BYTES),
        ("Country.mmdb", MIN_MMDB_BYTES),
    ];

    for (name, min_len) in geo_files {
        let is_mmdb = name.eq_ignore_ascii_case("Country.mmdb");
        let alt_name = if name == "geosite.dat" {
            "GeoSite.dat"
        } else if name == "geoip.dat" {
            "GeoIP.dat"
        } else {
            "country.mmdb"
        };
        let candidate_srcs = [
            src_dir.join(name),
            src_dir.join(alt_name),
            root.join("mihomo").join(name),
            root.join("meow").join(name),
            root.join("vp_core").join(name),
            root.join("vpcore").join(name),
        ];
        let Some(valid_src) = candidate_srcs.iter().find(|p| {
            let size_ok = std::fs::metadata(p)
                .map(|m| m.len() >= min_len)
                .unwrap_or(false);
            size_ok && (!is_mmdb || is_valid_mmdb_file(p))
        }) else {
            continue;
        };

        let src_len = std::fs::metadata(valid_src).map(|sm| sm.len()).unwrap_or(0);

        for dst_dir in &kernel_dirs {
            if dst_dir == src_dir && valid_src.starts_with(dst_dir) {
                continue;
            }
            if !dst_dir.exists() {
                let _ = std::fs::create_dir_all(dst_dir);
            }
            let dst = dst_dir.join(name);
            let is_same = std::fs::metadata(&dst)
                .map(|m| m.len() == src_len)
                .unwrap_or(false)
                && (!is_mmdb || is_valid_mmdb_file(&dst));
            if !is_same {
                if let Ok(()) = link_or_copy(valid_src, &dst) {
                    reports.push(format!(
                        "已同步 {name} 至 {}",
                        dst_dir.file_name().unwrap_or_default().to_string_lossy()
                    ));
                }
            }
        }
    }
    reports
}

/// meow 内核 home 目录的 geo 准备：
/// 1. 复用 mihomo 目录的 geosite.dat / geoip.dat（meow 的发现路径接受 protobuf dat，实测加载成功）；
/// 2. Country.mmdb 缺失时从镜像下载（meow 自己也会下，但走 GitHub，境内大概率卡住启动）。
///
/// 文件已就位（大小达标）时跳过，幂等。
pub async fn ensure_meow_home_geo(home: &Path, proxy_url: Option<&str>) -> Result<String> {
    std::fs::create_dir_all(home)?;
    let mut report = Vec::new();

    // 1. mihomo 目录的 dat 先备好
    let mihomo = mihomo_dir();
    if !geo_ready(&mihomo) {
        provision(&mihomo, proxy_url, false).await?;
    }

    // 2. 优先通过硬链接接入 meow home（meow 的发现路径之一是 <home>/geosite.dat）
    for name in GEO_FILES {
        let Some(size) = geo_state(&mihomo)
            .into_iter()
            .find(|(n, _)| *n == name)
            .and_then(|(_, s)| s)
        else {
            continue;
        };
        let dst = home.join(name);
        let needs_copy = std::fs::metadata(&dst)
            .map(|m| m.len() != size)
            .unwrap_or(true);
        if needs_copy {
            let candidates = [
                mihomo.join(name),
                mihomo.join(if name == "geosite.dat" {
                    "GeoSite.dat"
                } else {
                    "GeoIP.dat"
                }),
            ];
            if let Some(src) = candidates.iter().find(|p| p.exists()) {
                link_or_copy(src, &dst)?;
                report.push(format!("{name} 已就绪于 meow 目录"));
            }
        }
    }

    // 3. Country.mmdb —— 25 秒硬上限：meow 启动时若发现缺库会自己拉取并阻塞
    // 监听端口，而它默认走节点（节点劣化 = 无限卡死"正在启动"）。这里限时
    // 抢先备好；若盘上文件损坏/被旧版错拷成 GeoIP.dat（缺少 MaxMind 元数据标记），先删再重下。
    let mmdb = home.join("Country.mmdb");
    let mut mmdb_ok = is_valid_mmdb_file(&mmdb);
    if !mmdb_ok && mmdb.exists() {
        let _ = std::fs::remove_file(&mmdb);
    }
    if !mmdb_ok {
        let root = crate::kernel::managed_kernel_root();
        for vp_cand in [
            root.join("vpcore").join("Country.mmdb"),
            root.join("vp_core").join("Country.mmdb"),
            mihomo.join("Country.mmdb"),
        ] {
            if is_valid_mmdb_file(&vp_cand) && link_or_copy(&vp_cand, &mmdb).is_ok() {
                mmdb_ok = true;
                report.push("Country.mmdb 已从本机规则库复用".into());
                break;
            }
        }
    }
    if !mmdb_ok {
        let client = build_geo_client(proxy_url, GeoProvisionPolicy::STARTUP)?;
        let mmdb_task = download_from_upstreams(
            &client,
            &MMDB_UPSTREAMS,
            &mmdb,
            "Country.mmdb",
            GeoProvisionPolicy::STARTUP,
        );
        match tokio::time::timeout(Duration::from_secs(15), mmdb_task).await {
            Ok(Ok(bytes)) => {
                report.push(format!("Country.mmdb 就绪 {}", human_mb(bytes)));
            }
            Ok(Err(error)) => {
                return Err(anyhow!("Meow 的 Country.mmdb 下载失败：{error}"));
            }
            Err(_) => {
                return Err(anyhow!("Meow 的 Country.mmdb 下载超时（15s）"));
            }
        }
    } else {
        report.push("Country.mmdb 已就绪".into());
    }

    Ok(report.join("，"))
}

/// vp_core 内核目录的 geo 准备：
/// 优先尝试从 mihomo / meow 目录复用已有合规数据库（硬链接/复制），杜绝各内核重复下载；
/// 若全机缺少则从镜像下载到 vpcore 自身目录。文件已就位（大小达标）时跳过，幂等。
pub async fn ensure_vpcore_geo(home: &Path, proxy_url: Option<&str>) -> Result<String> {
    std::fs::create_dir_all(home)?;

    // 1. 优先尝试从 mihomo / meow 目录复用已有的合规数据库（硬链接/复制），避免重复下载
    let mihomo = mihomo_dir();
    let root = crate::kernel::managed_kernel_root();
    let meow = root.join("meow");

    for (name, min_len) in [
        ("geosite.dat", MIN_GEOSITE_BYTES),
        ("geoip.dat", MIN_GEOIP_BYTES),
    ] {
        let dst = home.join(name);
        if !std::fs::metadata(&dst)
            .map(|m| m.len() >= min_len)
            .unwrap_or(false)
        {
            let candidates = [
                mihomo.join(name),
                mihomo.join(if name == "geosite.dat" {
                    "GeoSite.dat"
                } else {
                    "GeoIP.dat"
                }),
                meow.join(name),
            ];
            if let Some(src) = candidates.iter().find(|p| {
                std::fs::metadata(p)
                    .map(|m| m.len() >= min_len)
                    .unwrap_or(false)
            }) {
                let _ = link_or_copy(src, &dst);
            }
        }
    }

    // Country.mmdb 也优先从 meow 复用（需校验真实 MaxMind DB 元数据标记）
    let mmdb_dst = home.join("Country.mmdb");
    if !is_valid_mmdb_file(&mmdb_dst) {
        if mmdb_dst.exists() {
            let _ = std::fs::remove_file(&mmdb_dst);
        }
        let meow_mmdb = meow.join("Country.mmdb");
        if is_valid_mmdb_file(&meow_mmdb) {
            let _ = link_or_copy(&meow_mmdb, &mmdb_dst);
        }
    }

    let has_geosite = (home.join("geosite.dat").exists()
        && std::fs::metadata(home.join("geosite.dat"))
            .map(|m| m.len() >= MIN_GEOSITE_BYTES)
            .unwrap_or(false))
        || (home.join("GeoSite.dat").exists()
            && std::fs::metadata(home.join("GeoSite.dat"))
                .map(|m| m.len() >= MIN_GEOSITE_BYTES)
                .unwrap_or(false));

    let has_geoip = (home.join("geoip.dat").exists()
        && std::fs::metadata(home.join("geoip.dat"))
            .map(|m| m.len() >= MIN_GEOIP_BYTES)
            .unwrap_or(false))
        || (home.join("GeoIP.dat").exists()
            && std::fs::metadata(home.join("GeoIP.dat"))
                .map(|m| m.len() >= MIN_GEOIP_BYTES)
                .unwrap_or(false))
        || is_valid_mmdb_file(&home.join("Country.mmdb"))
        || home.join("geoip.metadb").exists();

    let mut needed = Vec::new();
    if !has_geosite {
        needed.push("geosite.dat");
    }
    if !has_geoip {
        needed.push("geoip.dat");
    }

    if needed.is_empty() {
        return Ok("VP-Core 自有分流数据库已就绪".into());
    }

    // 全机缺少时才从镜像限时下载（走启动快速策略，超时不卡主启动）
    provision_files_with_policy(home, &needed, proxy_url, false, GeoProvisionPolicy::STARTUP).await
}

/// 将 vpcore 所需的分流数据库硬链接（或复制）到目标临时工作目录（供 vpcore run -c 启动时直接相对加载）。
pub fn populate_vpcore_work_dir(vpcore_home: &Path, work_dir_root: &Path) {
    let files = [
        "geosite.dat",
        "GeoSite.dat",
        "geoip.dat",
        "GeoIP.dat",
        "Country.mmdb",
        "geoip.metadb",
        "wintun.dll",
    ];
    for name in files {
        let src = vpcore_home.join(name);
        if src.exists() {
            let dst = work_dir_root.join(name);
            if !dst.exists() {
                let _ = link_or_copy(&src, &dst);
            }
        }
    }
}

/// 校验响应体：够大、不是镜像挂了返回的 HTML，且与目标类型格式一致（`.mmdb` 验 MaxMind 元数据，`.dat` 验 protobuf tag）。
fn validate_geo_body(name: &str, bytes: &[u8]) -> Result<u64> {
    let min_len = min_bytes_for_file(name);
    if (bytes.len() as u64) < min_len {
        return Err(anyhow!(
            "只有 {} 字节（低于安全阈值 {}MB），判为半截文件",
            bytes.len(),
            min_len / 1_000_000
        ));
    }
    if bytes.starts_with(b"<") {
        return Err(anyhow!("拿回来的是 HTML，这个源不可用"));
    }
    if name.to_ascii_lowercase().ends_with(".mmdb") {
        if !is_valid_mmdb_bytes(bytes) {
            return Err(anyhow!(
                "文件缺少 MaxMind DB 元数据标记，非有效 MMDB 数据库"
            ));
        }
        return Ok(bytes.len() as u64);
    }
    // geo .dat 数据是 protobuf：第一个字节是 field1+LD 的 tag (0x0a)。
    if bytes[0] != 0x0a {
        return Err(anyhow!("文件头不是 geo 数据（首字节 {:#04x}）", bytes[0]));
    }
    Ok(bytes.len() as u64)
}

#[derive(Debug, Clone, Copy)]
struct GeoProvisionPolicy {
    connect_timeout: Duration,
    header_timeout: Duration,
    chunk_stall_timeout: Duration,
    attempt_timeout: Duration,
    hedge_delay: Duration,
    overall_budget: Option<Duration>,
}

impl GeoProvisionPolicy {
    /// 内核启动前限时快抢：短 TTFB、断流即切、总体 10s 上限。
    const STARTUP: Self = Self {
        connect_timeout: Duration::from_secs(4),
        header_timeout: Duration::from_secs(5),
        chunk_stall_timeout: Duration::from_secs(5),
        attempt_timeout: Duration::from_secs(10),
        hedge_delay: Duration::from_millis(1600),
        overall_budget: Some(STARTUP_GEO_PREP_BUDGET),
    };

    /// 手动更新或代理启动后的后台补全：宽松单次超时，但依然保留断流检测与多镜像对冲。
    const FULL: Self = Self {
        connect_timeout: Duration::from_secs(6),
        header_timeout: Duration::from_secs(10),
        chunk_stall_timeout: Duration::from_secs(8),
        attempt_timeout: Duration::from_secs(60),
        hedge_delay: Duration::from_millis(2400),
        overall_budget: Some(Duration::from_secs(90)),
    };
}

/// 启动前 Geo 预备结果。
#[derive(Debug, Clone)]
pub struct StartupGeoOutcome {
    pub ready: bool,
    pub detail: String,
}

fn geo_dirs_ready_for_startup(kernel: crate::kernel::KernelKind, uses_geo: bool) -> bool {
    let mihomo = mihomo_dir();
    let root = crate::kernel::managed_kernel_root();
    let needs_shared_dat = uses_geo
        || matches!(
            kernel,
            crate::kernel::KernelKind::Meow | crate::kernel::KernelKind::VpCore
        );
    if needs_shared_dat && !geo_ready(&mihomo) {
        return false;
    }
    if kernel == crate::kernel::KernelKind::Meow
        && !is_valid_mmdb_file(&root.join("meow").join("Country.mmdb"))
    {
        return false;
    }
    if kernel == crate::kernel::KernelKind::VpCore {
        let vpcore_home = root.join(crate::kernel::KernelKind::VpCore.directory_name());
        let has_geosite = geo_file_usable(&vpcore_home, "geosite.dat", MIN_GEOSITE_BYTES);
        let has_geoip = geo_file_usable(&vpcore_home, "geoip.dat", MIN_GEOIP_BYTES)
            || is_valid_mmdb_file(&vpcore_home.join("Country.mmdb"))
            || vpcore_home.join("geoip.metadb").exists();
        if !has_geosite || !has_geoip {
            return false;
        }
    }
    true
}

fn geo_file_usable(dir: &Path, lower_name: &str, min_len: u64) -> bool {
    let alt_name = match lower_name {
        "geosite.dat" => "GeoSite.dat",
        "geoip.dat" => "GeoIP.dat",
        _ => lower_name,
    };
    [dir.join(lower_name), dir.join(alt_name)].iter().any(|p| {
        std::fs::metadata(p)
            .map(|m| m.len() >= min_len)
            .unwrap_or(false)
    })
}

/// 代理启动前统一预备 Geo 数据库（所有内核共用一次限时抢跑，避免重复叠加阻塞）：
/// 1. 优先将已有合规库从任意内核目录秒级硬链接同步至全部内核；
/// 2. 缺失时在 10 秒总预算内并发+对冲拉取到主目录并立刻分发；
/// 3. 即使直连弱网超时也不拦阻内核启动（待内核就绪后可走代理后台补全并热重载）。
pub async fn ensure_startup_geo_ready(
    kernel: crate::kernel::KernelKind,
    uses_geo: bool,
    proxy_url: Option<&str>,
) -> StartupGeoOutcome {
    let mihomo = mihomo_dir();
    let _ = std::fs::create_dir_all(&mihomo);
    let _ = sync_geo_to_all_kernels(&mihomo);
    if geo_dirs_ready_for_startup(kernel, uses_geo) {
        return StartupGeoOutcome {
            ready: true,
            detail: "分流数据库已就绪".to_string(),
        };
    }

    let detail = match provision_files_with_policy(
        &mihomo,
        &GEO_FILES,
        proxy_url,
        false,
        GeoProvisionPolicy::STARTUP,
    )
    .await
    {
        Ok(msg) => msg,
        Err(error) => {
            tracing::warn!(%error, "启动前分流数据库预拉取未全部完成，将在内核启动后后台继续补全");
            format!("部分或全部数据库暂未就绪: {error}")
        }
    };

    let _ = sync_geo_to_all_kernels(&mihomo);
    if kernel == crate::kernel::KernelKind::Meow && !geo_dirs_ready_for_startup(kernel, uses_geo) {
        let meow_home = crate::kernel::managed_kernel_root().join("meow");
        if let Err(error) = ensure_meow_home_geo(&meow_home, proxy_url).await {
            tracing::warn!(%error, "Meow Country.mmdb 预备未完成，将在后台继续补全");
        }
    }

    StartupGeoOutcome {
        ready: geo_dirs_ready_for_startup(kernel, uses_geo),
        detail,
    }
}

fn build_geo_client(proxy_url: Option<&str>, policy: GeoProvisionPolicy) -> Result<Client> {
    let mut builder = Client::builder()
        .user_agent("vproxy geo-updater")
        .connect_timeout(policy.connect_timeout);
    if let Some(proxy_url) = proxy_url {
        builder = builder.proxy(reqwest::Proxy::all(proxy_url)?);
    } else {
        builder = builder.no_proxy();
    }
    Ok(builder.build()?)
}

/// 缺什么补什么；返回一句给人看的报告。`force = true` 时两个库全部重下。
pub async fn provision(dir: &Path, proxy_url: Option<&str>, force: bool) -> Result<String> {
    provision_files(dir, &GEO_FILES, proxy_url, force).await
}

/// 按需下载指定列表的 geo 库文件到目标目录；`force = true` 时忽略已有大小强制重下。
pub async fn provision_files(
    dir: &Path,
    names: &[&str],
    proxy_url: Option<&str>,
    force: bool,
) -> Result<String> {
    provision_files_with_policy(dir, names, proxy_url, force, GeoProvisionPolicy::FULL).await
}

async fn provision_files_with_policy(
    dir: &Path,
    names: &[&str],
    proxy_url: Option<&str>,
    force: bool,
    policy: GeoProvisionPolicy,
) -> Result<String> {
    let client = build_geo_client(proxy_url, policy)?;
    provision_files_with_upstreams(dir, names, &UPSTREAMS, &client, force, policy).await
}

async fn provision_files_with_upstreams(
    dir: &Path,
    names: &[&str],
    upstreams: &[&str],
    client: &Client,
    force: bool,
    policy: GeoProvisionPolicy,
) -> Result<String> {
    std::fs::create_dir_all(dir)?;

    let mut report = Vec::with_capacity(names.len());
    let mut missing: Vec<String> = Vec::new();
    for &name in names {
        let target = dir.join(name);
        let min_len = min_bytes_for_file(name);
        let existing = std::fs::metadata(&target).ok().map(|meta| meta.len());
        if !force && existing.is_some_and(|len| len >= min_len) {
            report.push(format!("{name} 已就绪 {}", human_mb(existing.unwrap_or(0))));
        } else {
            missing.push(name.to_string());
        }
    }

    if missing.is_empty() {
        return Ok(report.join("，"));
    }

    let upstreams_owned: Vec<String> = upstreams.iter().map(|s| (*s).to_string()).collect();
    let dir_owned = dir.to_path_buf();
    let client_cloned = client.clone();

    let batch = async {
        let mut set = tokio::task::JoinSet::new();
        for name in missing {
            let target = dir_owned.join(&name);
            let upstreams_ref = upstreams_owned.clone();
            let client_ref = client_cloned.clone();
            set.spawn(async move {
                let refs: Vec<&str> = upstreams_ref.iter().map(String::as_str).collect();
                let (bytes, winner_url) =
                    download_from_upstreams_with_winner(&client_ref, &refs, &target, &name, policy)
                        .await?;
                Ok::<String, anyhow::Error>(format!(
                    "{name} 更新成功 {}（源 {}）",
                    human_mb(bytes),
                    host_of(&winner_url)
                ))
            });
        }
        let mut first_err: Option<anyhow::Error> = None;
        while let Some(res) = set.join_next().await {
            match res {
                Ok(Ok(line)) => report.push(line),
                Ok(Err(err)) if first_err.is_none() => first_err = Some(err),
                Err(join_err) if first_err.is_none() => {
                    first_err = Some(anyhow!("分流数据库下载任务异常终止: {join_err}"));
                }
                _ => {}
            }
        }
        if let Some(err) = first_err {
            return Err(err);
        }
        Ok(report.join("，"))
    };

    if let Some(budget) = policy.overall_budget {
        match tokio::time::timeout(budget, batch).await {
            Ok(result) => result,
            Err(_) => Err(anyhow!(
                "分流数据库下载超过总预算时间（{}s）",
                budget.as_secs()
            )),
        }
    } else {
        batch.await
    }
}

async fn download_from_upstreams(
    client: &Client,
    upstreams: &[&str],
    target: &Path,
    name: &str,
    policy: GeoProvisionPolicy,
) -> Result<u64> {
    let (bytes, _) =
        download_from_upstreams_with_winner(client, upstreams, target, name, policy).await?;
    Ok(bytes)
}

fn spawn_geo_fetch(
    set: &mut tokio::task::JoinSet<(String, Result<Vec<u8>>)>,
    client: &Client,
    url: String,
    name: &str,
    policy: GeoProvisionPolicy,
) {
    let client_c = client.clone();
    let name_c = name.to_string();
    set.spawn(async move {
        let res = fetch_validated_geo_bytes(&client_c, &url, &name_c, policy).await;
        (url, res)
    });
}

fn write_geo_atomic(target: &Path, bytes_vec: &[u8]) -> Result<u64> {
    // 使用带唯一后缀的临时文件再原子替换：防止启动预拉取与后台任务并发写同一 .part 互相踩踏。
    let part_name = format!(
        ".{}.part-{}",
        target
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("geo.dat"),
        uuid::Uuid::new_v4()
    );
    let part = target.with_file_name(part_name);
    let write_res = (|| -> Result<()> {
        std::fs::write(&part, bytes_vec)?;
        let _ = std::fs::remove_file(target);
        std::fs::rename(&part, target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&part);
        return Err(err);
    }
    Ok(bytes_vec.len() as u64)
}

async fn download_from_upstreams_with_winner(
    client: &Client,
    upstreams: &[&str],
    target: &Path,
    name: &str,
    policy: GeoProvisionPolicy,
) -> Result<(u64, String)> {
    if upstreams.is_empty() {
        return Err(anyhow!("未配置分流数据库镜像源"));
    }

    let mut set = tokio::task::JoinSet::new();
    let mut failures = Vec::new();

    // 先起主源；若 hedge_delay 内未获胜（或主源提前报错），依次对冲下一家镜像，先完成者胜并落盘、取消其余请求。
    spawn_geo_fetch(
        &mut set,
        client,
        format!("{}{}", upstreams[0], name),
        name,
        policy,
    );
    let mut next_idx = 1usize;

    loop {
        if next_idx < upstreams.len() {
            tokio::select! {
                joined = set.join_next(), if !set.is_empty() => {
                    match joined {
                        Some(Ok((url, Ok(body)))) => {
                            let len = write_geo_atomic(target, &body)?;
                            return Ok((len, url));
                        }
                        Some(Ok((url, Err(err)))) => {
                            failures.push(format!("{}: {err}", host_of(&url)));
                            // 前一源快速失败时立即拉起下一家，无需空等 hedge_delay
                            let url = format!("{}{}", upstreams[next_idx], name);
                            next_idx += 1;
                            spawn_geo_fetch(&mut set, client, url, name, policy);
                        }
                        Some(Err(join_err)) => failures.push(format!("任务中断: {join_err}")),
                        None => break,
                    }
                }
                _ = tokio::time::sleep(policy.hedge_delay) => {
                    let url = format!("{}{}", upstreams[next_idx], name);
                    next_idx += 1;
                    spawn_geo_fetch(&mut set, client, url, name, policy);
                }
            }
        } else {
            match set.join_next().await {
                Some(Ok((url, Ok(body)))) => {
                    let len = write_geo_atomic(target, &body)?;
                    return Ok((len, url));
                }
                Some(Ok((url, Err(err)))) => failures.push(format!("{}: {err}", host_of(&url))),
                Some(Err(join_err)) => failures.push(format!("任务中断: {join_err}")),
                None => break,
            }
        }
    }

    Err(anyhow!(
        "分流数据库 {name} 所有镜像均失败（{}），代理未就绪时可先直接启动内核后再更新",
        failures.join("；")
    ))
}

async fn fetch_validated_geo_bytes(
    client: &Client,
    url: &str,
    name: &str,
    policy: GeoProvisionPolicy,
) -> Result<Vec<u8>> {
    let bytes_vec = tokio::time::timeout(policy.attempt_timeout, async {
        let mut response =
            match tokio::time::timeout(policy.header_timeout, client.get(url).send()).await {
                Ok(Ok(response)) => response,
                Ok(Err(error)) => return Err(anyhow!("{error:#}")),
                Err(_) => {
                    return Err(anyhow!(
                        "等待响应头超时（{}s）",
                        policy.header_timeout.as_secs()
                    ))
                }
            };
        let status = response.status();
        if !status.is_success() {
            return Err(anyhow!("HTTP {status}"));
        }
        let capacity = response.content_length().unwrap_or(0).min(64 * 1024 * 1024) as usize;
        let mut buf = Vec::with_capacity(capacity);
        loop {
            match tokio::time::timeout(policy.chunk_stall_timeout, response.chunk()).await {
                Ok(Ok(Some(chunk))) => buf.extend_from_slice(&chunk),
                Ok(Ok(None)) => break,
                Ok(Err(error)) => return Err(anyhow!("读取响应流失败: {error:#}")),
                Err(_) => {
                    return Err(anyhow!(
                        "下载卡顿断流（超过 {}s 无新数据）",
                        policy.chunk_stall_timeout.as_secs()
                    ))
                }
            }
        }
        Ok(buf)
    })
    .await
    .map_err(|_| anyhow!("单次下载超时（超过 {}s）", policy.attempt_timeout.as_secs()))??;

    validate_geo_body(name, &bytes_vec)?;
    Ok(bytes_vec)
}

fn human_mb(bytes: u64) -> String {
    format!("{:.1}MB", bytes as f64 / 1_048_576.0)
}

/// 订阅惯用类别码 → dat 库实际类别。
///
/// `LAN` 是各家订阅的常见写法，但 Loyalsoldier 的 geosite/geoip 库里
/// 都没有这个类别（对应类别叫 `private`），直传会让内核拒启
/// （shoes：`DAT category "LAN" not found`）。映射后语义不变：局域网/私有地址直连。
pub fn normalize_geo_code(code: &str) -> &str {
    if code.eq_ignore_ascii_case("lan") {
        "private"
    } else {
        code
    }
}

/// dat 文件（protobuf）里是否存在指定类别码（大小写不敏感，与内核判定一致）。
///
/// 为什么需要：内核对"类别不存在"是**致命错误** —— shoes 会拒绝整个配置
/// （`DAT category "LAN" not found`，代理起不来），而订阅里常见的
/// `GEOIP,LAN,DIRECT` 在 Loyalsoldier 的库里根本没有这个类别（对应的是
/// `private`）。编译配置前先查一遍，不存在的类别码对应规则直接丢弃：
/// 该规则本来也永远匹配不上，丢掉比让内核拒启好。
///
/// 文件读不出 / 结构解析不了时返回 true —— 解析是尽力而为，裁决权交还内核，
/// 让它报出真实的错误。
pub fn dat_has_category(path: &Path, code: &str) -> bool {
    let Ok(data) = std::fs::read(path) else {
        return true;
    };
    if data.is_empty() {
        return true;
    }
    let code = code.as_bytes();
    let mut pos = 0usize;
    while pos < data.len() {
        // 顶层是重复的 Category 消息（field 1, length-delimited）；
        // 出现别的 tag 说明结构对不上，交给内核裁决。
        if data[pos] != 0x0a {
            return true;
        }
        pos += 1;
        let mut length = 0usize;
        let mut shift = 0u32;
        loop {
            let Some(&b) = data.get(pos) else { return true };
            pos += 1;
            length |= ((b & 0x7f) as usize) << shift;
            if b & 0x80 == 0 {
                break;
            }
            shift += 7;
            if shift > 28 {
                return true;
            }
        }
        let Some(chunk) = data.get(pos..pos + length) else {
            return true;
        };
        pos += length;
        // Category 内部 field 1（0x0a）是类别码字符串
        if chunk.first() == Some(&0x0a) {
            if let Some(&code_len) = chunk.get(1) {
                if let Some(found) = chunk.get(2..2 + code_len as usize) {
                    if found.eq_ignore_ascii_case(code) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// 查找本地存在的 geo 数据文件路径（支持大小写兼容与各内核目录查找）
pub fn find_geo_dat_file(name: &str) -> Option<PathBuf> {
    let dirs = geo_candidate_dirs();
    find_geo_dat_file_in(&dirs, name, 0)
}

fn geo_candidate_dirs() -> [PathBuf; 6] {
    [
        mihomo_dir(),
        crate::kernel::managed_kernel_root().join("vpcore"),
        crate::kernel::managed_kernel_root().join("vp_core"),
        crate::kernel::managed_kernel_root().join("meow"),
        crate::kernel::managed_kernel_root().join("xray"),
        crate::data_root().join("kernels").join("mihomo"),
    ]
}

fn find_geo_dat_file_in(candidate_dirs: &[PathBuf], name: &str, min_bytes: u64) -> Option<PathBuf> {
    let cap_name = if name.eq_ignore_ascii_case("geosite.dat") {
        "GeoSite.dat"
    } else if name.eq_ignore_ascii_case("geoip.dat") {
        "GeoIP.dat"
    } else {
        name
    };
    for dir in candidate_dirs {
        for file_name in [name, cap_name] {
            let p = dir.join(file_name);
            if p.exists()
                && (min_bytes == 0
                    || std::fs::metadata(&p)
                        .map(|m| m.len() >= min_bytes)
                        .unwrap_or(false))
            {
                return Some(p);
            }
        }
    }
    None
}

/// 检查 geosite.dat 中是否包含该类别；若本地暂无完整该库文件（< MIN_GEOSITE_BYTES）则默认放行（true），交由内核处理
pub fn has_geosite_category(code: &str) -> bool {
    let normalized = normalize_geo_code(code);
    let dirs = geo_candidate_dirs();
    if let Some(p) = find_geo_dat_file_in(&dirs, "geosite.dat", MIN_GEOSITE_BYTES) {
        dat_has_category(&p, normalized)
    } else {
        true
    }
}

/// 检查 geoip.dat 中是否包含该国家码/类别（2字母ISO代码及常规国家码直接放行，自定义分类如 telegram/private 做 dat 检索；
/// 若本地暂无完整 geoip.dat 则默认放行 true）
pub fn has_geoip_category(code: &str) -> bool {
    let normalized = normalize_geo_code(code);
    if normalized.len() == 2 && normalized.chars().all(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    let dirs = geo_candidate_dirs();
    if let Some(p) = find_geo_dat_file_in(&dirs, "geoip.dat", MIN_GEOIP_BYTES) {
        dat_has_category(&p, normalized)
    } else {
        true
    }
}

fn host_of(url: &str) -> String {
    url.split('/')
        .nth(2)
        .unwrap_or("?")
        .trim_start_matches("gh-proxy.com@")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 手搓一个最小 dat：顶层重复 Category(field 1)，内部 field 1 是类别码字符串。
    fn build_dat(codes: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        for code in codes {
            let inner_len = 2 + code.len(); // 0x0a + code_len 字节 + code
            out.push(0x0a);
            out.push(inner_len as u8);
            out.push(0x0a);
            out.push(code.len() as u8);
            out.extend_from_slice(code.as_bytes());
        }
        out
    }

    #[test]
    fn dat_category_lookup_is_case_insensitive_and_lenient_on_corruption() {
        let dir = std::env::temp_dir().join("vproxy-dat-category-test");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("geosite.dat");
        std::fs::write(&path, build_dat(&["cn", "private", "category-ads-all"])).unwrap();

        // 命中（任意大小写）
        assert!(dat_has_category(&path, "cn"));
        assert!(dat_has_category(&path, "CN"));
        assert!(dat_has_category(&path, "CATEGORY-ADS-ALL"));
        // 不存在 → false（编译器据此丢弃规则，防内核拒启）
        assert!(!dat_has_category(&path, "lan"));
        assert!(!dat_has_category(&path, "LAN"));
        // 文件不存在 / 结构对不上 → true（裁决权交还内核）
        assert!(dat_has_category(&dir.join("missing.dat"), "cn"));
        let corrupt = dir.join("corrupt.dat");
        std::fs::write(&corrupt, [0x08, 0x01, 0x02]).unwrap();
        assert!(dat_has_category(&corrupt, "cn"));
        let empty = dir.join("empty.dat");
        std::fs::write(&empty, b"").unwrap();
        assert!(dat_has_category(&empty, "cn"));

        // 半截 / 过小的 geosite.dat（< MIN_GEOSITE_BYTES）不得被采信去剔除 GEOSITE 规则，
        // 应跳过并继续查找后续完整库或回退默认放行。
        let dir_truncated = dir.join("truncated");
        let dir_full = dir.join("full");
        std::fs::create_dir_all(&dir_truncated).unwrap();
        std::fs::create_dir_all(&dir_full).unwrap();
        std::fs::write(dir_truncated.join("geosite.dat"), vec![0x0a; 130_209]).unwrap();
        assert!(find_geo_dat_file_in(
            std::slice::from_ref(&dir_truncated),
            "geosite.dat",
            MIN_GEOSITE_BYTES
        )
        .is_none());
        std::fs::write(
            dir_full.join("geosite.dat"),
            vec![0x0a; MIN_GEOSITE_BYTES as usize],
        )
        .unwrap();
        assert_eq!(
            find_geo_dat_file_in(
                &[dir_truncated.clone(), dir_full.clone()],
                "geosite.dat",
                MIN_GEOSITE_BYTES
            ),
            Some(dir_full.join("geosite.dat"))
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn truncated_or_html_bodies_are_rejected() {
        // 这次事故的原样：半截库必须判坏（4MB 或 130KB 都低于 8MB 安全阈值）。
        assert!(validate_geo_body("geosite.dat", &vec![0x0a; 130_209]).is_err());
        assert!(validate_geo_body("geosite.dat", &vec![0x0a; 4_233_529]).is_err());
        assert!(validate_geo_body("geosite.dat", b"<html>rate limited</html>").is_err());
        let mut junk = vec![b'z'; 10_000_000];
        junk[0] = b'Z';
        assert!(validate_geo_body("geosite.dat", &junk).is_err());
        let mut good = vec![0x0a; 9_000_000];
        good[0] = 0x0a;
        assert_eq!(validate_geo_body("geosite.dat", &good).unwrap(), 9_000_000);
    }

    #[test]
    fn every_mirror_upstream_host_is_pinned_direct() {
        // 内核会用自己的规则引擎决定这条下载走哪儿；漏钉一家就等于把那家交回 MATCH→代理节点。
        for upstream in UPSTREAMS {
            let host = upstream
                .strip_prefix("https://")
                .unwrap_or(upstream)
                .split('/')
                .next()
                .unwrap_or_default();
            if host == "github.com" {
                continue; // 官方原链本来就该按用户规则走
            }
            assert!(
                MIRROR_DIRECT_HOSTS.contains(&host),
                "镜像 {host} 没有登记到 MIRROR_DIRECT_HOSTS"
            );
        }
    }

    #[test]
    fn readiness_uses_the_size_floor() {
        let dir = std::env::temp_dir().join(format!("vproxy-geo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!geo_ready(&dir));
        std::fs::write(dir.join("geosite.dat"), vec![0x0a; 130_209]).unwrap();
        std::fs::write(dir.join("geoip.dat"), vec![0x0a; 2_000_000]).unwrap();
        // 两个半截库仍然算没就绪 —— 这正是"能起内核"和"不能起内核"的分界。
        assert!(!geo_ready(&dir));
        std::fs::write(dir.join("geosite.dat"), vec![0x0a; 11_000_000]).unwrap();
        // geoip.dat 仍然只有 2MB，未达 8MB 阈值，仍然不算就绪
        assert!(!geo_ready(&dir));
        std::fs::write(dir.join("geoip.dat"), vec![0x0a; 16_000_000]).unwrap();
        assert!(geo_ready(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_populate_vpcore_work_dir() {
        let home =
            std::env::temp_dir().join(format!("vproxy-vpcore-home-{}", uuid::Uuid::new_v4()));
        let work =
            std::env::temp_dir().join(format!("vproxy-vpcore-work-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&work).unwrap();

        std::fs::write(home.join("geosite.dat"), b"fake-geosite").unwrap();
        std::fs::write(home.join("Country.mmdb"), b"fake-country-mmdb").unwrap();

        populate_vpcore_work_dir(&home, &work);

        assert_eq!(
            std::fs::read(work.join("geosite.dat")).unwrap(),
            b"fake-geosite"
        );
        assert_eq!(
            std::fs::read(work.join("Country.mmdb")).unwrap(),
            b"fake-country-mmdb"
        );

        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&work);
    }

    #[tokio::test]
    async fn test_ensure_vpcore_geo_when_files_ready() {
        let home =
            std::env::temp_dir().join(format!("vproxy-vpcore-geo-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();

        // 模拟已存在足额大小的 geosite.dat 和 geoip.dat
        std::fs::write(
            home.join("geosite.dat"),
            vec![0x0a; MIN_GEOSITE_BYTES as usize],
        )
        .unwrap();
        std::fs::write(home.join("geoip.dat"), vec![0x0a; MIN_GEOIP_BYTES as usize]).unwrap();

        let report = ensure_vpcore_geo(&home, None).await.unwrap();
        assert_eq!(report, "VP-Core 自有分流数据库已就绪");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn test_link_or_copy() {
        let temp = std::env::temp_dir().join(format!("vproxy-link-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).unwrap();
        let src = temp.join("src.txt");
        let dst = temp.join("dst.txt");
        std::fs::write(&src, b"hello geo sync").unwrap();
        link_or_copy(&src, &dst).unwrap();
        assert_eq!(std::fs::read(&dst).unwrap(), b"hello geo sync");
        let _ = std::fs::remove_dir_all(&temp);
    }

    #[test]
    fn mmdb_validation_accepts_real_mmdb_and_rejects_protobuf_geoip() {
        assert_eq!(min_bytes_for_file("Country.mmdb"), MIN_MMDB_BYTES);
        assert_eq!(min_bytes_for_file("country.mmdb"), MIN_MMDB_BYTES);

        // 模拟被错误拷成 Country.mmdb 的 GeoIP.dat（体积 >= 7.6MB 且以 0x0a 开头，无 MaxMind 元数据标记）
        let fake_protobuf_mmdb = vec![0x0a; 7_630_477];
        assert!(validate_geo_body("Country.mmdb", &fake_protobuf_mmdb).is_err());

        // 合法 MMDB：7.63MB（< 8MB）且尾部带有 \xab\xcd\xefMaxMind.com 元数据标记
        let mut real_mmdb = vec![0u8; 7_630_477];
        let marker = b"\xab\xcd\xefMaxMind.com";
        let start = real_mmdb.len() - 64;
        real_mmdb[start..start + marker.len()].copy_from_slice(marker);
        assert_eq!(
            validate_geo_body("Country.mmdb", &real_mmdb).unwrap(),
            7_630_477
        );

        let dir = std::env::temp_dir().join(format!("vproxy-mmdb-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mmdb_path = dir.join("Country.mmdb");
        std::fs::write(&mmdb_path, &fake_protobuf_mmdb).unwrap();
        assert!(!is_valid_mmdb_file(&mmdb_path));

        std::fs::write(&mmdb_path, &real_mmdb).unwrap();
        assert!(is_valid_mmdb_file(&mmdb_path));

        purge_corrupt_geo_files(&dir);
        assert!(!mmdb_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn slow_mirror_falls_back_via_hedge_to_fast_mirror() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        // 源 1：接收请求后故意黑洞挂起（不发送完整响应）
        let slow_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = slow_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                tokio::time::sleep(Duration::from_secs(10)).await;
            }
        });

        // 源 2：立即返回合法的 geosite.dat 体
        let fast_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let fast_addr = fast_listener.local_addr().unwrap();
        let payload = vec![0x0a_u8; MIN_GEOSITE_BYTES as usize + 64];
        let payload_len = payload.len();
        let fast_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = fast_listener.accept().await {
                let mut buf = [0u8; 512];
                let _ = stream.read(&mut buf).await;
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {payload_len}\r\nConnection: close\r\n\r\n"
                );
                let _ = stream.write_all(header.as_bytes()).await;
                let _ = stream.write_all(&payload).await;
                let _ = stream.flush().await;
            }
        });

        let dir = std::env::temp_dir().join(format!("vproxy-geo-hedge-{}", uuid::Uuid::new_v4()));
        let policy = GeoProvisionPolicy {
            connect_timeout: Duration::from_secs(2),
            header_timeout: Duration::from_secs(2),
            chunk_stall_timeout: Duration::from_secs(2),
            attempt_timeout: Duration::from_secs(4),
            hedge_delay: Duration::from_millis(200),
            overall_budget: Some(Duration::from_secs(5)),
        };
        let client = build_geo_client(None, policy).unwrap();
        let u1 = format!("http://{slow_addr}/");
        let u2 = format!("http://{fast_addr}/");
        let upstreams = [u1.as_str(), u2.as_str()];

        let started = tokio::time::Instant::now();
        let report = provision_files_with_upstreams(
            &dir,
            &["geosite.dat"],
            &upstreams,
            &client,
            true,
            policy,
        )
        .await
        .expect("对冲快速源应当胜出");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "对冲应毫秒级切到健康源，实际耗时 {:?}",
            started.elapsed()
        );
        assert!(report.contains("更新成功"));
        assert!(dir.join("geosite.dat").exists());

        slow_task.abort();
        let _ = fast_task.await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn overall_budget_caps_hung_mirrors() {
        use tokio::io::AsyncReadExt;
        use tokio::net::TcpListener;

        let hung = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = hung.local_addr().unwrap();
        let hung_task = tokio::spawn(async move {
            loop {
                if let Ok((mut stream, _)) = hung.accept().await {
                    tokio::spawn(async move {
                        let mut buf = [0u8; 512];
                        let _ = stream.read(&mut buf).await;
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    });
                }
            }
        });

        let dir = std::env::temp_dir().join(format!("vproxy-geo-budget-{}", uuid::Uuid::new_v4()));
        let policy = GeoProvisionPolicy {
            connect_timeout: Duration::from_secs(2),
            header_timeout: Duration::from_secs(5),
            chunk_stall_timeout: Duration::from_secs(5),
            attempt_timeout: Duration::from_secs(10),
            hedge_delay: Duration::from_millis(150),
            overall_budget: Some(Duration::from_millis(600)),
        };
        let client = build_geo_client(None, policy).unwrap();
        let u1 = format!("http://{addr}/");
        let started = tokio::time::Instant::now();
        let res = provision_files_with_upstreams(
            &dir,
            &["geosite.dat"],
            &[u1.as_str()],
            &client,
            true,
            policy,
        )
        .await;
        assert!(res.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));

        hung_task.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
