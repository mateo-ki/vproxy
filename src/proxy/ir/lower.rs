use super::types::{
    DnsPlan, IRAction, IRMatcher, IRRule, InboundPlan, OutboundPlan, RoutingPlan, RuleSource,
};
use crate::models::Node;
use crate::proxy::config::{
    gfwlist_traffic_rules, merge_user_and_preset_rules, recommended_traffic_rules, RoutingMode,
    RuleAction, RuleMatcher,
};
use crate::proxy::types::MihomoConfigOptions;

/// 默认 Fake-IP 过滤域名（不分配 Fake-IP，直接真解析或放行）
pub const DEFAULT_FAKE_IP_FILTERS: &[&str] = &[
    "*.lan",
    "*.localdomain",
    "*.example",
    "*.invalid",
    "*.localhost",
    "*.test",
    "*.local",
    "*.home.arpa",
    "time.*.com",
    "time.*.gov",
    "time.*.edu.cn",
    "time.*.apple.com",
    "time1.*.com",
    "time2.*.com",
    "time3.*.com",
    "time4.*.com",
    "time5.*.com",
    "time6.*.com",
    "time7.*.com",
    "ntp.*.com",
    "ntp1.*.com",
    "ntp2.*.com",
    "ntp3.*.com",
    "ntp4.*.com",
    "ntp5.*.com",
    "ntp6.*.com",
    "ntp7.*.com",
    "*.time.edu.cn",
    "*.ntp.org.cn",
    "+.pool.ntp.org",
    "time1.cloud.tencent.com",
    "*.msftconnecttest.com",
    "*.msftncsi.com",
    "msftconnecttest.com",
    "msftncsi.com",
    "localhost.ptlogin2.qq.com",
    "localhost.sec.qq.com",
    "+.srv.nintendo.net",
    "+.stun.playstation.net",
    "xbox.*.microsoft.com",
    "+.xboxlive.com",
    "+.battlenet.com.cn",
    "+.wotgame.cn",
    "+.wowsgame.cn",
    "+.warthunder.cn",
    "*.music.163.com",
    "*.music.126.net",
    "music.163.com",
    "music.126.net",
];

/// 将应用配置 (ProxyOptions/MihomoConfigOptions) 与主节点 Lower 降阶为统一的 RoutingPlan
pub fn lower_options_to_ir(
    options: &MihomoConfigOptions,
    primary_node: Option<&Node>,
) -> RoutingPlan {
    // 1. 构建 InboundPlan
    let inbounds = InboundPlan {
        mixed_port: options.mixed_port,
        controller_port: options.controller_port,
        controller_secret: options.controller_secret.clone(),
        allow_lan: options.allow_lan,
        mode: options.mode,
        tun: options.tun.clone(),
        port_mappings: options.port_mappings.clone(),
        bypass_list: options.bypass_list.clone(),
    };

    // 2. 构建 OutboundPlan
    let outbounds = OutboundPlan {
        primary_node: primary_node.cloned(),
        url_test: options.url_test,
        auto_strategy: options.auto_strategy,
        url_test_size: options.url_test_size,
        url_test_nodes: options.url_test_nodes.clone(),
        smart_routing: options.smart_routing,
        override_yaml: options.override_yaml.clone(),
        override_script: options.override_script.clone(),
        subscription_rules_yaml: options.subscription_rules_yaml.clone(),
        subscription_groups_yaml: options.subscription_groups_yaml.clone(),
        port_mapping_nodes: options.port_mapping_nodes.clone(),
        client_fingerprint: options.client_fingerprint.clone(),
        udp_port_hopping: options.udp_port_hopping,
        hop_ports: options.hop_ports.clone(),
        chain_proxy_enabled: options.chain_proxy_enabled,
        chain_entry_node_id: options.chain_entry_node_id.clone(),
        chain_entry_node_name: options.chain_entry_node_name.clone(),
        chain_exit_node_id: options.chain_exit_node_id.clone(),
        chain_exit_node_name: options.chain_exit_node_name.clone(),
        chain_nodes: options.chain_nodes.clone(),
    };

    // 3. 构建 DnsPlan
    let dns = DnsPlan {
        enabled: options.dns.enabled,
        ipv6: options.dns.ipv6,
        enhanced_mode: options.dns.enhanced_mode,
        nameservers: options.dns.nameservers.clone(),
        default_nameservers: vec!["223.5.5.5".into(), "119.29.29.29".into()],
        china_nameservers: vec!["223.5.5.5".into(), "119.29.29.29".into()],
        overseas_nameservers: vec![
            "https://1.1.1.1/dns-query".into(),
            "https://8.8.8.8/dns-query".into(),
        ],
        proxy_server_nameservers: options.dns.proxy_server_nameserver.clone(),
        // Separate the macOS pool from common clients so cached Fake-IPs do not
        // silently resolve through another client's existing domain mappings.
        fake_ip_range: if cfg!(target_os = "macos") {
            "198.19.0.1/16"
        } else {
            "198.18.0.1/16"
        }
        .into(),
        fake_ip_filter: DEFAULT_FAKE_IP_FILTERS.iter().map(|&s| s.into()).collect(),
        respect_rules: true,
    };

    // 4. 构建规则列表 (IRRule)
    let mut rules = Vec::new();

    // 4.1 TUN 激活时优先劫持 DNS（含 Tun 与 Both 模式）
    if options.mode.has_tun() {
        rules.push(IRRule {
            matchers: vec![IRMatcher::Port(53)],
            action: IRAction::HijackDns,
            no_resolve: true,
            source: RuleSource::System,
        });
    }

    // 4.2 独立端口映射 (Port Mappings) 规则
    for mapping in &options.port_mappings {
        if !mapping.enabled {
            continue;
        }
        let in_tag = format!("inbound-{}", mapping.port);
        // 目标节点未解析成功（订阅重建后 ID 失效且无同名节点）时绝不静默回落主代理：
        // 用户以为在走日本，实际出口是主节点。跳过规则、不建监听器 = 诚实的失败，
        // GUI 侧会把该映射标成「失效」提示重选。查法与启动就绪检测共用
        // `mapping_target_name`，两边不许各写一份。
        let Some(target_name) = options.mapping_target_name(mapping.port) else {
            tracing::warn!(
                port = mapping.port,
                name = %mapping.node_name,
                "端口映射目标节点未解析，跳过 IN-PORT 规则"
            );
            continue;
        };

        rules.push(IRRule {
            matchers: vec![IRMatcher::Inbound(in_tag)],
            action: IRAction::Proxy(Some(target_name)),
            no_resolve: true,
            source: RuleSource::Inbound,
        });
    }

    // 4.2.5 用户自定义排除列表（相比默认内网绕过列表新增的条目）强制注入高优先级 DIRECT 规则
    if options.routing_mode != RoutingMode::Direct {
        let default_set: std::collections::HashSet<String> = crate::proxy::default_bypass_list()
            .into_iter()
            .map(|s| s.to_ascii_lowercase())
            .collect();
        for entry in &options.bypass_list {
            let trimmed = entry.trim();
            if trimmed.is_empty() || default_set.contains(&trimmed.to_ascii_lowercase()) {
                continue;
            }
            let matcher = if let Some(cidr) =
                crate::proxy::bypass_cidrs(std::slice::from_ref(entry))
                    .into_iter()
                    .next()
            {
                IRMatcher::IpCidr(cidr)
            } else if let Some(suffix) = trimmed
                .strip_prefix("*.")
                .or_else(|| trimmed.strip_prefix('.'))
            {
                if suffix.is_empty() {
                    continue;
                }
                IRMatcher::DomainSuffix(suffix.to_string())
            } else if trimmed.parse::<std::net::IpAddr>().is_ok() || trimmed.contains('*') {
                continue;
            } else {
                IRMatcher::Domain(trimmed.to_string())
            };
            rules.push(IRRule {
                matchers: vec![matcher],
                action: IRAction::Direct,
                no_resolve: true,
                source: RuleSource::User,
            });
        }
    }

    // 4.3 安全隐私防御规则注入 (WebRTC IP 泄露防御 & 广告追踪过滤)
    if options.block_webrtc {
        rules.push(IRRule {
            matchers: vec![
                IRMatcher::DomainKeyword("stun".into()),
                IRMatcher::DomainKeyword("turn".into()),
                IRMatcher::DomainKeyword("webrtc".into()),
            ],
            action: IRAction::Reject,
            no_resolve: true,
            source: RuleSource::Privacy,
        });
        rules.push(IRRule {
            matchers: vec![
                IRMatcher::Port(3478),
                IRMatcher::Port(3479),
                IRMatcher::Port(5349),
                IRMatcher::Port(5350),
                IRMatcher::PortRange(19302, 19309),
            ],
            action: IRAction::Reject,
            no_resolve: true,
            source: RuleSource::Privacy,
        });
    }

    if options.block_trackers {
        rules.push(IRRule {
            matchers: vec![IRMatcher::GeoSite("category-ads-all".into())],
            action: IRAction::Reject,
            no_resolve: true,
            source: RuleSource::Privacy,
        });
    }

    // 4.3.5 自定义覆写 YAML (override_yaml) 中的分流规则：转译为统一 IR 规则，使 Sing-box / Shoes / Xray 等所有内核均能直接生效
    let override_rules = parse_override_rules_to_ir(options.override_yaml.as_deref());
    rules.extend(override_rules);

    // 4.4 场景预设与用户自定义分流规则（全自动智能分流：用户自定义规则排在最前作为高优先级例外，随后自动跟进完整的权威基础分流集：局域网放行、广告拦截、GeoSite CN 国内直连、GeoIP CN 国内直连）
    let (user_traffic_rules, user_rules_count) = match options.routing_mode {
        RoutingMode::Rule | RoutingMode::ChinaDirect => {
            merge_user_and_preset_rules(&options.rules, recommended_traffic_rules())
        }
        RoutingMode::GfwList => {
            merge_user_and_preset_rules(&options.rules, gfwlist_traffic_rules())
        }
        RoutingMode::Global | RoutingMode::Direct | RoutingMode::Chain => (Vec::new(), 0),
        RoutingMode::Subscription => {
            let user_count = options.rules.len();
            (options.rules.clone(), user_count)
        }
    };

    for (idx, tr) in user_traffic_rules.into_iter().enumerate() {
        let (matcher, no_resolve) = convert_matcher(&tr.matcher);
        let action = match tr.action {
            RuleAction::Direct => IRAction::Direct,
            RuleAction::Proxy => IRAction::Proxy(None),
            RuleAction::Reject => IRAction::Reject,
        };
        let source = if idx < user_rules_count {
            RuleSource::User
        } else {
            RuleSource::Preset
        };
        rules.push(IRRule {
            matchers: vec![matcher],
            action,
            no_resolve,
            source,
        });
    }

    // 4.4.5 订阅规则模式 (RoutingMode::Subscription)：注入所选订阅源的原生分流规则
    if options.routing_mode == RoutingMode::Subscription {
        let sub_rules = parse_clash_rules_yaml_to_ir(
            options.subscription_rules_yaml.as_deref(),
            RuleSource::Preset,
        );
        if !sub_rules.is_empty() {
            rules.extend(sub_rules);
        } else {
            // 如果订阅未提供有效规则或暂未加载，优雅回退到推荐智能规则作为安全兜底
            for tr in recommended_traffic_rules() {
                let (matcher, no_resolve) = convert_matcher(&tr.matcher);
                let action = match tr.action {
                    RuleAction::Direct => IRAction::Direct,
                    RuleAction::Proxy => IRAction::Proxy(None),
                    RuleAction::Reject => IRAction::Reject,
                };
                rules.push(IRRule {
                    matchers: vec![matcher],
                    action,
                    no_resolve,
                    source: RuleSource::Preset,
                });
            }
        }
    }

    // 4.5 内核下载 Geo 数据的直连放行规则（避免握手超时）
    for host in crate::geo::MIRROR_DIRECT_HOSTS {
        rules.push(IRRule {
            matchers: vec![IRMatcher::DomainSuffix((*host).into())],
            action: IRAction::Direct,
            no_resolve: true,
            source: RuleSource::System,
        });
    }

    // 5. 兜底动作 (Default Action)
    let default_action = match options.routing_mode {
        RoutingMode::Rule | RoutingMode::ChinaDirect | RoutingMode::Global | RoutingMode::Chain => {
            IRAction::Proxy(None)
        }
        RoutingMode::GfwList | RoutingMode::Direct => IRAction::Direct,
        RoutingMode::Subscription => {
            if let Some(ref text) = options.subscription_rules_yaml {
                if let Ok(val) = serde_yaml::from_str::<serde_json::Value>(text) {
                    let items = val
                        .get("rules")
                        .and_then(serde_json::Value::as_array)
                        .or_else(|| val.as_array());
                    if let Some(arr) = items {
                        let match_line = arr
                            .iter()
                            .filter_map(serde_json::Value::as_str)
                            .find(|l| l.to_ascii_uppercase().starts_with("MATCH,"));
                        if let Some(l) = match_line {
                            let parts: Vec<&str> = l.split(',').map(str::trim).collect();
                            if parts.len() >= 2 {
                                match parts[1].to_ascii_uppercase().as_str() {
                                    "DIRECT" => IRAction::Direct,
                                    "REJECT" => IRAction::Reject,
                                    "PROXY" => IRAction::Proxy(None),
                                    other => IRAction::Proxy(Some(other.to_string())),
                                }
                            } else {
                                IRAction::Proxy(None)
                            }
                        } else {
                            IRAction::Proxy(None)
                        }
                    } else {
                        IRAction::Proxy(None)
                    }
                } else {
                    IRAction::Proxy(None)
                }
            } else {
                IRAction::Proxy(None)
            }
        }
    };

    RoutingPlan {
        inbounds,
        outbounds,
        dns,
        rules,
        default_action,
        routing_mode: options.routing_mode,
    }
}

fn convert_matcher(matcher: &RuleMatcher) -> (IRMatcher, bool) {
    match matcher {
        RuleMatcher::Domain(d) => (IRMatcher::Domain(d.clone()), false),
        RuleMatcher::DomainSuffix(d) => (IRMatcher::DomainSuffix(d.clone()), false),
        RuleMatcher::DomainKeyword(k) => (IRMatcher::DomainKeyword(k.clone()), false),
        RuleMatcher::GeoSite(s) => (IRMatcher::GeoSite(s.clone()), false),
        RuleMatcher::GeoIp(country) => (IRMatcher::GeoIp(country.clone()), false),
        RuleMatcher::IpCidr(cidr) => {
            let no_res = crate::hostutil::is_private_cidr(cidr);
            (IRMatcher::IpCidr(cidr.clone()), no_res)
        }
        RuleMatcher::DestinationPort(p) => {
            if let Some((start, end)) = p.split_once('-').or_else(|| p.split_once(':')) {
                if let (Ok(s), Ok(e)) = (start.trim().parse::<u16>(), end.trim().parse::<u16>()) {
                    return (IRMatcher::PortRange(s, e), false);
                }
            }
            if let Ok(port) = p.parse::<u16>() {
                (IRMatcher::Port(port), false)
            } else {
                (IRMatcher::Port(0), false)
            }
        }
        RuleMatcher::ProcessName(name) => (IRMatcher::ProcessName(name.clone()), false),
        RuleMatcher::RuleSet(tag) => (IRMatcher::RuleSet(tag.clone()), false),
        RuleMatcher::Network(proto) => (IRMatcher::Network(*proto), false),
        RuleMatcher::Quic => (IRMatcher::Quic, false),
    }
}

/// 解析 YAML（覆写或订阅源）中的 rules 列表，将其降阶转译为统一的 IRRule，
/// 赋能非 Mihomo 内核（如 Sing-box、Shoes、Xray）也能无缝识别与执行 Clash 分流规则。
pub fn parse_clash_rules_yaml_to_ir(rules_yaml: Option<&str>, source: RuleSource) -> Vec<IRRule> {
    let Some(text) = rules_yaml.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };

    let Ok(val) = serde_yaml::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };

    let raw_rules = if let Some(arr) = val.get("+rules").and_then(serde_json::Value::as_array) {
        arr
    } else if let Some(arr) = val.get("rules+").and_then(serde_json::Value::as_array) {
        arr
    } else if let Some(arr) = val.get("rules").and_then(serde_json::Value::as_array) {
        arr
    } else if let Some(arr) = val.get("<rules>").and_then(serde_json::Value::as_array) {
        arr
    } else if let Some(arr) = val.as_array() {
        arr
    } else {
        return Vec::new();
    };

    let mut rules = Vec::new();
    for item in raw_rules {
        let Some(rule_line) = item.as_str() else {
            continue;
        };
        let parts: Vec<&str> = rule_line.split(',').map(str::trim).collect();
        if parts.len() < 3 {
            continue;
        }

        let matcher_type = parts[0].to_ascii_uppercase();
        let target = parts[1];
        let action_str = parts[2];
        let no_resolve = parts
            .get(3)
            .map(|&opt| opt.eq_ignore_ascii_case("no-resolve"))
            .unwrap_or(false);

        let matcher = match matcher_type.as_str() {
            "DOMAIN" => IRMatcher::Domain(target.to_string()),
            "DOMAIN-SUFFIX" => IRMatcher::DomainSuffix(target.to_string()),
            "DOMAIN-KEYWORD" => IRMatcher::DomainKeyword(target.to_string()),
            "DOMAIN-REGEX" => IRMatcher::DomainRegex(target.to_string()),
            "GEOSITE" => {
                let code = crate::geo::normalize_geo_code(target).to_ascii_lowercase();
                if !crate::geo::has_geosite_category(&code) {
                    tracing::warn!(category = %target, "订阅 rules_yaml 含有本地不存在的 GEOSITE 分类，入口已自动清洗跳过");
                    continue;
                }
                IRMatcher::GeoSite(code)
            }
            "GEOIP" => {
                let code = crate::geo::normalize_geo_code(target).to_ascii_uppercase();
                if !crate::geo::has_geoip_category(&code) {
                    tracing::warn!(country = %target, "订阅 rules_yaml 含有本地不存在的 GEOIP 分类，入口已自动清洗跳过");
                    continue;
                }
                IRMatcher::GeoIp(code)
            }
            "IP-CIDR" | "IP-CIDR6" => IRMatcher::IpCidr(target.to_string()),
            "DST-PORT" | "PORT" => {
                if let Some((start, end)) =
                    target.split_once('-').or_else(|| target.split_once(':'))
                {
                    if let (Ok(s), Ok(e)) = (start.trim().parse::<u16>(), end.trim().parse::<u16>())
                    {
                        IRMatcher::PortRange(s, e)
                    } else {
                        continue;
                    }
                } else if let Ok(port) = target.parse::<u16>() {
                    IRMatcher::Port(port)
                } else {
                    continue;
                }
            }
            "PROCESS-NAME" => IRMatcher::ProcessName(target.to_string()),
            _ => continue,
        };

        let action_upper = action_str.to_ascii_uppercase();
        let mut action =
            if action_upper == "DIRECT" || action_upper == "PASS" || action_str.contains("直连") {
                IRAction::Direct
            } else if action_upper == "REJECT"
                || action_upper == "REJECT-DROP"
                || action_upper == "DROP"
                || action_str.contains("拦截")
                || action_str.contains("广告")
                || action_str.contains("丢弃")
            {
                IRAction::Reject
            } else if action_upper == "PROXY" {
                IRAction::Proxy(None)
            } else {
                IRAction::Proxy(Some(action_str.to_string()))
            };

        let is_private_ip = matches!(matcher_type.as_str(), "IP-CIDR" | "IP-CIDR6")
            && crate::hostutil::is_private_cidr(target);
        if is_private_ip {
            // 私有局域网、本机环路与保留 CIDR 永远强制直连
            action = IRAction::Direct;
        }

        rules.push(IRRule {
            matchers: vec![matcher],
            action,
            no_resolve: no_resolve || is_private_ip,
            source,
        });
    }

    rules
}

pub fn parse_override_rules_to_ir(override_yaml: Option<&str>) -> Vec<IRRule> {
    parse_clash_rules_yaml_to_ir(override_yaml, RuleSource::Override)
}

#[cfg(test)]
mod port_mapping_lower_tests {
    use super::*;
    use crate::models::Node;
    use crate::proxy::{MihomoConfigOptions, PortMapping};

    fn test_node() -> Node {
        Node {
            id: "main".into(),
            source_id: None,
            protocol: "ss".into(),
            name: "主节点".into(),
            server: "main.example.com".into(),
            port: 8388,
            raw: String::new(),
            config: serde_json::json!({
                "type": "ss",
                "server": "main.example.com",
                "port": 8388,
                "cipher": "aes-128-gcm",
                "password": "test-only"
            }),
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

    fn mapping(id: &str, port: u16, node_id: &str, node_name: &str) -> PortMapping {
        PortMapping {
            id: id.into(),
            port,
            node_id: node_id.into(),
            node_name: node_name.into(),
            source_id: None,
            enabled: true,
        }
    }

    fn inbound_rule_port(plan: &RoutingPlan, port: u16) -> Option<&IRRule> {
        let tag = format!("inbound-{port}");
        plan.rules.iter().find(
            |rule| matches!(&rule.matchers[..], [IRMatcher::Inbound(actual)] if *actual == tag),
        )
    }

    #[test]
    fn resolved_mapping_routes_to_its_node_not_main() {
        let options = MihomoConfigOptions {
            port_mappings: vec![mapping("m1", 10820, "fresh-id", "日本1")],
            port_mapping_nodes: vec![(
                10820,
                "日本1".into(),
                serde_json::json!({
                    "type": "ss",
                    "name": "日本1",
                    "server": "jp.example.com",
                    "port": 443,
                    "cipher": "aes-128-gcm",
                    "password": "p"
                }),
            )],
            ..Default::default()
        };
        let plan = lower_options_to_ir(&options, Some(&test_node()));

        let rule = inbound_rule_port(&plan, 10820).expect("已解析映射必须产生 IN-PORT 规则");
        match &rule.action {
            IRAction::Proxy(Some(target)) => assert_eq!(target, "日本1"),
            other => panic!("IN-PORT 规则应指向映射节点本体，实际 {:?}", other),
        }
    }

    #[test]
    fn unresolved_mapping_is_skipped_not_falling_back_to_main() {
        // 回归：目标节点未解析时旧行为是 `Proxy(None)` = 走主代理——用户以为在
        // 走日本，实际出口是主节点。现在必须整条规则都不生成。
        let options = MihomoConfigOptions {
            port_mappings: vec![mapping("m1", 10820, "stale-id", "日本1")],
            port_mapping_nodes: vec![],
            ..Default::default()
        };
        let plan = lower_options_to_ir(&options, Some(&test_node()));

        assert!(
            inbound_rule_port(&plan, 10820).is_none(),
            "未解析的映射不得产生 IN-PORT 规则（更不得指向主节点）"
        );
    }

    /// 回归：#15 的修复让编译端不给「目标未解析」的映射建监听器，那么启动就绪检测就
    /// 不许再等那个端口 —— 否则内核刚起来就被判「启动失败」并杀掉。required_ports 是
    /// 六个内核共用的形状，所以换个内核也一样起不来。
    #[test]
    fn an_unresolved_mapping_port_is_not_required_for_startup_readiness() {
        use crate::kernel::KernelKind;
        use crate::proxy::manager::required_startup_ports;

        let unresolved = MihomoConfigOptions {
            port_mappings: vec![mapping("m1", 10820, "stale-id", "日本1")],
            port_mapping_nodes: vec![],
            ..Default::default()
        };
        assert!(
            inbound_rule_port(&lower_options_to_ir(&unresolved, Some(&test_node())), 10820)
                .is_none(),
            "前提不成立：编译端其实给这个端口建了规则"
        );
        let ports = required_startup_ports(KernelKind::Mihomo, &unresolved);
        assert!(
            !ports.contains(&10820),
            "编译端不建监听，就绪端却还在等 10820（会把整个内核判死）：{ports:?}"
        );

        // 对照组：目标解析出来了就必须等，否则上面那条断言是在给自己鼓掌。
        let resolved = MihomoConfigOptions {
            port_mappings: vec![mapping("m2", 10821, "fresh-id", "日本2")],
            port_mapping_nodes: vec![(
                10821,
                "日本2".into(),
                serde_json::json!({ "name": "日本2" }),
            )],
            ..Default::default()
        };
        assert!(
            inbound_rule_port(&lower_options_to_ir(&resolved, Some(&test_node())), 10821).is_some(),
            "对照组坏了：已解析的映射没产生规则"
        );
        assert!(
            required_startup_ports(KernelKind::Mihomo, &resolved).contains(&10821),
            "已解析的映射端口必须纳入就绪检测"
        );
    }

    #[test]
    fn both_tun_and_system_mode_still_emits_dns_hijack_rule() {
        for mode in [crate::proxy::ProxyMode::Tun, crate::proxy::ProxyMode::Both] {
            let options = MihomoConfigOptions {
                mode,
                ..Default::default()
            };
            let plan = lower_options_to_ir(&options, Some(&test_node()));
            assert!(
                plan.rules.iter().any(|rule| {
                    rule.action == IRAction::HijackDns && rule.matchers == vec![IRMatcher::Port(53)]
                }),
                "{mode:?} 模式必须注入 53 端口 DNS 劫持规则"
            );
        }
    }
}
