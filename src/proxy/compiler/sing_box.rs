use super::{BackendCompiler, CompiledArtifact, CompilerCapabilities};
use crate::kernel::KernelKind;
use crate::models::Node;
use crate::proxy::ir::{IRAction, IRMatcher, RoutingPlan};
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};
use std::collections::HashSet;

pub use crate::constants::proxy::{GEOIP_CN_URL, GEOSITE_ADS_URL, GEOSITE_CN_URL, GEOSITE_GFW_URL};

pub struct SingBoxCompiler {
    capabilities: CompilerCapabilities,
}

impl Default for SingBoxCompiler {
    fn default() -> Self {
        Self::new()
    }
}

impl SingBoxCompiler {
    pub fn new() -> Self {
        let mut supported_geosite = HashSet::new();
        supported_geosite.insert("cn".into());
        supported_geosite.insert("category-ads-all".into());
        supported_geosite.insert("gfw".into());

        let mut supported_geoip = HashSet::new();
        supported_geoip.insert("cn".into());
        supported_geoip.insert("CN".into());

        Self {
            capabilities: CompilerCapabilities {
                supports_tun: true,
                supports_process_name: true,
                supports_domain_keyword: true,
                supports_proxy_groups: false,
                supports_url_test: false,
                supported_geosite_categories: Some(supported_geosite),
                supported_geoip_countries: Some(supported_geoip),
            },
        }
    }
}

impl BackendCompiler for SingBoxCompiler {
    fn kernel(&self) -> KernelKind {
        KernelKind::SingBox
    }

    fn capabilities(&self) -> &CompilerCapabilities {
        &self.capabilities
    }

    fn compile(&self, plan: &RoutingPlan) -> Result<CompiledArtifact> {
        let node = plan
            .outbounds
            .primary_node
            .as_ref()
            .ok_or_else(|| anyhow!("Sing-box 编译缺少主节点"))?;

        let wireguard = matches!(
            node.protocol.to_ascii_lowercase().as_str(),
            "wireguard" | "wg"
        );
        let mut shadowtls_endpoint: Option<Value> = None;
        let proxy = if wireguard {
            build_wireguard_endpoint(node)?
        } else {
            // shadow-tls 链式节点（内层 ss + plugin: shadow-tls）→
            // sing-box 1.11+ endpoint 形态：ss 出站 detour 到 shadowtls endpoint
            match build_shadowtls_pair(node) {
                Some((ss_out, stls_ep)) => {
                    shadowtls_endpoint = Some(stls_ep);
                    ss_out
                }
                None => build_proxy_outbound(node, plan)?,
            }
        };

        // 入站构建
        let mut inbounds = vec![json!({
            "type": "mixed",
            "tag": "mixed-in",
            "listen": if plan.inbounds.allow_lan { "0.0.0.0" } else { "127.0.0.1" },
            "listen_port": plan.inbounds.mixed_port
        })];

        if plan.inbounds.mode.has_tun() {
            let exclude_cidrs = crate::proxy::bypass_cidrs(&plan.inbounds.bypass_list);
            let mut tun_in = json!({
                "type": "tun",
                "tag": "tun-in",
                "address": ["172.19.0.1/30"],
                "auto_route": plan.inbounds.tun.auto_route,
                "strict_route": true,
                "stack": match plan.inbounds.tun.stack {
                    crate::proxy::TunStack::System => "system",
                    crate::proxy::TunStack::Gvisor => "gvisor",
                    crate::proxy::TunStack::Mixed => "mixed",
                }
            });
            if !exclude_cidrs.is_empty() {
                tun_in["route_exclude_address"] = json!(exclude_cidrs);
            }
            inbounds.push(tun_in);
        }

        // 独立端口映射入站
        for mapping in &plan.inbounds.port_mappings {
            if !mapping.enabled {
                continue;
            }
            let in_tag = format!("inbound-{}", mapping.port);
            inbounds.push(json!({
                "type": "mixed",
                "tag": in_tag,
                "listen": if plan.inbounds.allow_lan { "0.0.0.0" } else { "127.0.0.1" },
                "listen_port": mapping.port
            }));
        }

        // 编译规则与收集 Rule-Set
        let mut route_rules = Vec::new();
        let mut rule_sets = Vec::new();
        let mut seen_rule_sets = HashSet::new();
        let mut inserted_tun_sniff = false;

        for ir_rule in &plan.rules {
            if ir_rule.action == IRAction::HijackDns {
                route_rules.push(json!({
                    "protocol": "dns",
                    "action": "hijack-dns"
                }));
                if plan.inbounds.mode.has_tun() && !inserted_tun_sniff {
                    route_rules.push(json!({
                        "action": "sniff"
                    }));
                    inserted_tun_sniff = true;
                }
                continue;
            }

            let is_reject = ir_rule.action == IRAction::Reject;
            let outbound_target = match &ir_rule.action {
                IRAction::Direct => "direct",
                IRAction::Proxy(_) => "proxy",
                IRAction::Reject => "",
                IRAction::HijackDns => "",
            };

            for matcher in &ir_rule.matchers {
                let mut rule_obj = Map::new();
                match matcher {
                    IRMatcher::Domain(d) => {
                        rule_obj.insert("domain".into(), json!([d]));
                    }
                    IRMatcher::DomainSuffix(d) => {
                        rule_obj.insert("domain_suffix".into(), json!([d]));
                    }
                    IRMatcher::DomainKeyword(k) => {
                        rule_obj.insert("domain_keyword".into(), json!([k]));
                    }
                    IRMatcher::DomainRegex(r) => {
                        rule_obj.insert("domain_regex".into(), json!([r]));
                    }
                    IRMatcher::IpCidr(c) => {
                        rule_obj.insert("ip_cidr".into(), json!([c]));
                    }
                    IRMatcher::Port(p) => {
                        rule_obj.insert("port".into(), json!([p]));
                    }
                    IRMatcher::PortRange(s, e) => {
                        rule_obj.insert("port_range".into(), json!([format!("{s}:{e}")]));
                    }
                    IRMatcher::ProcessName(p) => {
                        rule_obj.insert("process_name".into(), json!([p]));
                    }
                    IRMatcher::Network(proto) => {
                        rule_obj.insert(
                            "network".into(),
                            json!(match proto {
                                crate::proxy::NetworkProtocol::Tcp => "tcp",
                                crate::proxy::NetworkProtocol::Udp => "udp",
                            }),
                        );
                    }
                    IRMatcher::Inbound(tag) => {
                        rule_obj.insert("inbound".into(), json!([tag]));
                    }
                    IRMatcher::Quic => {
                        rule_obj.insert("network".into(), json!("udp"));
                        rule_obj.insert("port".into(), json!([443]));
                    }
                    IRMatcher::GeoSite(category) => {
                        let (tag, url) = match category.to_ascii_lowercase().as_str() {
                            "cn" => ("geosite-cn", GEOSITE_CN_URL),
                            "category-ads-all" => ("geosite-category-ads-all", GEOSITE_ADS_URL),
                            "gfw" => ("geosite-gfw", GEOSITE_GFW_URL),
                            _ => {
                                return Err(anyhow!(
                                    "Sing-box 缺少预置规则集，无法编译 geosite:{category}"
                                ));
                            }
                        };
                        push_rule_set(&mut rule_sets, &mut seen_rule_sets, tag, url);
                        rule_obj.insert("rule_set".into(), json!([tag]));
                    }
                    IRMatcher::GeoIp(country) => {
                        if country.eq_ignore_ascii_case("CN") {
                            push_rule_set(
                                &mut rule_sets,
                                &mut seen_rule_sets,
                                "geoip-cn",
                                GEOIP_CN_URL,
                            );
                            rule_obj.insert("rule_set".into(), json!(["geoip-cn"]));
                        } else {
                            rule_obj.insert("geoip".into(), json!([country.to_ascii_lowercase()]));
                        }
                    }
                    IRMatcher::RuleSet(tag) => {
                        rule_obj.insert("rule_set".into(), json!([tag]));
                    }
                }

                if is_reject {
                    rule_obj.insert("action".into(), json!("reject"));
                } else {
                    rule_obj.insert("action".into(), json!("route"));
                    rule_obj.insert("outbound".into(), json!(outbound_target));
                }

                route_rules.push(Value::Object(rule_obj));
            }
        }

        let cn_resolver_tag = if plan.dns.nameservers.is_empty() {
            "local"
        } else {
            "dns-0"
        };
        let mut route = Map::new();
        route.insert("auto_detect_interface".into(), json!(true));
        route.insert("default_domain_resolver".into(), json!(cn_resolver_tag));
        route.insert("rules".into(), Value::Array(route_rules));
        route.insert(
            "final".into(),
            json!(match plan.default_action {
                IRAction::Direct => "direct",
                _ => "proxy",
            }),
        );
        if !rule_sets.is_empty() {
            route.insert("rule_set".into(), Value::Array(rule_sets));
        }

        let mut config = json!({
            "log": {
                "level": "info",
                "timestamp": true
            },
            "dns": build_dns_for_plan(plan, &seen_rule_sets)?,
            "inbounds": inbounds,
            "outbounds": [
                proxy,
                { "type": "direct", "tag": "direct" }
            ],
            "route": Value::Object(route)
        });

        if wireguard {
            config["endpoints"] = json!([proxy]);
            config["outbounds"] = json!([{ "type": "direct", "tag": "direct" }]);
        } else if let Some(ep) = shadowtls_endpoint {
            config["endpoints"] = json!([ep]);
        }

        Ok(CompiledArtifact::Json(config))
    }
}

fn build_dns_servers(nameservers: &[String]) -> Result<Vec<Value>> {
    let mut servers = vec![json!({ "type": "local", "tag": "local" })];
    for (index, server) in nameservers.iter().enumerate() {
        if server.parse::<std::net::IpAddr>().is_ok() {
            servers.push(json!({
                "type": "udp",
                "tag": format!("dns-{index}"),
                "server": server,
                "server_port": 53
            }));
            continue;
        }
        let url = url::Url::parse(server).map_err(|error| anyhow!("DoH 地址无效: {error}"))?;
        let host = url
            .host_str()
            .ok_or_else(|| anyhow!("DoH 地址缺少主机: {server}"))?;
        let mut dns = Map::new();
        dns.insert("type".into(), json!("https"));
        dns.insert("tag".into(), json!(format!("dns-{index}")));
        dns.insert("server".into(), json!(host));
        dns.insert("server_port".into(), json!(url.port().unwrap_or(443)));
        dns.insert("path".into(), json!(url.path()));
        dns.insert(
            "tls".into(),
            json!({ "enabled": true, "server_name": host }),
        );
        if host.parse::<std::net::IpAddr>().is_err() {
            dns.insert("domain_resolver".into(), json!("local"));
        }
        servers.push(Value::Object(dns));
    }
    Ok(servers)
}

pub fn build_dns(nameservers: &[String], ipv6: bool) -> Result<Value> {
    let servers = build_dns_servers(nameservers)?;
    let strategy = if ipv6 { "prefer_ipv4" } else { "ipv4_only" };
    Ok(json!({
        "servers": servers,
        "final": "dns-0",
        "strategy": strategy
    }))
}

fn build_dns_for_plan(plan: &RoutingPlan, seen_rule_sets: &HashSet<String>) -> Result<Value> {
    let mut servers = build_dns_servers(&plan.dns.nameservers)?;
    let cn_tag = if plan.dns.nameservers.is_empty() {
        "local"
    } else {
        "dns-0"
    };
    let use_remote_dns = !matches!(plan.routing_mode, crate::proxy::config::RoutingMode::Direct);
    let direct_fallback = matches!(plan.default_action, IRAction::Direct);
    let use_fakeip = use_remote_dns
        && plan.inbounds.mode.has_tun()
        && plan.dns.enabled
        && plan.dns.enhanced_mode == crate::proxy::config::DnsEnhancedMode::FakeIp;

    let mut rules = Vec::new();
    if use_remote_dns {
        // 境外 DoH 通过代理出站解析，避免非直连域名（包含 dnsleaktest 等未知域、HTTPS RR）落入国内 DNS
        servers.push(json!({
            "type": "https",
            "tag": "remote",
            "server": "1.1.1.1",
            "server_port": 443,
            "path": "/dns-query",
            "tls": { "enabled": true, "server_name": "1.1.1.1" },
            "detour": "proxy"
        }));
        rules.push(json!({
            "domain_suffix": [
                "cn",
                "lan",
                "local",
                "home.arpa",
                "msftconnecttest.com",
                "msftncsi.com"
            ],
            "action": "route",
            "server": cn_tag
        }));
        if seen_rule_sets.contains("geosite-cn") {
            rules.push(json!({
                "rule_set": ["geosite-cn"],
                "action": "route",
                "server": cn_tag
            }));
        }
        // GfwList 等直连兜底模式：仅把匹配代理列表（如 geosite-gfw）的查询发往 remote，其余国内域仍保留国内 DoH
        if direct_fallback && seen_rule_sets.contains("geosite-gfw") {
            rules.push(json!({
                "rule_set": ["geosite-gfw"],
                "action": "route",
                "server": if use_fakeip { "fakeip" } else { "remote" }
            }));
        }
    }

    if use_fakeip && !direct_fallback {
        let mut fakeip_obj = Map::new();
        fakeip_obj.insert("type".into(), json!("fakeip"));
        fakeip_obj.insert("tag".into(), json!("fakeip"));
        fakeip_obj.insert("inet4_range".into(), json!("198.18.0.0/15"));
        if plan.dns.ipv6 {
            fakeip_obj.insert("inet6_range".into(), json!("fc00::/18"));
        }
        servers.push(Value::Object(fakeip_obj));
        rules.push(json!({
            "query_type": ["A", "AAAA"],
            "action": "route",
            "server": "fakeip"
        }));
    } else if use_fakeip && direct_fallback {
        let mut fakeip_obj = Map::new();
        fakeip_obj.insert("type".into(), json!("fakeip"));
        fakeip_obj.insert("tag".into(), json!("fakeip"));
        fakeip_obj.insert("inet4_range".into(), json!("198.18.0.0/15"));
        if plan.dns.ipv6 {
            fakeip_obj.insert("inet6_range".into(), json!("fc00::/18"));
        }
        servers.push(Value::Object(fakeip_obj));
    }

    let strategy = if plan.dns.ipv6 {
        "prefer_ipv4"
    } else {
        "ipv4_only"
    };
    let final_tag = if use_remote_dns && !direct_fallback {
        "remote"
    } else {
        cn_tag
    };
    let mut out = json!({
        "servers": servers,
        "final": final_tag,
        "strategy": strategy
    });
    if !rules.is_empty() {
        out["rules"] = Value::Array(rules);
    }
    Ok(out)
}

/// shadow-tls 链式节点（内层 ss + `plugin: shadow-tls`）→
/// (ss 出站带 detour, shadowtls endpoint)。非该形态节点返回 None。
fn build_shadowtls_pair(node: &Node) -> Option<(Value, Value)> {
    let cfg = &node.config;
    if cfg.get("type").and_then(Value::as_str) != Some("ss") {
        return None;
    }
    if cfg.get("plugin").and_then(Value::as_str) != Some("shadow-tls") {
        return None;
    }
    let opts = cfg.get("plugin-opts")?;
    let stls_password = opts.get("password").and_then(Value::as_str)?;
    let sni = opts
        .get("host")
        .or_else(|| opts.get("sni"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&node.server);
    let version = opts
        .get("version")
        .and_then(Value::as_u64)
        .unwrap_or(3)
        .clamp(1, 3);
    let method = str_field_ss(cfg)?;
    let ss_password = cfg.get("password").and_then(Value::as_str)?;

    let mut ss_out = common_outbound("ss", node);
    ss_out.insert("method".into(), json!(method));
    ss_out.insert("password".into(), json!(ss_password));
    ss_out.insert("detour".into(), json!("shadowtls-endpoint"));
    if cfg.get("udp").and_then(Value::as_bool) != Some(false) {
        ss_out.insert("udp_over_tcp".into(), json!(false));
    }

    let mut endpoint = Map::new();
    endpoint.insert("type".into(), json!("shadowtls"));
    endpoint.insert("tag".into(), json!("shadowtls-endpoint"));
    endpoint.insert("server".into(), json!(node.server));
    endpoint.insert("server_port".into(), json!(node.port));
    endpoint.insert("version".into(), json!(version));
    endpoint.insert("password".into(), json!(stls_password));
    endpoint.insert("tls".into(), json!({ "enabled": true, "server_name": sni }));
    Some((Value::Object(ss_out), Value::Object(endpoint)))
}

/// ss 节点加密方法（cipher/method 双键兼容）
fn str_field_ss(cfg: &Value) -> Option<String> {
    ["cipher", "method"]
        .iter()
        .find_map(|k| cfg.get(*k).and_then(Value::as_str).map(String::from))
        .filter(|s| !s.is_empty())
}

fn build_proxy_outbound(node: &Node, plan: &RoutingPlan) -> Result<Value> {
    let protocol = node.protocol.to_ascii_lowercase();
    match protocol.as_str() {
        "vless" => build_vless(node, plan),
        "hysteria2" | "hy2" => build_hysteria2(node, plan),
        "tuic" => build_tuic(node, plan),
        "anytls" => build_anytls(node, plan),
        "ssh" => build_ssh(node),
        _ => Err(anyhow!("Sing-box 暂不支持协议转换: {}", node.protocol)),
    }
}

fn build_vless(node: &Node, plan: &RoutingPlan) -> Result<Value> {
    let cfg = &node.config;
    let uuid = required_string(cfg, &["uuid", "id"])?;
    if let Some(encryption) = string_value(cfg, &["encryption"]) {
        if !encryption.eq_ignore_ascii_case("none") {
            return Err(anyhow!("Sing-box VLESS 不支持的加密方式: {encryption}"));
        }
    }
    let mut outbound = common_outbound("vless", node);
    outbound.insert("uuid".into(), json!(uuid));

    let raw_network = string_value(cfg, &["network", "net"])
        .unwrap_or("tcp")
        .to_ascii_lowercase();
    let network = match raw_network.as_str() {
        "" | "raw" => "tcp",
        "websocket" => "ws",
        other => other,
    };
    if matches!(network, "xhttp" | "splithttp") {
        return Err(anyhow!(
            "Sing-box 暂不支持 {network} 传输层，请改用 VP-Core / Mihomo / Xray"
        ));
    }

    if network == "tcp" {
        if let Some(flow) = string_value(cfg, &["flow"]).filter(|f| !f.eq_ignore_ascii_case("none"))
        {
            outbound.insert("flow".into(), json!(flow));
        }
    }
    let raw_pe = string_value(
        cfg,
        &["packet-encoding", "packetEncoding", "packet_encoding"],
    )
    .unwrap_or("xudp");
    let packet_encoding = match raw_pe.to_ascii_lowercase().as_str() {
        "xudp" => Some("xudp"),
        "packetaddr" => Some("packetaddr"),
        "none" => None,
        _ => return Err(anyhow!("Sing-box VLESS 不支持的 packet_encoding: {raw_pe}")),
    };
    if bool_value(cfg, &["udp"]).unwrap_or(true) {
        if let Some(pe) = packet_encoding {
            outbound.insert("packet_encoding".into(), json!(pe));
        }
    }

    let public_key = cfg
        .pointer("/reality-opts/public-key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| string_value(cfg, &["public-key", "publicKey", "pbk"]));
    let has_non_empty_reality_opts = cfg
        .get("reality-opts")
        .and_then(Value::as_object)
        .is_some_and(|m| {
            m.values().any(|v| match v {
                Value::String(s) => !s.trim().is_empty(),
                Value::Number(_) => true,
                _ => false,
            })
        });
    let has_reality = string_value(cfg, &["security"])
        .is_some_and(|s| s.eq_ignore_ascii_case("reality"))
        || has_non_empty_reality_opts
        || public_key.is_some();
    let tls_enabled = has_reality
        || string_value(cfg, &["security"]).is_some_and(|s| s.eq_ignore_ascii_case("tls"))
        || bool_value(cfg, &["tls"]).unwrap_or(false);

    if tls_enabled {
        let mut tls = tls_config(node, plan.outbounds.client_fingerprint.as_deref());
        if has_reality {
            let pk = public_key.ok_or_else(|| anyhow!("Sing-box VLESS REALITY 缺少 public-key"))?;
            let Some(tls_obj) = tls.as_object_mut() else {
                unreachable!();
            };
            if !tls_obj.contains_key("utls") {
                tls_obj.insert(
                    "utls".into(),
                    json!({
                        "enabled": true,
                        "fingerprint": "chrome"
                    }),
                );
            }
            let short_id = match cfg.pointer("/reality-opts/short-id") {
                Some(Value::String(s)) => s.trim().to_string(),
                Some(Value::Number(n)) => n.to_string(),
                _ => string_value(cfg, &["short-id", "shortId", "sid"])
                    .unwrap_or("")
                    .to_string(),
            };
            let mut reality = json!({
                "enabled": true,
                "public_key": pk
            });
            if !short_id.is_empty() {
                reality["short_id"] = json!(short_id);
            }
            tls_obj.insert("reality".into(), reality);
        }
        outbound.insert("tls".into(), tls);
    }

    match network {
        "ws" => {
            let path = cfg
                .pointer("/ws-opts/path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["path"]))
                .unwrap_or("/");
            let host = cfg
                .pointer("/ws-opts/headers/Host")
                .or_else(|| cfg.pointer("/ws-opts/headers/host"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["host"]));
            let mut tr = json!({
                "type": "ws",
                "path": path
            });
            if let Some(h) = host {
                tr["headers"] = json!({ "Host": h });
            }
            outbound.insert("transport".into(), tr);
        }
        "httpupgrade" => {
            let path = cfg
                .pointer("/ws-opts/path")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["path"]))
                .unwrap_or("/");
            let host = cfg
                .pointer("/ws-opts/headers/Host")
                .or_else(|| cfg.pointer("/ws-opts/headers/host"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["host"]));
            let mut tr = json!({
                "type": "httpupgrade",
                "path": path
            });
            if let Some(h) = host {
                tr["host"] = json!(h);
            }
            outbound.insert("transport".into(), tr);
        }
        "h2" | "http" => {
            let path = cfg
                .pointer("/h2-opts/path")
                .or_else(|| cfg.pointer("/http-opts/path"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["path"]))
                .unwrap_or("/");
            let mut hosts: Vec<String> = cfg
                .pointer("/h2-opts/host")
                .or_else(|| cfg.pointer("/http-opts/host"))
                .map(|val| match val {
                    Value::Array(arr) => arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect(),
                    Value::String(s) => s
                        .split(',')
                        .map(str::trim)
                        .filter(|part| !part.is_empty())
                        .map(str::to_string)
                        .collect(),
                    _ => Vec::new(),
                })
                .unwrap_or_default();
            if hosts.is_empty() {
                if let Some(h) = string_value(cfg, &["host"]) {
                    hosts.push(h.to_string());
                }
            }
            let mut tr = json!({
                "type": "http",
                "path": path
            });
            if !hosts.is_empty() {
                tr["host"] = json!(hosts);
            }
            outbound.insert("transport".into(), tr);
        }
        "grpc" => {
            let sn = cfg
                .pointer("/grpc-opts/grpc-service-name")
                .or_else(|| cfg.pointer("/grpc-opts/service-name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_value(cfg, &["serviceName", "service-name", "servicename"]))
                .unwrap_or("");
            outbound.insert(
                "transport".into(),
                json!({
                    "type": "grpc",
                    "service_name": sn
                }),
            );
        }
        "tcp" => {}
        other => {
            return Err(anyhow!("Sing-box VLESS 暂不支持 {other} 传输层"));
        }
    }

    Ok(Value::Object(outbound))
}

/// sing-box SSH 出站：user + 密码 / 私钥（二选一），host_key 为数组语义
fn build_ssh(node: &Node) -> Result<Value> {
    let username = string_value(&node.config, &["username", "user"])
        .ok_or_else(|| anyhow!("SSH 节点缺少 username"))?;
    let mut outbound = common_outbound("ssh", node);
    outbound.insert("user".into(), json!(username));
    if let Some(password) = string_value(&node.config, &["password"]).filter(|s| !s.is_empty()) {
        outbound.insert("password".into(), json!(password));
    }
    if let Some(private_key) =
        string_value(&node.config, &["private-key", "private_key"]).filter(|s| !s.is_empty())
    {
        outbound.insert("private_key".into(), json!(private_key));
    }
    if let Some(private_key_passphrase) = string_value(
        &node.config,
        &["private-key-passphrase", "private_key_passphrase"],
    )
    .filter(|s| !s.is_empty())
    {
        outbound.insert(
            "private_key_passphrase".into(),
            json!(private_key_passphrase),
        );
    }
    if let Some(host_key) =
        string_value(&node.config, &["host-key", "host_key"]).filter(|s| !s.is_empty())
    {
        outbound.insert("host_key".into(), json!([host_key]));
    }
    Ok(Value::Object(outbound))
}

fn build_hysteria2(node: &Node, plan: &RoutingPlan) -> Result<Value> {
    let password = required_string(&node.config, &["password", "auth"])?;
    let mut outbound = common_outbound("hysteria2", node);
    outbound.insert("password".into(), json!(password));
    if let Some(obfs_type) = string_value(&node.config, &["obfs"]) {
        let password = required_string(&node.config, &["obfs-password", "obfs_password"])?;
        outbound.insert(
            "obfs".into(),
            json!({ "type": obfs_type, "password": password }),
        );
    }
    let hop_ports_raw = string_value(&node.config, &["ports", "mport", "mports"])
        .map(str::to_owned)
        .or_else(|| {
            plan.outbounds
                .udp_port_hopping
                .then(|| plan.outbounds.hop_ports.clone())
        });
    if let Some(raw_ports) = hop_ports_raw {
        if let Ok(server_ports) = crate::proxy::types::format_sing_box_hop_ports(&raw_ports) {
            outbound.remove("server_port");
            outbound.insert("server_ports".into(), json!(server_ports));
            outbound.insert("hop_interval".into(), json!("30s"));
        }
    }
    outbound.insert(
        "tls".into(),
        tls_config(node, plan.outbounds.client_fingerprint.as_deref()),
    );
    Ok(Value::Object(outbound))
}

fn build_tuic(node: &Node, plan: &RoutingPlan) -> Result<Value> {
    let uuid = required_string(&node.config, &["uuid"])?;
    let password = required_string(&node.config, &["password"])?;
    let mut outbound = common_outbound("tuic", node);
    outbound.insert("uuid".into(), json!(uuid));
    outbound.insert("password".into(), json!(password));
    outbound.insert(
        "congestion_control".into(),
        json!(string_value(
            &node.config,
            &["congestion-controller", "congestion_control"]
        )
        .unwrap_or("cubic")),
    );
    outbound.insert("udp_relay_mode".into(), json!("native"));
    outbound.insert(
        "tls".into(),
        tls_config(node, plan.outbounds.client_fingerprint.as_deref()),
    );
    Ok(Value::Object(outbound))
}

fn build_anytls(node: &Node, plan: &RoutingPlan) -> Result<Value> {
    let password = required_string(&node.config, &["password"])?;
    let mut outbound = common_outbound("anytls", node);
    outbound.insert("password".into(), json!(password));
    outbound.insert(
        "tls".into(),
        tls_config(node, plan.outbounds.client_fingerprint.as_deref()),
    );
    Ok(Value::Object(outbound))
}

fn build_wireguard_endpoint(node: &Node) -> Result<Value> {
    let private_key = required_string(&node.config, &["private-key", "private_key"])?;
    let public_key = required_string(&node.config, &["public-key", "public_key"])?;
    let address = normalize_wireguard_addresses(&node.config)
        .ok_or_else(|| anyhow!("Sing-box WireGuard 节点缺少本地 address/ip"))?;

    let mut peer = Map::new();
    peer.insert("address".into(), json!(node.server));
    peer.insert("port".into(), json!(node.port));
    let allowed_ips = string_list_value(&node.config, &["allowed-ips", "allowed_ips"])
        .unwrap_or_else(|| vec!["0.0.0.0/0".into(), "::/0".into()]);
    peer.insert("public_key".into(), json!(public_key));
    peer.insert("allowed_ips".into(), json!(allowed_ips));
    if let Some(pre_shared_key) = string_value(
        &node.config,
        &["pre-shared-key", "pre_shared_key", "preshared-key"],
    ) {
        peer.insert("pre_shared_key".into(), json!(pre_shared_key));
    }
    if let Some(reserved) = node
        .config
        .get("reserved")
        .and_then(Value::as_array)
        .filter(|arr| !arr.is_empty())
    {
        peer.insert("reserved".into(), Value::Array(reserved.clone()));
    }
    if let Some(keepalive) = number_value(
        &node.config,
        &["persistent-keepalive", "persistent_keepalive_interval"],
    ) {
        peer.insert("persistent_keepalive_interval".into(), json!(keepalive));
    }

    let mut endpoint = Map::new();
    endpoint.insert("type".into(), json!("wireguard"));
    endpoint.insert("tag".into(), json!("proxy"));
    endpoint.insert("address".into(), json!(address));
    endpoint.insert("private_key".into(), json!(private_key));
    endpoint.insert("peers".into(), json!([Value::Object(peer)]));
    if let Some(mtu) = number_value(&node.config, &["mtu"]) {
        endpoint.insert("mtu".into(), json!(mtu));
    }
    Ok(Value::Object(endpoint))
}

/// 规范化 WireGuard 本地接口地址列表：
/// - 支持 `ip` / `address` / `local-address` 及 Clash 常见的独立 `ipv6` 字段；
/// - 支持逗号分隔字符串与数组；
/// - 无前缀掩码的裸 IPv4/IPv6 自动补全 `/32` 或 `/128`，满足 sing-box `endpoints[].address` 的 CIDR 校验。
fn normalize_wireguard_addresses(config: &Value) -> Option<Vec<String>> {
    let mut raw_items =
        string_list_value(config, &["ip", "address", "local-address", "local_address"])
            .unwrap_or_default();
    if let Some(v6_items) = string_list_value(config, &["ipv6", "ip6"]) {
        raw_items.extend(v6_items);
    }

    let mut normalized = Vec::new();
    let mut seen = HashSet::new();
    for entry in raw_items {
        for part in entry.split(',') {
            let trimmed = part.trim().trim_start_matches('[').trim_end_matches(']');
            if trimmed.is_empty() {
                continue;
            }
            let cidr = if trimmed.contains('/') {
                trimmed.to_string()
            } else if let Ok(ip) = trimmed.parse::<std::net::IpAddr>() {
                match ip {
                    std::net::IpAddr::V4(_) => format!("{ip}/32"),
                    std::net::IpAddr::V6(_) => format!("{ip}/128"),
                }
            } else {
                trimmed.to_string()
            };
            if seen.insert(cidr.clone()) {
                normalized.push(cidr);
            }
        }
    }
    (!normalized.is_empty()).then_some(normalized)
}

fn common_outbound(kind: &str, node: &Node) -> Map<String, Value> {
    let mut outbound = Map::new();
    outbound.insert("type".into(), json!(kind));
    outbound.insert("tag".into(), json!("proxy"));
    outbound.insert("server".into(), json!(node.server));
    outbound.insert("server_port".into(), json!(node.port));
    outbound
}

fn tls_config(node: &Node, client_fingerprint: Option<&str>) -> Value {
    let server_name = string_value(
        &node.config,
        &["servername", "sni", "server_name", "server-name"],
    )
    .filter(|value| !value.is_empty())
    .unwrap_or(&node.server);
    let insecure = bool_value(
        &node.config,
        &[
            "skip-cert-verify",
            "skip_cert_verify",
            "insecure",
            "allowInsecure",
            "allow_insecure",
        ],
    )
    .unwrap_or(false);
    let mut tls = Map::new();
    tls.insert("enabled".into(), json!(true));
    tls.insert("server_name".into(), json!(server_name));
    tls.insert("insecure".into(), json!(insecure));
    let alpn_list: Vec<String> = match node.config.get("alpn") {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        Some(Value::String(raw)) => raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    };
    if !alpn_list.is_empty() {
        tls.insert("alpn".into(), json!(alpn_list));
    }
    let fp = client_fingerprint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            string_value(
                &node.config,
                &[
                    "fp",
                    "client-fingerprint",
                    "fingerprint",
                    "client_fingerprint",
                ],
            )
        });
    if let Some(fp_str) = fp {
        tls.insert(
            "utls".into(),
            json!({
                "enabled": true,
                "fingerprint": fp_str
            }),
        );
    }
    Value::Object(tls)
}

fn push_rule_set(rule_sets: &mut Vec<Value>, seen: &mut HashSet<String>, tag: &str, url: &str) {
    if seen.insert(tag.to_owned()) {
        rule_sets.push(json!({
            "type": "remote",
            "tag": tag,
            "format": "binary",
            "url": url,
            "download_detour": "direct",
            "update_interval": "24h"
        }));
    }
}

fn required_string<'a>(config: &'a Value, keys: &[&str]) -> Result<&'a str> {
    string_value(config, keys).ok_or_else(|| anyhow!("Sing-box 节点缺少字段: {}", keys.join("/")))
}

fn string_value<'a>(config: &'a Value, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        config
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn string_list_value(config: &Value, keys: &[&str]) -> Option<Vec<String>> {
    keys.iter().find_map(|key| match config.get(*key)? {
        Value::String(value) if !value.trim().is_empty() => Some(vec![value.trim().to_owned()]),
        Value::Array(values) => {
            let values: Vec<String> = values
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .collect();
            (!values.is_empty()).then_some(values)
        }
        _ => None,
    })
}

fn number_value(config: &Value, keys: &[&str]) -> Option<u64> {
    keys.iter().find_map(|key| match config.get(*key)? {
        Value::Number(num) => num.as_u64(),
        Value::String(text) => text.trim().parse::<u64>().ok(),
        _ => None,
    })
}

fn bool_value(config: &Value, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| match config.get(*key)? {
        Value::Bool(b) => Some(*b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        },
        Value::Number(n) => Some(n.as_i64() == Some(1)),
        _ => None,
    })
}

#[cfg(test)]
mod shadowtls_export_tests {
    use super::*;
    use crate::proxy::ir::lower_options_to_ir;
    use crate::proxy::MihomoConfigOptions;
    use serde_json::json;

    fn test_node(config: Value) -> Node {
        Node {
            id: "t".into(),
            source_id: None,
            name: "st-node".into(),
            protocol: "shadowsocks".into(),
            server: "st.example.com".into(),
            port: 443,
            raw: String::new(),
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
        }
    }

    #[test]
    fn shadowtls_ss_compiles_to_endpoint_with_detour() {
        let node = test_node(json!({
            "type": "ss",
            "server": "st.example.com",
            "port": 443,
            "cipher": "aes-128-gcm",
            "password": "ss-pass",
            "plugin": "shadow-tls",
            "plugin-opts": {
                "host": "www.apple.com",
                "password": "stls-pass",
                "version": 3
            },
            "name": "st-node"
        }));
        let plan = lower_options_to_ir(&MihomoConfigOptions::default(), Some(&node));
        let artifact = SingBoxCompiler::new().compile(&plan).expect("compile");
        let val = artifact.as_json_value().expect("json");

        let endpoints = val
            .get("endpoints")
            .and_then(|v| v.as_array())
            .expect("endpoints");
        assert_eq!(endpoints.len(), 1);
        let ep = &endpoints[0];
        assert_eq!(ep["type"], "shadowtls");
        assert_eq!(ep["tag"], "shadowtls-endpoint");
        assert_eq!(ep["server"], "st.example.com");
        assert_eq!(ep["version"], 3);
        assert_eq!(ep["password"], "stls-pass");
        assert_eq!(ep["tls"]["server_name"], "www.apple.com");

        let outbounds = val["outbounds"].as_array().expect("outbounds");
        let ss = outbounds
            .iter()
            .find(|o| o["type"] == "ss")
            .expect("ss outbound");
        assert_eq!(ss["detour"], "shadowtls-endpoint");
        assert_eq!(ss["method"], "aes-128-gcm");
        assert_eq!(ss["password"], "ss-pass");
    }

    #[test]
    fn both_mode_compiles_tun_and_mixed_inbounds() {
        // 回归：Both = 系统代理 + TUN 同时接管。编译器此前用 `mode == Tun` 判断，
        // Both 模式会静默丢掉 TUN 入站（mihomo 用 has_tun() 无此问题）。
        let node = test_node(json!({
            "type": "ss",
            "server": "st.example.com",
            "port": 443,
            "cipher": "aes-128-gcm",
            "password": "ss-pass",
            "plugin": "shadow-tls",
            "plugin-opts": {
                "host": "www.apple.com",
                "password": "stls-pass",
                "version": 3
            },
            "name": "st-node"
        }));
        let options = MihomoConfigOptions {
            mode: crate::proxy::ProxyMode::Both,
            ..Default::default()
        };
        let plan = lower_options_to_ir(&options, Some(&node));
        let artifact = SingBoxCompiler::new().compile(&plan).expect("compile");
        let val = artifact.as_json_value().expect("json");

        let inbounds = val["inbounds"].as_array().expect("inbounds");
        assert!(
            inbounds.iter().any(|i| i["type"] == "tun"),
            "Both 模式必须包含 tun 入站"
        );
        assert!(
            inbounds.iter().any(|i| i["type"] == "mixed"),
            "Both 模式必须保留 mixed 入站（系统代理）"
        );
    }

    #[test]
    fn wireguard_bare_ip_and_ipv6_receive_default_cidr_masks() {
        let mut wg = test_node(json!({
            "type": "wireguard",
            "server": "1.2.3.4",
            "port": 51820,
            "ip": "10.0.0.1",
            "ipv6": "fd00::2",
            "private-key": "EFlemF/JAgdqTmKVb/1W/yv9WnwuzhdqLfDHUUNC11w=",
            "public-key": "TepNujm+9RJYXvQTB3CGDCnSccm05k6p/NmaHhj1C2c=",
            "name": "wg-bare-ip"
        }));
        wg.protocol = "wireguard".into();

        let plan = lower_options_to_ir(&MihomoConfigOptions::default(), Some(&wg));
        let artifact = SingBoxCompiler::new().compile(&plan).expect("compile");
        let val = artifact.as_json_value().expect("json");

        assert_eq!(
            val["endpoints"][0]["address"],
            json!(["10.0.0.1/32", "fd00::2/128"])
        );
    }

    #[test]
    fn tun_mode_emits_remote_doh_fakeip_and_sniff_against_dns_leaks() {
        let mut node = test_node(json!({
            "type": "hysteria2",
            "server": "1.2.3.4",
            "port": 443,
            "password": "pass",
            "name": "hy2-node"
        }));
        node.protocol = "hysteria2".into();
        let options = MihomoConfigOptions {
            mode: crate::proxy::ProxyMode::Tun,
            ..Default::default()
        };
        let plan = lower_options_to_ir(&options, Some(&node));
        let artifact = SingBoxCompiler::new().compile(&plan).expect("compile");
        let val = artifact.as_json_value().expect("json");

        assert_eq!(val["dns"]["final"], "remote");
        assert_eq!(val["route"]["default_domain_resolver"], "dns-0");
        let servers = val["dns"]["servers"].as_array().expect("dns servers");
        assert!(
            servers
                .iter()
                .any(|s| s["tag"] == "remote" && s["detour"] == "proxy"),
            "TUN 规则模式下必须包含经 proxy 隧道出站的 remote DoH"
        );
        assert!(
            servers
                .iter()
                .any(|s| s["tag"] == "fakeip" && s["type"] == "fakeip"),
            "TUN Fake-IP 模式下必须注入 fakeip DNS 服务器"
        );
        let route_rules = val["route"]["rules"].as_array().expect("route rules");
        assert!(
            route_rules.iter().any(|r| r["action"] == "hijack-dns"),
            "TUN 模式必须保留 hijack-dns 规则"
        );
        assert!(
            route_rules.iter().any(|r| r["action"] == "sniff"),
            "TUN 模式必须启用协议嗅探避免规则跳过域名判定"
        );

        let gfw_opts = MihomoConfigOptions {
            mode: crate::proxy::ProxyMode::Tun,
            routing_mode: crate::proxy::config::RoutingMode::GfwList,
            ..Default::default()
        };
        let gfw_plan = lower_options_to_ir(&gfw_opts, Some(&node));
        let gfw_val = SingBoxCompiler::new()
            .compile(&gfw_plan)
            .expect("gfw compile")
            .as_json_value()
            .expect("json");
        assert_eq!(gfw_val["dns"]["final"], "dns-0");
        assert!(gfw_val["dns"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["rule_set"] == json!(["geosite-gfw"]) && r["server"] == "fakeip"));
    }

    #[test]
    fn unknown_geosite_category_errors_instead_of_dangling_rule_set() {
        let mut node = test_node(json!({
            "type": "hysteria2",
            "server": "1.2.3.4",
            "port": 443,
            "password": "pass",
            "name": "hy2-node"
        }));
        node.protocol = "hysteria2".into();
        let opts = MihomoConfigOptions {
            rules: vec![crate::proxy::TrafficRule {
                matcher: crate::proxy::RuleMatcher::GeoSite("nonexistent-cat".into()),
                action: crate::proxy::RuleAction::Proxy,
            }],
            ..Default::default()
        };
        let plan = lower_options_to_ir(&opts, Some(&node));
        let err = SingBoxCompiler::new().compile(&plan).unwrap_err();
        assert!(err.to_string().contains("nonexistent-cat"), "{err}");
    }

    #[test]
    fn sing_box_compiles_vless_reality_ws_grpc_and_rejects_xhttp() {
        let mut reality = test_node(json!({
            "type": "vless",
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "raw",
            "flow": "xtls-rprx-vision",
            "servername": "www.microsoft.com",
            "reality-opts": {
                "public-key": "TepNujm-9RJYXvQTB3CGDCnSccm05k6p_NmaHhj1C2c",
                "short-id": 1234
            }
        }));
        reality.protocol = "vless".into();
        let val = SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&reality),
            ))
            .expect("compile vless reality")
            .as_json_value()
            .unwrap();
        let out = &val["outbounds"][0];
        assert_eq!(out["type"], "vless");
        assert_eq!(out["flow"], "xtls-rprx-vision");
        assert_eq!(out["tls"]["enabled"], true);
        assert_eq!(out["tls"]["reality"]["enabled"], true);
        assert_eq!(out["tls"]["reality"]["short_id"], "1234");
        assert_eq!(out["tls"]["utls"]["fingerprint"], "chrome");

        let mut ws = test_node(json!({
            "type": "vless",
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "ws",
            "tls": true,
            "servername": "ws.example.com",
            "ws-opts": {
                "path": "/ws",
                "headers": { "Host": "ws.example.com" }
            }
        }));
        ws.protocol = "vless".into();
        let ws_val = SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&ws),
            ))
            .expect("compile vless ws")
            .as_json_value()
            .unwrap();
        assert_eq!(ws_val["outbounds"][0]["transport"]["type"], "ws");
        assert_eq!(ws_val["outbounds"][0]["transport"]["path"], "/ws");

        let mut xhttp = test_node(json!({
            "type": "vless",
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "xhttp",
            "tls": true
        }));
        xhttp.protocol = "vless".into();
        assert!(SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&xhttp)
            ))
            .is_err());

        // URI 解析结果（含 alpn 与空字符串字段）与异常入参校验
        let ws_uri = "vless://11111111-1111-4111-8111-111111111111@1.2.3.4:443?encryption=none&security=tls&type=ws&path=%2Fws&host=ws.example.com&sni=tls.example.com&alpn=h2,http/1.1#ws";
        let ws_parsed = crate::parser::parse_uri(ws_uri, None).expect("parse vless ws");
        let ws_compiled = SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&ws_parsed),
            ))
            .expect("compile uri ws")
            .as_json_value()
            .unwrap();
        assert_eq!(
            ws_compiled["outbounds"][0]["tls"]["alpn"],
            json!(["h2", "http/1.1"])
        );

        let bad_enc = {
            let mut n = test_node(json!({
                "type": "vless",
                "server": "1.2.3.4",
                "port": 443,
                "uuid": "11111111-1111-4111-8111-111111111111",
                "encryption": "mlkem768x25519plus"
            }));
            n.protocol = "vless".into();
            n
        };
        assert!(SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&bad_enc)
            ))
            .is_err());

        let bad_kcp = {
            let mut n = test_node(json!({
                "type": "vless",
                "server": "1.2.3.4",
                "port": 443,
                "uuid": "11111111-1111-4111-8111-111111111111",
                "network": "kcp"
            }));
            n.protocol = "vless".into();
            n
        };
        assert!(SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&bad_kcp)
            ))
            .is_err());

        let bad_pe = {
            let mut n = test_node(json!({
                "type": "vless",
                "server": "1.2.3.4",
                "port": 443,
                "uuid": "11111111-1111-4111-8111-111111111111",
                "packet-encoding": "bogus"
            }));
            n.protocol = "vless".into();
            n
        };
        assert!(SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&bad_pe)
            ))
            .is_err());

        let pe_none = {
            let mut n = test_node(json!({
                "type": "vless",
                "server": "1.2.3.4",
                "port": 443,
                "uuid": "11111111-1111-4111-8111-111111111111",
                "packet-encoding": "none"
            }));
            n.protocol = "vless".into();
            n
        };
        let pe_none_val = SingBoxCompiler::new()
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&pe_none),
            ))
            .expect("compile packet_encoding=none")
            .as_json_value()
            .unwrap();
        assert!(pe_none_val["outbounds"][0].get("packet_encoding").is_none());
    }
}
