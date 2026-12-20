use crate::kernel::{KernelKind, KernelPreference};
pub use crate::proxy::config::{DnsConfig, RoutingMode, TrafficRule, TunConfig};
use anyhow::{anyhow, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

fn default_hop_ports() -> String {
    "20000-40000".to_string()
}

/// 解析并校验 UDP 端口跳跃范围（如 `20000-40000`、`20000:40000` 或多段 `20000-30000,40000-50000`）。
pub fn parse_hop_port_ranges(raw: &str) -> Result<Vec<(u16, u16)>> {
    let normalized = raw
        .trim()
        .replace(['–', '—', '－', '~'], "-")
        .replace(['，', ';', '；'], ",");
    if normalized.is_empty() {
        return Err(anyhow!("端口跳跃范围不能为空，格式如 20000-40000"));
    }
    let mut ranges = Vec::new();
    for segment in normalized.split(',') {
        let seg = segment.trim();
        if seg.is_empty() {
            continue;
        }
        let pair = seg.split_once('-').or_else(|| seg.split_once(':'));
        let (start, end) = match pair {
            Some((a, b)) => {
                let s = a
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| anyhow!("端口范围格式无效: {seg}"))?;
                let e = b
                    .trim()
                    .parse::<u16>()
                    .map_err(|_| anyhow!("端口范围格式无效: {seg}"))?;
                if s == 0 || e == 0 || s > e {
                    return Err(anyhow!(
                        "端口范围无效（起始端口不能大于结束端口或为 0）: {seg}"
                    ));
                }
                (s, e)
            }
            None => {
                let p = seg
                    .parse::<u16>()
                    .map_err(|_| anyhow!("端口格式无效: {seg}"))?;
                if p == 0 {
                    return Err(anyhow!("端口号不能为 0"));
                }
                (p, p)
            }
        };
        ranges.push((start, end));
    }
    if ranges.is_empty() {
        return Err(anyhow!("端口跳跃范围不能为空，格式如 20000-40000"));
    }
    Ok(ranges)
}

/// 格式化为 Mihomo `ports` 语法（如 `20000-40000`）。
pub fn format_mihomo_hop_ports(raw: &str) -> Result<String> {
    let ranges = parse_hop_port_ranges(raw)?;
    Ok(ranges
        .into_iter()
        .map(|(s, e)| {
            if s == e {
                s.to_string()
            } else {
                format!("{s}-{e}")
            }
        })
        .collect::<Vec<_>>()
        .join(","))
}

/// 格式化为 sing-box `server_ports` 语法（冒号区间，如 `["20000:40000"]`）。
pub fn format_sing_box_hop_ports(raw: &str) -> Result<Vec<String>> {
    let ranges = parse_hop_port_ranges(raw)?;
    Ok(ranges
        .into_iter()
        .map(|(s, e)| format!("{s}:{e}"))
        .collect())
}

pub fn is_node_connectivity_failure(message: &str) -> bool {
    message.contains("节点连通性验证失败") || message.contains("节点连通性验证未通过")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    System,
    Tun,
    /// 系统代理 + TUN 同时开：应用层走系统代理，网络层被 TUN 兜底接管。
    Both,
    /// 仅本地端口监听（系统代理与 TUN 同时关闭）
    #[serde(alias = "none", alias = "port", alias = "manual")]
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProxyState {
    Stopped,
    Starting,
    Running,
    Degraded,
    Stopping,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AutoRoutingStrategy {
    #[default]
    UrlTest,
    Fallback,
    LoadBalance,
}

impl ProxyMode {
    /// TUN 是否参与（Tun 或 Both）。
    pub fn has_tun(self) -> bool {
        matches!(self, ProxyMode::Tun | ProxyMode::Both)
    }
    /// 系统代理是否参与（System 或 Both）。
    pub fn has_system(self) -> bool {
        matches!(self, ProxyMode::System | ProxyMode::Both)
    }
}

impl AutoRoutingStrategy {
    #[allow(dead_code)]
    pub const ALL: [Self; 3] = [Self::UrlTest, Self::Fallback, Self::LoadBalance];

    #[allow(dead_code)]
    pub fn label(self) -> &'static str {
        match self {
            Self::UrlTest => "⚡ 最低延迟 (Auto)",
            Self::Fallback => "🛡️ 故障转移 (Fallback)",
            Self::LoadBalance => "⚖️ 负载均衡 (LoadBalance)",
        }
    }

    #[allow(dead_code)]
    pub fn description(self) -> &'static str {
        match self {
            Self::UrlTest => "周期并发探活，将流量自动调度至实时延迟最低的健康节点",
            Self::Fallback => "按健康顺位连接，当前主节点失活时立即无感重定向至下一存活节点",
            Self::LoadBalance => "多节点并发流量哈希调度，分散网络负载并大幅提升突发并发吞吐",
        }
    }
}

/// 一节点一端口：多端口独立入站映射规则
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortMapping {
    pub id: String,
    pub port: u16,
    pub node_id: String,
    pub node_name: String,
    #[serde(default)]
    pub source_id: Option<String>,
    #[serde(default = "default_port_mapping_enabled")]
    pub enabled: bool,
}

fn default_port_mapping_enabled() -> bool {
    true
}

// 不派生 Eq：url-test 候选里带着 Node（含浮点字段），只能做近似比较。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MihomoConfigOptions {
    pub mode: ProxyMode,
    pub mixed_port: u16,
    pub controller_port: u16,
    pub allow_lan: bool,
    pub tun: TunConfig,
    pub dns: DnsConfig,
    #[serde(default)]
    pub routing_mode: RoutingMode,
    pub rules: Vec<TrafficRule>,
    #[serde(default)]
    pub kernel_preference: KernelPreference,
    /// 测速内核偏好（默认 Auto 自动按协议最优分配）
    #[serde(default)]
    pub speedtest_kernel_preference: KernelPreference,
    /// mihomo `external-controller` 的一次性密钥，不落盘、不跨进程共享。
    #[serde(default, skip)]
    pub controller_secret: String,
    /// 内核内自动选路：把测速前 N 名一起写进配置，交给 mihomo 的 url-test / fallback / load-balance 组按延迟
    /// 自己切换。切换就不再需要重写配置 + 热重载（那会掐断所有已建立的连接）。
    /// 仅 Mihomo 内核支持；sing-box / xray 仍按单节点生成。
    #[serde(default)]
    pub url_test: bool,
    /// 自动选路策略（最低延迟 / 故障转移 / 负载均衡）
    #[serde(default)]
    pub auto_strategy: AutoRoutingStrategy,
    /// 写进 url-test 组的节点上限（含当前节点）。
    #[serde(default = "default_url_test_size")]
    pub url_test_size: u16,
    /// 终端代理：启动时把 HTTP_PROXY / HTTPS_PROXY / ALL_PROXY / NO_PROXY 写进
    /// HKCU\Environment（Git、curl、npm、pip 只认这些，不认 WinINet 系统代理）。
    #[serde(default)]
    pub terminal_proxy: bool,
    /// 候选节点（已转成 clash proxy 对象）：启动前由界面按最新测速结果填入，
    /// 不持久化。
    #[serde(default, skip)]
    pub url_test_nodes: Vec<Value>,
    /// 智能分流策略组体系（AI分组 / 美国节点 / 多线并发下载 / 普通代理）
    #[serde(default)]
    pub smart_routing: bool,
    /// 用户自定义配置覆写（YAML 深度合并片段）
    #[serde(default)]
    pub override_yaml: Option<String>,
    /// 用户自定义脚本覆写（Rhai 动态扩展脚本）
    #[serde(default)]
    pub override_script: Option<String>,
    /// 选中的订阅规则模板源 ID（RoutingMode::Subscription 时生效）
    #[serde(default)]
    pub subscription_rules_source_id: Option<String>,
    /// 运行时注入的订阅分流规则 YAML 文本（启动前动态加载，不落盘）
    #[serde(default, skip)]
    pub subscription_rules_yaml: Option<String>,
    /// 运行时注入的订阅策略组 YAML 文本（启动前动态加载，不落盘）
    #[serde(default, skip)]
    pub subscription_groups_yaml: Option<String>,
    /// 一节点一端口多端口转发规则列表
    #[serde(default)]
    pub port_mappings: Vec<PortMapping>,
    /// 端口映射的目标节点对象（已转为 clash proxy 对象）：启动前注入，不落盘。
    #[serde(default, skip)]
    pub port_mapping_nodes: Vec<(u16, String, Value)>,
    /// 全局 uTLS 客户端浏览器指纹自动伪装（如 Some("chrome")、Some("safari")、None）
    #[serde(default)]
    pub client_fingerprint: Option<String>,
    /// WebRTC 真实 IP 泄漏防御（拦截 STUN / TURN 协议探测）
    #[serde(default)]
    pub block_webrtc: bool,
    /// 隐私与行为追踪广告规则集过滤
    #[serde(default)]
    pub block_trackers: bool,
    /// UDP 端口跳跃与防 QoS 丢包混淆
    #[serde(default)]
    pub udp_port_hopping: bool,
    /// UDP 端口跳跃范围（默认 20000-40000）
    #[serde(default = "default_hop_ports")]
    pub hop_ports: String,
    /// 上次选中的活动代理节点 ID（重启后自动恢复并记忆）
    #[serde(default)]
    pub selected_node_id: Option<String>,
    /// 上次选中的活动代理节点名称
    #[serde(default)]
    pub selected_node_name: Option<String>,
    /// 上次使用/选中的完整节点实体快照（订阅刷新或维护清理时兜底恢复，防丢失）
    #[serde(default)]
    pub selected_node_snapshot: Option<crate::models::Node>,
    /// 链式代理开关（前置代理 + 后置代理级联传输）
    #[serde(default)]
    pub chain_proxy_enabled: bool,
    /// 链式代理前置中继节点 ID
    #[serde(default)]
    pub chain_entry_node_id: Option<String>,
    /// 链式代理前置中继节点名称
    #[serde(default)]
    pub chain_entry_node_name: Option<String>,
    /// 链式代理后置落地出口节点 ID
    #[serde(default)]
    pub chain_exit_node_id: Option<String>,
    /// 链式代理后置落地出口节点名称
    #[serde(default)]
    pub chain_exit_node_name: Option<String>,
    /// 运行期注入的链式代理节点实体（前置中继节点, 落地出口节点），不持久化到 SQLite
    #[serde(default, skip_serializing)]
    pub chain_nodes: Option<Box<(crate::models::Node, crate::models::Node)>>,
    /// 排除列表（系统代理绕过域名/网段、TUN 路由排除地址及内核直连规则）
    #[serde(default = "default_bypass_list")]
    pub bypass_list: Vec<String>,
}

/// 默认系统代理绕过与 TUN 排除列表（含回环、内网网段与 `.local` 域名）。
pub fn default_bypass_list() -> Vec<String> {
    vec![
        "localhost".into(),
        "127.0.0.1".into(),
        "::1".into(),
        "10.0.0.0/8".into(),
        "172.16.0.0/12".into(),
        "192.168.0.0/16".into(),
        "169.254.0.0/16".into(),
        "*.local".into(),
    ]
}

/// 解析用户输入的多行/逗号/分号分隔排除列表，清理空白并保持顺序去重。
pub fn normalize_bypass_entries(raw: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for token in raw.split([',', ';', '\n', '\r', ' ', '\t']) {
        let trimmed = token.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = trimmed.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(trimmed.to_string());
        }
    }
    out
}

/// 将排除列表格式化为适合单行/多行文本框展示的文本。
pub fn format_bypass_entries(entries: &[String]) -> String {
    entries.join(", ")
}

/// 从排除列表中提取可用于 TUN `route-exclude-address` 的标准 IP/CIDR（跳过回环地址）。
pub fn bypass_cidrs(entries: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut cidrs = Vec::new();
    for raw in entries {
        let trimmed = raw.trim();
        let parsed = if let Some((addr_str, prefix_str)) = trimmed.split_once('/') {
            let Ok(ip) = addr_str.trim().parse::<std::net::IpAddr>() else {
                continue;
            };
            let Ok(prefix) = prefix_str.trim().parse::<u8>() else {
                continue;
            };
            let max_prefix = if ip.is_ipv4() { 32 } else { 128 };
            if prefix > max_prefix || ip.is_loopback() {
                continue;
            }
            format!("{ip}/{prefix}")
        } else if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
            if ip.is_loopback() {
                continue;
            }
            let prefix = if ip.is_ipv4() { 32 } else { 128 };
            format!("{ip}/{prefix}")
        } else {
            continue;
        };
        if seen.insert(parsed.clone()) {
            cidrs.push(parsed);
        }
    }
    cidrs
}

fn default_url_test_size() -> u16 {
    20
}

impl Default for MihomoConfigOptions {
    fn default() -> Self {
        Self {
            mode: ProxyMode::System,
            mixed_port: 9980,
            controller_port: 9090,
            allow_lan: false,
            tun: TunConfig::default(),
            dns: DnsConfig::default(),
            routing_mode: RoutingMode::Rule,
            rules: Vec::new(),
            kernel_preference: KernelPreference::VpCore,
            speedtest_kernel_preference: KernelPreference::VpCore,
            controller_secret: String::new(),
            url_test: false,
            auto_strategy: AutoRoutingStrategy::UrlTest,
            url_test_size: default_url_test_size(),
            terminal_proxy: false,
            url_test_nodes: Vec::new(),
            smart_routing: false,
            override_yaml: None,
            override_script: None,
            subscription_rules_source_id: None,
            subscription_rules_yaml: None,
            subscription_groups_yaml: None,
            port_mappings: Vec::new(),
            port_mapping_nodes: Vec::new(),
            client_fingerprint: None,
            block_webrtc: false,
            block_trackers: false,
            udp_port_hopping: false,
            hop_ports: default_hop_ports(),
            selected_node_id: None,
            selected_node_name: None,
            selected_node_snapshot: None,
            chain_proxy_enabled: false,
            chain_entry_node_id: None,
            chain_entry_node_name: None,
            chain_exit_node_id: None,
            chain_exit_node_name: None,
            chain_nodes: None,
            bypass_list: default_bypass_list(),
        }
    }
}

impl MihomoConfigOptions {
    /// 某个映射端口对应的目标节点名 —— 也就是编译端真正拿来建监听器的那份。
    /// 目标节点没解析出来（订阅重建后 ID 失效且无同名节点）时返回 `None`，
    /// 编译端会整条跳过该映射，绝不静默回落到主节点。
    pub fn mapping_target_name(&self, port: u16) -> Option<String> {
        self.port_mapping_nodes
            .iter()
            .find(|(node_port, _, _)| *node_port == port)
            .map(|(_, name, _)| name.clone())
    }

    /// 编译端真正会建监听器的映射端口。**启动就绪检测必须用这个**：直接遍历
    /// `port_mappings` 会把被跳过的端口也要求开门，于是内核刚起来就被判启动失败
    /// 并杀掉 —— 而 `required_ports` 是六个内核共用的形状，换个内核也一样起不来。
    pub fn mapping_ports_with_listener(&self) -> Vec<u16> {
        self.port_mappings
            .iter()
            .filter(|mapping| mapping.enabled)
            .filter(|mapping| self.mapping_target_name(mapping.port).is_some())
            .map(|mapping| mapping.port)
            .collect()
    }

    /// 判断当前配置是否会激活 GeoSite / GeoIP 分流数据库。
    /// 包含：隐私防追踪广告过滤、自定义规则、国内直连/GFW预设、订阅规则模式、或覆写片段中的 GEOSITE/GEOIP 规则。
    pub fn uses_geo(&self) -> bool {
        self.block_trackers
            || self.rules.iter().any(TrafficRule::uses_geo)
            || matches!(
                self.routing_mode,
                RoutingMode::Rule
                    | RoutingMode::ChinaDirect
                    | RoutingMode::GfwList
                    | RoutingMode::Subscription
                    | RoutingMode::Chain
            )
            || self
                .override_yaml
                .as_deref()
                .is_some_and(|y| y.contains("GEOSITE") || y.contains("GEOIP"))
            || self
                .subscription_rules_yaml
                .as_deref()
                .is_some_and(|y| y.contains("GEOSITE") || y.contains("GEOIP"))
    }

    pub fn validate(&self) -> Result<()> {
        if self.mixed_port == self.controller_port {
            return Err(anyhow!("代理端口和控制端口不能相同"));
        }
        let mut mapped_ports = std::collections::HashSet::new();
        for mapping in &self.port_mappings {
            if mapping.port < 1024 {
                return Err(anyhow!("映射端口 {} 低于 1024 保留端口", mapping.port));
            }
            if mapping.port == self.mixed_port {
                return Err(anyhow!("映射端口 {} 与主代理端口冲突", mapping.port));
            }
            if mapping.port == self.controller_port {
                return Err(anyhow!("映射端口 {} 与控制台端口冲突", mapping.port));
            }
            if !mapped_ports.insert(mapping.port) {
                return Err(anyhow!("存在重复的映射端口: {}", mapping.port));
            }
        }
        if self.udp_port_hopping {
            parse_hop_port_ranges(&self.hop_ports)?;
        }
        self.dns.validate()?;
        for rule in &self.rules {
            rule.to_mihomo_rule()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProxyRuntimeStatus {
    pub state: ProxyState,
    pub kernel: Option<KernelKind>,
    pub mode: ProxyMode,
    #[serde(default)]
    pub routing_mode: RoutingMode,
    pub node_id: Option<String>,
    pub mixed_port: u16,
    pub controller_port: u16,
    /// 与 `MihomoConfigOptions::controller_secret` 同步，供 GUI 调用控制器时使用。
    #[serde(default, skip)]
    pub controller_secret: String,
    pub message: String,
    pub local_proxy_ready: bool,
    pub system_proxy_enabled: bool,
    pub last_error: Option<String>,
    #[serde(default)]
    pub kernel_pid: Option<u32>,
}

impl ProxyRuntimeStatus {
    pub fn stopped(options: MihomoConfigOptions) -> Self {
        Self {
            state: ProxyState::Stopped,
            kernel: None,
            mode: options.mode,
            routing_mode: options.routing_mode,
            node_id: None,
            mixed_port: options.mixed_port,
            controller_port: options.controller_port,
            controller_secret: options.controller_secret.clone(),
            message: "代理未启动".into(),
            local_proxy_ready: false,
            system_proxy_enabled: false,
            last_error: None,
            kernel_pid: None,
        }
    }

    pub fn local_proxy_active(&self) -> bool {
        self.local_proxy_ready && matches!(self.state, ProxyState::Running | ProxyState::Degraded)
    }

    pub fn config_editable(&self) -> bool {
        matches!(self.state, ProxyState::Stopped | ProxyState::Failed)
            || (self.state == ProxyState::Degraded && !self.local_proxy_ready)
    }

    pub fn kernel_in_use(&self, kind: KernelKind) -> bool {
        self.kernel == Some(kind)
            && (matches!(
                self.state,
                ProxyState::Starting | ProxyState::Running | ProxyState::Stopping
            ) || (self.state == ProxyState::Degraded && self.local_proxy_ready))
    }

    /// 内核进程是否正在服务流量。Degraded 有两种来源：出站探活降级（进程仍然
    /// 活着，local_proxy_ready 保持 true，连接/DNS/日志照常上报）和看门狗检测到
    /// 内核退出（local_proxy_ready 被置 false）。只有前者算"正在服务"——界面
    /// 若只认 Running，就会把降级运行中的内核误报成"未启动"。
    pub fn kernel_serving(&self) -> bool {
        self.state == ProxyState::Running
            || (self.state == ProxyState::Degraded && self.local_proxy_ready)
    }
}

/// 提权交接（TUN 模式）通过临时文件安全落盘传递配置。
/// 避免因包含海量分流规则/自定义配置（可达 1MB+）时直接拼入 Windows 命令行触发 32KB 缓冲区溢出，
/// 导致 ShellExecuteW 报 0x5 (ERROR_ACCESS_DENIED) 且无法弹出 UAC 授权窗口。
pub fn write_elevated_proxy_config_file(options: &MihomoConfigOptions) -> Result<PathBuf> {
    let run_dir = crate::data_root().join("run");
    let base = if std::fs::create_dir_all(&run_dir).is_ok() {
        run_dir
    } else {
        std::env::temp_dir()
    };
    let target = base.join(format!("vproxy-elevated-{}.json", uuid::Uuid::new_v4()));
    let json = serde_json::to_vec_pretty(options)?;
    std::fs::write(&target, json)?;
    Ok(target)
}

/// 读取并立即安全清理提权交接配置文件。
pub fn read_elevated_proxy_config_file(path: &Path) -> Result<MihomoConfigOptions> {
    let bytes =
        std::fs::read(path).map_err(|error| anyhow!("读取提权代理配置文件失败: {error}"))?;
    // 读取完毕后立即删除，避免临时配置文件留在磁盘上
    let _ = std::fs::remove_file(path);
    let options: MihomoConfigOptions = serde_json::from_slice(&bytes)
        .map_err(|error| anyhow!("解析提权代理配置文件失败: {error}"))?;
    Ok(options)
}

/// 提权交接（TUN 模式）的配置载体：`--elevated-proxy-config` 的值就是它的 base64（URL-safe、无填充）。
///
/// 编解码放在同一处，是为了让"非提权实例发出去的那一份"和"提权实例读回来的那一份"共用一份实现。
/// 之前只有读的那一侧（`main.rs` 里手写 decode），而生产端和调用端从来没有人写 —— 于是 TUN 模式
/// 点「启动代理」只会走到内核那句"需要管理员权限"（2026-10-22 用户报）。
#[allow(dead_code)]
pub fn encode_elevated_proxy_config(options: &MihomoConfigOptions) -> Result<String> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(options)?))
}

/// 解 `--elevated-proxy-config`。不做 `validate()`：那是调用方的决定（提权实例那边要校验后才落库）。
pub fn decode_elevated_proxy_config(encoded: &str) -> Result<MihomoConfigOptions> {
    use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|error| anyhow!("读取提权代理配置失败: {error}"))?;
    Ok(serde_json::from_slice(&bytes)?)
}

#[cfg(test)]
mod elevated_handoff_tests {
    use super::{
        decode_elevated_proxy_config, encode_elevated_proxy_config, MihomoConfigOptions, ProxyMode,
    };

    /// 交接配置必须能原样读回来 —— 编解码是同一份实现，但这条钉的是"字段没漏、没被 serde 改名"。
    #[test]
    fn elevated_config_round_trips_through_temporary_file() {
        let source = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            url_test: true,
            url_test_size: 8,
            override_yaml: Some("rules:\n  - DOMAIN-SUFFIX,google.com,DIRECT".to_string()),
            ..Default::default()
        };

        let file_path =
            super::write_elevated_proxy_config_file(&source).expect("写配置临时文件失败");
        assert!(file_path.exists(), "临时配置文件必须真实存在");

        let back = super::read_elevated_proxy_config_file(&file_path).expect("读配置临时文件失败");
        assert_eq!(back, source, "通过文件交接后配置变了");
        assert!(!file_path.exists(), "读取后临时配置文件应当被自动删除");
    }

    #[test]
    fn elevated_config_round_trips_through_the_command_line() {
        let source = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            url_test: true,
            url_test_size: 7,
            ..Default::default()
        };
        let encoded = encode_elevated_proxy_config(&source).expect("编码不该失败");
        assert!(
            !encoded.contains('='),
            "base64 不该带填充，命令行里的 = 会被某些包装脚本吃掉：{encoded}"
        );
        let back = decode_elevated_proxy_config(&encoded).expect("解码不该失败");
        assert_eq!(back, source, "绕了一圈命令行之后配置变了");
    }

    /// `controller_secret` 是 `serde(skip)` 的一次性密钥：交接不该把它带过去，提权实例自己生成一份。
    #[test]
    fn the_parent_controller_secret_does_not_cross_the_handoff() {
        let source = MihomoConfigOptions {
            controller_secret: "parent-one-time-secret".into(),
            ..Default::default()
        };
        let back = decode_elevated_proxy_config(&encode_elevated_proxy_config(&source).unwrap())
            .expect("解码不该失败");
        assert_eq!(back.controller_secret, "");
    }

    /// 反向对照：坏值必须报错，不能悄悄回落到默认配置 —— 那会让提权实例用一套没人写的选项起内核。
    #[test]
    fn garbage_payload_is_rejected_not_defaulted() {
        let error = decode_elevated_proxy_config("not-base64-!!!").expect_err("这种输入必须失败");
        assert!(
            error.to_string().contains("提权代理配置"),
            "报的是另一件事：{error}"
        );
        assert!(
            decode_elevated_proxy_config("bm90LWEtY29uZmln")
                .err()
                .is_some(),
            "能 base64 解码但不是 JSON 时也必须失败"
        );
    }
}
