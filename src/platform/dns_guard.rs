use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
#[cfg(windows)]
use std::time::Duration;

/// TUN 模式下指向虚拟网卡网段对端 peer 的防泄露 DNS（on-link 但非本机接口自有 IP，
/// Windows 内核必将其投递给 Wintun 供 `dns-hijack` 截获，且不触发 Win11 自动 DoH 升级风暴）。
pub const TUN_DNS_GUARD_V4: &[&str] = &["198.18.0.2", "198.18.0.1"];
pub const TUN_DNS_GUARD_V6: &str = "fdfe:dcba:9876::2";
pub const TUN_DNS_GUARD_V6_PREFIX: &str = "fdfe:dcba:9876::";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsGuardAdapterSnapshot {
    pub alias: String,
    pub static_v4: bool,
    pub servers_v4: Vec<String>,
    #[serde(default)]
    pub v6_guarded: bool,
    #[serde(default)]
    pub static_v6: bool,
    #[serde(default)]
    pub servers_v6: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DnsGuardSnapshot {
    pub adapters: Vec<DnsGuardAdapterSnapshot>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DnsGuardOutcome {
    pub applied: bool,
    pub guarded_adapters: usize,
    pub leaky_ipv6: Vec<String>,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdapterDnsObservation {
    pub alias: String,
    pub static_v4: bool,
    pub servers_v4: Vec<String>,
    pub static_v6: bool,
    pub servers_v6: Vec<String>,
}

/// 判别 IPv4 地址是否属于本程序 TUN 守卫作用域地址。
pub fn is_tunnel_scoped_v4(addr: &str) -> bool {
    matches!(addr.trim(), "198.18.0.1" | "198.18.0.2")
}

/// 判别 IPv6 地址是否属于本程序 TUN 守卫作用域（去除 `%zone` 后比对前缀）。
pub fn is_tunnel_scoped_v6(addr: &str) -> bool {
    let base = addr.trim().split('%').next().unwrap_or("");
    base.to_ascii_lowercase()
        .starts_with(TUN_DNS_GUARD_V6_PREFIX)
}

/// 筛选仍指向 TUN 之外的 IPv6 DNS（如路由器通告 RA/RDNSS 下发的 `fe80::...` 或运营商 v6 DNS）。
pub fn classify_leaky_ipv6_resolvers(addrs: &[String]) -> Vec<String> {
    addrs
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty() && !is_tunnel_scoped_v6(s))
        .map(str::to_string)
        .collect()
}

/// 过滤掉回环与本程序/内核虚拟网卡，仅接管真实的物理/宿主网卡。
pub fn is_physical_tun_guard_candidate(alias: &str) -> bool {
    let trimmed = alias.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    !(lower.contains("loopback")
        || lower.contains("wintun")
        || lower.contains("vproxy")
        || lower.contains("vpcore")
        || lower == "meta"
        || lower.starts_with("meta ")
        || lower.contains("singbox")
        || lower.contains("clash")
        || lower.contains("mihomo"))
}

/// 从网卡探测行生成写盘快照；跳过无 DNS 的适配器或已完全被本机守卫占用（崩溃残留未及还原）的条目。
pub fn build_dns_guard_snapshot(rows: &[AdapterDnsObservation]) -> DnsGuardSnapshot {
    let mut adapters = Vec::new();
    for row in rows {
        if !is_physical_tun_guard_candidate(&row.alias) {
            continue;
        }
        let v4: Vec<String> = row
            .servers_v4
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        let v6: Vec<String> = row
            .servers_v6
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if v4.is_empty() && v6.is_empty() {
            continue;
        }
        let only_guard_v4 = !v4.is_empty() && v4.iter().all(|a| is_tunnel_scoped_v4(a));
        let only_guard_v6 = v6.is_empty() || v6.iter().all(|a| is_tunnel_scoped_v6(a));
        if only_guard_v4 && only_guard_v6 {
            continue;
        }
        adapters.push(DnsGuardAdapterSnapshot {
            alias: row.alias.trim().to_string(),
            static_v4: row.static_v4,
            servers_v4: v4,
            v6_guarded: !v6.is_empty(),
            static_v6: row.static_v6,
            servers_v6: v6,
        });
    }
    DnsGuardSnapshot { adapters }
}

pub fn dns_guard_snapshot_path() -> PathBuf {
    crate::data_root().join("run").join("dns-guard.json")
}

/// 构造最小标准 DNS A 查询报文（查询 `one.one.one.one`，用于验证 TUN DNS 劫持通道是否真实可用）。
pub fn build_dns_probe_packet(tx_id: u16) -> Vec<u8> {
    let mut pkt = Vec::with_capacity(33);
    pkt.extend_from_slice(&tx_id.to_be_bytes());
    pkt.extend_from_slice(&0x0100u16.to_be_bytes()); // standard query, recursion desired
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    pkt.extend_from_slice(&[0u8; 6]); // ANCOUNT/NSCOUNT/ARCOUNT = 0
    for label in ["one", "one", "one", "one"] {
        pkt.push(label.len() as u8);
        pkt.extend_from_slice(label.as_bytes());
    }
    pkt.push(0); // root label
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QTYPE = A
    pkt.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN
    pkt
}

#[cfg(windows)]
fn escape_ps_single_quoted(value: &str) -> String {
    value.replace('\'', "''")
}

#[cfg(windows)]
fn run_hidden_powershell(script: &str) -> std::io::Result<std::process::Output> {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", script])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
        .output()
}

#[cfg(windows)]
fn probe_tun_dns_udp(targets: &[&str], timeout: Duration) -> bool {
    let pkt = build_dns_probe_packet(0x5650);
    for addr in targets {
        let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") else {
            continue;
        };
        let _ = sock.set_read_timeout(Some(timeout));
        let _ = sock.set_write_timeout(Some(timeout));
        let endpoint = format!("{addr}:53");
        if sock.connect(&endpoint).is_err() {
            continue;
        }
        if sock.send(&pkt).is_err() {
            continue;
        }
        let mut buf = [0u8; 512];
        if let Ok(n) = sock.recv(&mut buf) {
            if n >= 12 && buf[0] == pkt[0] && buf[1] == pkt[1] && (buf[2] & 0x80) != 0 {
                return true;
            }
        }
    }
    false
}

#[cfg(windows)]
fn query_up_physical_adapters() -> Result<Vec<AdapterDnsObservation>> {
    // PrefixStaticV4 / PrefixStaticV6 通过注册表是否有手动 NameServer 判断，避免把 DHCP 网卡还原成静态地址。
    const SCRIPT: &str = r#"
$up = Get-NetAdapter -ErrorAction SilentlyContinue | Where-Object { $_.Status -eq 'Up' }
foreach ($ad in $up) {
    $alias = $ad.Name
    $guid = $ad.InterfaceGuid
    $v4 = Get-DnsClientServerAddress -InterfaceIndex $ad.ifIndex -AddressFamily IPv4 -ErrorAction SilentlyContinue
    $v6 = Get-DnsClientServerAddress -InterfaceIndex $ad.ifIndex -AddressFamily IPv6 -ErrorAction SilentlyContinue
    $v4Addrs = if ($v4 -and $v4.ServerAddresses) { ($v4.ServerAddresses -join ',') } else { '' }
    $v6Addrs = if ($v6 -and $v6.ServerAddresses) { ($v6.ServerAddresses -join ',') } else { '' }
    $staticV4 = '0'
    $reg4 = "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\$guid"
    if (Test-Path $reg4) {
        $ns4 = (Get-ItemProperty -Path $reg4 -Name 'NameServer' -ErrorAction SilentlyContinue).NameServer
        if ($ns4 -and $ns4.Trim().Length -gt 0) { $staticV4 = '1' }
    }
    $staticV6 = '0'
    $reg6 = "HKLM:\SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters\Interfaces\$guid"
    if (Test-Path $reg6) {
        $ns6 = (Get-ItemProperty -Path $reg6 -Name 'NameServer' -ErrorAction SilentlyContinue).NameServer
        if ($ns6 -and $ns6.Trim().Length -gt 0) { $staticV6 = '1' }
    }
    Write-Output "$alias|$staticV4|$v4Addrs|$staticV6|$v6Addrs"
}
"#;
    let out = run_hidden_powershell(SCRIPT)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut rows = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() < 5 {
            continue;
        }
        let split_addrs = |raw: &str| -> Vec<String> {
            raw.split(',')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        };
        rows.push(AdapterDnsObservation {
            alias: parts[0].trim().to_string(),
            static_v4: parts[1].trim() == "1",
            servers_v4: split_addrs(parts[2]),
            static_v6: parts[3].trim() == "1",
            servers_v6: split_addrs(parts[4]),
        });
    }
    Ok(rows)
}

#[cfg(windows)]
fn apply_guard_to_adapters(adapters: &[DnsGuardAdapterSnapshot]) -> Result<()> {
    if adapters.is_empty() {
        return Ok(());
    }
    let mut script = String::new();
    for adapter in adapters {
        let alias = escape_ps_single_quoted(&adapter.alias);
        if !adapter.servers_v4.is_empty() {
            script.push_str(&format!(
                "Get-DnsClientServerAddress -InterfaceAlias '{alias}' -AddressFamily IPv4 | Set-DnsClientServerAddress -ServerAddresses ('{}','{}') -ErrorAction Stop\n",
                TUN_DNS_GUARD_V4[0], TUN_DNS_GUARD_V4[1]
            ));
        }
        // 即使 dns.ipv6=false，物理网卡原本挂着的 IPv6 RA/RDNSS/ISP DNS 仍会在双栈网络下被 Windows 优先并发查询并绕过仅 IPv4 的 Wintun；
        // 因此只要检测到物理网卡存在 IPv6 DNS，一律重指到 TUN 防泄露保留地址并在停止时恢复快照（按 AddressFamily IPv6 精准下发，互不覆写 IPv4）。
        if adapter.v6_guarded {
            script.push_str(&format!(
                "Get-DnsClientServerAddress -InterfaceAlias '{alias}' -AddressFamily IPv6 | Set-DnsClientServerAddress -ServerAddresses ('{TUN_DNS_GUARD_V6}') -ErrorAction SilentlyContinue\n"
            ));
        }
    }
    script.push_str("Clear-DnsClientCache -ErrorAction SilentlyContinue\n");
    let out = run_hidden_powershell(&script)?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        anyhow::bail!("设置物理网卡 DNS Guard 失败: {err}");
    }
    Ok(())
}

#[cfg(windows)]
fn restore_adapters_from_snapshot(snapshot: &DnsGuardSnapshot) -> Result<usize> {
    if snapshot.adapters.is_empty() {
        return Ok(0);
    }
    let mut script = String::new();
    for adapter in &snapshot.adapters {
        let alias = escape_ps_single_quoted(&adapter.alias);
        if adapter.static_v4 && !adapter.servers_v4.is_empty() {
            let addrs = adapter
                .servers_v4
                .iter()
                .map(|s| format!("'{}'", escape_ps_single_quoted(s)))
                .collect::<Vec<_>>()
                .join(",");
            script.push_str(&format!(
                "Set-DnsClientServerAddress -InterfaceAlias '{alias}' -ServerAddresses @({addrs}) -ErrorAction SilentlyContinue\n"
            ));
        } else if !adapter.servers_v4.is_empty() {
            script.push_str(&format!(
                "Set-DnsClientServerAddress -InterfaceAlias '{alias}' -ResetServerAddresses -ErrorAction SilentlyContinue\n"
            ));
        }
        if adapter.v6_guarded {
            if adapter.static_v6 && !adapter.servers_v6.is_empty() {
                let addrs = adapter
                    .servers_v6
                    .iter()
                    .map(|s| format!("'{}'", escape_ps_single_quoted(s)))
                    .collect::<Vec<_>>()
                    .join(",");
                script.push_str(&format!(
                    "Set-DnsClientServerAddress -InterfaceAlias '{alias}' -ServerAddresses @({addrs}) -ErrorAction SilentlyContinue\n"
                ));
            } else {
                // 清回 DHCP/RA 状态（仅还原我们改动过的静态覆盖）
                script.push_str(&format!(
                    "netsh interface ipv6 set dnsservers name='{alias}' source=dhcp > $null 2>&1\n"
                ));
            }
        }
    }
    script.push_str("Clear-DnsClientCache -ErrorAction SilentlyContinue\n");
    let _ = run_hidden_powershell(&script)?;
    Ok(snapshot.adapters.len())
}

/// Windows TUN 启动后激活严格 DNS Guard：
/// 先清理可能残留的旧快照并把当前物理网卡 DNS 持久化到 `dns-guard.json`，再重指到 TUN 网关对端
/// （`198.18.0.2` / `fdfe:dcba:9876::2`）；随后立即以 UDP/53 探活验证，若不通则立刻回滚快照。
pub fn activate_tun_dns_guard(_guard_ipv6: bool) -> DnsGuardOutcome {
    #[cfg(windows)]
    {
        if !crate::platform::is_elevated() {
            let msg =
                "严格 DNS Guard 已跳过：需要管理员权限才能安全接管并还原物理网卡 DNS".to_string();
            crate::startup_log(&format!("[DNS Guard] {msg}"));
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: msg,
            };
        }

        let snap_path = dns_guard_snapshot_path();
        let _ = restore_tun_dns_guard_from_path(&snap_path);

        let rows = match query_up_physical_adapters() {
            Ok(rows) => rows,
            Err(error) => {
                let msg = format!("读取物理网卡 DNS 配置失败: {error}");
                crate::startup_log(&format!("[DNS Guard] {msg}"));
                return DnsGuardOutcome {
                    applied: false,
                    guarded_adapters: 0,
                    leaky_ipv6: Vec::new(),
                    message: msg,
                };
            }
        };
        let snapshot = build_dns_guard_snapshot(&rows);
        if snapshot.adapters.is_empty() {
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: "未发现需要接管的活跃物理网卡 DNS".to_string(),
            };
        }
        if let Some(parent) = snap_path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let Ok(json) = serde_json::to_string_pretty(&snapshot) else {
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: "序列化 DNS Guard 快照失败".to_string(),
            };
        };
        if let Err(error) = std::fs::write(&snap_path, json) {
            let msg = format!("落盘 DNS Guard 快照失败，已放弃修改: {error}");
            crate::startup_log(&format!("[DNS Guard] {msg}"));
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: msg,
            };
        }

        if let Err(error) = apply_guard_to_adapters(&snapshot.adapters) {
            let _ = restore_tun_dns_guard_from_path(&snap_path);
            let msg = format!("{error}（已回滚网卡 DNS）");
            crate::startup_log(&format!("[DNS Guard] {msg}"));
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: msg,
            };
        }

        if !probe_tun_dns_udp(
            &["198.18.0.2", "172.19.0.2", "127.0.0.1"],
            Duration::from_millis(1200),
        ) {
            let _ = restore_tun_dns_guard_from_path(&snap_path);
            let msg = "TUN DNS 网关 (198.18.0.2:53) 探活未应答，已自动回滚物理网卡 DNS 以防断网"
                .to_string();
            crate::startup_log(&format!("[DNS Guard] {msg}"));
            return DnsGuardOutcome {
                applied: false,
                guarded_adapters: 0,
                leaky_ipv6: Vec::new(),
                message: msg,
            };
        }

        let post_rows = query_up_physical_adapters().unwrap_or_default();
        let mut leaky_v6 = Vec::new();
        for row in post_rows {
            if is_physical_tun_guard_candidate(&row.alias) {
                for addr in classify_leaky_ipv6_resolvers(&row.servers_v6) {
                    leaky_v6.push(format!("{}: {addr}", row.alias));
                }
            }
        }
        if !leaky_v6.is_empty() {
            crate::startup_log(&format!(
                "[DNS Guard] 检测到物理网卡仍存在 TUN 之外的 IPv6 解析器（可能经 RA/RDNSS 绕过）: {}",
                leaky_v6.join(", ")
            ));
        }
        let msg = format!(
            "已接管 {} 张物理网卡 DNS 至 TUN 网关 (198.18.0.2)",
            snapshot.adapters.len()
        );
        crate::startup_log(&format!("[DNS Guard] {msg}"));
        DnsGuardOutcome {
            applied: true,
            guarded_adapters: snapshot.adapters.len(),
            leaky_ipv6: leaky_v6,
            message: msg,
        }
    }
    #[cfg(not(windows))]
    {
        let _ = guard_ipv6;
        DnsGuardOutcome::default()
    }
}

pub fn restore_tun_dns_guard() -> Result<usize> {
    restore_tun_dns_guard_from_path(&dns_guard_snapshot_path())
}

pub fn restore_tun_dns_guard_from_path(path: &Path) -> Result<usize> {
    if !path.exists() {
        return Ok(0);
    }
    let content = std::fs::read_to_string(path)?;
    let snapshot: DnsGuardSnapshot = match serde_json::from_str(&content) {
        Ok(s) => s,
        Err(error) => {
            let _ = std::fs::remove_file(path);
            return Err(error.into());
        }
    };
    #[cfg(windows)]
    {
        if !crate::platform::is_elevated() {
            tracing::warn!("检测到遗留 dns-guard.json 但当前非管理员权限，暂留快照待提权清理");
            return Ok(0);
        }
        let count = restore_adapters_from_snapshot(&snapshot)?;
        let _ = std::fs::remove_file(path);
        if count > 0 {
            crate::startup_log(&format!(
                "[DNS Guard] 已按快照还原 {count} 张物理网卡原始 DNS"
            ));
        }
        Ok(count)
    }
    #[cfg(not(windows))]
    {
        let _ = snapshot;
        let _ = std::fs::remove_file(path);
        Ok(0)
    }
}

/// 当前物理网卡上仍在 TUN 作用域外暴露的 IPv6 DNS（供网络诊断与审计调用）。
pub fn audit_leaky_ipv6_resolvers() -> Vec<(String, Vec<String>)> {
    #[cfg(windows)]
    {
        query_up_physical_adapters()
            .unwrap_or_default()
            .into_iter()
            .filter(|r| is_physical_tun_guard_candidate(&r.alias))
            .filter_map(|r| {
                let leaky = classify_leaky_ipv6_resolvers(&r.servers_v6);
                (!leaky.is_empty()).then_some((r.alias, leaky))
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnel_scoped_and_leaky_ipv6_classification() {
        assert!(is_tunnel_scoped_v4("198.18.0.2"));
        assert!(is_tunnel_scoped_v4("198.18.0.1"));
        assert!(!is_tunnel_scoped_v4("223.5.5.5"));

        assert!(is_tunnel_scoped_v6("fdfe:dcba:9876::2"));
        assert!(is_tunnel_scoped_v6("FDFE:DCBA:9876::1%12"));
        assert!(!is_tunnel_scoped_v6("fe80::1"));

        let leaky = classify_leaky_ipv6_resolvers(&[
            "fdfe:dcba:9876::2".into(),
            "fe80::5%14".into(),
            "2400:3200::1".into(),
            " ".into(),
        ]);
        assert_eq!(leaky, vec!["fe80::5%14", "2400:3200::1"]);
    }

    #[test]
    fn snapshot_skips_virtual_tun_and_crashed_guard_entries() {
        let rows = vec![
            AdapterDnsObservation {
                alias: "WLAN".into(),
                static_v4: false,
                servers_v4: vec!["192.168.1.1".into()],
                static_v6: false,
                servers_v6: vec!["fe80::1".into()],
            },
            AdapterDnsObservation {
                alias: "Ethernet-CrashedGuard".into(),
                static_v4: true,
                servers_v4: vec!["198.18.0.2".into(), "198.18.0.1".into()],
                static_v6: true,
                servers_v6: vec!["fdfe:dcba:9876::2".into()],
            },
            AdapterDnsObservation {
                alias: "Wintun Userspace Tunnel".into(),
                static_v4: true,
                servers_v4: vec!["1.1.1.1".into()],
                static_v6: false,
                servers_v6: vec![],
            },
            AdapterDnsObservation {
                alias: "Loopback Pseudo-Interface 1".into(),
                static_v4: false,
                servers_v4: vec!["127.0.0.1".into()],
                static_v6: false,
                servers_v6: vec![],
            },
        ];

        let snap = build_dns_guard_snapshot(&rows);
        assert_eq!(snap.adapters.len(), 1);
        assert_eq!(snap.adapters[0].alias, "WLAN");
        assert_eq!(snap.adapters[0].servers_v4, vec!["192.168.1.1"]);
        assert!(snap.adapters[0].v6_guarded);
        assert_eq!(snap.adapters[0].servers_v6, vec!["fe80::1"]);
    }

    #[test]
    fn dns_probe_packet_matches_header_and_question_layout() {
        let pkt = build_dns_probe_packet(0x1234);
        assert_eq!(&pkt[0..4], &[0x12, 0x34, 0x01, 0x00]);
        assert!(pkt.ends_with(&[0x00, 0x00, 0x01, 0x00, 0x01]));
    }
}
