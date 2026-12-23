#[allow(unused_imports)]
use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::sync::Arc;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

pub mod terminal;

#[cfg(windows)]
const INTERNET_SETTINGS_KEY: &str =
    r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SystemProxySnapshot {
    pub enabled: bool,
    pub server: Option<String>,
    pub override_list: Option<String>,
}

pub trait SystemProxyControl: Send + Sync {
    /// 这个平台到底有没有"系统代理"这个可写的位置。Windows 有（WinINET 注册表），
    /// Linux/macOS 没有全局的那一格。
    ///
    /// 单独问一句而不是让 `enable` 报错再猜：代理启动那条路在内核**已经起来之后**才写
    /// 系统代理，写不进去不能等于启动失败 —— 否则 Linux 上内核明明在跑、界面却说失败。
    fn supported(&self) -> bool {
        system_proxy_supported_on_this_platform()
    }

    fn capture(&self) -> Result<SystemProxySnapshot>;
    fn enable(&self, server: &str) -> Result<()>;
    fn enable_with_bypass(&self, server: &str, bypass: &[String]) -> Result<()> {
        let _ = bypass;
        self.enable(server)
    }
    fn enable_for_snapshot(&self, server: &str, _snapshot: &SystemProxySnapshot) -> Result<()> {
        self.enable(server)
    }
    fn enable_for_snapshot_with_bypass(
        &self,
        server: &str,
        snapshot: &SystemProxySnapshot,
        bypass: &[String],
    ) -> Result<()> {
        let _ = bypass;
        self.enable_for_snapshot(server, snapshot)
    }
    fn restore(&self, snapshot: &SystemProxySnapshot) -> Result<()>;
}

/// 唯一一份"本平台能不能写系统代理"的判据，启动流程与界面共用。
pub fn system_proxy_supported_on_this_platform() -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    {
        true
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        gsettings_available()
    }
}

#[derive(Debug, Default)]
pub struct PlatformSystemProxy;

pub fn platform_system_proxy() -> Arc<dyn SystemProxyControl> {
    Arc::new(PlatformSystemProxy)
}

#[cfg(windows)]
impl SystemProxyControl for PlatformSystemProxy {
    fn capture(&self) -> Result<SystemProxySnapshot> {
        let enabled = query_reg_value("ProxyEnable")
            .and_then(|value| parse_dword(&value))
            .unwrap_or(false);
        Ok(SystemProxySnapshot {
            enabled,
            server: query_reg_value("ProxyServer"),
            override_list: query_reg_value("ProxyOverride"),
        })
    }

    fn enable(&self, server: &str) -> Result<()> {
        self.enable_with_bypass(server, &[])
    }

    fn enable_with_bypass(&self, server: &str, bypass: &[String]) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        let _ = delete_reg_value("AutoConfigURL");
        set_reg_string("ProxyServer", server)?;
        let mut applied_override: Option<String> = None;
        if !bypass.is_empty() {
            let override_value = format_windows_proxy_override(bypass);
            if !override_value.is_empty() {
                set_reg_string("ProxyOverride", &override_value)?;
                applied_override = Some(override_value);
            }
        }
        set_reg_dword("ProxyEnable", 1)?;
        let _ = clean_connections_pac_in_registry(Some(server), applied_override.as_deref(), true);
        notify_proxy_change()
    }

    fn restore(&self, snapshot: &SystemProxySnapshot) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        match &snapshot.server {
            Some(server) => set_reg_string("ProxyServer", server)?,
            None => delete_reg_value("ProxyServer")?,
        }
        match &snapshot.override_list {
            Some(value) => set_reg_string("ProxyOverride", value)?,
            None => delete_reg_value("ProxyOverride")?,
        }
        set_reg_dword("ProxyEnable", u32::from(snapshot.enabled))?;
        let _ = clean_connections_pac_in_registry(
            snapshot.server.as_deref(),
            snapshot.override_list.as_deref(),
            snapshot.enabled,
        );
        notify_proxy_change()
    }
}

#[cfg(target_os = "macos")]
impl SystemProxyControl for PlatformSystemProxy {
    fn capture(&self) -> Result<SystemProxySnapshot> {
        macos_proxy::capture(&mut macos_proxy::SystemCommands)
    }

    fn enable(&self, server: &str) -> Result<()> {
        self.enable_with_bypass(server, &[])
    }

    fn enable_with_bypass(&self, server: &str, bypass: &[String]) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        let mut commands = macos_proxy::SystemCommands;
        let service = macos_proxy::primary_service(&mut commands)?;
        macos_proxy::enable_with_bypass(&mut commands, &service, server, bypass)
    }

    fn enable_for_snapshot(&self, server: &str, snapshot: &SystemProxySnapshot) -> Result<()> {
        self.enable_for_snapshot_with_bypass(server, snapshot, &[])
    }

    fn enable_for_snapshot_with_bypass(
        &self,
        server: &str,
        snapshot: &SystemProxySnapshot,
        bypass: &[String],
    ) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        macos_proxy::enable_for_snapshot_with_bypass(
            &mut macos_proxy::SystemCommands,
            server,
            snapshot,
            bypass,
        )
    }

    fn restore(&self, snapshot: &SystemProxySnapshot) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        macos_proxy::restore(&mut macos_proxy::SystemCommands, snapshot)
    }
}

#[cfg(all(not(windows), not(target_os = "macos")))]
fn gsettings_available() -> bool {
    let Ok(output) = Command::new("gsettings")
        .args(["get", "org.gnome.system.proxy", "mode"])
        .output()
    else {
        return false;
    };
    output.status.success()
}

#[cfg(all(not(windows), not(target_os = "macos")))]
impl SystemProxyControl for PlatformSystemProxy {
    fn capture(&self) -> Result<SystemProxySnapshot> {
        if !gsettings_available() {
            return Err(anyhow!(
                "当前桌面环境缺少 gsettings 工具，无法自动配置系统代理"
            ));
        }
        let output = Command::new("gsettings")
            .args(["get", "org.gnome.system.proxy", "mode"])
            .output()?;
        let mode_raw = String::from_utf8_lossy(&output.stdout);
        let mode = mode_raw.trim().trim_matches('\'').to_string();
        let enabled = mode != "none";

        let ignore_hosts = Command::new("gsettings")
            .args(["get", "org.gnome.system.proxy", "ignore-hosts"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| s.starts_with('[') || s.starts_with("@as "));

        Ok(SystemProxySnapshot {
            enabled,
            server: Some(mode), // 使用 server 字段记录原有的 mode ('none', 'manual', 'auto')
            override_list: ignore_hosts,
        })
    }

    fn enable(&self, server: &str) -> Result<()> {
        self.enable_with_bypass(server, &[])
    }

    fn enable_with_bypass(&self, server: &str, bypass: &[String]) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        if !gsettings_available() {
            return Err(anyhow!(
                "当前桌面环境未安装 gsettings，请手动为应用程序设置代理 127.0.0.1:9980"
            ));
        }
        let (host, port) = parse_host_port(server)?;

        let host_arg = format!("'{host}'");
        let port_arg = port.to_string();

        let run_gsettings = |args: &[&str]| -> Result<()> {
            let output = Command::new("gsettings")
                .args(args)
                .output()
                .with_context(|| format!("调用 gsettings {:?} 失败", args))?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                return Err(anyhow!(
                    "gsettings {:?} 返回失败（退出码 {:?}）{}",
                    args,
                    output.status.code(),
                    if stderr.is_empty() {
                        String::new()
                    } else {
                        format!(": {stderr}")
                    }
                ));
            }
            Ok(())
        };

        run_gsettings(&["set", "org.gnome.system.proxy.http", "host", &host_arg])?;
        run_gsettings(&["set", "org.gnome.system.proxy.http", "port", &port_arg])?;
        run_gsettings(&["set", "org.gnome.system.proxy.https", "host", &host_arg])?;
        run_gsettings(&["set", "org.gnome.system.proxy.https", "port", &port_arg])?;
        run_gsettings(&["set", "org.gnome.system.proxy.socks", "host", &host_arg])?;
        run_gsettings(&["set", "org.gnome.system.proxy.socks", "port", &port_arg])?;
        if !bypass.is_empty() {
            let quoted: Vec<String> = bypass
                .iter()
                .map(|item| {
                    let escaped = item.replace('\\', "\\\\").replace('\'', "\\'");
                    format!("'{escaped}'")
                })
                .collect();
            let list_arg = format!("[{}]", quoted.join(", "));
            run_gsettings(&["set", "org.gnome.system.proxy", "ignore-hosts", &list_arg])?;
        }

        run_gsettings(&["set", "org.gnome.system.proxy", "mode", "'manual'"])?;

        tracing::info!(host = %host, port = port, "已成功通过 GSettings 启用 Linux 桌面系统代理");
        Ok(())
    }

    fn restore(&self, snapshot: &SystemProxySnapshot) -> Result<()> {
        if crate::diag::enabled() {
            return Err(anyhow!(crate::diag::BLOCKED));
        }
        if !gsettings_available() {
            return Ok(());
        }

        let original_mode = snapshot.server.as_deref().unwrap_or("none");
        let mode_arg = format!("'{original_mode}'");

        if let Some(ref original_ignore) = snapshot.override_list {
            let trimmed = original_ignore.trim_start();
            if trimmed.starts_with('[') || trimmed.starts_with("@as ") {
                let _ = Command::new("gsettings")
                    .args([
                        "set",
                        "org.gnome.system.proxy",
                        "ignore-hosts",
                        original_ignore,
                    ])
                    .output();
            }
        }

        let status = Command::new("gsettings")
            .args(["set", "org.gnome.system.proxy", "mode", &mode_arg])
            .status()?;

        if !status.success() {
            let _ = Command::new("gsettings")
                .args(["set", "org.gnome.system.proxy", "mode", "'none'"])
                .output();
        }

        tracing::info!(mode = %original_mode, "已成功通过 GSettings 恢复 Linux 桌面系统代理模式");
        Ok(())
    }
}

#[allow(dead_code)]
fn format_windows_proxy_override(bypass: &[String]) -> String {
    let mut parts: Vec<String> = bypass
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if !parts.iter().any(|s| s.eq_ignore_ascii_case("<local>")) {
        parts.push("<local>".into());
    }
    parts.join(";")
}

#[allow(dead_code)]
fn parse_host_port(server: &str) -> Result<(String, u16)> {
    let clean = server
        .trim_start_matches("http://")
        .trim_start_matches("https://");
    if let Some((host, port_str)) = clean.rsplit_once(':') {
        let port: u16 = port_str.parse().map_err(|e| anyhow!("无效端口: {e}"))?;
        Ok((host.to_string(), port))
    } else {
        Err(anyhow!("代理地址缺少端口: {server}"))
    }
}

/// Platform metadata is handled before the manager's legacy flat-address check.
/// A self-reference in HTTP must not discard a different HTTPS proxy or service.
pub(crate) fn sanitize_platform_snapshot(
    snapshot: &SystemProxySnapshot,
    server: &str,
) -> Option<SystemProxySnapshot> {
    #[cfg(any(target_os = "macos", test))]
    {
        macos_proxy::sanitize(snapshot, server)
    }
    #[cfg(not(any(target_os = "macos", test)))]
    {
        let _ = (snapshot, server);
        None
    }
}

#[cfg(any(target_os = "macos", test))]
mod macos_proxy {
    use super::*;

    const METADATA_PREFIX: &str = "vproxy:macos-system-proxy:";
    const METADATA_V1: &str = "vproxy:macos-system-proxy:v1:";
    const NETWORKSETUP: &str = "/usr/sbin/networksetup";
    const ROUTE: &str = "/sbin/route";

    #[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
    struct Endpoint {
        enabled: bool,
        host: String,
        port: u16,
    }

    #[derive(Clone, Debug, Serialize, Deserialize)]
    struct SavedProxy {
        service: String,
        http: Endpoint,
        https: Endpoint,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        socks: Option<Endpoint>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bypass_domains: Option<Vec<String>>,
    }

    pub(super) trait Commands {
        fn output(&mut self, program: &str, args: &[&str])
            -> std::io::Result<std::process::Output>;

        fn run_privileged_batch(&mut self, _invocations: &[Vec<String>]) -> Result<()> {
            Err(anyhow!("当前环境不支持通过管理员授权执行 networksetup"))
        }
    }

    #[cfg(target_os = "macos")]
    pub(super) struct SystemCommands;

    #[cfg(target_os = "macos")]
    impl Commands for SystemCommands {
        fn output(
            &mut self,
            program: &str,
            args: &[&str],
        ) -> std::io::Result<std::process::Output> {
            Command::new(program).args(args).output()
        }

        fn run_privileged_batch(&mut self, invocations: &[Vec<String>]) -> Result<()> {
            let script = build_privileged_shell_script(NETWORKSETUP, invocations)?;
            let apple = format!(
                "do shell script {} with administrator privileges with prompt {}",
                apple_quote(&script),
                apple_quote("VProxy 需要管理员权限以设置或恢复 macOS 系统代理。")
            );
            let output = Command::new("/usr/bin/osascript")
                .args(["-e", &apple])
                .output()
                .map_err(|error| anyhow!("调用 osascript 提权设置系统代理失败: {error}"))?;
            if !output.status.success() {
                let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
                let detail = if detail.is_empty() {
                    String::from_utf8_lossy(&output.stdout).trim().to_string()
                } else {
                    detail
                };
                return Err(anyhow!("管理员授权修改系统代理失败: {detail}"));
            }
            Ok(())
        }
    }

    fn shell_quote(arg: &str) -> String {
        format!("'{}'", arg.replace('\'', "'\"'\"'"))
    }

    fn apple_quote(value: &str) -> String {
        format!(
            "\"{}\"",
            value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', " ")
        )
    }

    fn build_privileged_shell_script(program: &str, invocations: &[Vec<String>]) -> Result<String> {
        if invocations.is_empty() {
            return Err(anyhow!("没有需要执行的系统代理命令"));
        }
        let commands = invocations
            .iter()
            .map(|args| {
                std::iter::once(shell_quote(program))
                    .chain(args.iter().map(|arg| shell_quote(arg)))
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect::<Vec<_>>()
            .join(" && ");
        Ok(commands)
    }

    fn is_admin_privilege_error(message: &str) -> bool {
        let lower = message.to_ascii_lowercase();
        lower.contains("requires admin privileges")
            || lower.contains("exit status: 14")
            || lower.contains("command requires admin")
    }

    fn parse_bypass_domains(text: &str) -> Vec<String> {
        let trimmed = text.trim();
        if trimmed.is_empty()
            || trimmed
                .to_ascii_lowercase()
                .starts_with("there aren't any bypass domains")
        {
            return Vec::new();
        }
        trimmed
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect()
    }

    fn checked(commands: &mut impl Commands, program: &str, args: &[&str]) -> Result<String> {
        let action = args.first().copied().unwrap_or("");
        let output = commands
            .output(program, args)
            .map_err(|error| anyhow!("执行 {program} {action} 失败: {error}"))?;
        let text = String::from_utf8(output.stdout)
            .map_err(|_| anyhow!("{program} {action} 返回了无效文本"))?;
        let error_text = text.trim_start();
        if !output.status.success()
            || error_text.starts_with("** Error:")
            || error_text.starts_with("Error:")
            || error_text.starts_with("An error occurred")
        {
            let detail = String::from_utf8_lossy(&output.stderr);
            let detail = if detail.trim().is_empty() {
                text.trim()
            } else {
                detail.trim()
            };
            return Err(anyhow!(
                "{program} {action} 失败 ({}): {}",
                output.status,
                detail.chars().take(300).collect::<String>()
            ));
        }
        Ok(text)
    }

    pub(super) fn primary_service(commands: &mut impl Commands) -> Result<String> {
        let route = checked(commands, ROUTE, &["-n", "get", "default"])?;
        let interface = route
            .lines()
            .find_map(|line| line.trim().strip_prefix("interface:"))
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| anyhow!("无法识别默认网络接口，未修改系统代理"))?;
        let order = checked(commands, NETWORKSETUP, &["-listnetworkserviceorder"])?;
        let mut service = None;
        for line in order.lines().map(str::trim) {
            if let Some((_, device)) = line.split_once("Device:") {
                if device.trim().trim_end_matches(')').trim() == interface {
                    return service.ok_or_else(|| anyhow!("默认接口缺少网络服务名称"));
                }
            } else if let Some(rest) = line.strip_prefix('(') {
                if let Some((index, name)) = rest.split_once(')') {
                    service = index
                        .parse::<usize>()
                        .ok()
                        .map(|_| name.trim().to_string())
                        .filter(|value| !value.is_empty());
                }
            }
        }
        let is_utun = interface.to_ascii_lowercase().starts_with("utun");
        if is_utun {
            return Err(anyhow!(
                "无法将默认接口 {interface} 对应到网络服务，未修改系统代理（检测到其他 VPN/TUN 正在接管路由，请先关闭后重试，或直接使用 VProxy TUN 模式）"
            ));
        }
        Err(anyhow!(
            "无法将默认接口 {interface} 对应到网络服务，未修改系统代理"
        ))
    }

    fn endpoint(text: &str) -> Result<Endpoint> {
        let field = |name: &str| {
            text.lines()
                .find_map(|line| line.strip_prefix(name))
                .map(str::trim)
        };
        let enabled = match field("Enabled:") {
            Some("Yes") => true,
            Some("No") => false,
            _ => return Err(anyhow!("系统代理输出缺少有效的 Enabled 字段")),
        };
        let host = field("Server:")
            .ok_or_else(|| anyhow!("系统代理输出缺少 Server 字段"))?
            .to_string();
        let port = field("Port:")
            .ok_or_else(|| anyhow!("系统代理输出缺少 Port 字段"))?
            .parse::<u16>()
            .map_err(|_| anyhow!("系统代理输出端口无效"))?;
        let endpoint = Endpoint {
            enabled,
            host,
            port,
        };
        validate_endpoint(&endpoint)?;
        Ok(endpoint)
    }

    fn validate_endpoint(endpoint: &Endpoint) -> Result<()> {
        if endpoint.enabled && (endpoint.host.is_empty() || endpoint.port == 0) {
            return Err(anyhow!("已启用的系统代理缺少有效地址或端口"));
        }
        Ok(())
    }

    fn address(endpoint: &Endpoint) -> String {
        let host = if endpoint.host.contains(':') && !endpoint.host.starts_with('[') {
            format!("[{}]", endpoint.host)
        } else {
            endpoint.host.clone()
        };
        format!("{host}:{}", endpoint.port)
    }

    fn encode(saved: &SavedProxy) -> Result<SystemProxySnapshot> {
        let mut pairs = Vec::new();
        for (endpoint, scheme) in [(&saved.http, "http"), (&saved.https, "https")] {
            if endpoint.enabled {
                pairs.push(format!("{scheme}={}", address(endpoint)));
            }
        }
        if let Some(ref socks) = saved.socks {
            if socks.enabled {
                pairs.push(format!("socks={}", address(socks)));
            }
        }
        let server = pairs.join(";");
        let enabled = saved.http.enabled
            || saved.https.enabled
            || saved.socks.as_ref().is_some_and(|s| s.enabled);
        Ok(SystemProxySnapshot {
            enabled,
            server: (!server.is_empty()).then_some(server),
            override_list: Some(format!("{METADATA_V1}{}", serde_json::to_string(saved)?)),
        })
    }

    fn decode(snapshot: &SystemProxySnapshot) -> Result<Option<SavedProxy>> {
        let Some(metadata) = snapshot.override_list.as_deref() else {
            return Ok(None);
        };
        let Some(json) = metadata.strip_prefix(METADATA_V1) else {
            if metadata.starts_with(METADATA_PREFIX) {
                return Err(anyhow!("不支持的 macOS 系统代理快照版本"));
            }
            return Ok(None);
        };
        let saved: SavedProxy = serde_json::from_str(json)
            .map_err(|error| anyhow!("macOS 系统代理快照损坏: {error}"))?;
        if saved.service.is_empty() {
            return Err(anyhow!("macOS 系统代理快照缺少原网络服务"));
        }
        validate_endpoint(&saved.http)?;
        validate_endpoint(&saved.https)?;
        if let Some(ref socks) = saved.socks {
            validate_endpoint(socks)?;
        }
        Ok(Some(saved))
    }

    pub(super) fn capture(commands: &mut impl Commands) -> Result<SystemProxySnapshot> {
        let service = primary_service(commands)?;
        let http = endpoint(&checked(
            commands,
            NETWORKSETUP,
            &["-getwebproxy", &service],
        )?)?;
        let https = endpoint(&checked(
            commands,
            NETWORKSETUP,
            &["-getsecurewebproxy", &service],
        )?)?;
        let socks = checked(
            commands,
            NETWORKSETUP,
            &["-getsocksfirewallproxy", &service],
        )
        .ok()
        .and_then(|out| endpoint(&out).ok());
        let bypass_domains = checked(
            commands,
            NETWORKSETUP,
            &["-getproxybypassdomains", &service],
        )
        .ok()
        .map(|text| parse_bypass_domains(&text));
        encode(&SavedProxy {
            service,
            http,
            https,
            socks,
            bypass_domains,
        })
    }

    #[allow(dead_code)]
    pub(super) fn enable(commands: &mut impl Commands, service: &str, server: &str) -> Result<()> {
        enable_with_bypass(commands, service, server, &[])
    }

    pub(super) fn enable_with_bypass(
        commands: &mut impl Commands,
        service: &str,
        server: &str,
        bypass: &[String],
    ) -> Result<()> {
        let (host, port) = parse_host_port(server)?;
        if host.is_empty() || port == 0 {
            return Err(anyhow!("系统代理地址或端口无效"));
        }
        let port = port.to_string();
        let mut invocations: Vec<Vec<String>> = vec![
            vec![
                "-setwebproxy".into(),
                service.into(),
                host.clone(),
                port.clone(),
            ],
            vec![
                "-setsecurewebproxy".into(),
                service.into(),
                host.clone(),
                port.clone(),
            ],
            vec!["-setsocksfirewallproxy".into(), service.into(), host, port],
            vec!["-setwebproxystate".into(), service.into(), "on".into()],
            vec![
                "-setsecurewebproxystate".into(),
                service.into(),
                "on".into(),
            ],
            vec![
                "-setsocksfirewallproxystate".into(),
                service.into(),
                "on".into(),
            ],
        ];
        if !bypass.is_empty() {
            let mut args = vec!["-setproxybypassdomains".to_string(), service.to_string()];
            args.extend(
                bypass
                    .iter()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty()),
            );
            if args.len() > 2 {
                invocations.push(args);
            }
        }
        for args in &invocations {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Err(err) = checked(commands, NETWORKSETUP, &refs) {
                if is_admin_privilege_error(&err.to_string()) {
                    return commands.run_privileged_batch(&invocations);
                }
                return Err(err);
            }
        }
        Ok(())
    }

    #[allow(dead_code)]
    pub(super) fn enable_for_snapshot(
        commands: &mut impl Commands,
        server: &str,
        snapshot: &SystemProxySnapshot,
    ) -> Result<()> {
        enable_for_snapshot_with_bypass(commands, server, snapshot, &[])
    }

    pub(super) fn enable_for_snapshot_with_bypass(
        commands: &mut impl Commands,
        server: &str,
        snapshot: &SystemProxySnapshot,
        bypass: &[String],
    ) -> Result<()> {
        let saved =
            decode(snapshot)?.ok_or_else(|| anyhow!("系统代理快照缺少原网络服务，未修改设置"))?;
        enable_with_bypass(commands, &saved.service, server, bypass)
    }

    fn build_endpoint_restore_invocations(
        service: &str,
        endpoint: &Endpoint,
        set_option: &str,
        state_option: &str,
        restore_address: bool,
    ) -> Vec<Vec<String>> {
        let mut cmds = Vec::new();
        if restore_address && !endpoint.host.is_empty() && endpoint.port > 0 {
            cmds.push(vec![
                set_option.to_string(),
                service.to_string(),
                endpoint.host.clone(),
                endpoint.port.to_string(),
            ]);
        }
        cmds.push(vec![
            state_option.to_string(),
            service.to_string(),
            if endpoint.enabled { "on" } else { "off" }.to_string(),
        ]);
        cmds
    }

    fn current_matches_saved(commands: &mut impl Commands, saved: &SavedProxy) -> bool {
        let Ok(http_out) = checked(commands, NETWORKSETUP, &["-getwebproxy", &saved.service])
        else {
            return false;
        };
        let Ok(http_cur) = endpoint(&http_out) else {
            return false;
        };
        let Ok(https_out) = checked(
            commands,
            NETWORKSETUP,
            &["-getsecurewebproxy", &saved.service],
        ) else {
            return false;
        };
        let Ok(https_cur) = endpoint(&https_out) else {
            return false;
        };
        if http_cur != saved.http || https_cur != saved.https {
            return false;
        }
        if let Some(ref expected_socks) = saved.socks {
            let Ok(socks_out) = checked(
                commands,
                NETWORKSETUP,
                &["-getsocksfirewallproxy", &saved.service],
            ) else {
                return false;
            };
            let Ok(socks_cur) = endpoint(&socks_out) else {
                return false;
            };
            if socks_cur != *expected_socks {
                return false;
            }
        }
        if let Some(ref expected_bypass) = saved.bypass_domains {
            let Ok(bypass_out) = checked(
                commands,
                NETWORKSETUP,
                &["-getproxybypassdomains", &saved.service],
            ) else {
                return false;
            };
            if &parse_bypass_domains(&bypass_out) != expected_bypass {
                return false;
            }
        }
        true
    }

    pub(super) fn restore(
        commands: &mut impl Commands,
        snapshot: &SystemProxySnapshot,
    ) -> Result<()> {
        let decoded = decode(snapshot)?;
        let (saved, restore_address) = if let Some(saved) = decoded {
            (saved, true)
        } else {
            // Older in-memory snapshots have no service or separate HTTPS state.
            // Never turn them into a successful "off" when their address is lost.
            let endpoint = if snapshot.enabled {
                let server = snapshot
                    .server
                    .as_deref()
                    .ok_or_else(|| anyhow!("旧系统代理快照缺少地址，无法安全恢复"))?;
                let (host, port) = parse_host_port(server)?;
                let endpoint = Endpoint {
                    enabled: true,
                    host,
                    port,
                };
                validate_endpoint(&endpoint)?;
                endpoint
            } else {
                Endpoint {
                    enabled: false,
                    host: String::new(),
                    port: 0,
                }
            };
            (
                SavedProxy {
                    service: primary_service(commands)?,
                    http: endpoint.clone(),
                    https: endpoint.clone(),
                    socks: Some(endpoint),
                    bypass_domains: None,
                },
                snapshot.enabled,
            )
        };
        let mut all_invocations = Vec::new();
        for (ep, set, state) in [
            (&saved.http, "-setwebproxy", "-setwebproxystate"),
            (
                &saved.https,
                "-setsecurewebproxy",
                "-setsecurewebproxystate",
            ),
        ] {
            all_invocations.extend(build_endpoint_restore_invocations(
                &saved.service,
                ep,
                set,
                state,
                restore_address,
            ));
        }
        if let Some(ref socks) = saved.socks {
            all_invocations.extend(build_endpoint_restore_invocations(
                &saved.service,
                socks,
                "-setsocksfirewallproxy",
                "-setsocksfirewallproxystate",
                restore_address,
            ));
        }
        if let Some(ref domains) = saved.bypass_domains {
            let mut args = vec!["-setproxybypassdomains".to_string(), saved.service.clone()];
            if domains.is_empty() {
                args.push("Empty".to_string());
            } else {
                args.extend(domains.iter().cloned());
            }
            all_invocations.push(args);
        }

        let mut errors = Vec::new();
        let mut saw_priv_error = false;
        for args in &all_invocations {
            let refs: Vec<&str> = args.iter().map(String::as_str).collect();
            if let Err(error) = checked(commands, NETWORKSETUP, &refs) {
                let msg = error.to_string();
                if is_admin_privilege_error(&msg) {
                    saw_priv_error = true;
                }
                errors.push(msg);
            }
        }
        if saw_priv_error {
            // 若权限受阻（如 enable 首步提权取消前尚未写入），只读查询当前是否已与快照一致；
            // 一致则直接视为已恢复，绝不弹出第二次授权框！
            if current_matches_saved(commands, &saved) {
                return Ok(());
            }
            return commands.run_privileged_batch(&all_invocations);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(anyhow!(errors.join("；")))
        }
    }

    pub(super) fn sanitize(
        snapshot: &SystemProxySnapshot,
        server: &str,
    ) -> Option<SystemProxySnapshot> {
        let mut saved = decode(snapshot).ok()??;
        let (host, port) = parse_host_port(server).ok()?;
        let clear_if_ours = |endpoint: &mut Endpoint| {
            if endpoint.enabled && endpoint.host == host && endpoint.port == port {
                endpoint.enabled = false;
            }
        };
        clear_if_ours(&mut saved.http);
        clear_if_ours(&mut saved.https);
        if let Some(ref mut socks) = saved.socks {
            clear_if_ours(socks);
        }
        encode(&saved).ok()
    }

    pub(super) fn drift(snapshot: &SystemProxySnapshot, server: &str) -> Option<Drift> {
        let saved = decode(snapshot).ok()??;
        let socks_enabled = saved.socks.as_ref().is_some_and(|s| s.enabled);
        if !saved.http.enabled && !saved.https.enabled && !socks_enabled {
            return Some(Drift::Disabled);
        }
        let matches = |endpoint: &Endpoint| endpoint.enabled && address(endpoint) == server;
        let socks_matches = saved.socks.as_ref().is_none_or(matches);
        Some(
            if matches(&saved.http) && matches(&saved.https) && socks_matches {
                Drift::InSync
            } else {
                Drift::OtherServer {
                    expected: server.to_string(),
                    found: snapshot.server.clone(),
                }
            },
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::collections::VecDeque;

        #[derive(Default)]
        struct MockCommands {
            calls: Vec<(String, Vec<String>)>,
            replies: VecDeque<std::io::Result<std::process::Output>>,
            privileged_batches: Vec<Vec<Vec<String>>>,
            privileged_fail: bool,
        }

        fn output(code: i32, text: &str) -> std::io::Result<std::process::Output> {
            #[cfg(unix)]
            use std::os::unix::process::ExitStatusExt;
            #[cfg(windows)]
            use std::os::windows::process::ExitStatusExt;
            #[cfg(unix)]
            let status = std::process::ExitStatus::from_raw(code << 8);
            #[cfg(windows)]
            let status = std::process::ExitStatus::from_raw(code as u32);
            Ok(std::process::Output {
                status,
                stdout: text.as_bytes().to_vec(),
                stderr: vec![],
            })
        }

        impl Commands for MockCommands {
            fn output(
                &mut self,
                program: &str,
                args: &[&str],
            ) -> std::io::Result<std::process::Output> {
                self.calls.push((
                    program.into(),
                    args.iter().map(|arg| (*arg).into()).collect(),
                ));
                self.replies
                    .pop_front()
                    .expect("unexpected command (no real commands are allowed)")
            }

            fn run_privileged_batch(&mut self, invocations: &[Vec<String>]) -> Result<()> {
                self.privileged_batches.push(invocations.to_vec());
                if self.privileged_fail {
                    Err(anyhow!("mock privileged cancel"))
                } else {
                    Ok(())
                }
            }
        }

        fn saved() -> SavedProxy {
            SavedProxy {
                service: "Original Wi-Fi".into(),
                http: Endpoint {
                    enabled: true,
                    host: "127.0.0.1".into(),
                    port: 7890,
                },
                https: Endpoint {
                    enabled: false,
                    host: "proxy.example".into(),
                    port: 8443,
                },
                socks: Some(Endpoint {
                    enabled: false,
                    host: String::new(),
                    port: 0,
                }),
                bypass_domains: None,
            }
        }

        fn successful_commands(count: usize) -> MockCommands {
            MockCommands {
                replies: (0..count).map(|_| output(0, "")).collect(),
                ..MockCommands::default()
            }
        }

        #[test]
        fn captures_and_restores_each_protocol_port_and_original_service() {
            let mut commands = MockCommands { replies: [
                output(0, "  interface: en0\n"),
                output(0, "(1) Original Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n(2) Ethernet\n(Hardware Port: Ethernet, Device: en1)\n"),
                output(0, "Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\nAuthenticated Proxy Enabled: 0\n"),
                output(0, "Enabled: No\nServer: proxy.example\nPort: 8443\nAuthenticated Proxy Enabled: 0\n"),
                output(0, "Enabled: No\nServer: socks.example\nPort: 1080\nAuthenticated Proxy Enabled: 0\n"),
                output(0, "*.local\n192.168.0.0/16\n"),
            ].into(), ..MockCommands::default() };
            let snapshot = capture(&mut commands).unwrap();
            assert_eq!(snapshot.server.as_deref(), Some("http=127.0.0.1:7890"));
            let decoded = decode(&snapshot).unwrap().unwrap();
            assert_eq!(decoded.service, "Original Wi-Fi");
            assert_eq!(decoded.http.port, 7890);
            assert_eq!(decoded.https.port, 8443);
            assert!(!decoded.https.enabled);
            assert_eq!(
                decoded.socks,
                Some(Endpoint {
                    enabled: false,
                    host: "socks.example".into(),
                    port: 1080,
                })
            );
            assert_eq!(
                decoded.bypass_domains,
                Some(vec!["*.local".to_string(), "192.168.0.0/16".to_string()])
            );

            // There are no route replies: changing the primary interface after
            // capture must not cause restore to choose the new service.
            let mut commands = successful_commands(7);
            restore(&mut commands, &snapshot).unwrap();
            assert_eq!(
                commands
                    .calls
                    .iter()
                    .map(|(_, args)| args.clone())
                    .collect::<Vec<_>>(),
                vec![
                    vec!["-setwebproxy", "Original Wi-Fi", "127.0.0.1", "7890"],
                    vec!["-setwebproxystate", "Original Wi-Fi", "on"],
                    vec![
                        "-setsecurewebproxy",
                        "Original Wi-Fi",
                        "proxy.example",
                        "8443"
                    ],
                    vec!["-setsecurewebproxystate", "Original Wi-Fi", "off"],
                    vec![
                        "-setsocksfirewallproxy",
                        "Original Wi-Fi",
                        "socks.example",
                        "1080"
                    ],
                    vec!["-setsocksfirewallproxystate", "Original Wi-Fi", "off"],
                    vec![
                        "-setproxybypassdomains",
                        "Original Wi-Fi",
                        "*.local",
                        "192.168.0.0/16"
                    ],
                ]
            );
        }

        #[test]
        fn enable_uses_the_captured_service_without_reselecting_it() {
            let snapshot = encode(&saved()).unwrap();
            let mut commands = successful_commands(6);
            enable_for_snapshot(&mut commands, "127.0.0.1:9980", &snapshot).unwrap();
            assert!(commands
                .calls
                .iter()
                .all(|(program, args)| program == NETWORKSETUP && args[1] == "Original Wi-Fi"));
            assert_eq!(
                commands.calls[0].1,
                ["-setwebproxy", "Original Wi-Fi", "127.0.0.1", "9980"]
            );
            assert_eq!(
                commands.calls[2].1,
                [
                    "-setsocksfirewallproxy",
                    "Original Wi-Fi",
                    "127.0.0.1",
                    "9980"
                ]
            );
        }

        #[test]
        fn unknown_primary_interface_is_an_error_without_wifi_fallback() {
            let mut commands = MockCommands {
                replies: [
                    output(0, "interface: utun99\n"),
                    output(0, "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n"),
                ]
                .into(),
                ..MockCommands::default()
            };
            assert!(capture(&mut commands)
                .unwrap_err()
                .to_string()
                .contains("无法将默认接口"));
            assert_eq!(commands.calls.len(), 2);
        }

        #[test]
        fn failed_capture_or_missing_port_never_becomes_a_valid_snapshot() {
            let mut commands = MockCommands {
                replies: [output(5, "permission denied")].into(),
                ..MockCommands::default()
            };
            assert!(capture(&mut commands).is_err());
            assert_eq!(commands.calls.len(), 1);
            assert!(endpoint("Enabled: Yes\nServer: 127.0.0.1\n").is_err());
            assert!(endpoint("Enabled: Yes\nServer: 127.0.0.1\nPort: invalid\n").is_err());
        }

        #[test]
        fn enable_propagates_nonzero_status_and_spawn_failure() {
            let mut commands = MockCommands {
                replies: [output(10, "not authorized")].into(),
                ..MockCommands::default()
            };
            assert!(enable(&mut commands, "Wi-Fi", "127.0.0.1:9980")
                .unwrap_err()
                .to_string()
                .contains("not authorized"));
            assert_eq!(commands.calls.len(), 1);
            let mut commands = MockCommands {
                replies: [Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "mock permission",
                ))]
                .into(),
                ..MockCommands::default()
            };
            assert!(enable(&mut commands, "Wi-Fi", "127.0.0.1:9980")
                .unwrap_err()
                .to_string()
                .contains("mock permission"));
        }

        #[test]
        fn restore_reports_errors_and_still_attempts_both_original_protocols() {
            let snapshot = encode(&saved()).unwrap();
            let mut commands = successful_commands(5);
            commands.replies[0] = output(10, "mock restore rejected");
            assert!(restore(&mut commands, &snapshot)
                .unwrap_err()
                .to_string()
                .contains("mock restore rejected"));
            assert_eq!(commands.calls.len(), 5);
            assert_eq!(
                commands.calls[3].1,
                ["-setsecurewebproxystate", "Original Wi-Fi", "off"]
            );
            assert_eq!(
                commands.calls[4].1,
                ["-setsocksfirewallproxystate", "Original Wi-Fi", "off"]
            );
        }

        #[test]
        fn empty_disabled_endpoint_only_restores_its_off_switch() {
            let mut original = saved();
            original.http = Endpoint {
                enabled: false,
                host: String::new(),
                port: 0,
            };
            original.https.enabled = true;
            let snapshot = encode(&original).unwrap();
            let mut commands = successful_commands(4);
            restore(&mut commands, &snapshot).unwrap();
            assert_eq!(
                commands
                    .calls
                    .iter()
                    .map(|(_, args)| args.clone())
                    .collect::<Vec<_>>(),
                vec![
                    vec!["-setwebproxystate", "Original Wi-Fi", "off"],
                    vec![
                        "-setsecurewebproxy",
                        "Original Wi-Fi",
                        "proxy.example",
                        "8443"
                    ],
                    vec!["-setsecurewebproxystate", "Original Wi-Fi", "on"],
                    vec!["-setsocksfirewallproxystate", "Original Wi-Fi", "off"],
                ]
            );
        }

        #[test]
        fn legacy_snapshot_without_port_is_an_error_without_disabling_anything() {
            let snapshot = SystemProxySnapshot {
                enabled: true,
                server: Some("127.0.0.1".into()),
                override_list: None,
            };
            let mut commands = MockCommands::default();
            assert!(restore(&mut commands, &snapshot)
                .unwrap_err()
                .to_string()
                .contains("缺少端口"));
            assert!(commands.calls.is_empty());
        }

        #[test]
        fn sanitizing_only_our_http_proxy_keeps_https_and_original_service() {
            let mut original = saved();
            original.http.port = 9980;
            original.https.enabled = true;
            let snapshot = encode(&original).unwrap();
            let sanitized = sanitize_platform_snapshot(&snapshot, "127.0.0.1:9980").unwrap();
            let decoded = decode(&sanitized).unwrap().unwrap();
            assert!(!decoded.http.enabled);
            assert!(decoded.https.enabled);
            assert_eq!(decoded.https.host, "proxy.example");
            assert_eq!(decoded.https.port, 8443);
            assert_eq!(decoded.service, original.service);
            assert_eq!(
                sanitized.server.as_deref(),
                Some("https=proxy.example:8443")
            );
        }

        #[test]
        fn partial_protocol_takeover_never_counts_as_in_sync() {
            let mut original = saved();
            original.https = Endpoint {
                enabled: true,
                host: "127.0.0.1".into(),
                port: 9980,
            };
            let snapshot = encode(&original).unwrap();
            assert!(matches!(
                classify_drift(&snapshot, "127.0.0.1:9980"),
                Drift::OtherServer { .. }
            ));
            original.http = original.https.clone();
            // SOCKS 尚未同步时也不应判成 InSync
            assert!(matches!(
                classify_drift(&encode(&original).unwrap(), "127.0.0.1:9980"),
                Drift::OtherServer { .. }
            ));
            original.socks = Some(original.https.clone());
            assert_eq!(
                classify_drift(&encode(&original).unwrap(), "127.0.0.1:9980"),
                Drift::InSync
            );
        }

        #[test]
        fn legacy_v1_snapshot_without_socks_decodes_and_restores_cleanly() {
            let v1_json = r#"{"service":"Wi-Fi","http":{"enabled":true,"host":"127.0.0.1","port":9980},"https":{"enabled":true,"host":"127.0.0.1","port":9980}}"#;
            let snapshot = SystemProxySnapshot {
                enabled: true,
                server: Some("http=127.0.0.1:9980;https=127.0.0.1:9980".into()),
                override_list: Some(format!("{METADATA_V1}{v1_json}")),
            };
            let decoded = decode(&snapshot).unwrap().unwrap();
            assert!(decoded.socks.is_none());
            assert_eq!(classify_drift(&snapshot, "127.0.0.1:9980"), Drift::InSync);

            let mut commands = successful_commands(4);
            restore(&mut commands, &snapshot).unwrap();
            assert_eq!(commands.calls.len(), 4);
        }

        #[test]
        fn unknown_metadata_version_does_not_fall_back_to_mutating_current_service() {
            let snapshot = SystemProxySnapshot {
                enabled: false,
                server: None,
                override_list: Some(format!("{METADATA_PREFIX}v99:{{}}")),
            };
            let mut commands = MockCommands::default();
            assert!(restore(&mut commands, &snapshot)
                .unwrap_err()
                .to_string()
                .contains("不支持"));
            assert!(commands.calls.is_empty());
        }

        #[test]
        fn enable_escalates_once_when_networksetup_requires_admin_privileges() {
            let mut commands = MockCommands {
                replies: [output(14, "** Error: Command requires admin privileges.")].into(),
                ..MockCommands::default()
            };
            let bypass = vec!["localhost".into(), "192.168.0.0/16".into()];
            enable_with_bypass(&mut commands, "Wi-Fi", "127.0.0.1:9980", &bypass).unwrap();
            assert_eq!(commands.privileged_batches.len(), 1);
            assert_eq!(commands.privileged_batches[0].len(), 7);
            assert_eq!(
                commands.privileged_batches[0][2],
                vec!["-setsocksfirewallproxy", "Wi-Fi", "127.0.0.1", "9980"]
            );
            assert_eq!(
                commands.privileged_batches[0][6],
                vec![
                    "-setproxybypassdomains",
                    "Wi-Fi",
                    "localhost",
                    "192.168.0.0/16"
                ]
            );
            let script =
                build_privileged_shell_script(NETWORKSETUP, &commands.privileged_batches[0])
                    .unwrap();
            assert!(script.contains("192.168.0.0/16"));
            assert!(script.contains("&&"));
            assert!(apple_quote(&script).starts_with('"'));
        }

        #[test]
        fn restore_skips_privileged_prompt_when_settings_were_never_changed() {
            let original = saved();
            let snapshot = encode(&original).unwrap();
            let mut commands = MockCommands {
                replies: [
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    // 只读 -getwebproxy / -getsecurewebproxy / -getsocksfirewallproxy：当前值已等于 saved
                    output(0, "Enabled: Yes\nServer: 127.0.0.1\nPort: 7890\n"),
                    output(0, "Enabled: No\nServer: proxy.example\nPort: 8443\n"),
                    output(0, "Enabled: No\nServer: \nPort: 0\n"),
                ]
                .into(),
                ..MockCommands::default()
            };
            restore(&mut commands, &snapshot).unwrap();
            assert!(
                commands.privileged_batches.is_empty(),
                "系统代理未改动时回滚不应弹出第二次提权框"
            );
        }

        #[test]
        fn restore_escalates_once_when_settings_actually_differ() {
            let original = saved();
            let snapshot = encode(&original).unwrap();
            let mut commands = MockCommands {
                replies: [
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    output(14, "** Error: Command requires admin privileges."),
                    // 只读 -getwebproxy / -getsecurewebproxy：当前仍指着 9980，需提权恢复
                    output(0, "Enabled: Yes\nServer: 127.0.0.1\nPort: 9980\n"),
                    output(0, "Enabled: Yes\nServer: 127.0.0.1\nPort: 9980\n"),
                ]
                .into(),
                ..MockCommands::default()
            };
            restore(&mut commands, &snapshot).unwrap();
            assert_eq!(commands.privileged_batches.len(), 1);
            assert_eq!(commands.privileged_batches[0].len(), 5);
        }

        #[test]
        fn empty_bypass_domains_captures_and_restores_empty_keyword() {
            let mut commands = MockCommands {
                replies: [
                    output(0, "  interface: en0\n"),
                    output(0, "(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n"),
                    output(0, "Enabled: No\nServer: \nPort: 0\n"),
                    output(0, "Enabled: No\nServer: \nPort: 0\n"),
                    output(0, "Enabled: No\nServer: \nPort: 0\n"),
                    output(0, "There aren't any bypass domains set on Wi-Fi.\n"),
                ]
                .into(),
                ..MockCommands::default()
            };
            let snapshot = capture(&mut commands).unwrap();
            let decoded = decode(&snapshot).unwrap().unwrap();
            assert_eq!(decoded.bypass_domains, Some(Vec::new()));

            let mut restore_cmds = successful_commands(4);
            restore(&mut restore_cmds, &snapshot).unwrap();
            assert_eq!(
                restore_cmds.calls[3].1,
                vec!["-setproxybypassdomains", "Wi-Fi", "Empty"]
            );
        }
    }
}

/// 读取 Windows 系统代理（v2rayN/Clash 等工具会写这里），返回 `http://host:port`。
/// 未启用、非 Windows 或读取失败时返回 None。阻塞式注册表查询，别在热点路径调用。
pub fn current_system_proxy_url() -> Option<String> {
    let snapshot = platform_system_proxy().capture().ok()?;
    if !snapshot.enabled {
        return None;
    }
    normalize_proxy_server(&snapshot.server?)
}

/// 程序写完之后，注册表里那份系统代理还指着我们吗？
///
/// 只在"我们自认为代理在跑、而且是我们开的那份系统代理"（`local_proxy_ready`）时才有意义。
/// 程序以前只在启停那一刻写一次注册表，从不回头核对 —— 任何外部动作（Windows 设置里手动关、
/// 别的代理工具接管、脚本）改掉它，界面仍然显示"代理运行中 + 实测 200ms"，用户看到的是假绿
/// （2026-10-08 实测：`ProxyEnable=0` 而 `ProxyServer` 还留着 127.0.0.1:9980，浏览器全断）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Drift {
    InSync,
    /// 开关被别人关了：隧道可能还是通的，但浏览器不会走它。
    Disabled,
    /// 开关开着但指向别的地址：另一个代理程序接管了。
    OtherServer {
        expected: String,
        found: Option<String>,
    },
}

/// 纯判据。`expected_server` 是 `host:port` 形式（本程序写进去的就是 mixed 端口）。
pub fn classify_drift(snapshot: &SystemProxySnapshot, expected_server: &str) -> Drift {
    #[cfg(any(target_os = "macos", test))]
    if let Some(drift) = macos_proxy::drift(snapshot, expected_server) {
        return drift;
    }
    if !snapshot.enabled {
        return Drift::Disabled;
    }
    let raw = snapshot
        .server
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let matches = match raw {
        Some(server) => {
            server == expected_server
                || normalize_proxy_server(server).as_deref()
                    == Some(format!("http://{expected_server}").as_str())
        }
        None => false,
    };
    if matches {
        Drift::InSync
    } else {
        Drift::OtherServer {
            expected: expected_server.to_string(),
            found: raw.map(str::to_string),
        }
    }
}

/// 给界面用的一句话：必须说清"谁的错、影响什么"，不能只说"异常"。
pub fn drift_text(drift: &Drift) -> String {
    match drift {
        Drift::InSync => String::new(),
        Drift::Disabled => "系统代理被外部关闭（浏览器不会走代理）".to_string(),
        Drift::OtherServer { expected, found } => match found {
            Some(server) => format!("系统代理被改指到 {server}（本程序的是 {expected}）"),
            None => format!("系统代理没有写地址（本程序的是 {expected}）"),
        },
    }
}

/// ProxyServer 可能是 "127.0.0.1:10808"，也可能是 "http=...;https=...;ftp=..."。
fn normalize_proxy_server(server: &str) -> Option<String> {
    let host_port = if server.contains('=') || server.contains(';') {
        // 优先 https=（本程序拉的都是 https），找不到再退 http=。
        let found = server
            .split(';')
            .find_map(|part| part.trim().strip_prefix("https="))
            .or_else(|| {
                server
                    .split(';')
                    .find_map(|part| part.trim().strip_prefix("http="))
            });
        found?.trim().to_string()
    } else {
        server.trim().to_string()
    };
    if host_port.is_empty() {
        None
    } else {
        Some(format!("http://{host_port}"))
    }
}

pub fn parse_reg_value(output: &str, name: &str) -> Option<String> {
    for line in output.lines() {
        let mut parts = line.split_whitespace();
        let Some(value_name) = parts.next() else {
            continue;
        };
        if value_name != name {
            continue;
        }
        let Some(value_type) = parts.next() else {
            continue;
        };
        if !value_type.starts_with("REG_") {
            continue;
        }
        let value = parts.collect::<Vec<_>>().join(" ");
        return (!value.is_empty()).then_some(value);
    }
    None
}

#[cfg(windows)]
fn parse_dword(value: &str) -> Option<bool> {
    if let Some(hex) = value.strip_prefix("0x") {
        return u32::from_str_radix(hex, 16).ok().map(|value| value != 0);
    }
    value.parse::<u32>().ok().map(|value| value != 0)
}

#[cfg(windows)]
fn query_reg_value(name: &str) -> Option<String> {
    let output = hidden_command("reg.exe")
        .args(["query", INTERNET_SETTINGS_KEY, "/v", name])
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| parse_reg_value(&String::from_utf8_lossy(&output.stdout), name))
        .flatten()
}

#[cfg(windows)]
fn set_reg_string(name: &str, value: &str) -> Result<()> {
    run_reg(&[
        "add",
        INTERNET_SETTINGS_KEY,
        "/v",
        name,
        "/t",
        "REG_SZ",
        "/d",
        value,
        "/f",
    ])
}

#[cfg(windows)]
fn set_reg_dword(name: &str, value: u32) -> Result<()> {
    let value = value.to_string();
    run_reg(&[
        "add",
        INTERNET_SETTINGS_KEY,
        "/v",
        name,
        "/t",
        "REG_DWORD",
        "/d",
        &value,
        "/f",
    ])
}

#[cfg(windows)]
/// reg.exe 在中文 Windows 上输出的是 GBK 而非 UTF-8，`from_utf8_lossy` 会把它变成
/// 一串替换字符（页面上那些乱码就是这么来的）。解不出来就别往界面上塞。
fn command_output_text(bytes: &[u8]) -> String {
    let raw = String::from_utf8_lossy(bytes);
    let cleaned: String = raw.chars().filter(|c| *c != '\u{FFFD}').collect();
    cleaned.trim().to_owned()
}

#[cfg(windows)]
/// reg.exe 的中文提示是 GBK，直接拼进消息会变成乱码；退化成退出码更好读。
fn reg_failure_detail(output: &std::process::Output) -> String {
    let text = format!(
        "{}{}",
        command_output_text(&output.stdout),
        command_output_text(&output.stderr)
    );
    if text.is_empty() {
        format!("reg.exe 退出码 {:?}", output.status.code())
    } else {
        text
    }
}

#[cfg(windows)]
fn delete_reg_value(name: &str) -> Result<()> {
    // 值本来就不存在（上一次会话根本没设过 ProxyOverride）是恢复快照的正常情况。
    // 不能靠 reg.exe 的退出码或提示文字判断：实测这台机器"找不到值"返回 1，而它
    // 的中文提示是 GBK，转成 UTF-8 只剩乱码。先查一次存在性最可靠。
    if query_reg_value(name).is_none() {
        return Ok(());
    }
    let output = hidden_command("reg.exe")
        .args(["delete", INTERNET_SETTINGS_KEY, "/v", name, "/f"])
        .output()?;
    if output.status.success() {
        return Ok(());
    }
    Err(anyhow!(
        "删除系统代理注册表值 {name} 失败: {}",
        reg_failure_detail(&output)
    ))
}

#[cfg(windows)]
fn run_reg(args: &[&str]) -> Result<()> {
    let output = hidden_command("reg.exe").args(args).output()?;
    if output.status.success() {
        return Ok(());
    }
    let detail = reg_failure_detail(&output);
    Err(anyhow!("修改系统代理失败: {detail}"))
}

#[cfg(windows)]
fn hidden_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.creation_flags(0x0800_0000);
    command
}

#[cfg(windows)]
fn notify_proxy_change() -> Result<()> {
    use windows_sys::Win32::Networking::WinInet::{
        InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };

    let changed = unsafe {
        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_SETTINGS_CHANGED,
            std::ptr::null_mut(),
            0,
        )
    };
    let refreshed = unsafe {
        InternetSetOptionW(
            std::ptr::null_mut(),
            INTERNET_OPTION_REFRESH,
            std::ptr::null_mut(),
            0,
        )
    };
    if changed == 0 || refreshed == 0 {
        return Err(anyhow!("系统代理已写入，但通知 WinINet 刷新失败"));
    }
    Ok(())
}

/// 净化 Windows WinINet Connections 下的 DefaultConnectionSettings 与 SavedLegacySettings 二进制块。
/// 彻底清除历史残留的死 PAC 脚本地址（如 v2rayN 历史遗留的 127.0.0.1:10811/pac），防止外部触发时自动将系统代理打回 0。
#[cfg(windows)]
fn clean_connections_pac_in_registry(
    server: Option<&str>,
    override_list: Option<&str>,
    enabled: bool,
) -> Result<()> {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_BINARY,
    };

    const CONNECTIONS_KEY_W: &[u16] = &[
        'S' as u16,
        'o' as u16,
        'f' as u16,
        't' as u16,
        'w' as u16,
        'a' as u16,
        'r' as u16,
        'e' as u16,
        '\\' as u16,
        'M' as u16,
        'i' as u16,
        'c' as u16,
        'r' as u16,
        'o' as u16,
        's' as u16,
        'o' as u16,
        'f' as u16,
        't' as u16,
        '\\' as u16,
        'W' as u16,
        'i' as u16,
        'n' as u16,
        'd' as u16,
        'o' as u16,
        'w' as u16,
        's' as u16,
        '\\' as u16,
        'C' as u16,
        'u' as u16,
        'r' as u16,
        'r' as u16,
        'e' as u16,
        'n' as u16,
        't' as u16,
        'V' as u16,
        'e' as u16,
        'r' as u16,
        's' as u16,
        'i' as u16,
        'o' as u16,
        'n' as u16,
        '\\' as u16,
        'I' as u16,
        'n' as u16,
        't' as u16,
        'e' as u16,
        'r' as u16,
        'n' as u16,
        'e' as u16,
        't' as u16,
        ' ' as u16,
        'S' as u16,
        'e' as u16,
        't' as u16,
        't' as u16,
        'i' as u16,
        'n' as u16,
        'g' as u16,
        's' as u16,
        '\\' as u16,
        'C' as u16,
        'o' as u16,
        'n' as u16,
        'n' as u16,
        'e' as u16,
        'c' as u16,
        't' as u16,
        'i' as u16,
        'o' as u16,
        'n' as u16,
        's' as u16,
        0,
    ];
    const DEFAULT_SETTINGS_W: &[u16] = &[
        'D' as u16, 'e' as u16, 'f' as u16, 'a' as u16, 'u' as u16, 'l' as u16, 't' as u16,
        'C' as u16, 'o' as u16, 'n' as u16, 'n' as u16, 'e' as u16, 'c' as u16, 't' as u16,
        'i' as u16, 'o' as u16, 'n' as u16, 'S' as u16, 'e' as u16, 't' as u16, 't' as u16,
        'i' as u16, 'n' as u16, 'g' as u16, 's' as u16, 0,
    ];
    const SAVED_LEGACY_W: &[u16] = &[
        'S' as u16, 'a' as u16, 'v' as u16, 'e' as u16, 'd' as u16, 'L' as u16, 'e' as u16,
        'g' as u16, 'a' as u16, 'c' as u16, 'y' as u16, 'S' as u16, 'e' as u16, 't' as u16,
        't' as u16, 'i' as u16, 'n' as u16, 'g' as u16, 's' as u16, 0,
    ];

    let mut hkey = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            CONNECTIONS_KEY_W.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != 0 || hkey.is_null() {
        return Ok(());
    }

    let mut blob = Vec::with_capacity(128);
    blob.extend_from_slice(&70u32.to_le_bytes()); // version / length
    blob.extend_from_slice(&1u32.to_le_bytes()); // counter
    let flags: u32 = if enabled { 0x03 } else { 0x01 };
    blob.extend_from_slice(&flags.to_le_bytes());

    let server_bytes = server.unwrap_or("").as_bytes();
    blob.extend_from_slice(&(server_bytes.len() as u32).to_le_bytes());
    blob.extend_from_slice(server_bytes);

    let bypass_bytes = override_list.unwrap_or("").as_bytes();
    blob.extend_from_slice(&(bypass_bytes.len() as u32).to_le_bytes());
    blob.extend_from_slice(bypass_bytes);

    // PAC URL length 0 (彻底清理死 PAC 脚本地址)
    blob.extend_from_slice(&0u32.to_le_bytes());

    // 32 字节保留零填充
    blob.extend_from_slice(&[0u8; 32]);

    unsafe {
        let _ = RegSetValueExW(
            hkey,
            DEFAULT_SETTINGS_W.as_ptr(),
            0,
            REG_BINARY,
            blob.as_ptr(),
            blob.len() as u32,
        );
        let _ = RegSetValueExW(
            hkey,
            SAVED_LEGACY_W.as_ptr(),
            0,
            REG_BINARY,
            blob.as_ptr(),
            blob.len() as u32,
        );
        RegCloseKey(hkey);
    }

    Ok(())
}

/// 纯 Win32 原生原子级注册表快速复位。
///
/// 绝对不依赖 `reg.exe` 子进程，不执行任何堆内存分配，完全满足 SEH 崩溃异常过滤器
/// （SetUnhandledExceptionFilter）与 Panic Hook 等严苛上下文的安全调用要求。
/// 直接将 HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings 的 ProxyEnable 置为 0，
/// 并通过 WinINet API 广播刷新设置，确保异常退出时不会留下导致断网的死代理。
#[cfg(windows)]
pub fn direct_disable_wininet_proxy_atomic() -> bool {
    use windows_sys::Win32::Networking::WinInet::{
        InternetSetOptionW, INTERNET_OPTION_REFRESH, INTERNET_OPTION_SETTINGS_CHANGED,
    };
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegOpenKeyExW, RegSetValueExW, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD,
    };

    const SUBKEY_W: &[u16] = &[
        'S' as u16,
        'o' as u16,
        'f' as u16,
        't' as u16,
        'w' as u16,
        'a' as u16,
        'r' as u16,
        'e' as u16,
        '\\' as u16,
        'M' as u16,
        'i' as u16,
        'c' as u16,
        'r' as u16,
        'o' as u16,
        's' as u16,
        'o' as u16,
        'f' as u16,
        't' as u16,
        '\\' as u16,
        'W' as u16,
        'i' as u16,
        'n' as u16,
        'd' as u16,
        'o' as u16,
        'w' as u16,
        's' as u16,
        '\\' as u16,
        'C' as u16,
        'u' as u16,
        'r' as u16,
        'r' as u16,
        'e' as u16,
        'n' as u16,
        't' as u16,
        'V' as u16,
        'e' as u16,
        'r' as u16,
        's' as u16,
        'i' as u16,
        'o' as u16,
        'n' as u16,
        '\\' as u16,
        'I' as u16,
        'n' as u16,
        't' as u16,
        'e' as u16,
        'r' as u16,
        'n' as u16,
        'e' as u16,
        't' as u16,
        ' ' as u16,
        'S' as u16,
        'e' as u16,
        't' as u16,
        't' as u16,
        'i' as u16,
        'n' as u16,
        'g' as u16,
        's' as u16,
        0,
    ];
    const PROXY_ENABLE_W: &[u16] = &[
        'P' as u16, 'r' as u16, 'o' as u16, 'x' as u16, 'y' as u16, 'E' as u16, 'n' as u16,
        'a' as u16, 'b' as u16, 'l' as u16, 'e' as u16, 0,
    ];

    let mut hkey = std::ptr::null_mut();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            SUBKEY_W.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        )
    };
    if status != 0 || hkey.is_null() {
        return false;
    }

    let zero: u32 = 0;
    let set_status = unsafe {
        RegSetValueExW(
            hkey,
            PROXY_ENABLE_W.as_ptr(),
            0,
            REG_DWORD,
            &zero as *const u32 as *const u8,
            std::mem::size_of::<u32>() as u32,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }

    if set_status == 0 {
        unsafe {
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_SETTINGS_CHANGED,
                std::ptr::null_mut(),
                0,
            );
            InternetSetOptionW(
                std::ptr::null_mut(),
                INTERNET_OPTION_REFRESH,
                std::ptr::null_mut(),
                0,
            );
        }
        true
    } else {
        false
    }
}

#[cfg(not(windows))]
pub fn direct_disable_wininet_proxy_atomic() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(enabled: bool, server: Option<&str>) -> SystemProxySnapshot {
        SystemProxySnapshot {
            enabled,
            server: server.map(str::to_string),
            override_list: None,
        }
    }

    #[test]
    fn drift_detects_the_exact_case_that_bit_the_user() {
        // 2026-10-08 实测现场：ProxyEnable=0，ProxyServer 还留着我们的端口。
        assert_eq!(
            classify_drift(&snap(false, Some("127.0.0.1:9980")), "127.0.0.1:9980"),
            Drift::Disabled
        );
        assert!(drift_text(&Drift::Disabled).contains("浏览器不会走代理"));
    }

    #[test]
    fn our_own_value_counts_as_in_sync_however_it_is_written() {
        assert_eq!(
            classify_drift(&snap(true, Some("127.0.0.1:9980")), "127.0.0.1:9980"),
            Drift::InSync
        );
        // 分协议写法（别的工具/系统策略常这么写）也要认出来。
        assert_eq!(
            classify_drift(
                &snap(
                    true,
                    Some("http=127.0.0.1:9980;https=127.0.0.1:9980;ftp=127.0.0.1:9980")
                ),
                "127.0.0.1:9980"
            ),
            Drift::InSync
        );
        assert!(drift_text(&Drift::InSync).is_empty());
    }

    #[test]
    fn another_tool_taking_over_is_reported_with_both_addresses() {
        let drift = classify_drift(&snap(true, Some("127.0.0.1:7890")), "127.0.0.1:9980");
        assert_eq!(
            drift,
            Drift::OtherServer {
                expected: "127.0.0.1:9980".into(),
                found: Some("127.0.0.1:7890".into()),
            }
        );
        let text = drift_text(&drift);
        assert!(
            text.contains("127.0.0.1:7890") && text.contains("127.0.0.1:9980"),
            "{text}"
        );
        // 开关开着但压根没有地址：不能说"指向空"，要说没写地址。
        let missing = classify_drift(&snap(true, None), "127.0.0.1:9980");
        assert!(drift_text(&missing).contains("没有写地址"), "{missing:?}");
    }

    #[cfg(windows)]
    #[test]
    fn deleting_an_absent_registry_value_is_not_an_error() {
        // 恢复系统代理时曾经因为"值不存在"整个启动流程被判失败，这里守住。
        let result = delete_reg_value("ProxyOverride-Definitely-Absent-9f3c1a");
        assert!(result.is_ok(), "{result:?}");
    }

    #[cfg(windows)]
    #[test]
    fn undecodable_reg_output_never_reaches_the_ui_as_mojibake() {
        // 「错误：」的 GBK 字节，不是合法 UTF-8：以前会被 from_utf8_lossy 变成一串
        // 替换字符直接打到界面上，现在必须被过滤掉。
        let gbk: Vec<u8> = vec![0xb4, 0xed, 0xce, 0xf3, 0xa3, 0xba];
        let text = command_output_text(&gbk);
        assert!(!text.contains(char::REPLACEMENT_CHARACTER));
    }

    #[test]
    fn parses_registry_dword_and_string_values() {
        let enabled =
            "\nHKEY_CURRENT_USER\\Software\\Microsoft\n    ProxyEnable    REG_DWORD    0x1";
        let server = "    ProxyServer    REG_SZ    127.0.0.1:7890";

        assert_eq!(parse_reg_value(enabled, "ProxyEnable"), Some("0x1".into()));
        assert_eq!(
            parse_reg_value(server, "ProxyServer"),
            Some("127.0.0.1:7890".into())
        );
    }

    #[test]
    fn normalizes_proxy_server_registry_forms() {
        // v2rayN 写的简单形式
        assert_eq!(
            normalize_proxy_server("127.0.0.1:10808"),
            Some("http://127.0.0.1:10808".into())
        );
        // 按协议分组的形式：优先取 https，其次 http
        assert_eq!(
            normalize_proxy_server("ftp=1.1.1.1:21;http=2.2.2.2:80;https=3.3.3.3:443"),
            Some("http://3.3.3.3:443".into())
        );
        assert_eq!(
            normalize_proxy_server("http=2.2.2.2:80;ftp=1.1.1.1:21"),
            Some("http://2.2.2.2:80".into())
        );
        assert_eq!(normalize_proxy_server("  "), None);
        assert_eq!(normalize_proxy_server("socks=5.5.5.5:1080"), None);
    }

    #[test]
    fn ignores_unrelated_registry_lines() {
        let output = "HKEY_CURRENT_USER\\Software\\Microsoft\n    Other    REG_SZ    value";

        assert_eq!(parse_reg_value(output, "ProxyServer"), None);
    }

    #[test]
    fn parses_host_port_for_system_proxy() {
        assert_eq!(
            parse_host_port("127.0.0.1:9980").unwrap(),
            ("127.0.0.1".into(), 9980)
        );
        assert_eq!(
            parse_host_port("http://127.0.0.1:7890").unwrap(),
            ("127.0.0.1".into(), 7890)
        );
        assert!(parse_host_port("invalid-no-port").is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "会改动宿主机真实 WinINet ProxyEnable 并广播变更，避免常规 cargo test 惊扰本机网络"]
    fn test_direct_disable_wininet_proxy_atomic_executes_safely() {
        // 保存执行前的值，测完立刻还原现场，绝不污染宿主机的真实系统代理！
        let previous = query_reg_value("ProxyEnable").and_then(|v| parse_dword(&v));
        let result = direct_disable_wininet_proxy_atomic();
        assert!(result);
        if let Some(prev) = previous {
            let _ = set_reg_dword("ProxyEnable", u32::from(prev));
            let _ = notify_proxy_change();
        }
    }
}
