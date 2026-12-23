use super::{BackendCompiler, CompiledArtifact, CompilerCapabilities};
use crate::kernel::KernelKind;
use crate::proxy::ir::RoutingPlan;
use anyhow::Result;

/// VP_Core（https://github.com/mateo-ki/vp_core）——小而快、纯 Rust 实现的全协议代理与 VPN 内核。
///
/// 具备极致轻量（Release 单文件 ~4MB）、极低常驻内存（10~13MB）、纯静态 Musl、全协议覆盖与原生 TUN 架构。
/// 配置面与 REST 控制器 API 全面兼容 Clash / Mihomo 体系，因此编译主体复用 [`super::MihomoCompiler`]，
/// 并按 VP_Core 原生规范做结构裁剪与优化：
/// - 剥离外部 Geo 下载键（geodata-mode/geo-auto-update/geox-url 等）；
/// - TUN 模式下输出 vp_core 原生 tun 块（enable/address/netmask/mtu/fake-ip-range/auto-route）；
/// - 输出为规范 YAML 文本供 `vpcore run -c` 与 `vpcore validate -c` 解析。
#[derive(Debug, Default)]
pub struct VpCoreCompiler;

impl VpCoreCompiler {
    pub fn new() -> Self {
        Self
    }

    /// 将路由计划编译为 VP_Core 原生声明式配置脚本 (`.vp` DSL)
    pub fn compile_vp_dsl(&self, plan: &RoutingPlan) -> Result<String> {
        let artifact = self.compile(plan)?;
        let val = artifact.as_json_value()?;
        let mut dsl = String::new();

        dsl.push_str("// ==========================================\n");
        dsl.push_str("// VP_Core 原生声明式配置 (VP-DSL)\n");
        dsl.push_str("// 由 VProxy 自动编译生成\n");
        dsl.push_str("// ==========================================\n\n");

        // 1. Inbounds
        let mixed_port = val
            .get("mixed-port")
            .and_then(|v| v.as_u64())
            .unwrap_or(7890);
        dsl.push_str("// 入站监听\n");
        dsl.push_str("inbound mixed {\n");
        dsl.push_str(&format!("    listen: \"127.0.0.1:{mixed_port}\"\n"));
        dsl.push_str("}\n\n");

        if let Some(tun) = val.get("tun").and_then(|v| v.as_object()) {
            if tun.get("enable").and_then(|v| v.as_bool()).unwrap_or(false) {
                let addr = dsl_quote(
                    tun.get("address")
                        .and_then(|v| v.as_str())
                        .unwrap_or("198.18.0.1"),
                )?;
                let mask = dsl_quote(
                    tun.get("netmask")
                        .and_then(|v| v.as_str())
                        .unwrap_or("255.255.0.0"),
                )?;
                let auto_route = tun
                    .get("auto-route")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let strict = tun.get("strict").and_then(|v| v.as_bool()).unwrap_or(true);
                dsl.push_str("inbound tun {\n");
                dsl.push_str(&format!("    address: {addr}\n"));
                dsl.push_str(&format!("    netmask: {mask}\n"));
                dsl.push_str(&format!("    auto_route: {auto_route}\n"));
                dsl.push_str(&format!("    strict: {strict}\n"));
                dsl.push_str("}\n\n");
            }
        }

        // 2. DNS
        if let Some(dns) = val.get("dns").and_then(|v| v.as_object()) {
            dsl.push_str("// DNS 引擎\n");
            dsl.push_str("dns {\n");
            if let Some(ns) = dns.get("nameserver").and_then(|v| v.as_array()) {
                let mut ns_strs = Vec::new();
                for item in ns {
                    if let Some(s) = item.as_str() {
                        ns_strs.push(dsl_quote(s)?);
                    }
                }
                if !ns_strs.is_empty() {
                    dsl.push_str(&format!("    nameservers: [{}]\n", ns_strs.join(", ")));
                }
            }
            if let Some(fake_ip) = dns.get("fake-ip-range").and_then(|v| v.as_str()) {
                dsl.push_str(&format!("    fake_ip: {}\n", dsl_quote(fake_ip)?));
            }
            dsl.push_str("}\n\n");
        }

        // 3. Outbound Nodes
        if let Some(proxies) = val.get("proxies").and_then(|v| v.as_array()) {
            dsl.push_str("// 出站代理节点\n");
            for p in proxies {
                if let Some(po) = p.as_object() {
                    let name =
                        dsl_quote(po.get("name").and_then(|v| v.as_str()).unwrap_or("node"))?;
                    let ty = dsl_ident(po.get("type").and_then(|v| v.as_str()).unwrap_or("ss"))?;
                    let server =
                        dsl_quote(po.get("server").and_then(|v| v.as_str()).unwrap_or(""))?;
                    let port = po.get("port").and_then(|v| v.as_u64()).unwrap_or(443);

                    dsl.push_str(&format!("node {name} {ty} {{\n"));
                    dsl.push_str(&format!("    server: {server}\n"));
                    dsl.push_str(&format!("    port: {port}\n"));

                    for (k, v) in po {
                        if matches!(k.as_str(), "name" | "type" | "server" | "port") {
                            continue;
                        }
                        let key = dsl_ident(k)?;
                        if let Some(s) = v.as_str() {
                            dsl.push_str(&format!("    {key}: {}\n", dsl_quote(s)?));
                        } else if let Some(b) = v.as_bool() {
                            dsl.push_str(&format!("    {key}: {b}\n"));
                        } else if let Some(n) = v.as_i64() {
                            dsl.push_str(&format!("    {key}: {n}\n"));
                        } else if let Some(n) = v.as_u64() {
                            dsl.push_str(&format!("    {key}: {n}\n"));
                        } else if let Some(f) = v.as_f64() {
                            dsl.push_str(&format!("    {key}: {f}\n"));
                        } else if let Some(arr) = v.as_array() {
                            let mut items = Vec::new();
                            for item in arr {
                                if !item.is_null() {
                                    items.push(dsl_scalar(item)?);
                                }
                            }
                            if !items.is_empty() {
                                dsl.push_str(&format!("    {key}: [{}]\n", items.join(", ")));
                            }
                        } else if let Some(obj) = v.as_object() {
                            emit_dsl_object(&mut dsl, key, obj, 1)?;
                        }
                    }
                    dsl.push_str("}\n\n");
                }
            }
        }

        // 4. Proxy Groups
        if let Some(groups) = val.get("proxy-groups").and_then(|v| v.as_array()) {
            dsl.push_str("// 策略组与选路仲裁\n");
            for g in groups {
                if let Some(go) = g.as_object() {
                    let name =
                        dsl_quote(go.get("name").and_then(|v| v.as_str()).unwrap_or("PROXY"))?;
                    let ty_raw = go
                        .get("type")
                        .and_then(|v| v.as_str())
                        .unwrap_or("select")
                        .replace('-', "_");
                    let ty = dsl_ident(&ty_raw)?;
                    let fallback = dsl_quote(
                        go.get("fallback")
                            .and_then(|v| v.as_str())
                            .unwrap_or("DIRECT"),
                    )?;

                    dsl.push_str(&format!("group {name} {ty} {{\n"));
                    if let Some(members) = go.get("proxies").and_then(|v| v.as_array()) {
                        let mut m_strs = Vec::new();
                        for m in members {
                            if let Some(s) = m.as_str() {
                                m_strs.push(dsl_quote(s)?);
                            }
                        }
                        dsl.push_str(&format!("    members: [{}]\n", m_strs.join(", ")));
                    }
                    if let Some(filter) = go.get("filter").and_then(|v| v.as_str()) {
                        dsl.push_str(&format!("    filter: {}\n", dsl_quote(filter)?));
                    }
                    if let Some(exclude) = go.get("exclude-filter").and_then(|v| v.as_str()) {
                        dsl.push_str(&format!("    exclude_filter: {}\n", dsl_quote(exclude)?));
                    }
                    dsl.push_str(&format!("    fallback: {fallback}\n"));
                    dsl.push_str("}\n\n");
                }
            }
        }

        // 5. Route Rules
        if let Some(rules) = val.get("rules").and_then(|v| v.as_array()) {
            dsl.push_str("// 分流规则 (支持传统匹配与 CEL 复合表达式)\n");
            dsl.push_str("route {\n");
            for r in rules {
                if let Some(s) = r.as_str() {
                    if let Some((cond, target)) = parse_dsl_rule_line(s) {
                        ensure_dsl_single_line(&cond, "规则条件")?;
                        if cond.eq_ignore_ascii_case("MATCH") {
                            dsl.push_str(&format!("    _ => {}\n", dsl_quote(&target)?));
                        } else {
                            dsl.push_str(&format!("    {cond} => {}\n", dsl_quote(&target)?));
                        }
                    }
                } else if let Some(obj) = r.as_object() {
                    let expr = obj
                        .get("expr")
                        .or_else(|| obj.get("expression"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    let target = obj
                        .get("target")
                        .or_else(|| obj.get("proxy"))
                        .and_then(|v| v.as_str())
                        .unwrap_or("DIRECT");
                    if !expr.is_empty() {
                        ensure_dsl_single_line(expr, "CEL 表达式")?;
                        dsl.push_str(&format!("    {expr} => {}\n", dsl_quote(target)?));
                    }
                }
            }
            dsl.push_str("}\n");
        }

        Ok(dsl)
    }
}

fn dsl_quote(raw: &str) -> Result<String> {
    if raw.contains('\0') {
        anyhow::bail!("VP-DSL 字符串包含非法 NUL 字节");
    }
    let mut out = String::with_capacity(raw.len() + 2);
    out.push('"');
    for ch in raw.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    Ok(out)
}

fn dsl_ident(raw: &str) -> Result<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || !trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        anyhow::bail!("VP-DSL 包含非法键名/类型标识: {raw}");
    }
    Ok(trimmed)
}

fn dsl_object_key(raw: &str) -> Result<String> {
    if let Ok(ident) = dsl_ident(raw) {
        Ok(ident.to_string())
    } else {
        dsl_quote(raw)
    }
}

fn emit_dsl_object(
    dsl: &mut String,
    key: &str,
    obj: &serde_json::Map<String, serde_json::Value>,
    depth: usize,
) -> Result<()> {
    let indent = "    ".repeat(depth);
    let inner_indent = "    ".repeat(depth + 1);
    dsl.push_str(&format!("{indent}{key} {{\n"));
    for (ok, ov) in obj {
        if ov.is_null() {
            continue;
        }
        let okey = dsl_object_key(ok)?;
        if let Some(nested) = ov.as_object() {
            emit_dsl_object(dsl, &okey, nested, depth + 1)?;
        } else if let Some(arr) = ov.as_array() {
            let mut items = Vec::new();
            for item in arr {
                if !item.is_null() {
                    items.push(dsl_scalar(item)?);
                }
            }
            if !items.is_empty() {
                dsl.push_str(&format!("{inner_indent}{okey}: [{}]\n", items.join(", ")));
            }
        } else {
            dsl.push_str(&format!("{inner_indent}{okey}: {}\n", dsl_scalar(ov)?));
        }
    }
    dsl.push_str(&format!("{indent}}}\n"));
    Ok(())
}

fn ensure_dsl_single_line(raw: &str, label: &str) -> Result<()> {
    if raw.contains(['\0', '\r', '\n']) {
        anyhow::bail!("VP-DSL {label} 包含非法换行或空字节");
    }
    Ok(())
}

fn dsl_scalar(value: &serde_json::Value) -> Result<String> {
    match value {
        serde_json::Value::String(s) => dsl_quote(s),
        serde_json::Value::Bool(b) => Ok(b.to_string()),
        serde_json::Value::Number(n) => Ok(n.to_string()),
        _ => dsl_quote(&value.to_string()),
    }
}

fn parse_dsl_rule_line(line: &str) -> Option<(String, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("MATCH") {
        return Some(("MATCH".to_string(), "PROXY".to_string()));
    }
    let mut parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if parts.len() < 2 {
        return None;
    }
    while parts.len() >= 3
        && parts
            .last()
            .is_some_and(|p| p.eq_ignore_ascii_case("no-resolve") || p.eq_ignore_ascii_case("src"))
    {
        parts.pop();
    }
    let target = parts.pop()?.trim().to_string();
    let cond = parts.join(",");
    if target.is_empty() || cond.is_empty() {
        return None;
    }
    Some((cond, target))
}

fn is_ipv6_only_proxy(po: &serde_json::Map<String, serde_json::Value>) -> bool {
    let kind_low = po
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let is_tunnel = matches!(kind_low.as_str(), "wireguard" | "masque");
    let ipv6_policy = po
        .get("ip-version")
        .and_then(|v| v.as_str())
        .is_some_and(|s| {
            let low = s.trim().to_ascii_lowercase();
            low == "ipv6-only" || (is_tunnel && low == "ipv6")
        });
    if ipv6_policy {
        return true;
    }
    let has_v6 = po
        .get("ipv6")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    let has_v4 = po
        .get("ip")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    is_tunnel && has_v6 && !has_v4
}

/// 纯 IPv6 代理隧道无法拨号 IPv4 字面量（`1.1.1.1` / `8.8.8.8` / `8.8.4.4`）：
/// - 若所有节点均仅支持 IPv6，将 `#PROXY` 境外 DoH 直接替换为对应 IPv6 字面量（保留原 `#<DETOUR>`，不篡改 `#DIRECT`）；
/// - 若为双栈/IPv4 节点与纯 IPv6 节点共存的混合节点池，则在保留原有条目的同时追加 IPv6 `#PROXY` DoH，
///   确保切换或测速任一路径都有可用的并发 DoH 上游。
fn adapt_proxy_dns_list_for_ipv6(
    items: &[serde_json::Value],
    all_ipv6_only: bool,
) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    let push_unique = |list: &mut Vec<serde_json::Value>, s: String| {
        let val = serde_json::Value::String(s);
        if !list.contains(&val) {
            list.push(val);
        }
    };
    let cf_v6 = "https://[2606:4700:4700::1111]/dns-query#PROXY";
    let gg_v6 = "https://[2001:4860:4860::8888]/dns-query#PROXY";
    for item in items {
        let Some(raw) = item.as_str() else {
            continue;
        };
        if all_ipv6_only {
            let (base, detour) = raw
                .split_once('#')
                .map(|(b, d)| (b.trim(), Some(d.trim())))
                .unwrap_or((raw.trim(), None));
            if let Some(d) = detour {
                if !d.is_empty() && !d.eq_ignore_ascii_case("PROXY") {
                    push_unique(&mut out, raw.to_string());
                    continue;
                }
            }
            let suffix = detour.filter(|d| !d.is_empty()).unwrap_or("PROXY");
            let mapped = if base.contains("1.1.1.1") || base.contains("1.0.0.1") {
                format!("https://[2606:4700:4700::1111]/dns-query#{suffix}")
            } else if base.contains("8.8.8.8")
                || base.contains("8.8.4.4")
                || base.contains("dns.google")
            {
                format!("https://[2001:4860:4860::8888]/dns-query#{suffix}")
            } else {
                raw.to_string()
            };
            push_unique(&mut out, mapped);
        } else {
            push_unique(&mut out, raw.to_string());
        }
    }
    let has_v6_literal = out
        .iter()
        .filter_map(|v| v.as_str())
        .any(|s| s.contains("://["));
    if !all_ipv6_only || !has_v6_literal {
        push_unique(&mut out, cf_v6.to_string());
        push_unique(&mut out, gg_v6.to_string());
    }
    out
}

impl BackendCompiler for VpCoreCompiler {
    fn kernel(&self) -> KernelKind {
        KernelKind::VpCore
    }

    fn capabilities(&self) -> &CompilerCapabilities {
        const CAPS: CompilerCapabilities = CompilerCapabilities {
            supports_tun: true,
            supports_process_name: true,
            supports_domain_keyword: true,
            supports_proxy_groups: true,
            supports_url_test: true,
            supported_geosite_categories: None,
            supported_geoip_countries: None,
        };
        &CAPS
    }

    fn compile(&self, plan: &RoutingPlan) -> Result<CompiledArtifact> {
        let artifact = super::MihomoCompiler::new().compile(plan)?;
        let mut config = artifact.as_json_value()?;

        if let Some(obj) = config.as_object_mut() {
            // 过滤 VP-Core 不支持的节点（一个坏节点会让 vpcore 解析配置失败、整进程退出）：
            // 未知类型与 xhttp/httpupgrade/h2 等传输层一律剔除，并同步修剪 proxy-groups 引用
            let mut dropped: Vec<String> = Vec::new();
            if let Some(proxies) = obj.get_mut("proxies").and_then(|p| p.as_array_mut()) {
                for p in proxies.iter_mut() {
                    if let Some(po) = p.as_object_mut() {
                        sanitize_vpcore_proxy_in_place(po, plan.dns.ipv6);
                    }
                }
                proxies.retain(|p| {
                    let keep = vpcore_supports_proxy(p);
                    if !keep {
                        if let Some(name) = p.get("name").and_then(|v| v.as_str()) {
                            dropped.push(name.to_string());
                        }
                    }
                    keep
                });
            }
            if !dropped.is_empty() {
                let dropped_set: std::collections::HashSet<&str> =
                    dropped.iter().map(String::as_str).collect();
                if let Some(groups) = obj.get_mut("proxy-groups").and_then(|g| g.as_array_mut()) {
                    for g in groups.iter_mut() {
                        if let Some(members) = g.get_mut("proxies").and_then(|m| m.as_array_mut()) {
                            members.retain(|m| {
                                m.as_str().is_none_or(|name| !dropped_set.contains(name))
                            });
                            if members.is_empty() {
                                members.push(serde_json::json!("DIRECT"));
                            }
                        }
                    }
                }
                tracing::info!(
                    count = dropped.len(),
                    "VP-Core 配置已剔除其不支持的节点（保持内核可启动）"
                );
            }

            // 策略组安全加固与容灾熔断：为所有 proxy-groups 自动注入 fallback: DIRECT 保底出站，防整组失效断网
            if let Some(groups) = obj.get_mut("proxy-groups").and_then(|g| g.as_array_mut()) {
                for g in groups.iter_mut() {
                    if let Some(g_obj) = g.as_object_mut() {
                        if !g_obj.contains_key("fallback") {
                            g_obj.insert("fallback".into(), serde_json::json!("DIRECT"));
                        }
                    }
                }
            }

            // 清理特定于 Mihomo 扩展的 Geo 自动更新与进程探测专有字段
            for key in [
                "geodata-mode",
                "geo-auto-update",
                "geo-update-interval",
                "geox-url",
                "find-process-mode",
            ] {
                obj.remove(key);
            }

            // 不下发 geosite-url / geoip-url：VProxy 统一用多镜像对冲与硬链接在托管目录管理
            // 分流库（src/geo.rs）。若配置里带了这两个字段且新机磁盘尚未就绪，vpcore 启动时
            // 会同步阻塞远程拉取，导致 weak/slow 网络下内核端口迟迟不监听、GUI 一直卡在启动中；
            // 去掉后，即使缺库 vpcore 也能 0.5 秒内优雅跳过缺失规则先行拉起端口，随后 VProxy
            // 通过已就绪代理极速补全库并热重载。
            obj.remove("geosite-url");
            obj.remove("geoip-url");

            let (any_proxy_ipv6_only, all_proxies_ipv6_only) = obj
                .get("proxies")
                .and_then(|p| p.as_array())
                .map(|arr| {
                    let any = arr
                        .iter()
                        .any(|p| p.as_object().is_some_and(is_ipv6_only_proxy));
                    let all = !arr.is_empty()
                        && arr
                            .iter()
                            .all(|p| p.as_object().is_some_and(is_ipv6_only_proxy));
                    (any, all)
                })
                .unwrap_or((false, false));
            let effective_ipv6 = plan.dns.ipv6 || any_proxy_ipv6_only;

            // 保持 IPv6 双栈同步（选中纯 IPv6 出站时自动补开）
            if effective_ipv6 {
                obj.insert("ipv6".into(), serde_json::json!(true));
            }

            // TUN 模式：生成 vp_core 标准 TUN 字段与 Fake-IP DNS 联动
            if plan.inbounds.mode.has_tun() {
                // Issue #13: 针对 TUN 模式，IPv6 双栈开启时 MTU 钳制至 1280 防止二层封装突破物理 MTU (1500/1492)；
                // IPv4 设为业界标准安全尺寸 1400 (Sing-box/WireGuard 推荐)，确保 TCP MSS 正确协商，避免 10040 报错。
                let tun_mtu = if effective_ipv6 { 1280 } else { 1400 };
                let exclude_cidrs = crate::proxy::bypass_cidrs(&plan.inbounds.bypass_list);
                let mut tun_cfg = serde_json::json!({
                    "enable": true,
                    "address": "198.18.0.1",
                    "netmask": "255.255.0.0",
                    "mtu": tun_mtu,
                    "fake-ip-range": "198.18.0.0/16",
                    "auto-route": plan.inbounds.tun.auto_route,
                    "auto-detect-interface": plan.inbounds.tun.auto_detect_interface,
                    "strict": true,
                    "ring-capacity": 4194304,
                });
                if !exclude_cidrs.is_empty() {
                    if let Some(t_obj) = tun_cfg.as_object_mut() {
                        t_obj.insert(
                            "route-exclude-address".into(),
                            serde_json::json!(exclude_cidrs),
                        );
                    }
                }
                if effective_ipv6 {
                    if let Some(t_obj) = tun_cfg.as_object_mut() {
                        t_obj.insert("ipv6".into(), serde_json::json!(true));
                        t_obj.insert("address6".into(), serde_json::json!("fdfe:dcba:9876::1/64"));
                        t_obj.insert("fake-ip-range6".into(), serde_json::json!("fc00::/18"));
                    }
                }
                obj.insert("tun".into(), tun_cfg);
            } else {
                obj.remove("tun");
            }

            // 清理与归一可能由 Rhai 脚本 / YAML 覆写引入的 kebab-case / snake_case 重名别名，
            // 防止 vp-config 反序列化时抛出 `duplicate field` 错误（如 dns.enhanced_mode vs enhanced-mode）。
            dedup_alias_keys(
                obj,
                &[
                    ("mixed-port", &["mixed_port"]),
                    ("allow-lan", &["allow_lan"]),
                    ("bind-address", &["bind_address"]),
                    ("log-level", &["log_level"]),
                    ("external-controller", &["external_controller"]),
                    ("proxy-groups", &["proxy_groups"]),
                    ("rule-providers", &["rule_providers"]),
                    ("proxy-providers", &["proxy_providers"]),
                ],
            );
            if let Some(tun) = obj.get_mut("tun").and_then(|t| t.as_object_mut()) {
                dedup_alias_keys(
                    tun,
                    &[
                        ("fake-ip-range", &["fake_ip_range"]),
                        ("fake-ip-range6", &["fake_ip_range6"]),
                        ("auto-route", &["auto_route"]),
                        ("auto-route-mode", &["auto_route_mode"]),
                        ("auto-detect-interface", &["auto_detect_interface"]),
                        ("strict", &["strict-route", "strict_route"]),
                        ("dns-hijack", &["dns_hijack"]),
                        ("route-address", &["route_address"]),
                        ("route-exclude-address", &["route_exclude_address"]),
                        ("ring-capacity", &["ring_capacity"]),
                    ],
                );
            }

            if let Some(dns) = obj.get_mut("dns").and_then(|d| d.as_object_mut()) {
                dedup_alias_keys(
                    dns,
                    &[
                        ("enhanced-mode", &["enhanced_mode"]),
                        ("default-nameserver", &["default_nameserver"]),
                        ("fake-ip-range", &["fake_ip_range"]),
                        ("fake-ip-range6", &["fake_ip_range6"]),
                        ("fake-ip-filter", &["fake_ip_filter"]),
                        ("nameserver-policy", &["nameserver_policy"]),
                        ("fallback-filter", &["fallback_filter"]),
                        ("respect-rules", &["respect_rules"]),
                        ("proxy-server-nameserver", &["proxy_server_nameserver"]),
                    ],
                );
                if let Some(ff) = dns
                    .get_mut("fallback-filter")
                    .and_then(|v| v.as_object_mut())
                {
                    dedup_alias_keys(ff, &[("geoip-code", &["geoip_code"])]);
                }
                if plan.inbounds.mode.has_tun() {
                    dns.insert("enhanced-mode".into(), serde_json::json!("fake-ip"));
                    dns.insert("fake-ip-range".into(), serde_json::json!("198.18.0.0/16"));
                    if effective_ipv6 {
                        dns.insert("fake-ip-range6".into(), serde_json::json!("fc00::/18"));
                    }
                }
                if effective_ipv6 {
                    dns.insert("ipv6".into(), serde_json::json!(true));
                }
                // VP-Core 现已原生支持 DNS `respect-rules` 与 `#PROXY` detour：
                // 为境外 DoH（`dns.nameserver` 及 `nameserver-policy["geosite:geolocation-!cn"]`）统一附加 `#PROXY`，
                // 确保即使规则表中含有 `IP-CIDR,1.1.1.1/32,DIRECT` 等直连规则，海外 DNS 解析仍强制走代理隧道，杜绝 Rule 模式 DNS 泄露。
                let pin_proxy_detour = |url: &str| -> String {
                    let trimmed = url.trim();
                    if trimmed.contains('#') {
                        trimmed.to_string()
                    } else {
                        format!("{trimmed}#PROXY")
                    }
                };
                let overseas_pinned: Vec<serde_json::Value> = plan
                    .dns
                    .overseas_nameservers
                    .iter()
                    .map(|u| serde_json::Value::String(pin_proxy_detour(u)))
                    .collect();
                let mut final_overseas = overseas_pinned.clone();
                if any_proxy_ipv6_only {
                    final_overseas =
                        adapt_proxy_dns_list_for_ipv6(&final_overseas, all_proxies_ipv6_only);
                }
                if let Some(nsp) = dns
                    .get_mut("nameserver-policy")
                    .and_then(|p| p.as_object_mut())
                {
                    if let Some(geo_non_cn) = nsp.get_mut("geosite:geolocation-!cn") {
                        if let Some(arr) = geo_non_cn.as_array_mut() {
                            for item in arr.iter_mut() {
                                if let Some(s) = item.as_str() {
                                    *item = serde_json::Value::String(pin_proxy_detour(s));
                                }
                            }
                            if any_proxy_ipv6_only {
                                *arr = adapt_proxy_dns_list_for_ipv6(arr, all_proxies_ipv6_only);
                            }
                        } else if let Some(s) = geo_non_cn.as_str() {
                            let pinned = serde_json::Value::String(pin_proxy_detour(s));
                            if any_proxy_ipv6_only {
                                *geo_non_cn = serde_json::Value::Array(
                                    adapt_proxy_dns_list_for_ipv6(&[pinned], all_proxies_ipv6_only),
                                );
                            } else {
                                *geo_non_cn = pinned;
                            }
                        }
                    }
                }
                if !final_overseas.is_empty()
                    && dns
                        .get("nameserver")
                        .is_some_and(|cur| *cur == serde_json::json!(plan.dns.overseas_nameservers))
                {
                    dns.insert(
                        "nameserver".into(),
                        serde_json::Value::Array(final_overseas),
                    );
                } else if any_proxy_ipv6_only
                    && plan.routing_mode != crate::proxy::types::RoutingMode::Direct
                    && !matches!(plan.default_action, crate::proxy::ir::IRAction::Direct)
                {
                    if let Some(cur) = dns.get_mut("nameserver").and_then(|v| v.as_array_mut()) {
                        *cur = adapt_proxy_dns_list_for_ipv6(cur, all_proxies_ipv6_only);
                    }
                }
            }

            // 过滤与平滑适配 vp_core 不支持的非国家代码 GEOIP 规则（如 GEOIP,google / GEOIP,telegram）
            if let Some(rules) = obj.get_mut("rules").and_then(|r| r.as_array_mut()) {
                let mut new_rules = Vec::with_capacity(rules.len());
                let mut existing_geosites = std::collections::HashSet::new();

                for r in rules.iter() {
                    if let Some(s) = r.as_str() {
                        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
                        if parts.len() >= 3 && parts[0].eq_ignore_ascii_case("GEOSITE") {
                            existing_geosites.insert(parts[1].to_ascii_lowercase());
                        }
                    }
                }

                for r in rules.drain(..) {
                    if let Some(s) = r.as_str() {
                        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
                        if parts.len() >= 3 && parts[0].eq_ignore_ascii_case("GEOIP") {
                            let code = parts[1];
                            if is_valid_vpcore_geoip_code(code) {
                                new_rules.push(r);
                            } else {
                                let cat = code.to_ascii_lowercase();
                                if !existing_geosites.contains(&cat)
                                    && crate::geo::has_geosite_category(&cat)
                                {
                                    let target = parts[2];
                                    new_rules.push(serde_json::Value::String(format!(
                                        "GEOSITE,{cat},{target}"
                                    )));
                                    existing_geosites.insert(cat);
                                } else {
                                    tracing::warn!(
                                        code = %code,
                                        "VP-Core 的 GeoIP 数据库仅支持双字母国家码与 LAN/PRIVATE，已自动过滤/忽略非法规则: {s}"
                                    );
                                }
                            }
                        } else if parts.len() >= 3
                            && (parts[0].eq_ignore_ascii_case("IP-CIDR")
                                || parts[0].eq_ignore_ascii_case("IP-CIDR6"))
                        {
                            let cidr = parts[1];
                            let is_private = crate::hostutil::is_private_cidr(cidr)
                                || cidr == "0.0.0.0/8"
                                || cidr.starts_with("127.")
                                || cidr.starts_with("198.18.")
                                || cidr.starts_with("224.")
                                || cidr.starts_with("240.")
                                || cidr.starts_with("255.255.");
                            if is_private {
                                let prefix = parts[0];
                                new_rules.push(serde_json::Value::String(format!(
                                    "{prefix},{cidr},DIRECT,no-resolve"
                                )));
                            } else {
                                new_rules.push(r);
                            }
                        } else if parts.len() >= 3
                            && (parts[0].eq_ignore_ascii_case("DOMAIN")
                                || parts[0].eq_ignore_ascii_case("DOMAIN-SUFFIX"))
                        {
                            let d = parts[1].to_ascii_lowercase();
                            if matches!(
                                d.as_str(),
                                "localhost"
                                    | "lan"
                                    | "local"
                                    | "internal"
                                    | "ip6-localhost"
                                    | "ip6-loopback"
                            ) {
                                let prefix = parts[0];
                                new_rules.push(serde_json::Value::String(format!(
                                    "{prefix},{},DIRECT",
                                    parts[1]
                                )));
                            } else {
                                new_rules.push(r);
                            }
                        } else {
                            new_rules.push(r);
                        }
                    } else {
                        new_rules.push(r);
                    }
                }
                *rules = new_rules;
            }
        }

        let yaml = serde_yaml::to_string(&config)?;
        Ok(CompiledArtifact::Yaml(yaml))
    }
}

pub(crate) fn is_valid_vpcore_geoip_code(code: &str) -> bool {
    let code = code.trim();
    if code.len() == 2 && code.chars().all(|c| c.is_ascii_alphabetic()) {
        return true;
    }
    code.eq_ignore_ascii_case("LAN") || code.eq_ignore_ascii_case("PRIVATE")
}

fn coalesce_non_empty_alias(
    po: &mut serde_json::Map<String, serde_json::Value>,
    canonical: &str,
    aliases: &[&str],
) {
    let mut chosen: Option<serde_json::Value> = None;
    for key in aliases {
        let Some(val) = po.remove(*key) else {
            continue;
        };
        let keep = match &val {
            serde_json::Value::Null => false,
            serde_json::Value::String(s) => !s.trim().is_empty(),
            _ => true,
        };
        if keep && chosen.is_none() {
            chosen = Some(val);
        }
    }
    if let Some(val) = chosen {
        po.insert(canonical.to_string(), val);
    }
}

/// 将单条 Clash 代理对象归一化为 VP-Core 兼容格式（运行时编译与批量测速探针共用）。
pub(crate) fn sanitize_vpcore_proxy_in_place(
    po: &mut serde_json::Map<String, serde_json::Value>,
    ipv6: bool,
) {
    if let Some(ty) = po
        .get("type")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
    {
        po.insert("type".into(), serde_json::json!(ty));
    }

    // "raw" 是部分订阅源的 tcp 别名，vp-core 不识别，归一成 tcp
    let mut network_lower = po
        .get("network")
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if network_lower == "raw" {
        network_lower = "tcp".to_string();
        po.insert("network".into(), serde_json::json!("tcp"));
    } else if network_lower == "websocket" {
        network_lower = "ws".to_string();
        po.insert("network".into(), serde_json::json!("ws"));
    } else if !network_lower.is_empty() {
        po.insert("network".into(), serde_json::json!(network_lower));
    }

    let is_tcp_family = matches!(network_lower.as_str(), "" | "tcp");
    if po.get("flow").and_then(|v| v.as_str()).is_some_and(|s| {
        !is_tcp_family || s.trim().is_empty() || s.trim().eq_ignore_ascii_case("none")
    }) {
        po.remove("flow");
    }

    if let Some(ro) = po.get_mut("reality-opts").and_then(|v| v.as_object_mut()) {
        if let Some(sid) = ro.get("short-id").and_then(|v| v.as_u64()) {
            ro.insert("short-id".into(), serde_json::json!(sid.to_string()));
        }
    }

    let ty = po
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    // 补全所有支持 UDP 协议的节点 udp: true 标记 (特别是 Hysteria2 / Tuic / WireGuard / SS 等)
    if matches!(
        ty.as_str(),
        "hysteria"
            | "hysteria2"
            | "hy2"
            | "tuic"
            | "juicity"
            | "wireguard"
            | "masque"
            | "ss"
            | "vmess"
            | "vless"
            | "trojan"
    ) && !po.contains_key("udp")
    {
        po.insert("udp".into(), serde_json::json!(true));
    }

    coalesce_non_empty_alias(po, "ip-version", &["ip-version", "ip_version"]);
    if ty == "wireguard" {
        normalize_vpcore_wireguard_addrs(po);
    }

    // Issue #13: 针对基于 UDP/QUIC 的协议 (Hysteria2/Tuic/WireGuard/Masque)，
    // 当开启 IPv6 或目标服务器为 IPv6 地址时，Windows PPPoE/局域网下默认 1500/1452 MTU
    // 会引发 WSAEMSGSIZE (10040) "数据报套接字上的消息大于内部缓冲区" 警告。
    // 钳制其最大 MTU: IPv6 环境设为 1280 (RFC 8200 标准 IPv6 保证尺寸)，IPv4 设为 1360 (留足封装开销)。
    if matches!(
        ty.as_str(),
        "hysteria" | "hysteria2" | "hy2" | "tuic" | "wireguard" | "masque"
    ) {
        let is_ipv6_dest = po
            .get("server")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.contains(':'));
        let has_ipv6_tunnel = po
            .get("ipv6")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        let has_ipv6_policy = po
            .get("ip-version")
            .and_then(|v| v.as_str())
            .is_some_and(|s| s.to_ascii_lowercase().contains("ipv6"));
        let safe_mtu = if ipv6 || is_ipv6_dest || has_ipv6_tunnel || has_ipv6_policy {
            1280
        } else {
            1360
        };
        if let Some(m) = po.get("mtu").and_then(|v| v.as_u64()) {
            if m > safe_mtu {
                po.insert("mtu".into(), serde_json::json!(safe_mtu));
            }
        } else {
            po.insert("mtu".into(), serde_json::json!(safe_mtu));
        }
    }

    // 彻底清理重名 alias 字段，跳过空串/null，防止空字段覆盖有效值或触发 serde duplicate field 错误
    coalesce_non_empty_alias(
        po,
        "servername",
        &["server_name", "server-name", "sni", "servername"],
    );
    coalesce_non_empty_alias(
        po,
        "skip-cert-verify",
        &[
            "skip-cert-verify",
            "skip_cert_verify",
            "allowInsecure",
            "allow_insecure",
            "insecure",
        ],
    );
    coalesce_non_empty_alias(
        po,
        "congestion-controller",
        &[
            "congestion-control",
            "congestion_control",
            "congestion-controller",
            "congestion_controller",
        ],
    );
    coalesce_non_empty_alias(
        po,
        "client-fingerprint",
        &["client-fingerprint", "client_fingerprint", "fp"],
    );
    coalesce_non_empty_alias(po, "ports", &["ports", "mport"]);
    coalesce_non_empty_alias(po, "auth-str", &["auth-str", "auth_str"]);
    if ty == "hysteria" {
        for empty_key in ["auth", "obfs", "obfs-password", "obfs_password"] {
            if po
                .get(empty_key)
                .and_then(|v| v.as_str())
                .is_some_and(|s| s.trim().is_empty())
            {
                po.remove(empty_key);
            }
        }
        if let Some(p_raw) = po
            .get("protocol")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_ascii_lowercase())
        {
            if p_raw.is_empty() {
                po.insert("protocol".into(), serde_json::json!("udp"));
            } else if p_raw == "wechat_video" {
                po.insert("protocol".into(), serde_json::json!("wechat-video"));
            } else {
                po.insert("protocol".into(), serde_json::json!(p_raw));
            }
        }
    }

    // 剥离大陆防火墙(GFW)全网阻断丢包的 ECH 扩展，防止触发黑洞导致代理出站硬超时
    po.remove("ech");
    po.remove("ech-opts");

    // 补齐 WebSocket 握手标准 User-Agent 标头，防止被 Cloudflare WAF 识别拦截 (400 Bad Request)
    if let Some(ws_opts) = po.get_mut("ws-opts").and_then(|v| v.as_object_mut()) {
        let headers = ws_opts
            .entry("headers")
            .or_insert_with(|| serde_json::json!({}));
        if let Some(h) = headers.as_object_mut() {
            if !h.keys().any(|k| k.eq_ignore_ascii_case("user-agent")) {
                h.insert(
                    "User-Agent".into(),
                    serde_json::json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36"),
                );
            }
        }
    }
}

/// 将 WireGuard 的 `ip` / `address` / `local-address` / `ipv6` 字段规范化为 VP-Core `WgCfg`
/// 可反序列化的标量字符串 `ip`（首个 IPv4，可选）与 `ipv6`（首个 IPv6，可选）。
fn normalize_vpcore_wireguard_addrs(po: &mut serde_json::Map<String, serde_json::Value>) {
    let mut v4: Option<String> = None;
    let mut v6: Option<String> = None;
    let mut inspect_raw = |raw: &str| {
        for part in raw.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            let bare = trimmed
                .split('/')
                .next()
                .unwrap_or("")
                .trim()
                .trim_start_matches('[')
                .trim_end_matches(']');
            if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
                match ip {
                    std::net::IpAddr::V4(_) if v4.is_none() => v4 = Some(trimmed.to_string()),
                    std::net::IpAddr::V6(_) if v6.is_none() => v6 = Some(trimmed.to_string()),
                    _ => {}
                }
            }
        }
    };

    for key in [
        "ipv6",
        "ip6",
        "ip",
        "address",
        "local-address",
        "local_address",
    ] {
        if let Some(val) = po.remove(key) {
            match val {
                serde_json::Value::String(s) => inspect_raw(&s),
                serde_json::Value::Array(arr) => {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            inspect_raw(s);
                        }
                    }
                }
                _ => {}
            }
        }
    }
    if let Some(ip4) = v4 {
        po.insert("ip".into(), serde_json::json!(ip4));
    }
    if let Some(ip6) = v6 {
        po.insert("ipv6".into(), serde_json::json!(ip6));
    }
}

/// 将对象内与 `canonical` 同义的蛇形/别名键移除并将值合并到规范键（保留后写入的别名值）。
fn dedup_alias_keys(
    map: &mut serde_json::Map<String, serde_json::Value>,
    pairs: &[(&str, &[&str])],
) {
    for &(canonical, aliases) in pairs {
        let mut override_val = None;
        for &alias in aliases {
            if let Some(val) = map.remove(alias) {
                override_val = Some(val);
            }
        }
        if let Some(val) = override_val {
            map.insert(canonical.to_string(), val);
        }
    }
}

/// VP-Core 可运行的节点类型与传输层白名单（内核遇到未知类型/传输会整进程拒绝启动）
pub(crate) fn vpcore_supports_proxy(p: &serde_json::Value) -> bool {
    let ty = p
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let type_ok = matches!(
        ty.as_str(),
        "ss" | "ssr"
            | "vmess"
            | "vless"
            | "trojan"
            | "anytls"
            | "hysteria"
            | "hysteria2"
            | "hy2"
            | "tuic"
            | "juicity"
            | "http"
            | "https"
            | "socks5"
            | "socks"
            | "snell"
            | "ssh"
            | "brook"
            | "mieru"
            | "naive"
            | "naiveproxy"
            | "wireguard"
            | "tailscale"
            | "masque"
            | "openvpn"
    );
    if !type_ok {
        return false;
    }
    let net = p
        .get("network")
        .and_then(|v| v.as_str())
        .unwrap_or("tcp")
        .trim()
        .to_ascii_lowercase();
    if ty == "hysteria" {
        let hy_proto = p
            .get("protocol")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        return matches!(net.as_str(), "" | "tcp" | "udp")
            && matches!(
                hy_proto.as_str(),
                "" | "udp" | "wechat-video" | "wechat_video"
            );
    }
    if matches!(ty.as_str(), "masque" | "wireguard" | "tailscale") {
        return matches!(net.as_str(), "" | "tcp" | "udp");
    }
    // xhttp/splithttp、httpupgrade、h2 已由 VP-Core 1.7.4 原生支持
    matches!(
        net.as_str(),
        "" | "tcp" | "ws" | "grpc" | "http" | "h2" | "httpupgrade" | "xhttp" | "splithttp" | "udp"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::Node;
    use crate::proxy::{MihomoConfigOptions, ProxyMode};
    use serde_json::json;

    fn test_node(proto: &str, config: serde_json::Value) -> Node {
        Node {
            id: "test-node-1".into(),
            source_id: None,
            name: "Test Node".into(),
            protocol: proto.into(),
            server: "1.2.3.4".into(),
            port: 443,
            config,
            raw: String::new(),
            country: Some("US".into()),
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn test_vpcore_compiler_basic_structure() {
        let node = test_node(
            "ss",
            json!({
                "cipher": "aes-128-gcm",
                "password": "pwd"
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            controller_secret: "sec".into(),
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(yaml.contains("mixed-port: 7890"));
        assert!(
            yaml.contains("external-controller: 127.0.0.1:9090") || yaml.contains("127.0.0.1:9090")
        );
        assert!(yaml.contains("proxies:"));
        assert!(yaml.contains("proxy-groups:"));
        assert!(yaml.contains("rules:"));
        assert!(!yaml.contains("geox-url:"));
        assert!(!yaml.contains("geosite-url:"));
        assert!(!yaml.contains("geoip-url:"));
        // 节点域名抗污染：DNS 上游必须扩充为多路并集（UDP 双雄 + DoH）
        assert!(yaml.contains("223.5.5.5"));
        assert!(yaml.contains("119.29.29.29"));
    }

    #[test]
    fn test_vpcore_compiler_tun_mode() {
        let node = test_node(
            "vless",
            json!({
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000040",
                "tls": true,
                "flow": "xtls-rprx-vision",
                "network": "tcp"
            }),
        );
        let options = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(yaml.contains("tun:"));
        assert!(yaml.contains("enable: true"));
        assert!(yaml.contains("198.18.0.1"));
        assert!(yaml.contains("auto-route: true"));
        assert!(yaml.contains("auto-detect-interface: true"));
        assert!(yaml.contains("strict: true"));
        assert!(
            yaml.contains("GEOIP,CN,DIRECT,no-resolve"),
            "VP-Core 必须为 GEOIP,CN 附带 no-resolve，避免 Fake-IP 触发本地 DNS 泄露:\n{yaml}"
        );
        let parsed: serde_yaml::Value = serde_yaml::from_str(&yaml).expect("valid yaml");
        let nameservers = parsed["dns"]["nameserver"]
            .as_sequence()
            .expect("dns.nameserver");
        assert!(
            !nameservers
                .iter()
                .any(|v| matches!(v.as_str(), Some("223.5.5.5" | "119.29.29.29"))),
            "dns.nameserver 不得强塞明文 UDP DNS: {nameservers:?}"
        );

        // 规则模式 + 默认 CN DoH 时，VP-Core 通过 respect-rules + #PROXY 把境外 DoH 走代理，避免本地 DNS 泄露；
        // 即使 YAML 覆写里带有 nameserver-policy，也保留该境外 DoH#PROXY 路由
        let mut with_policy_override = options.clone();
        with_policy_override.override_yaml = Some(
            "dns:\n  nameserver-policy:\n    \"+.example.cn\":\n      - https://223.5.5.5/dns-query\n"
                .into(),
        );
        let p2 = crate::proxy::ir::lower_options_to_ir(&with_policy_override, Some(&node));
        let y2 = match VpCoreCompiler.compile(&p2).expect("compile success") {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };
        let parsed2: serde_yaml::Value = serde_yaml::from_str(&y2).expect("valid yaml");
        assert_eq!(
            parsed2["dns"]["respect-rules"],
            serde_yaml::Value::Bool(true)
        );
        assert_eq!(
            parsed2["dns"]["nameserver"][0].as_str(),
            Some("https://1.1.1.1/dns-query#PROXY")
        );

        // 所有由 TrafficRule::IpCidr 降阶生成的公网 IP-CIDR 规则在 Rule 模式下也必须带 no-resolve，
        // 避免任意海外域名在命中 MATCH,PROXY 前触发本地 DNS 查询。
        let mut opts_with_public_cidr = options;
        opts_with_public_cidr.rules.push(crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::IpCidr("149.154.165.136/32".into()),
            action: crate::proxy::RuleAction::Proxy,
        });
        opts_with_public_cidr.rules.push(crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::IpCidr("1.1.1.1/32".into()),
            action: crate::proxy::RuleAction::Direct,
        });
        let p3 = crate::proxy::ir::lower_options_to_ir(&opts_with_public_cidr, Some(&node));
        let y3 = match VpCoreCompiler.compile(&p3).expect("compile success") {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };
        assert!(
            y3.contains("IP-CIDR,149.154.165.136/32,PROXY,no-resolve"),
            "公网 IP-CIDR 规则必须带 no-resolve:\n{y3}"
        );
        assert!(
            y3.contains("IP-CIDR,1.1.1.1/32,DIRECT,no-resolve"),
            "公网 DIRECT IP-CIDR 规则必须带 no-resolve:\n{y3}"
        );
    }

    #[test]
    fn test_vpcore_compiler_hy2_tun_full() {
        let node = test_node(
            "hysteria2",
            json!({
                "mport": "20000-30000",
                "name": "test-hy2-node",
                "password": "test-password-12345",
                "port": 20000,
                "ports": "20000-30000",
                "server": "203.0.113.1",
                "skip-cert-verify": true,
                "sni": "example.com",
                "type": "hysteria2",
                "udp": true
            }),
        );
        let options = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };
        assert!(yaml.contains("type: hysteria2"));
        assert!(yaml.contains("server: 203.0.113.1"));
        assert!(yaml.contains("tun:"));
    }

    /// 境内 DoH 污染免疫注入对 VP-Core 同样生效：VP-Core 编译器复用 Mihomo 编译器
    /// 作为基础，GEOSITE,google/youtube 必须随管线插入第一条 GEOIP,CN 之前
    /// （vp-core 内核原生支持 GEOSITE 与 geosite.dat 自动下载，注入规则可直接生效）。
    #[test]
    fn test_vpcore_compiler_injects_dns_poison_overrides() {
        let node = test_node(
            "ss",
            json!({
                "cipher": "aes-128-gcm",
                "password": "pwd"
            }),
        );
        let options = MihomoConfigOptions {
            mode: ProxyMode::System,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(
            yaml.contains("GEOSITE,google,PROXY") && yaml.contains("GEOSITE,youtube,PROXY"),
            "vp_core 配置应注入污染免疫规则:\n{yaml}"
        );
        let inject_pos = yaml
            .find("GEOSITE,google,PROXY")
            .expect("注入规则存在性已在上一断言保证");
        let cn_pos = yaml.find("GEOIP,CN").expect("默认推荐规则应包含 GEOIP,CN");
        assert!(
            inject_pos < cn_pos,
            "注入规则必须插在第一条 GEOIP,CN 之前（inject={inject_pos}, cn={cn_pos}）"
        );
    }

    #[test]
    fn test_vpcore_compiler_filters_invalid_geoip_rules() {
        assert!(is_valid_vpcore_geoip_code("CN"));
        assert!(is_valid_vpcore_geoip_code("us"));
        assert!(is_valid_vpcore_geoip_code("LAN"));
        assert!(is_valid_vpcore_geoip_code("PRIVATE"));
        assert!(!is_valid_vpcore_geoip_code("google"));
        assert!(!is_valid_vpcore_geoip_code("GOOGLE"));
        assert!(!is_valid_vpcore_geoip_code("telegram"));
        assert!(!is_valid_vpcore_geoip_code("CN-CIDR"));

        let node = test_node(
            "ss",
            json!({
                "cipher": "aes-128-gcm",
                "password": "pwd"
            }),
        );
        let options = MihomoConfigOptions {
            override_yaml: Some(
                r#"
rules:
  - GEOSITE,google,美国节点
  - GEOIP,google,美国节点,no-resolve
  - GEOIP,CN,DIRECT,no-resolve
"#
                .into(),
            ),
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(yaml.contains("GEOIP,CN,DIRECT,no-resolve") || yaml.contains("GEOIP,CN,DIRECT"));
        assert!(!yaml.contains("GEOIP,google"));
        assert!(yaml.contains("GEOSITE,google"));
    }

    #[test]
    fn test_vpcore_compiler_accepts_juicity_primary_node() {
        let node = test_node(
            "juicity",
            json!({
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000055",
                "password": "pw",
                "sni": "example.com",
                "congestion-control": "bbr",
                "congestion_control": "bbr",
                "insecure": true,
                "allowInsecure": true,
                "pinned-cert-chain": "ABCD",
                "pinned_cert_chain": "ABCD"
            }),
        );
        let plan =
            crate::proxy::ir::lower_options_to_ir(&MihomoConfigOptions::default(), Some(&node));
        let artifact = VpCoreCompiler
            .compile(&plan)
            .expect("juicity 主节点应可编译");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };
        assert!(
            yaml.contains("type: juicity"),
            "juicity 节点应透传:\n{yaml}"
        );
        assert!(
            !yaml.contains("allowInsecure"),
            "insecure alias 必须归一:\n{yaml}"
        );
        assert!(
            !yaml.contains("congestion_control"),
            "congestion alias 必须归一:\n{yaml}"
        );
        assert!(
            !yaml.contains("pinned_cert_chain"),
            "pinned alias 必须归一:\n{yaml}"
        );
        assert!(
            yaml.contains("skip-cert-verify: true"),
            "insecure 应归一为 skip-cert-verify 并保留:\n{yaml}"
        );
        assert!(
            yaml.contains("congestion-controller:"),
            "congestion-controller 应保留:\n{yaml}"
        );
        assert!(
            yaml.contains("pinned-cert-chain"),
            "pinned-cert-chain 应保留:\n{yaml}"
        );
    }

    #[test]
    fn test_vpcore_compiler_drops_unsupported_nodes_and_prunes_groups() {
        let node = test_node(
            "vless",
            json!({"uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000050"}),
        );
        let options = MihomoConfigOptions {
            url_test: true,
            url_test_size: 5,
            url_test_nodes: vec![
                json!({
                    "name": "good-ws", "type": "vless", "server": "1.2.3.4", "port": 443,
                    "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000051", "network": "ws"
                }),
                json!({
                    "name": "good-xhttp", "type": "vless", "server": "1.2.3.4", "port": 443,
                    "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000052", "network": "xhttp",
                    "xhttp-opts": { "path": "/dl", "mode": "packet-up" }
                }),
                json!({
                    "name": "raw-alias", "type": "vmess", "server": "1.2.3.4", "port": 80,
                    "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000053", "alterId": "0",
                    "cipher": "auto", "network": "raw"
                }),
                json!({
                    "name": "good-juicity", "type": "juicity", "server": "1.2.3.4", "port": 8443,
                    "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000054", "password": "pw",
                    "congestion-control": "bbr", "congestion_control": "bbr",
                    "insecure": true, "allowInsecure": true
                }),
            ],
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(yaml.contains("good-ws"), "ws 节点应保留:\n{yaml}");
        assert!(
            yaml.contains("good-xhttp"),
            "xhttp 传输已由 VP-Core 原生支持，节点应保留:\n{yaml}"
        );
        assert!(
            yaml.contains("xhttp-opts"),
            "xhttp-opts 应透传给 vp-core:\n{yaml}"
        );
        assert!(
            yaml.contains("raw-alias"),
            "raw 传输应归一为 tcp 后保留:\n{yaml}"
        );
        assert!(
            yaml.contains("good-juicity"),
            "juicity 已由 VP-Core 原生支持，节点应保留:\n{yaml}"
        );
        assert!(
            !yaml.contains("allowInsecure"),
            "insecure 重名 alias 必须归一成 skip-cert-verify:\n{yaml}"
        );
        assert!(
            yaml.contains("skip-cert-verify"),
            "insecure 应归一为 skip-cert-verify:\n{yaml}"
        );
        assert!(
            !yaml.contains("congestion_control"),
            "congestion_control 重名 alias 必须归一:\n{yaml}"
        );
        assert!(
            !yaml.contains("network: raw"),
            "raw 必须归一成 tcp:\n{yaml}"
        );
    }

    #[test]
    fn test_vpcore_compiler_strips_ech_and_injects_ws_ua() {
        let node = test_node(
            "vless",
            json!({
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000060",
                "tls": true,
                "network": "ws",
                "ech-opts": {
                    "enable": true,
                    "query-server-name": "cloudflare-ech.com"
                },
                "ws-opts": {
                    "path": "/test?ed=2048",
                    "headers": {
                        "Host": "example.com"
                    }
                }
            }),
        );
        let options = MihomoConfigOptions::default();
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        // 必须彻底剥离 ech-opts，防止 GFW 黑洞静默丢包超时
        assert!(!yaml.contains("ech-opts"), "ech-opts 必须被剥离:\n{yaml}");
        assert!(
            !yaml.contains("cloudflare-ech.com"),
            "ech 查询名必须被剥离:\n{yaml}"
        );

        // 必须注入标准 User-Agent 标头防止 Cloudflare 400 Bad Request
        assert!(
            yaml.contains("User-Agent: Mozilla/5.0"),
            "必须补全 User-Agent 标头:\n{yaml}"
        );
    }

    #[test]
    fn test_vpcore_supports_proxy_whitelist() {
        use serde_json::json;
        let ok = |mut v: serde_json::Value| {
            v["name"] = json!("t");
            vpcore_supports_proxy(&v)
        };
        assert!(ok(json!({"type": "vless"})));
        assert!(ok(json!({"type": "vmess", "network": "ws"})));
        assert!(ok(json!({"type": "vmess", "network": "http"})));
        assert!(ok(json!({"type": "ss"})));
        assert!(ok(json!({"type": "trojan", "network": "grpc"})));
        assert!(ok(json!({"type": "hysteria2"})));
        assert!(ok(json!({"type": "hysteria2", "network": "udp"})));
        assert!(ok(json!({"type": "tuic", "network": "udp"})));
        assert!(ok(json!({"type": "wireguard", "network": "udp"})));
        // xhttp/splithttp、httpupgrade、h2 已由 VP-Core 1.7.4 原生支持
        assert!(ok(json!({"type": "vless", "network": "xhttp"})));
        assert!(ok(json!({"type": "vless", "network": "splithttp"})));
        assert!(ok(json!({"type": "vless", "network": "httpupgrade"})));
        assert!(ok(json!({"type": "vless", "network": "h2"})));
        assert!(ok(json!({"type": "masque"})));
        assert!(ok(json!({"type": "masque", "network": "udp"})));
        assert!(ok(json!({"type": "hysteria"})));
        assert!(ok(json!({"type": "hysteria", "protocol": "wechat-video"})));
        assert!(!ok(json!({"type": "hysteria", "protocol": "faketcp"})));
        assert!(!ok(json!({"type": "hysteria", "network": "ws"})));
    }

    #[test]
    fn test_vpcore_incompatibility_detection() {
        use crate::kernel::is_node_incompatible_with_vpcore;
        let mk = |proto: &str, config: serde_json::Value, raw: &str| Node {
            id: "t".into(),
            source_id: None,
            name: "t".into(),
            protocol: proto.into(),
            server: "1.2.3.4".into(),
            port: 443,
            raw: raw.into(),
            config,
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };

        // xhttp/splithttp、httpupgrade、h2 已由 VP-Core 1.7.4 原生支持，不再视为不兼容
        assert!(
            is_node_incompatible_with_vpcore(&mk("vless", json!({"network": "xhttp"}), ""))
                .is_none()
        );
        assert!(is_node_incompatible_with_vpcore(&mk(
            "vmess",
            json!({"network": "httpupgrade"}),
            ""
        ))
        .is_none());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "vless",
            json!({}),
            "vless://a@1.2.3.4:443?network=xhttp#x"
        ))
        .is_none());
        // mKCP 仍是 Xray 专有传输，继续拦截
        assert!(
            is_node_incompatible_with_vpcore(&mk("vless", json!({"network": "mkcp"}), ""))
                .is_some()
        );
        assert!(is_node_incompatible_with_vpcore(&mk("masque", json!({}), "")).is_none());
        // http / ws / tcp 传输自 HTTP 伪装传输落地后均受支持
        assert!(
            is_node_incompatible_with_vpcore(&mk("vless", json!({"network": "http"}), ""))
                .is_none()
        );
        assert!(
            is_node_incompatible_with_vpcore(&mk("vless", json!({"network": "ws"}), "")).is_none()
        );
        assert!(is_node_incompatible_with_vpcore(&mk("ss", json!({}), "")).is_none());

        // Hysteria v1：udp / wechat-video 兼容 VP-Core，faketcp 回退 Mihomo
        assert!(
            is_node_incompatible_with_vpcore(&mk("hysteria", json!({"protocol": "udp"}), ""))
                .is_none()
        );
        assert!(is_node_incompatible_with_vpcore(&mk(
            "hysteria",
            json!({"protocol": "wechat-video"}),
            ""
        ))
        .is_none());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "hysteria",
            json!({"protocol": "faketcp"}),
            ""
        ))
        .is_some());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "hysteria",
            json!({}),
            "hysteria://1.2.3.4:443/?protocol=faketcp#hy1"
        ))
        .is_some());

        // OpenVPN 兼容性：CBC/SHA1 遗留套件不兼容，AEAD/GCM 兼容
        assert!(is_node_incompatible_with_vpcore(&mk(
            "openvpn",
            json!({"cipher": "AES-128-CBC", "auth": "SHA1"}),
            ""
        ))
        .is_some());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "openvpn",
            json!({"cipher": "AES-256-CBC"}),
            ""
        ))
        .is_some());
        assert!(is_node_incompatible_with_vpcore(&mk("openvpn", json!({}), "")).is_some());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "openvpn",
            json!({"cipher": "AES-128-GCM"}),
            ""
        ))
        .is_none());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "openvpn",
            json!({"cipher": "CHACHA20-POLY1305"}),
            ""
        ))
        .is_none());
        assert!(is_node_incompatible_with_vpcore(&mk(
            "openvpn",
            json!({"cipher": "AES-128-GCM", "auth": "SHA1"}),
            ""
        ))
        .is_some());
    }

    #[test]
    fn test_vpcore_hy2_udp_and_ipv6_dual_stack() {
        let node = test_node(
            "hysteria2",
            json!({
                "password": "secret_password",
                "sni": "hy2.example.com",
                "ports": "20000-30000"
            }),
        );
        let mut options = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            ..Default::default()
        };
        options.dns.ipv6 = true;
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");

        // 1. 验证 root 与 DNS IPv6
        assert_eq!(val["ipv6"], serde_json::json!(true));
        assert_eq!(val["dns"]["ipv6"], serde_json::json!(true));
        assert_eq!(val["dns"]["fake-ip-range6"], "fc00::/18");

        // 2. 验证 TUN IPv6 双栈参数与 MTU 钳制（Issue #13）
        assert_eq!(val["tun"]["ipv6"], serde_json::json!(true));
        assert_eq!(val["tun"]["address6"], "fdfe:dcba:9876::1/64");
        assert_eq!(val["tun"]["fake-ip-range6"], "fc00::/18");
        assert_eq!(val["tun"]["mtu"], 1280);

        // 3. 验证 Hysteria2 包含 udp: true 及 ports 与 IPv6 下安全 MTU 1280
        let proxies = val["proxies"].as_array().expect("proxies");
        let hy2 = proxies
            .iter()
            .find(|p| p["type"] == "hysteria2")
            .expect("hy2 proxy");
        assert_eq!(hy2["udp"], serde_json::json!(true));
        assert_eq!(hy2["ports"], "20000-30000");
        assert_eq!(hy2["mtu"], 1280);

        // 4. 验证在仅 IPv4 模式下 TUN MTU 为 1400，Hysteria2 MTU 为 1360
        options.dns.ipv6 = false;
        let plan_v4 = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let val_v4 = VpCoreCompiler
            .compile(&plan_v4)
            .unwrap()
            .as_json_value()
            .unwrap();
        assert_eq!(val_v4["tun"]["mtu"], 1400);
        let hy2_v4 = val_v4["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["type"] == "hysteria2")
            .unwrap();
        assert_eq!(hy2_v4["mtu"], 1360);
    }

    #[test]
    fn test_vpcore_hy1_normalization_and_wechat_video() {
        let node = test_node(
            "hysteria",
            json!({
                "auth": "",
                "auth-str": "hy1-token",
                "auth_str": "hy1-token",
                "protocol": "wechat_video",
                "obfs": "",
                "mport": "20000-20010",
                "up": "20",
                "down": "100",
                "skip-cert-verify": true
            }),
        );
        let options = MihomoConfigOptions::default();
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");
        let hy1 = val["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["type"] == "hysteria")
            .expect("hy1 proxy kept");
        let obj = hy1.as_object().unwrap();
        assert!(!obj.contains_key("auth_str"));
        assert!(!obj.contains_key("mport"));
        assert!(!obj.contains_key("auth"));
        assert!(!obj.contains_key("obfs"));
        assert_eq!(obj["auth-str"], "hy1-token");
        assert_eq!(obj["protocol"], "wechat-video");
        assert_eq!(obj["ports"], "20000-20010");
        assert_eq!(obj["udp"], true);
    }

    #[test]
    fn test_vpcore_wireguard_ipv6_only_and_ip_version_normalization() {
        let mut node = test_node(
            "wireguard",
            json!({
                "ip": ["auto", "2a11:6c7:f06:60::2/128"],
                "address": ["2a11:6c7:f06:60::2/128"],
                "private-key": "priv==",
                "public-key": "pub==",
                "ip_version": "ipv6",
                "mtu": 1420,
                "udp": true
            }),
        );
        node.server = "wg.example.com".into();
        let options = MihomoConfigOptions::default();
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let val = VpCoreCompiler
            .compile(&plan)
            .expect("compile success")
            .as_json_value()
            .expect("json value");
        let wg = val["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["type"] == "wireguard")
            .expect("wg proxy kept");
        let obj = wg.as_object().unwrap();
        assert!(
            !obj.contains_key("ip"),
            "纯 IPv6 wireguard 不应保留数组/无效 ip"
        );
        assert!(!obj.contains_key("address"));
        assert!(!obj.contains_key("ip_version"));
        assert_eq!(obj["ipv6"], "2a11:6c7:f06:60::2/128");
        assert_eq!(obj["ip-version"], "ipv6");
        assert_eq!(
            obj["mtu"], 1280,
            "含 ipv6/ip-version=ipv6 的 wireguard MTU 应钳制到 1280"
        );
        assert_eq!(val["ipv6"], json!(true));
        assert_eq!(val["dns"]["ipv6"], json!(true));
        let dns_ns = val["dns"]["nameserver"].as_array().unwrap();
        assert!(
            dns_ns
                .iter()
                .any(|v| v.as_str() == Some("https://[2606:4700:4700::1111]/dns-query#PROXY")),
            "纯 IPv6 节点应将 1.1.1.1#PROXY 映射为 IPv6 DoH: {dns_ns:?}"
        );
        assert!(
            !dns_ns
                .iter()
                .any(|v| v.as_str().unwrap_or("").contains("1.1.1.1")),
            "纯 IPv6 节点不应保留不可达的 IPv4 字面量 DoH: {dns_ns:?}"
        );
    }

    #[test]
    fn test_vpcore_proxy_group_fallback_and_dsl_generation() {
        let node = test_node(
            "ss",
            json!({
                "cipher": "aes-128-gcm",
                "password": "pwd"
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            controller_secret: "sec".into(),
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");

        // 1. 验证策略组自动注入 fallback: DIRECT 保底
        let groups = val["proxy-groups"].as_array().expect("proxy-groups");
        for g in groups {
            assert_eq!(
                g["fallback"], "DIRECT",
                "策略组 {:?} 应带有 fallback: DIRECT 容灾保底",
                g["name"]
            );
        }

        // 2. 验证原生 VP-DSL 脚本生成
        let dsl = VpCoreCompiler
            .compile_vp_dsl(&plan)
            .expect("compile vp dsl");
        println!("--- Generated VP DSL ---\n{dsl}");
        assert!(dsl.contains("inbound mixed {"));
        assert!(dsl.contains("listen: \"127.0.0.1:7890\""));
        assert!(dsl.contains("node \"Test Node\" ss {"));
        assert!(dsl.contains("group \""));
        assert!(dsl.contains("fallback: \"DIRECT\""));
        assert!(dsl.contains("route {"));
        assert!(dsl.contains("AND,((NETWORK,udp),(DST-PORT,443)) => \"REJECT\""));
        assert!(dsl.contains("_ => \"PROXY\""));
    }

    /// openvpn 家宽/VPN Gate 节点（含面板额外字段 dev/auth/handshake-timeout）：
    /// vp_core 编译器白名单保留，DSL 直通生成 node "..." openvpn。
    #[test]
    fn test_vpcore_openvpn_compilation_and_dsl_generation() {
        let node = test_node(
            "openvpn",
            json!({
                "type": "openvpn",
                "server": "79.105.35.112",
                "port": 1987,
                "proto": "tcp",
                "udp": false,
                "username": "vpn",
                "password": "vpn",
                "dev": "tun",
                "cipher": "AES-128-CBC",
                "auth": "SHA1",
                "handshake-timeout": 30,
                "ca": "-----BEGIN CERTIFICATE-----\nMIIBtest\n-----END CERTIFICATE-----"
            }),
        );
        assert!(vpcore_supports_proxy(&node.config));
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");

        let proxies = val["proxies"].as_array().expect("proxies");
        let ovpn = proxies
            .iter()
            .find(|p| p["type"] == "openvpn")
            .expect("openvpn proxy should be preserved");
        assert_eq!(ovpn["server"], "79.105.35.112");
        assert_eq!(ovpn["port"], 1987);
        assert_eq!(ovpn["cipher"], "AES-128-CBC");
        assert!(ovpn["ca"].as_str().unwrap().contains("BEGIN CERTIFICATE"));

        let dsl = VpCoreCompiler
            .compile_vp_dsl(&plan)
            .expect("compile vp dsl");
        assert!(
            dsl.contains("openvpn {"),
            "DSL 应包含 openvpn 节点块: {dsl}"
        );
        assert!(dsl.contains("79.105.35.112"));
    }

    #[test]
    fn test_vpcore_masque_compilation_and_dsl_generation() {
        let node = test_node(
            "masque",
            json!({
                "type": "masque",
                "server": "162.159.199.1",
                "port": 8095,
                "private-key": "priv_key",
                "public-key": "pub_key",
                "ip": "172.16.0.2",
                "dns": ["1.1.1.1", "2606:4700:4700::1111"],
                "udp": true,
                "remote-dns-resolve": true
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");

        // 验证 MASQUE 节点在 proxies 中被保留，且注入 udp: true
        let proxies = val["proxies"].as_array().expect("proxies");
        let masque = proxies
            .iter()
            .find(|p| p["type"] == "masque")
            .expect("masque proxy should be preserved");
        assert_eq!(masque["server"], "162.159.199.1");
        assert_eq!(masque["port"], 8095);
        assert_eq!(masque["udp"], true);

        // 验证 proxy-groups 保留了该节点
        let groups = val["proxy-groups"].as_array().expect("proxy-groups");
        let proxy_group = groups
            .iter()
            .find(|g| g["name"] == "PROXY")
            .expect("PROXY group");
        let members = proxy_group["proxies"].as_array().expect("members");
        assert!(
            members.iter().any(|m| m.as_str() == Some("Test Node")),
            "PROXY group 应保留 Test Node: {members:?}"
        );

        // 验证 DSL 输出
        let dsl = VpCoreCompiler
            .compile_vp_dsl(&plan)
            .expect("compile vp dsl");
        assert!(dsl.contains("node \"Test Node\" masque {"));
        assert!(dsl.contains("server: \"162.159.199.1\""));
        assert!(dsl.contains("port: 8095"));
        assert!(dsl.contains("dns: [\"1.1.1.1\", \"2606:4700:4700::1111\"]"));
    }

    #[test]
    fn test_vpcore_socks5_does_not_force_udp_true() {
        let node = test_node(
            "socks5",
            json!({
                "type": "socks5",
                "server": "1.2.3.4",
                "port": 1080,
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let val = artifact.as_json_value().expect("json value");

        let proxies = val["proxies"].as_array().expect("proxies");
        let s5 = proxies
            .iter()
            .find(|p| p["type"] == "socks5")
            .expect("socks5 proxy should be preserved");
        assert_eq!(s5["server"], "1.2.3.4");
        assert_eq!(s5["port"], 1080);
        // socks5 节点未声明 udp 时不应被强制注入 udp: true，防止对纯 TCP socks5 节点造成握手异常
        assert!(s5.get("udp").is_none());
    }

    #[test]
    fn test_vpcore_compiler_dedups_dns_enhanced_mode_alias() {
        let node = test_node(
            "ss",
            json!({
                "cipher": "aes-128-gcm",
                "password": "pwd"
            }),
        );
        // 复现内置 Rhai 模板写法 `config.dns.enhanced_mode = ...` 与 YAML 覆写蛇形键并存场景
        let options = MihomoConfigOptions {
            mode: ProxyMode::Tun,
            override_yaml: Some(
                "dns:\n  enhanced_mode: fake-ip\n  fake_ip_range: 198.18.0.0/16\n".into(),
            ),
            override_script: Some("config.dns.enhanced_mode = \"redir-host\";".into()),
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile success");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml artifact"),
        };

        assert!(
            !yaml.contains("enhanced_mode:"),
            "compiled YAML must not emit duplicate snake_case enhanced_mode:\n{yaml}"
        );
        assert!(
            !yaml.contains("fake_ip_range:"),
            "compiled YAML must not emit duplicate snake_case fake_ip_range:\n{yaml}"
        );
        assert!(yaml.contains("enhanced-mode:"));
    }

    #[test]
    fn vp_dsl_escapes_strings_and_parses_no_resolve_rules() {
        assert_eq!(
            parse_dsl_rule_line("IP-CIDR,10.0.0.0/8,DIRECT,no-resolve"),
            Some(("IP-CIDR,10.0.0.0/8".to_string(), "DIRECT".to_string()))
        );
        assert_eq!(
            parse_dsl_rule_line("IP-CIDR,192.168.1.0/24,DIRECT,no-resolve,src"),
            Some(("IP-CIDR,192.168.1.0/24".to_string(), "DIRECT".to_string()))
        );
        assert_eq!(parse_dsl_rule_line("DOMAIN,a.com,"), None);
        let node = Node {
            name: "Quote \"Node\" \\ Line1\nLine2".into(),
            ..test_node(
                "ss",
                json!({
                    "cipher": "aes-128-gcm",
                    "password": "p\"a\\s\ns"
                }),
            )
        };
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let dsl = VpCoreCompiler.compile_vp_dsl(&plan).expect("compile dsl");
        assert!(dsl.contains("\\\"Node\\\" \\\\ Line1"), "{dsl}");
        assert!(dsl.contains("password: \"p\\\"a\\\\s\\ns\""), "{dsl}");
        assert!(!dsl.contains("=> \"no-resolve\""), "{dsl}");
    }

    #[test]
    fn vpcore_vless_sanitize_preserves_non_empty_alias_and_compiles_dsl() {
        let node = test_node(
            "vless",
            json!({
                "uuid": "aaaaaaaa-bbbb-4ccc-8ddd-000000000088",
                "network": "WS",
                "flow": "xtls-rprx-vision",
                "sni": "real.example.com",
                "servername": "",
                "xhttp-opts": {
                    "path": "/xh",
                    "headers": {
                        "X-Custom-Header": "1",
                        "X Custom": "2"
                    },
                    "extra": { "noGRPCHeader": true }
                },
                "reality-opts": {
                    "public-key": "TepNujm-9RJYXvQTB3CGDCnSccm05k6p_NmaHhj1C2c",
                    "short-id": 1234
                }
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&node));
        let artifact = VpCoreCompiler.compile(&plan).expect("compile vless vpcore");
        let yaml = match artifact {
            CompiledArtifact::Yaml(y) => y,
            _ => panic!("expected Yaml"),
        };
        assert!(yaml.contains("network: ws"), "{yaml}");
        assert!(!yaml.contains("xtls-rprx-vision"), "{yaml}");
        assert!(yaml.contains("servername: real.example.com"), "{yaml}");
        assert!(
            yaml.contains("short-id: '1234'") || yaml.contains("short-id: \"1234\""),
            "{yaml}"
        );

        let dsl = VpCoreCompiler
            .compile_vp_dsl(&plan)
            .expect("compile vless dsl");
        assert!(dsl.contains("X-Custom-Header: \"1\""), "{dsl}");
        assert!(dsl.contains("\"X Custom\": \"2\""), "{dsl}");
        assert!(dsl.contains("noGRPCHeader: true"), "{dsl}");
    }

    #[test]
    fn vpcore_mixed_pool_with_ipv6_wireguard_appends_ipv6_doh() {
        let ss_node = test_node(
            "ss",
            json!({
                "type": "ss",
                "server": "1.2.3.4",
                "port": 8388,
                "cipher": "aes-128-gcm",
                "password": "secret",
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            url_test: true,
            url_test_nodes: vec![
                json!({
                    "name": "v4-node",
                    "type": "ss",
                    "server": "1.2.3.4",
                    "port": 8388,
                    "cipher": "aes-128-gcm",
                    "password": "secret",
                }),
                json!({
                    "name": "v6-wg",
                    "type": "wireguard",
                    "server": "148.59.165.6",
                    "port": 20470,
                    "ipv6": "2a11:6c7:f09:1e9::2/64",
                    "private-key": "priv=",
                    "public-key": "pub=",
                    "ip-version": "ipv6",
                    "udp": true,
                }),
            ],
            ..Default::default()
        };
        let mut plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&ss_node));
        plan.dns.ipv6 = false;
        plan.dns.overseas_nameservers = vec![
            "https://1.1.1.1/dns-query".into(),
            "https://8.8.8.8/dns-query".into(),
        ];
        let artifact = VpCoreCompiler.compile(&plan).expect("compile mixed pool");
        let parsed = artifact.as_json_value().expect("valid json");
        assert_eq!(parsed["ipv6"], true);
        assert_eq!(parsed["dns"]["ipv6"], true);
        let ns: Vec<String> = parsed["dns"]["nameserver"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect();
        assert!(ns.iter().any(|s| s == "https://1.1.1.1/dns-query#PROXY"));
        assert!(ns
            .iter()
            .any(|s| s == "https://[2606:4700:4700::1111]/dns-query#PROXY"));
        assert!(ns
            .iter()
            .any(|s| s == "https://[2001:4860:4860::8888]/dns-query#PROXY"));
    }

    #[test]
    fn vpcore_pure_ipv6_wireguard_maps_dns_google_to_ipv6_doh() {
        let wg_node = test_node(
            "wireguard",
            json!({
                "type": "wireguard",
                "server": "148.59.165.6",
                "port": 20470,
                "ipv6": "2a11:6c7:f09:1e9::2/64",
                "private-key": "priv=",
                "public-key": "pub=",
                "ip-version": "ipv6",
                "udp": true,
            }),
        );
        let options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        let mut plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&wg_node));
        plan.dns.ipv6 = false;
        let artifact = VpCoreCompiler.compile(&plan).expect("compile ipv6 wg");
        let parsed = artifact.as_json_value().expect("valid json");
        let policy = parsed["dns"]["nameserver-policy"]["geosite:geolocation-!cn"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect::<Vec<_>>();
        assert!(
            !policy.iter().any(|s| s.contains("dns.google")),
            "{policy:?}"
        );
        assert!(policy
            .iter()
            .any(|s| s == "https://[2606:4700:4700::1111]/dns-query#PROXY"));
        assert!(policy
            .iter()
            .any(|s| s == "https://[2001:4860:4860::8888]/dns-query#PROXY"));
    }

    #[test]
    fn vpcore_direct_mode_does_not_inject_proxy_ipv6_doh_and_preserves_direct_detour() {
        let adapted = adapt_proxy_dns_list_for_ipv6(
            &[
                serde_json::json!("https://1.1.1.1/dns-query#DIRECT"),
                serde_json::json!("https://9.9.9.9/dns-query#PROXY"),
            ],
            true,
        );
        let strs: Vec<&str> = adapted.iter().filter_map(|v| v.as_str()).collect();
        assert!(strs.contains(&"https://1.1.1.1/dns-query#DIRECT"));
        assert!(strs.contains(&"https://[2606:4700:4700::1111]/dns-query#PROXY"));

        let wg_node = test_node(
            "wireguard",
            json!({
                "type": "wireguard",
                "server": "148.59.165.6",
                "port": 20470,
                "ipv6": "2a11:6c7:f09:1e9::2/64",
                "private-key": "priv=",
                "public-key": "pub=",
                "ip-version": "ipv6",
                "udp": true,
            }),
        );
        let mut options = MihomoConfigOptions {
            mixed_port: 7890,
            controller_port: 9090,
            ..Default::default()
        };
        options.routing_mode = crate::proxy::types::RoutingMode::Direct;
        let mut plan = crate::proxy::ir::lower_options_to_ir(&options, Some(&wg_node));
        plan.dns.ipv6 = false;
        let artifact = VpCoreCompiler.compile(&plan).expect("compile direct wg");
        let parsed = artifact.as_json_value().expect("valid json");
        let ns: Vec<&str> = parsed["dns"]["nameserver"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v.as_str())
            .collect();
        assert!(ns.iter().all(|s| !s.contains("#PROXY")), "{ns:?}");
    }
}
