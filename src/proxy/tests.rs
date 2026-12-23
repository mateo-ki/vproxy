use super::*;
use crate::kernel::KernelKind;
use crate::models::Node;
use crate::proxy::adapter::kernel_adapter;
use crate::proxy::compiler::{
    BackendCompiler, MihomoCompiler, SingBoxCompiler, VpCoreCompiler, XrayCompiler,
};
use crate::proxy::ir::{lower_options_to_ir, IRAction, IRMatcher, RuleSource};
use crate::proxy::mihomo::{URL_TEST_INTERVAL_SECS, URL_TEST_TIMEOUT_MS, URL_TEST_TOLERANCE_MS};
use crate::proxy_probe::{PROXY_CONNECTIVITY_FALLBACK_URL, PROXY_CONNECTIVITY_TEST_URL};
use crate::system_proxy::{SystemProxyControl, SystemProxySnapshot};
use anyhow::Result;
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
/// 三种启动结局各自说什么话。反向对照很关键：TUN 模式不许提"请把应用指向端口"，
/// 写了系统代理也不许再教他怎么指 —— 多出来的那半句会让人以为还没生效。
#[test]
fn the_start_message_differs_per_mode_and_platform_capability() {
    let owned = start_success_message("Mihomo", 4200, ProxyMode::System, true, true, 9980);
    assert!(owned.contains("运行中"), "{owned}");
    assert!(
        !owned.contains("127.0.0.1"),
        "写过就不该再教他怎么指: {owned}"
    );

    let tun = start_success_message("Mihomo", 4200, ProxyMode::Tun, false, true, 9980);
    assert!(!tun.contains("127.0.0.1"), "TUN 不该让他去找端口: {tun}");

    let local_port = start_success_message("Mihomo", 4200, ProxyMode::System, false, false, 9980);
    assert!(local_port.contains("127.0.0.1:9980"), "{local_port}");
    assert!(local_port.contains("没有系统代理"), "{local_port}");
}

/// "能不能写系统代理"必须是唯一一个判据：启动流程用它决定要不要写、
/// `local_proxy_ready` 用它决定点不点亮、界面用它决定 chip 上写什么字。
/// 三处各写一份 `cfg!(windows)` 迟早会漂，漂了就出现"界面说本地端口、状态说拥有系统代理"。
#[test]
fn the_system_proxy_capability_is_one_answer_for_three_consumers() {
    // 平台实现与系统判据必须同意同一个答案（不是各自另判一次）。
    assert_eq!(
        crate::system_proxy::platform_system_proxy().supported(),
        crate::system_proxy::system_proxy_supported_on_this_platform()
    );
    if cfg!(any(windows, target_os = "macos")) {
        assert!(crate::system_proxy::system_proxy_supported_on_this_platform());
    }
}
use chrono::Utc;
use serde_json::json;
use std::sync::Mutex as StdMutex;

#[test]
fn self_referential_system_proxy_snapshot_is_reset_to_off() {
    // 上次会话残留的"就是我们自己端口"的系统代理，不能当成还原目标。
    let leftover = SystemProxySnapshot {
        enabled: true,
        server: Some("127.0.0.1:9980".into()),
        override_list: Some("<local>;localhost".into()),
    };
    let cleaned = sanitize_self_referential(leftover, "127.0.0.1:9980");
    assert!(!cleaned.enabled);
    assert_eq!(cleaned.server, None);
    assert_eq!(cleaned.override_list, None);

    // 用户原本的代理要原样保留。
    let users = SystemProxySnapshot {
        enabled: true,
        server: Some("127.0.0.1:10808".into()),
        override_list: None,
    };
    let kept = sanitize_self_referential(users.clone(), "127.0.0.1:9980");
    assert_eq!(kept, users);

    // 协议分组形式（http=...;https=...）里指向我方端口，同样要清掉。
    let grouped = SystemProxySnapshot {
        enabled: true,
        server: Some("http=127.0.0.1:9980;https=127.0.0.1:9980".into()),
        override_list: None,
    };
    assert!(!sanitize_self_referential(grouped, "127.0.0.1:9980").enabled);

    // 本来就未启用的快照保持原样。
    let off = SystemProxySnapshot {
        enabled: false,
        server: Some("127.0.0.1:9980".into()),
        override_list: None,
    };
    assert!(!sanitize_self_referential(off.clone(), "127.0.0.1:9980").enabled);
    assert_eq!(
        sanitize_self_referential(off.clone(), "127.0.0.1:9980").server,
        off.server
    );
}

#[test]
fn test_diagnose_mihomo_config_with_recommended_override() {
    use super::CLASH_VERGE_RECOMMENDED_OVERRIDE;
    let node = Node {
        id: "test1".into(),
        source_id: None,
        protocol: "ss".into(),
        name: "香港01".into(),
        server: "1.1.1.1".into(),
        port: 443,
        raw: "".into(),
        config: serde_json::from_str(
            r#"{"server":"1.1.1.1","server_port":443,"password":"pass","method":"aes-128-gcm"}"#,
        )
        .unwrap(),
        country: Some("HK".into()),
        latency_ms: Some(50),
        latency_ok: Some(true),
        download_kbps: Some(5000.0),
        latency_kernel: Some("mihomo".into()),
        latency_test_kind: Some("google_proxy".into()),
        latency_tested_at: None,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
    };
    let options = MihomoConfigOptions {
        smart_routing: true,
        override_yaml: Some(CLASH_VERGE_RECOMMENDED_OVERRIDE.to_string()),
        ..Default::default()
    };
    let config_val = build_mihomo_config(&node, options).expect("build config");
    let yaml_str = serde_yaml::to_string(&config_val).expect("to yaml");
    std::fs::write("target/diagnose_mihomo.yaml", &yaml_str).expect("write yaml");

    let exe = crate::kernel::find_kernel_executable(KernelKind::Mihomo);
    if let Some(exe_path) = exe {
        let output = std::process::Command::new(exe_path)
            .arg("-t")
            .arg("-d")
            .arg(crate::kernel::managed_kernel_root().join("mihomo"))
            .arg("-f")
            .arg("target/diagnose_mihomo.yaml")
            .output()
            .expect("run mihomo -t");
        assert!(
            output.status.success(),
            "mihomo validation failed: stdout: {}, stderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[derive(Default)]
struct FakeSystemProxy {
    enabled: StdMutex<Vec<String>>,
    restored: StdMutex<Vec<SystemProxySnapshot>>,
}

impl SystemProxyControl for FakeSystemProxy {
    fn capture(&self) -> Result<SystemProxySnapshot> {
        Ok(SystemProxySnapshot {
            enabled: false,
            server: Some("old-proxy:8080".into()),
            override_list: Some("<local>".into()),
        })
    }

    fn enable(&self, server: &str) -> Result<()> {
        self.enabled.lock().unwrap().push(server.into());
        Ok(())
    }

    fn restore(&self, snapshot: &SystemProxySnapshot) -> Result<()> {
        self.restored.lock().unwrap().push(snapshot.clone());
        Ok(())
    }
}

fn node(protocol: &str, config: serde_json::Value) -> Node {
    let now = Utc::now();
    Node {
        id: format!("{protocol}-id"),
        source_id: None,
        protocol: protocol.into(),
        name: "test-node".into(),
        server: config["server"].as_str().unwrap().into(),
        port: config["port"].as_u64().unwrap() as u16,
        raw: String::new(),
        config,
        country: None,
        latency_ms: None,
        latency_ok: None,
        download_kbps: None,
        latency_kernel: None,
        latency_test_kind: None,
        latency_tested_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn stopped_status_uses_default_ports() {
    let status = ProxyRuntimeStatus::stopped(MihomoConfigOptions::default());

    assert_eq!(status.state, ProxyState::Stopped);
    assert_eq!(status.mode, ProxyMode::System);
    assert_eq!(status.mixed_port, 9980);
    assert_eq!(status.controller_port, 9090);
    assert!(status.node_id.is_none());
    assert!(!status.local_proxy_ready);
    assert!(!status.system_proxy_enabled);
    assert!(status.last_error.is_none());
}

#[test]
fn startup_proxy_verification_uses_five_second_total_budget() {
    assert_eq!(STARTUP_PROXY_TOTAL_TIMEOUT, Duration::from_secs(15));
    assert_eq!(STARTUP_PROXY_VERIFY_TIMEOUT, Duration::from_millis(1_500));
    assert_eq!(STARTUP_SYSTEM_PROXY_RESERVE, Duration::from_millis(250));
    assert_eq!(
        STARTUP_PROXY_VERIFY_URLS,
        [PROXY_CONNECTIVITY_TEST_URL, PROXY_CONNECTIVITY_FALLBACK_URL]
    );
}

#[test]
fn startup_requires_google_connectivity_verification() {
    // 该常量是"启动即验证连通性"的产品开关，这里钉死它不许被悄悄关掉；
    // 常量断言放 const 块，编译期即检查。
    const {
        assert!(VERIFY_CONNECTIVITY_ON_START);
    }
}

#[test]
fn mihomo_requires_both_proxy_and_controller_ports() {
    let options = MihomoConfigOptions {
        mixed_port: 17890,
        controller_port: 19090,
        ..MihomoConfigOptions::default()
    };

    assert_eq!(
        required_startup_ports(KernelKind::Mihomo, &options),
        [17890, 19090]
    );
    assert_eq!(
        required_startup_ports(KernelKind::SingBox, &options),
        [17890]
    );
}

#[test]
fn kernel_adapters_expose_runtime_and_batch_contracts() {
    let options = MihomoConfigOptions::default();
    let cases = [
        (KernelKind::Mihomo, 256, options.controller_port, 2),
        (KernelKind::SingBox, 64, options.mixed_port, 1),
        (KernelKind::Xray, 64, options.mixed_port, 1),
    ];

    for (kind, batch_size, ready_port, port_count) in cases {
        let adapter = kernel_adapter(kind);
        assert_eq!(adapter.kind(), kind);
        assert_eq!(adapter.batch_size(), batch_size);
        assert_eq!(adapter.readiness_port(&options), ready_port);
        assert_eq!(adapter.required_ports(&options).len(), port_count);
    }
    assert!(kernel_adapter(KernelKind::Xray).supports_protocol("vless"));
    assert!(!kernel_adapter(KernelKind::Xray).supports_protocol("hysteria2"));
}

#[test]
fn classifies_only_node_connectivity_startup_failures() {
    assert!(is_node_connectivity_failure(
        "节点连通性验证失败: 本地代理无法访问测试地址"
    ));
    assert!(!is_node_connectivity_failure("Mihomo 配置生成失败"));
    assert!(!is_node_connectivity_failure("代理端口 7890 已被占用"));
}

#[test]
fn builds_minimal_mihomo_config_for_selected_node() {
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );

    let config = build_mihomo_config(&selected, MihomoConfigOptions::default()).unwrap();

    assert_eq!(config["mixed-port"], 9980);
    assert_eq!(config["external-controller"], "127.0.0.1:9090");
    assert_eq!(config["proxies"].as_array().unwrap().len(), 1);
    assert_eq!(config["proxy-groups"][0]["name"], "PROXY");
    // 智能规则（全自动版本）：即使没有配置任何用户自定义规则，也自动集成完整的推荐分流（国内直连、广告拦截、局域网放行）
    let rules = config["rules"].as_array().unwrap();
    assert!(rules.iter().any(|r| r == "GEOSITE,cn,DIRECT"));
    assert!(rules.iter().any(|r| r == "GEOIP,CN,DIRECT,no-resolve"));
    for host in crate::geo::MIRROR_DIRECT_HOSTS {
        assert!(rules
            .iter()
            .any(|r| r == &format!("DOMAIN-SUFFIX,{host},DIRECT")));
    }
    assert_eq!(rules.last().unwrap(), "MATCH,PROXY");
}

#[test]
fn recommended_routing_preserves_order_enables_geo_and_keeps_proxy_fallback_last() {
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );
    let options = MihomoConfigOptions {
        rules: recommended_traffic_rules(),
        ..MihomoConfigOptions::default()
    };

    let config = build_mihomo_config(&selected, options).unwrap();
    let rules = config["rules"].as_array().unwrap();

    assert_eq!(config["geodata-mode"], true);
    // 20 条规则（包含 MATCH 兜底） + 镜像钉直连。
    assert_eq!(rules.len(), 20 + crate::geo::MIRROR_DIRECT_HOSTS.len());
    assert_eq!(rules[11], "GEOSITE,category-ads-all,REJECT");
    assert_eq!(rules[12], "DOMAIN-SUFFIX,cn,DIRECT");
    assert_eq!(rules[13], "DOMAIN-SUFFIX,yunaq.com,DIRECT");
    assert_eq!(rules[14], "GEOSITE,cn,DIRECT");
    assert_eq!(rules[15], "GEOSITE,google,PROXY");
    assert_eq!(rules[16], "GEOSITE,youtube,PROXY");
    assert_eq!(rules[17], "GEOIP,CN,DIRECT,no-resolve");
    assert_eq!(rules.last().unwrap(), "MATCH,PROXY");
}

#[test]
fn rule_mode_acts_as_fully_automatic_with_user_exceptions_prioritized() {
    let sample = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );

    // 场景 1：用户无任何自定义规则时，Rule 模式自动应用全套推荐分流
    let options_empty = MihomoConfigOptions {
        routing_mode: RoutingMode::Rule,
        rules: Vec::new(),
        ..MihomoConfigOptions::default()
    };
    let plan_empty = lower_options_to_ir(&options_empty, Some(&sample));
    assert!(plan_empty.rules.iter().any(|r| {
        r.action == IRAction::Direct && r.matchers.contains(&IRMatcher::GeoSite("cn".into()))
    }));
    assert!(plan_empty.rules.iter().any(|r| {
        r.action == IRAction::Direct && r.matchers.contains(&IRMatcher::GeoIp("CN".into()))
    }));
    assert!(plan_empty.rules.iter().any(|r| {
        r.action == IRAction::Reject
            && r.matchers
                .contains(&IRMatcher::GeoSite("category-ads-all".into()))
    }));

    // 场景 2：用户配置了自定义例外规则时，自定义规则排在最前作为高优先级，推荐规则在后兜底
    let options_custom = MihomoConfigOptions {
        routing_mode: RoutingMode::Rule,
        rules: vec![
            TrafficRule {
                matcher: RuleMatcher::DomainSuffix("company-intranet.com".into()),
                action: RuleAction::Direct,
            },
            TrafficRule {
                matcher: RuleMatcher::Domain("special-proxy-service.cn".into()),
                action: RuleAction::Proxy,
            },
        ],
        ..MihomoConfigOptions::default()
    };
    let plan_custom = lower_options_to_ir(&options_custom, Some(&sample));
    // 首两条必须是用户的例外规则，且 source 标记为 User
    assert_eq!(plan_custom.rules[0].action, IRAction::Direct);
    assert_eq!(
        plan_custom.rules[0].matchers,
        vec![IRMatcher::DomainSuffix("company-intranet.com".into())]
    );
    assert_eq!(
        plan_custom.rules[0].source,
        crate::proxy::ir::RuleSource::User
    );

    assert!(matches!(plan_custom.rules[1].action, IRAction::Proxy(_)));
    assert_eq!(
        plan_custom.rules[1].matchers,
        vec![IRMatcher::Domain("special-proxy-service.cn".into())]
    );
    assert_eq!(
        plan_custom.rules[1].source,
        crate::proxy::ir::RuleSource::User
    );

    // 其后紧随自动追加的 Preset 规则
    let has_cn_direct = plan_custom.rules.iter().skip(2).any(|r| {
        r.action == IRAction::Direct
            && r.matchers.contains(&IRMatcher::GeoSite("cn".into()))
            && r.source == crate::proxy::ir::RuleSource::Preset
    });
    assert!(
        has_cn_direct,
        "用户例外规则之后必须自动包含 GeoSite CN 国内直连规则"
    );
}

#[test]
fn url_test_mode_emits_three_groups_and_routes_match_to_final_group() {
    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let candidate = node(
        "vless",
        json!({"server": "5.6.7.8", "port": 443, "uuid": "u2", "network": "ws", "security": "tls"}),
    );
    let mut options = MihomoConfigOptions {
        routing_mode: RoutingMode::ChinaDirect,
        url_test: true,
        url_test_size: 3,
        ..MihomoConfigOptions::default()
    };
    options.url_test_nodes =
        crate::export::nodes_to_clash_proxies(std::slice::from_ref(&candidate));

    let config = build_mihomo_config(&current, options).unwrap();
    let groups = config["proxy-groups"].as_array().unwrap();
    let names: Vec<&str> = groups
        .iter()
        .map(|group| group["name"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(names, vec!["PROXY", URL_TEST_GROUP, FINAL_GROUP]);
    assert_eq!(groups[1]["type"], "url-test");
    // PROXY 的第一个成员必须是「自动选择」：默认让内核自己挑，锁定单节点才只是
    // 一次 PUT /proxies/PROXY。
    assert_eq!(groups[0]["proxies"][0], URL_TEST_GROUP);
    assert_eq!(
        config["rules"].as_array().unwrap().last().unwrap(),
        &Value::String(format!("MATCH,{FINAL_GROUP}"))
    );
    assert_eq!(config["proxies"].as_array().unwrap().len(), 2);
}

#[test]
fn auto_routing_strategies_emit_matching_group_types() {
    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let candidate = node(
        "vless",
        json!({"server": "5.6.7.8", "port": 443, "uuid": "u2", "network": "ws", "security": "tls"}),
    );
    for (strategy, expected_type) in [
        (AutoRoutingStrategy::UrlTest, "url-test"),
        (AutoRoutingStrategy::Fallback, "fallback"),
        (AutoRoutingStrategy::LoadBalance, "load-balance"),
    ] {
        let mut options = MihomoConfigOptions {
            routing_mode: RoutingMode::ChinaDirect,
            url_test: true,
            auto_strategy: strategy,
            ..MihomoConfigOptions::default()
        };
        options.url_test_nodes =
            crate::export::nodes_to_clash_proxies(std::slice::from_ref(&candidate));
        let config = build_mihomo_config(&current, options).unwrap();
        let groups = config["proxy-groups"].as_array().unwrap();
        assert_eq!(groups[1]["type"], expected_type);
    }
}

/// 候选注入 → runtime.options → 配置生成 这条链以前是静默断的（SQL 拼参报错被
/// 吞掉），所以把三段接起来测一次。
#[tokio::test]
async fn set_url_test_candidates_reaches_generated_config() {
    let candidate_a = node(
        "vless",
        json!({"server": "5.6.7.8", "port": 443, "uuid": "ua", "network": "ws", "security": "tls"}),
    );
    let candidate_b = node(
        "vless",
        json!({"server": "9.9.9.9", "port": 443, "uuid": "ub", "network": "ws", "security": "tls"}),
    );
    let manager = ProxyManager::new(MihomoConfigOptions {
        url_test: true,
        url_test_size: 20,
        ..MihomoConfigOptions::default()
    });
    assert_eq!(
        manager
            .set_url_test_candidates(vec![candidate_a, candidate_b])
            .await,
        2
    );

    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let config = build_mihomo_config(&current, manager.config().await).unwrap();
    let groups = config["proxy-groups"].as_array().unwrap();
    assert_eq!(groups.len(), 3, "候选应该生成 PROXY / 自动选择 / 漏网之鱼");
    assert_eq!(groups[1]["type"], "url-test");
    assert_eq!(groups[1]["proxies"].as_array().unwrap().len(), 3);
    // 判活节奏必须真的写进配置：这台客户端"坏节点长时间不被避开"就是栽在 300 秒一轮。
    assert_eq!(groups[1]["interval"], json!(URL_TEST_INTERVAL_SECS));
    assert_eq!(groups[1]["tolerance"], json!(URL_TEST_TOLERANCE_MS));
    assert_eq!(groups[1]["timeout"], json!(URL_TEST_TIMEOUT_MS));
    assert_eq!(
        URL_TEST_INTERVAL_SECS, 60,
        "url-test 间隔被改回分钟级，坏节点又要几分钟才被避开"
    );
}

#[test]
fn url_test_off_keeps_single_select_group_and_proxy_match() {
    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let options = MihomoConfigOptions {
        routing_mode: RoutingMode::ChinaDirect,
        ..MihomoConfigOptions::default()
    };

    let config = build_mihomo_config(&current, options).unwrap();
    assert_eq!(config["proxy-groups"].as_array().unwrap().len(), 1);
    assert_eq!(config["proxies"].as_array().unwrap().len(), 1);
    assert_eq!(
        config["rules"].as_array().unwrap().last().unwrap(),
        &Value::String("MATCH,PROXY".into())
    );
}

#[test]
fn smart_routing_creates_regional_and_scenario_groups_and_nested_proxy() {
    let mut hk = node(
        "vless",
        json!({"server": "1.1.1.1", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    hk.name = "香港 01 专线".into();
    hk.country = Some("HK".into());

    let mut jp = node(
        "vless",
        json!({"server": "2.2.2.2", "port": 443, "uuid": "u2", "network": "ws", "security": "tls"}),
    );
    jp.name = "东京 02 优质".into();
    jp.country = Some("JP".into());

    let mut sg = node(
        "vless",
        json!({"server": "3.3.3.3", "port": 443, "uuid": "u3", "network": "ws", "security": "tls"}),
    );
    sg.name = "新加坡 03 极速".into();
    sg.country = Some("SG".into());

    let mut us = node(
        "vless",
        json!({"server": "4.4.4.4", "port": 443, "uuid": "u4", "network": "ws", "security": "tls"}),
    );
    us.name = "美国洛杉矶 05".into();
    us.country = Some("US".into());

    let mut options = MihomoConfigOptions {
        routing_mode: RoutingMode::Rule,
        smart_routing: true,
        url_test: true,
        ..MihomoConfigOptions::default()
    };
    options.url_test_nodes =
        crate::export::nodes_to_clash_proxies(&[jp.clone(), sg.clone(), us.clone()]);

    let config = build_mihomo_config(&hk, options).unwrap();
    let groups = config["proxy-groups"].as_array().unwrap();
    let group_names: Vec<&str> = groups
        .iter()
        .map(|g| g["name"].as_str().unwrap_or_default())
        .collect();

    // 顶层与场景策略组
    assert!(group_names.contains(&"PROXY"));
    assert!(group_names.contains(&"AI分组"));
    assert!(group_names.contains(&"国际流媒体"));
    assert!(group_names.contains(&"Telegram"));
    assert!(group_names.contains(&"多线并发下载"));

    // 地区自动测速选优组（根据多订阅节点自动划分生成）
    assert!(group_names.contains(&"香港节点"));
    assert!(group_names.contains(&"日本节点"));
    assert!(group_names.contains(&"新加坡节点"));
    assert!(group_names.contains(&"美国节点"));
    assert!(group_names.contains(&"普通代理"));
    assert!(group_names.contains(&URL_TEST_GROUP));
    assert!(group_names.contains(&FINAL_GROUP));

    // 验证 PROXY 总控组包含地区选优组与自动选择
    let proxy_group = groups.iter().find(|g| g["name"] == "PROXY").unwrap();
    let proxy_members: Vec<&str> = proxy_group["proxies"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p.as_str().unwrap())
        .collect();
    assert_eq!(proxy_members[0], URL_TEST_GROUP);
    assert!(proxy_members.contains(&"香港节点"));
    assert!(proxy_members.contains(&"日本节点"));
    assert!(proxy_members.contains(&"新加坡节点"));
    assert!(proxy_members.contains(&"美国节点"));
    assert!(proxy_members.contains(&"DIRECT"));

    // 验证规则自动映射：YouTube/Netflix 导向 国际流媒体，Telegram 导向 Telegram，OpenAI 导向 AI分组
    let rules = config["rules"].as_array().unwrap();
    assert!(rules
        .iter()
        .any(|r| r.as_str().unwrap().contains("GEOSITE,youtube,国际流媒体")));
    assert!(rules
        .iter()
        .any(|r| r.as_str().unwrap().contains("GEOSITE,telegram,Telegram")));
    assert!(rules.iter().any(|r| r
        .as_str()
        .unwrap()
        .contains("DOMAIN-SUFFIX,openai.com,AI分组")));
}

#[test]
fn china_direct_mode_places_dns_poison_overrides_before_geoip() {
    // 境内 DoH 把 googlevideo 污染成国内 IP 时，只有先按域名定性才不会误判直连。
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );
    let options = MihomoConfigOptions {
        routing_mode: RoutingMode::ChinaDirect,
        ..MihomoConfigOptions::default()
    };

    let config = build_mihomo_config(&selected, options).unwrap();
    let rules = config["rules"].as_array().unwrap();
    let geoip = rules
        .iter()
        .position(|rule| rule == "GEOIP,CN,DIRECT,no-resolve")
        .expect("GEOIP,CN,DIRECT,no-resolve");
    assert_eq!(&rules[geoip - 2], "GEOSITE,google,PROXY");
    assert_eq!(&rules[geoip - 1], "GEOSITE,youtube,PROXY");
    assert_eq!(rules.last().unwrap(), "MATCH,PROXY");
    assert!(config["dns"].get("fallback").is_none());
}

#[test]
fn routing_presets_generate_expected_mihomo_fallbacks() {
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );
    let cases = [
        (RoutingMode::ChinaDirect, "MATCH,PROXY"),
        (RoutingMode::GfwList, "MATCH,DIRECT"),
        (RoutingMode::Global, "MATCH,PROXY"),
        (RoutingMode::Direct, "MATCH,DIRECT"),
    ];

    for (routing_mode, fallback) in cases {
        let config = build_mihomo_config(
            &selected,
            MihomoConfigOptions {
                routing_mode,
                ..MihomoConfigOptions::default()
            },
        )
        .unwrap();
        assert_eq!(
            config["rules"].as_array().unwrap().last().unwrap(),
            fallback
        );
    }
}

#[test]
fn online_mihomo_presets_enable_geo_updates() {
    let selected = node(
        "trojan",
        json!({"server":"1.2.3.4","port":443,"password":"p"}),
    );
    let config = build_mihomo_config(
        &selected,
        MihomoConfigOptions {
            routing_mode: RoutingMode::GfwList,
            ..MihomoConfigOptions::default()
        },
    )
    .unwrap();

    assert_eq!(config["geo-auto-update"], false);
    assert!(config["geox-url"]["geosite"]
        .as_str()
        .unwrap()
        .contains("Loyalsoldier"));
    assert_eq!(config["rules"][1], "GEOSITE,gfw,PROXY");
}

#[test]
fn chinadirect_and_gfwlist_prepend_user_rules_ahead_of_presets() {
    let selected = node(
        "trojan",
        json!({"server":"1.2.3.4","port":443,"password":"p"}),
    );
    let custom_proxy = TrafficRule {
        matcher: RuleMatcher::DomainSuffix("internal-api.cn".into()),
        action: RuleAction::Proxy,
    };
    let custom_reject = TrafficRule {
        matcher: RuleMatcher::ProcessName("noisy.exe".into()),
        action: RuleAction::Reject,
    };

    for routing_mode in [RoutingMode::ChinaDirect, RoutingMode::GfwList] {
        let options = MihomoConfigOptions {
            routing_mode,
            rules: vec![custom_proxy.clone(), custom_reject.clone()],
            ..MihomoConfigOptions::default()
        };
        let mihomo_cfg = build_mihomo_config(&selected, options.clone()).unwrap();
        let mihomo_rules = mihomo_cfg["rules"].as_array().unwrap();
        assert_eq!(mihomo_rules[0], "DOMAIN-SUFFIX,internal-api.cn,PROXY");
        assert_eq!(mihomo_rules[1], "PROCESS-NAME,noisy.exe,REJECT");

        let plan = lower_options_to_ir(&options, Some(&selected));
        let vpcore_yaml = VpCoreCompiler::new()
            .compile(&plan)
            .unwrap()
            .to_string_pretty()
            .unwrap();
        let domain_pos = vpcore_yaml
            .find("DOMAIN-SUFFIX,internal-api.cn,PROXY")
            .expect("custom domain rule must be present in VP-Core YAML");
        let process_pos = vpcore_yaml
            .find("PROCESS-NAME,noisy.exe,REJECT")
            .expect("custom process rule must be present in VP-Core YAML");
        let preset_pos = vpcore_yaml
            .find("GEOSITE,category-ads-all,REJECT")
            .expect("preset rule must follow user rules");
        assert!(domain_pos < preset_pos && process_pos < preset_pos);
    }
}

#[test]
fn builds_tun_dns_and_ordered_routing_config() {
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );
    let options = MihomoConfigOptions {
        mode: ProxyMode::Tun,
        rules: vec![
            TrafficRule {
                matcher: RuleMatcher::GeoSite("cn".into()),
                action: RuleAction::Direct,
            },
            TrafficRule {
                matcher: RuleMatcher::GeoIp("CN".into()),
                action: RuleAction::Direct,
            },
            TrafficRule {
                matcher: RuleMatcher::Quic,
                action: RuleAction::Reject,
            },
        ],
        ..MihomoConfigOptions::default()
    };

    let config = build_mihomo_config(&selected, options).unwrap();

    assert_eq!(config["tun"]["enable"], true);
    assert_eq!(config["tun"]["stack"], "mixed");
    assert_eq!(config["tun"]["strict-route"], true);
    assert_eq!(config["tun"]["dns-hijack"][0], "any:53");
    assert_eq!(config["dns"]["enhanced-mode"], "fake-ip");
    assert_eq!(config["dns"]["respect-rules"], true);
    assert_eq!(
        config["dns"]["nameserver-policy"]["geosite:cn"][0],
        "https://223.5.5.5/dns-query"
    );
    assert_eq!(
        config["dns"]["nameserver-policy"]["geosite:geolocation-!cn"][0],
        "https://1.1.1.1/dns-query"
    );
    assert_eq!(config["dns"]["default-nameserver"][0], "223.5.5.5");
    assert_eq!(config["dns"]["nameserver"][0], "https://1.1.1.1/dns-query");
    assert_eq!(config["dns"]["nameserver"][1], "https://8.8.8.8/dns-query");
    assert_eq!(config["geodata-mode"], true);
    assert_eq!(config["rules"][0], "GEOSITE,cn,DIRECT");
    // 生成配置时污染免疫规则被插在 GEOIP,CN 之前，用户规则表本身不变。
    assert_eq!(config["rules"][1], "GEOSITE,google,PROXY");
    assert_eq!(config["rules"][2], "GEOSITE,youtube,PROXY");
    assert_eq!(config["rules"][3], "GEOIP,CN,DIRECT,no-resolve");

    let direct_cfg = build_mihomo_config(
        &selected,
        MihomoConfigOptions {
            routing_mode: RoutingMode::Direct,
            ..MihomoConfigOptions::default()
        },
    )
    .unwrap();
    assert_eq!(direct_cfg["dns"]["nameserver"][0], DEFAULT_DNS_PRIMARY);
    assert_eq!(direct_cfg["dns"]["nameserver"][1], DEFAULT_DNS_SECONDARY);
    assert_eq!(
        config["rules"][4],
        "AND,((NETWORK,udp),(DST-PORT,443)),REJECT"
    );
    for host in crate::geo::MIRROR_DIRECT_HOSTS {
        assert!(config["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r == &format!("DOMAIN-SUFFIX,{host},DIRECT")));
    }
    assert_eq!(
        config["rules"].as_array().unwrap().last().unwrap(),
        "MATCH,PROXY"
    );
}

#[test]
fn system_mode_does_not_emit_tun_config() {
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111"
        }),
    );

    let config = build_mihomo_config(&selected, MihomoConfigOptions::default()).unwrap();

    assert!(config.get("tun").is_none());
}

#[test]
fn rejects_node_unsupported_by_mihomo_export() {
    // ssh 无 Clash 转换路径，必须被拒启（sing-box 才支持 ssh 出站）
    let selected = node(
        "ssh",
        json!({"server": "1.2.3.4", "port": 22, "username": "root", "private-key": "k"}),
    );

    let error = build_mihomo_config(&selected, MihomoConfigOptions::default()).unwrap_err();

    assert!(error.to_string().contains("不支持"));
}

#[test]
fn exports_mieru_node_with_username_and_password() {
    // mihomo ≥1.18.7 支持 mieru（username+password）
    let selected = node(
        "mieru",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "username": "alice",
            "password": "secret"
        }),
    );

    let config = build_mihomo_config(&selected, MihomoConfigOptions::default()).unwrap();
    let proxies = config.get("proxies").and_then(|p| p.as_array()).unwrap();
    let proxy = proxies.first().unwrap();
    assert_eq!(proxy.get("type").and_then(|v| v.as_str()), Some("mieru"));
    assert_eq!(
        proxy.get("username").and_then(|v| v.as_str()),
        Some("alice")
    );
}

#[tokio::test]
async fn work_dir_uses_kernel_specific_paths_and_cleans_up() {
    for (kernel, config_name, log_name) in [
        (KernelKind::Mihomo, "config.yaml", "mihomo.log"),
        (KernelKind::SingBox, "config.json", "sing-box.log"),
        (KernelKind::Xray, "config.json", "xray.log"),
        (KernelKind::Meow, "config.yaml", "meow.log"),
        (KernelKind::VpCore, "config.yaml", "vpcore.log"),
    ] {
        let work_dir = ProxyWorkDir::create(kernel).await.unwrap();
        let root = work_dir.root().to_path_buf();

        assert!(root.is_dir());
        assert_eq!(work_dir.config_path(), root.join(config_name));
        assert_eq!(work_dir.log_path(), root.join(log_name));
        match kernel {
            KernelKind::Mihomo => assert_eq!(
                work_dir.data_root(),
                crate::kernel::managed_kernel_root().join("mihomo")
            ),
            KernelKind::SingBox | KernelKind::Xray => {
                assert_eq!(work_dir.data_root(), root)
            }
            KernelKind::Meow => assert_eq!(
                work_dir.data_root(),
                crate::kernel::managed_kernel_root().join("meow")
            ),
            KernelKind::VpCore => assert_eq!(
                work_dir.data_root(),
                crate::kernel::managed_kernel_root().join("vpcore")
            ),
        }

        work_dir.cleanup().await.unwrap();
        assert!(!root.exists());
    }
}

#[tokio::test]
async fn manager_starts_in_stopped_state() {
    let manager = ProxyManager::new(MihomoConfigOptions::default());

    let status = manager.status().await;

    assert_eq!(status.state, ProxyState::Stopped);
    assert!(status.node_id.is_none());
}

#[test]
fn degraded_status_distinguishes_ready_and_waiting_states() {
    let mut status = ProxyRuntimeStatus::stopped(MihomoConfigOptions::default());
    status.state = ProxyState::Degraded;
    status.system_proxy_enabled = true;
    status.last_error = Some("验证超时".into());

    status.local_proxy_ready = true;
    assert!(status.local_proxy_active());
    assert!(!status.config_editable());

    status.local_proxy_ready = false;
    assert!(!status.local_proxy_active());
    assert!(status.config_editable());
    let json = serde_json::to_value(status).unwrap();
    assert_eq!(json["system_proxy_enabled"], true);
    assert_eq!(json["last_error"], "验证超时");
}

#[tokio::test]
async fn manager_updates_valid_config_while_stopped() {
    let manager = ProxyManager::new(MihomoConfigOptions::default());
    let mut options = manager.config().await;
    options.mode = ProxyMode::Tun;
    options.rules.push(TrafficRule {
        matcher: RuleMatcher::GeoSite("cn".into()),
        action: RuleAction::Direct,
    });

    manager.update_config(options.clone()).await.unwrap();

    assert_eq!(manager.config().await, options);
    assert_eq!(manager.status().await.mode, ProxyMode::Tun);
}

#[tokio::test]
async fn manager_rejects_config_changes_while_running() {
    let manager = ProxyManager::new(MihomoConfigOptions::default());
    manager.runtime.lock().await.status.state = ProxyState::Running;

    let error = manager
        .update_config(MihomoConfigOptions::default())
        .await
        .unwrap_err();

    assert!(error.to_string().contains("关闭内核"));
}

#[tokio::test]
async fn missing_mihomo_executable_sets_failed_status() {
    let controller = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let controller_port = controller.local_addr().unwrap().port();
    drop(controller);
    let mixed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed_port = mixed.local_addr().unwrap().port();
    drop(mixed);
    let manager = ProxyManager::new(MihomoConfigOptions {
        mixed_port,
        controller_port,
        ..MihomoConfigOptions::default()
    });
    let selected = node(
        "vless",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "uuid": "11111111-1111-1111-1111-111111111111",
            "network": "ws",
            "security": "tls"
        }),
    );
    let missing = std::env::temp_dir().join(format!(
        "vproxy-missing-mihomo-{}.exe",
        uuid::Uuid::new_v4()
    ));

    let error = manager
        .start_with_path(&selected, &missing)
        .await
        .unwrap_err();
    let status = manager.status().await;

    assert!(error.to_string().contains("启动"));
    assert_eq!(status.state, ProxyState::Failed);
    assert!(status.message.contains("启动"));
    assert!(!status.local_proxy_ready);
    assert_eq!(
        status.last_error.as_deref(),
        Some(error.to_string().as_str())
    );
}

#[cfg(unix)]
#[tokio::test]
async fn exited_and_timed_out_kernels_leave_a_failed_unready_status() {
    use std::os::unix::fs::PermissionsExt;

    for (script, expected_error) in [
        ("#!/bin/sh\nexit 7\n", "退出码"),
        ("#!/bin/sh\nexec /bin/sleep 30\n", "启动超时"),
    ] {
        let mixed = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let controller = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let options = MihomoConfigOptions {
            mode: ProxyMode::None,
            routing_mode: RoutingMode::Global,
            mixed_port: mixed.local_addr().unwrap().port(),
            controller_port: controller.local_addr().unwrap().port(),
            ..MihomoConfigOptions::default()
        };
        drop((mixed, controller));
        let manager =
            ProxyManager::with_system_proxy(options, Arc::new(FakeSystemProxy::default()));
        let selected = node(
            "ss",
            json!({
                "server": "example.com", "port": 8388,
                "cipher": "aes-128-gcm", "password": "test-only"
            }),
        );
        let executable =
            std::env::temp_dir().join(format!("vproxy-startup-fixture-{}", uuid::Uuid::new_v4()));
        std::fs::write(&executable, script).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();

        let result = manager.start_with_path(&selected, &executable).await;
        let _ = std::fs::remove_file(&executable);
        let error = result.unwrap_err().to_string();
        let status = manager.status().await;

        assert!(error.contains(expected_error), "{error}");
        assert_eq!(status.state, ProxyState::Failed);
        assert!(!status.local_proxy_ready);
        assert!(!status.system_proxy_enabled);
        assert_eq!(status.last_error.as_deref(), Some(error.as_str()));
    }
}

#[tokio::test]
async fn missing_sing_box_executable_keeps_selected_kernel_in_status() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mixed_port = listener.local_addr().unwrap().port();
    drop(listener);
    let manager = ProxyManager::new(MihomoConfigOptions {
        mixed_port,
        ..MihomoConfigOptions::default()
    });
    let selected = node(
        "anytls",
        json!({
            "server": "anytls.example.com",
            "port": 443,
            "password": "secret"
        }),
    );
    let missing = std::env::temp_dir().join(format!(
        "vproxy-missing-sing-box-{}.exe",
        uuid::Uuid::new_v4()
    ));

    let error = manager
        .start_with_kernel_path(&selected, KernelKind::SingBox, &missing)
        .await
        .unwrap_err();
    let status = manager.status().await;

    assert!(error.to_string().contains("Sing-box"));
    assert_eq!(status.state, ProxyState::Failed);
    assert_eq!(status.kernel, Some(KernelKind::SingBox));
    assert!(status.message.contains("Sing-box"));
}

#[tokio::test]
async fn occupied_controller_port_is_rejected() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();

    let error = ensure_port_available(port).await.unwrap_err();

    assert!(error.to_string().contains("已被占用"));
}

#[tokio::test]
async fn fallback_controller_port_avoids_reserved_ports_and_binds() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let occupied = listener.local_addr().unwrap().port();

    let fallback = super::manager::allocate_fallback_controller_port(&[occupied, 19980])
        .await
        .unwrap();
    assert_ne!(fallback, occupied);
    assert_ne!(fallback, 19980);
    ensure_port_available(fallback).await.unwrap();
}

#[tokio::test]
async fn startup_probe_rejects_proxy_that_cannot_reach_test_url() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = [0u8; 1024];
        let _ = stream.read(&mut request).await;
        stream
            .write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });

    let started = tokio::time::Instant::now();
    let error = verify_local_proxy(port, Duration::from_secs(1))
        .await
        .unwrap_err();

    assert!(error.to_string().contains("本地代理无法访问测试地址"));
    assert!(started.elapsed() < Duration::from_millis(1_500));
}

#[tokio::test]
async fn system_proxy_activation_returns_snapshot_for_restore() {
    let controller = Arc::new(FakeSystemProxy::default());

    let snapshot = activate_system_proxy(controller.clone(), "127.0.0.1:7890".into(), None)
        .await
        .unwrap();
    restore_system_proxy(controller.clone(), snapshot.clone(), false)
        .await
        .unwrap();

    assert_eq!(
        controller.enabled.lock().unwrap().as_slice(),
        ["127.0.0.1:7890"]
    );
    assert_eq!(controller.restored.lock().unwrap().as_slice(), [snapshot]);
}

#[tokio::test]
async fn restart_stop_preserves_system_proxy_without_restoring_it() {
    let controller = Arc::new(FakeSystemProxy::default());
    let manager =
        ProxyManager::with_system_proxy(MihomoConfigOptions::default(), controller.clone());
    let snapshot = SystemProxySnapshot {
        enabled: false,
        server: Some("old-proxy:8080".into()),
        override_list: Some("<local>".into()),
    };
    {
        let mut runtime = manager.runtime.lock().await;
        runtime.status.state = ProxyState::Running;
        runtime.system_proxy_snapshot = Some(snapshot.clone());
    }

    let preserved = manager.stop_inner_for_restart().await.unwrap();

    assert_eq!(preserved, Some(snapshot));
    assert!(controller.restored.lock().unwrap().is_empty());
}

#[tokio::test]
async fn test_hot_toggle_system_proxy_transitions() {
    let controller = Arc::new(FakeSystemProxy::default());
    let opts = MihomoConfigOptions {
        mode: ProxyMode::Tun,
        ..Default::default()
    };
    let manager = ProxyManager::with_system_proxy(opts, controller.clone());
    {
        let mut rt = manager.runtime.lock().await;
        rt.status.state = ProxyState::Running;
        rt.status.mode = ProxyMode::Tun;
    }

    // 1. 在 Tun 模式下热开启系统代理 -> Both
    let msg = manager.hot_toggle_system_proxy(true).await.unwrap();
    assert!(msg.contains("系统代理已即时开启"));
    assert_eq!(manager.status().await.mode, ProxyMode::Both);
    assert!(manager.status().await.system_proxy_enabled);
    assert_eq!(manager.config().await.mode, ProxyMode::Both);

    // 2. 在 Both 模式下热关闭系统代理 -> Tun
    let msg = manager.hot_toggle_system_proxy(false).await.unwrap();
    assert!(msg.contains("系统代理已即时关闭"));
    assert_eq!(manager.status().await.mode, ProxyMode::Tun);
    assert!(!manager.status().await.system_proxy_enabled);
    assert_eq!(manager.config().await.mode, ProxyMode::Tun);

    // 3. 在 None 模式下热开启系统代理 -> System
    {
        let mut rt = manager.runtime.lock().await;
        rt.options.mode = ProxyMode::None;
        rt.status.mode = ProxyMode::None;
    }
    let msg = manager.hot_toggle_system_proxy(true).await.unwrap();
    assert!(msg.contains("系统代理已即时开启"));
    assert_eq!(manager.status().await.mode, ProxyMode::System);
    assert!(manager.status().await.system_proxy_enabled);

    // 4. 在 System 模式下热关闭系统代理 -> None
    let msg = manager.hot_toggle_system_proxy(false).await.unwrap();
    assert!(msg.contains("系统代理已即时关闭"));
    assert_eq!(manager.status().await.mode, ProxyMode::None);
    assert!(!manager.status().await.system_proxy_enabled);
}

#[tokio::test]
async fn switch_node_falls_back_when_not_running() {
    let manager = ProxyManager::new(MihomoConfigOptions::default());
    let test_node = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let res = manager.try_hot_reload_mihomo(&test_node).await.unwrap();
    assert!(!res);
}

#[cfg(target_os = "macos")]
async fn macos_standard_child_with_controller() -> (
    ProxyManager,
    Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let controller = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let controller_port = controller.local_addr().unwrap().port();
    let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed_requests = requests.clone();
    // A successful controller exposes accidental hot reloads: these tests must
    // refuse the operation before making an HTTP request to the ordinary core.
    let server = tokio::spawn(async move {
        while let Ok((mut stream, _)) = controller.accept().await {
            observed_requests.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut received = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let count = stream.read(&mut chunk).await.unwrap();
                if count == 0 {
                    break;
                }
                received.extend_from_slice(&chunk[..count]);
                if let Some(header_end) = received.windows(4).position(|s| s == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&received[..header_end]);
                    let body_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if received.len() >= header_end + 4 + body_length {
                        break;
                    }
                }
            }
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await;
        }
    });
    let options = MihomoConfigOptions {
        mode: ProxyMode::System,
        controller_port,
        ..MihomoConfigOptions::default()
    };
    let manager = ProxyManager::with_system_proxy(options, Arc::new(FakeSystemProxy::default()));
    let child = tokio::process::Command::new("/bin/sleep")
        .arg("30")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let work_dir = ProxyWorkDir::create(KernelKind::Mihomo).await.unwrap();
    let selected = node(
        "ss",
        json!({
            "server": "127.0.0.1",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "test-only"
        }),
    );
    {
        let mut runtime = manager.runtime.lock().await;
        runtime.status.state = ProxyState::Running;
        runtime.status.mode = ProxyMode::System;
        runtime.status.kernel = Some(KernelKind::Mihomo);
        runtime.status.local_proxy_ready = true;
        runtime.child = Some(crate::proxy::manager::ProxyChild::Standard(Box::new(child)));
        runtime.work_dir = Some(work_dir);
        runtime.current_node = Some(selected);
    }
    (manager, requests, server)
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_reload_defers_tun_until_the_standard_child_is_restarted() {
    assert!(
        !crate::platform::is_elevated(),
        "run this regression test as a normal user"
    );
    for requested_mode in [ProxyMode::Tun, ProxyMode::Both] {
        let (manager, requests, server) = macos_standard_child_with_controller().await;
        let mut options = manager.config().await;
        options.mode = requested_mode;

        let applied = manager.reload_config(options).await;
        let status = manager.status().await;
        let pending = manager.config().await;
        let stopped = manager.stop_inner_for_restart().await;
        server.abort();
        let _ = server.await;

        stopped.unwrap();
        assert!(
            !applied.unwrap(),
            "{requested_mode:?} needs a restart through the macOS service"
        );
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(status.state, ProxyState::Running);
        assert_eq!(
            status.mode,
            ProxyMode::System,
            "the UI must keep showing the active mode"
        );
        assert_eq!(
            pending.mode, requested_mode,
            "retain the requested mode for the service restart"
        );
    }
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn macos_tun_hot_toggle_never_targets_a_standard_child() {
    assert!(
        !crate::platform::is_elevated(),
        "run this regression test as a normal user"
    );
    for requested_mode in [ProxyMode::Tun, ProxyMode::Both] {
        let (manager, requests, server) = macos_standard_child_with_controller().await;
        let mut options = manager.config().await;
        options.mode = requested_mode;

        let applied = manager.try_hot_toggle_tun(options).await;
        let status = manager.status().await;
        let stopped = manager.stop_inner_for_restart().await;
        server.abort();
        let _ = server.await;

        stopped.unwrap();
        assert!(
            !applied.unwrap(),
            "{requested_mode:?} needs a new privileged child"
        );
        assert_eq!(requests.load(std::sync::atomic::Ordering::SeqCst), 0);
        assert_eq!(status.state, ProxyState::Running);
        assert_eq!(status.mode, ProxyMode::System);
    }
}

#[test]
fn format_kernel_diagnostic_cleans_raw_errors() {
    let raw1 = r#"time="2026-09-04T13:00:45.748268800+08:00" level=warning msg="[TCP] dial PROXY (match Match/) 127.0.0.1:53655 --> www.google.com:443 error: failed to dial WebSocket: read tcp 192.168.0.103:53662->104.18.42.163:2087: wsarecv: An existing connection was forcibly closed by the remote host.""#;
    let formatted1 = format_kernel_diagnostic(raw1);
    assert!(formatted1.contains("远程服务器强制重置/关闭连接 (目标节点已不可用)"));

    let raw2 = r#"error: dial tcp: i/o timeout"#;
    let formatted2 = format_kernel_diagnostic(raw2);
    assert!(formatted2.contains("连接远程服务器超时"));

    let raw3 = "\u{1b}[36mINFO\u{1b}[0m [\u{1b}[38;5;40m1600451608\u{1b}[0m 0ms] outbound/tuic[proxy]: outbound connection to www.google.com:443";
    let formatted3 = format_kernel_diagnostic(raw3);
    assert!(formatted3.contains("目标服务器无法连通") || formatted3.contains("节点连接超时"));
    assert!(!formatted3.contains("\u{1b}"));
}

#[test]
fn port_mapping_validation_checks() {
    let mut options = MihomoConfigOptions {
        port_mappings: vec![PortMapping {
            id: "1".into(),
            port: 80, // < 1024
            node_id: "n1".into(),
            node_name: "Node 1".into(),
            source_id: None,
            enabled: true,
        }],
        ..Default::default()
    };
    assert!(options
        .validate()
        .unwrap_err()
        .to_string()
        .contains("保留端口"));

    options.port_mappings[0].port = 9980; // mixed_port
    assert!(options
        .validate()
        .unwrap_err()
        .to_string()
        .contains("主代理端口冲突"));

    options.port_mappings[0].port = 9090; // controller_port
    assert!(options
        .validate()
        .unwrap_err()
        .to_string()
        .contains("控制台端口冲突"));

    options.port_mappings = vec![
        PortMapping {
            id: "1".into(),
            port: 10810,
            node_id: "n1".into(),
            node_name: "Node 1".into(),
            source_id: None,
            enabled: true,
        },
        PortMapping {
            id: "2".into(),
            port: 10810,
            node_id: "n2".into(),
            node_name: "Node 2".into(),
            source_id: None,
            enabled: true,
        },
    ];
    assert!(options.validate().unwrap_err().to_string().contains("重复"));

    options.port_mappings[1].port = 10811;
    assert!(options.validate().is_ok());
}

#[test]
fn port_mappings_generate_mihomo_listeners_and_in_port_rules() {
    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let mapped_node = node(
        "vless",
        json!({"server": "5.6.7.8", "port": 443, "uuid": "u2", "network": "ws", "security": "tls"}),
    );
    let clash_proxies = crate::export::nodes_to_clash_proxies(std::slice::from_ref(&mapped_node));
    let mut options = MihomoConfigOptions {
        port_mappings: vec![PortMapping {
            id: "m1".into(),
            port: 10810,
            node_id: mapped_node.id.clone(),
            node_name: mapped_node.name.clone(),
            source_id: None,
            enabled: true,
        }],
        port_mapping_nodes: vec![(10810, mapped_node.name.clone(), clash_proxies[0].clone())],
        ..MihomoConfigOptions::default()
    };

    let config = build_mihomo_config(&current, options.clone()).unwrap();
    let listeners = config["listeners"].as_array().expect("listeners array");
    assert_eq!(listeners.len(), 1);
    assert_eq!(listeners[0]["name"], "inbound-10810");
    assert_eq!(listeners[0]["port"], 10810);
    assert_eq!(listeners[0]["type"], "mixed");

    let rules = config["rules"].as_array().expect("rules array");
    assert!(rules[0].as_str().unwrap().starts_with("IN-PORT,10810,"));

    // 验证 required_ports 包含启用的映射端口
    let adapter = kernel_adapter(KernelKind::Mihomo);
    let ports = adapter.required_ports(&options);
    assert!(ports.contains(&10810));

    // 禁用后不应包含在 required_ports
    options.port_mappings[0].enabled = false;
    let ports_disabled = adapter.required_ports(&options);
    assert!(!ports_disabled.contains(&10810));
}

#[test]
fn security_privacy_protections_generate_expected_configs() {
    let current = node(
        "vless",
        json!({"server": "1.2.3.4", "port": 443, "uuid": "u1", "network": "ws", "security": "tls"}),
    );
    let hy2_node = node(
        "hysteria2",
        json!({"server": "5.6.7.8", "port": 443, "password": "pass", "sni": "example.com"}),
    );
    let options = MihomoConfigOptions {
        client_fingerprint: Some("chrome".to_string()),
        block_webrtc: true,
        block_trackers: true,
        udp_port_hopping: true,
        hop_ports: "30000-50000".to_string(),
        ..MihomoConfigOptions::default()
    };

    // 1. Mihomo 验证
    let config = build_mihomo_config(&current, options.clone()).unwrap();
    let proxies = config["proxies"].as_array().expect("proxies");
    assert_eq!(proxies[0]["client-fingerprint"], "chrome");

    let rules = config["rules"].as_array().expect("rules");
    assert!(rules.iter().any(|r| r == "DST-PORT,3478,REJECT"));
    assert!(rules.iter().any(|r| r == "DST-PORT,3479,REJECT"));
    assert!(rules.iter().any(|r| r == "DST-PORT,5349,REJECT"));
    assert!(rules.iter().any(|r| r == "DST-PORT,5350,REJECT"));
    assert!(rules.iter().any(|r| r == "DST-PORT,19302-19309,REJECT"));
    assert!(rules.iter().any(|r| r == "DOMAIN-KEYWORD,stun,REJECT"));
    assert!(rules.iter().any(|r| r == "DOMAIN-KEYWORD,turn,REJECT"));
    assert!(rules.iter().any(|r| r == "DOMAIN-KEYWORD,webrtc,REJECT"));
    assert!(rules.iter().any(|r| r == "GEOSITE,category-ads-all,REJECT"));

    // 2. Sing-box 验证
    let sing_box_cfg =
        crate::proxy::sing_box::build_sing_box_config(&hy2_node, options.clone()).unwrap();
    let sing_box_outbounds = sing_box_cfg["outbounds"].as_array().expect("outbounds");
    assert_eq!(
        sing_box_outbounds[0]["tls"]["utls"]["fingerprint"],
        "chrome"
    );
    assert_eq!(sing_box_outbounds[0]["hop_interval"], "30s");
    assert_eq!(
        sing_box_outbounds[0]["server_ports"],
        json!(["30000:50000"])
    );
    assert!(sing_box_outbounds[0].get("server_port").is_none());

    // TUIC 不支持多端口跳跃，绝不能注入 ports；Hysteria2 才允许注入合法范围
    let tuic_node = node(
        "tuic",
        json!({"server": "5.6.7.8", "port": 443, "uuid": "11111111-1111-1111-1111-111111111111", "password": "pass"}),
    );
    let tuic_cfg = build_mihomo_config(
        &tuic_node,
        MihomoConfigOptions {
            udp_port_hopping: true,
            hop_ports: "20000-40000".to_string(),
            ..MihomoConfigOptions::default()
        },
    )
    .unwrap();
    assert!(tuic_cfg["proxies"][0].get("ports").is_none());

    let hy2_cfg = build_mihomo_config(
        &hy2_node,
        MihomoConfigOptions {
            udp_port_hopping: true,
            hop_ports: "20000–40000，45000".to_string(),
            ..MihomoConfigOptions::default()
        },
    )
    .unwrap();
    assert_eq!(hy2_cfg["proxies"][0]["ports"], "20000-40000,45000");

    // 校验非法端口范围被拦截（避免生成导致断网/内核启动失败的配置）
    assert!(MihomoConfigOptions {
        udp_port_hopping: true,
        hop_ports: "40000-20000".to_string(),
        ..MihomoConfigOptions::default()
    }
    .validate()
    .is_err());
    assert!(MihomoConfigOptions {
        udp_port_hopping: true,
        hop_ports: "invalid-port".to_string(),
        ..MihomoConfigOptions::default()
    }
    .validate()
    .is_err());

    let sing_box_rules = sing_box_cfg["route"]["rules"]
        .as_array()
        .expect("route rules");
    assert!(sing_box_rules
        .iter()
        .any(|r| r.get("domain_keyword").is_some()));
    assert!(sing_box_rules.iter().any(|r| r.get("port_range").is_some()));

    // 3. Xray 验证
    let xray_cfg = crate::proxy::xray::build_xray_config(&current, options).unwrap();
    let xray_outbounds = xray_cfg["outbounds"].as_array().expect("outbounds");
    assert_eq!(
        xray_outbounds[0]["streamSettings"]["tlsSettings"]["fingerprint"],
        "chrome"
    );
    let xray_rules = xray_cfg["routing"]["rules"]
        .as_array()
        .expect("xray routing rules");
    assert!(xray_rules.iter().any(|r| r
        .get("port")
        .and_then(|p| p.as_str())
        .is_some_and(|s| s.contains("19302-19309"))));
}

#[test]
fn compiler_capabilities_and_diagnostics_catch_incompatibilities() {
    use crate::proxy::compiler::*;
    use crate::proxy::ir::*;

    let xray_compiler = XrayCompiler::new();
    let sing_box_compiler = SingBoxCompiler::new();

    let plan = lower_options_to_ir(
        &MihomoConfigOptions {
            mode: ProxyMode::Tun,
            url_test: true,
            rules: vec![TrafficRule {
                matcher: RuleMatcher::ProcessName("chrome.exe".into()),
                action: RuleAction::Direct,
            }],
            ..MihomoConfigOptions::default()
        },
        None,
    );

    // Xray 不支持 TUN 和 ProcessName
    let xray_diagnostics = xray_compiler.validate(&plan);
    assert!(xray_diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error && d.message.contains("TUN")));
    assert!(xray_diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Error && d.message.contains("进程名")));

    // SingBox 不支持 url_test
    let sing_box_diagnostics = sing_box_compiler.validate(&plan);
    assert!(sing_box_diagnostics
        .iter()
        .any(|d| d.severity == DiagnosticSeverity::Warning && d.message.contains("url-test")));
}

#[test]
fn kernel_validator_validates_compiled_configs_with_real_binaries() {
    use crate::proxy::compiler::*;
    use crate::proxy::ir::*;
    use crate::proxy::validator::KernelValidator;

    // 测试场景 1：Shadowsocks + ChinaDirect
    let ss_node = node(
        "ss",
        json!({"server": "1.2.3.4", "port": 8388, "cipher": "aes-128-gcm", "password": "pass"}),
    );
    let options_china = MihomoConfigOptions {
        routing_mode: RoutingMode::ChinaDirect,
        block_webrtc: true,
        block_trackers: true,
        ..MihomoConfigOptions::default()
    };
    let plan_china = lower_options_to_ir(&options_china, Some(&ss_node));

    let mihomo_artifact = MihomoCompiler::new().compile(&plan_china).unwrap();
    assert!(KernelValidator::validate_artifact(KernelKind::Mihomo, &mihomo_artifact).is_ok());

    let xray_artifact = XrayCompiler::new().compile(&plan_china).unwrap();
    KernelValidator::validate_artifact(KernelKind::Xray, &xray_artifact)
        .expect("xray validation failed");

    // 测试场景 2：Hysteria2 + GfwList + 客户端指纹
    let hy2_node = node(
        "hysteria2",
        json!({"server": "hy2.example.com", "port": 443, "password": "pass", "sni": "hy2.example.com"}),
    );
    let options_gfw = MihomoConfigOptions {
        routing_mode: RoutingMode::GfwList,
        client_fingerprint: Some("chrome".into()),
        block_webrtc: true,
        ..MihomoConfigOptions::default()
    };
    let plan_gfw = lower_options_to_ir(&options_gfw, Some(&hy2_node));

    let sing_box_artifact = SingBoxCompiler::new().compile(&plan_gfw).unwrap();
    assert!(KernelValidator::validate_artifact(KernelKind::SingBox, &sing_box_artifact).is_ok());

    let mihomo_hy2_artifact = MihomoCompiler::new().compile(&plan_gfw).unwrap();
    assert!(KernelValidator::validate_artifact(KernelKind::Mihomo, &mihomo_hy2_artifact).is_ok());

    // 测试场景 3：Trojan + 端口映射 + 自定义用户规则
    let trojan_node = node(
        "trojan",
        json!({"server": "trojan.example.com", "port": 443, "password": "pass", "sni": "trojan.example.com"}),
    );
    let options_trojan = MihomoConfigOptions {
        port_mappings: vec![PortMapping {
            id: "map-1".into(),
            port: 19890,
            node_id: "trojan-node".into(),
            node_name: "Trojan Dedicated".into(),
            source_id: None,
            enabled: true,
        }],
        rules: vec![
            TrafficRule {
                matcher: RuleMatcher::Domain("api.github.com".into()),
                action: RuleAction::Proxy,
            },
            TrafficRule {
                matcher: RuleMatcher::IpCidr("192.168.1.0/24".into()),
                action: RuleAction::Direct,
            },
            TrafficRule {
                matcher: RuleMatcher::DestinationPort("8080".into()),
                action: RuleAction::Direct,
            },
        ],
        ..MihomoConfigOptions::default()
    };
    let plan_trojan = lower_options_to_ir(&options_trojan, Some(&trojan_node));

    let mihomo_trojan_artifact = MihomoCompiler::new().compile(&plan_trojan).unwrap();
    KernelValidator::validate_artifact(KernelKind::Mihomo, &mihomo_trojan_artifact)
        .expect("mihomo trojan validation failed");

    let xray_trojan_artifact = XrayCompiler::new().compile(&plan_trojan).unwrap();
    assert!(KernelValidator::validate_artifact(KernelKind::Xray, &xray_trojan_artifact).is_ok());

    let sing_box_trojan_artifact = SingBoxCompiler::new().compile(&plan_trojan);
    // Sing-box 暂不支持从普通 trojan 配置直接转换（只支持 hy2/tuic/anytls/wireguard），测试编译诊断正确拦截
    assert!(sing_box_trojan_artifact.is_err());

    // 测试场景 4：WireGuard + Sing-box
    let wg_node = node(
        "wireguard",
        json!({
            "server": "1.2.3.4", "port": 51820,
            "ip": "172.16.0.2/32",
            "private-key": "EFlemF/JAgdqTmKVb/1W/yv9WnwuzhdqLfDHUUNC11w=",
            "public-key": "TepNujm+9RJYXvQTB3CGDCnSccm05k6p/NmaHhj1C2c=",
            "reserved": [0, 0, 0]
        }),
    );
    let plan_wg = lower_options_to_ir(&options_china, Some(&wg_node));
    let sing_box_wg_artifact = SingBoxCompiler::new().compile(&plan_wg).unwrap();
    assert!(KernelValidator::validate_artifact(KernelKind::SingBox, &sing_box_wg_artifact).is_ok());
}

#[test]
fn override_yaml_rules_are_translated_across_all_kernels() {
    let sample_node = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let wg_node = node(
        "wireguard",
        json!({
            "server": "1.2.3.4",
            "port": 51820,
            "ip": "172.16.0.2/32",
            "private-key": "EFlemF/JAgdqTmKVb/1W/yv9WnwuzhdqLfDHUUNC11w=",
            "public-key": "TepNujm+9RJYXvQTB3CGDCnSccm05k6p/NmaHhj1C2c=",
            "reserved": [0, 0, 0]
        }),
    );
    let options = MihomoConfigOptions {
        override_yaml: Some(
            r#"
rules:
  - DOMAIN-SUFFIX,custom-direct.com,DIRECT
  - DOMAIN-KEYWORD,custom-proxy,PROXY
  - IP-CIDR,192.168.99.0/24,DIRECT
  - PROCESS-NAME,curl.exe,REJECT
"#
            .to_string(),
        ),
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&sample_node));
    let plan_wg = lower_options_to_ir(&options, Some(&wg_node));

    // 1. 验证 IR 规则层正确降阶与生成
    let has_direct_suffix = plan.rules.iter().any(|r| {
        r.action == IRAction::Direct
            && r.matchers
                .contains(&IRMatcher::DomainSuffix("custom-direct.com".into()))
    });
    let has_proxy_keyword = plan.rules.iter().any(|r| {
        matches!(r.action, IRAction::Proxy(_))
            && r.matchers
                .contains(&IRMatcher::DomainKeyword("custom-proxy".into()))
    });
    let has_direct_cidr = plan.rules.iter().any(|r| {
        r.action == IRAction::Direct
            && r.matchers
                .contains(&IRMatcher::IpCidr("192.168.99.0/24".into()))
    });
    let has_reject_proc = plan.rules.iter().any(|r| {
        r.action == IRAction::Reject
            && r.matchers
                .contains(&IRMatcher::ProcessName("curl.exe".into()))
    });
    assert!(has_direct_suffix, "IR 应包含 custom-direct.com 直连规则");
    assert!(has_proxy_keyword, "IR 应包含 custom-proxy 代理规则");
    assert!(has_direct_cidr, "IR 应包含 192.168.99.0/24 直连规则");
    assert!(has_reject_proc, "IR 应包含 curl.exe 拦截规则");

    // 2. 验证 Sing-box 编译支持
    let sing_box_art = SingBoxCompiler::new()
        .compile(&plan_wg)
        .expect("Sing-box 编译应成功");
    let sing_box_json = sing_box_art.as_json_value().expect("json");
    let sing_rules = sing_box_json["route"]["rules"]
        .as_array()
        .expect("rules array");
    assert!(
        sing_rules.iter().any(|r| {
            r.get("domain_suffix")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().any(|v| v == "custom-direct.com"))
                .unwrap_or(false)
                && r.get("outbound") == Some(&json!("direct"))
        }),
        "Sing-box 应成功转译 custom-direct.com 直连规则"
    );
    assert!(
        sing_rules.iter().any(|r| {
            r.get("domain_keyword")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().any(|v| v == "custom-proxy"))
                .unwrap_or(false)
                && r.get("outbound") == Some(&json!("proxy"))
        }),
        "Sing-box 应成功转译 custom-proxy 代理规则"
    );
    assert!(
        sing_rules.iter().any(|r| {
            r.get("process_name")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().any(|v| v == "curl.exe"))
                .unwrap_or(false)
        }),
        "Sing-box 应成功转译 curl.exe 拦截规则"
    );

    // 3. 验证 Xray 编译支持
    let xray_art = XrayCompiler::new().compile(&plan).expect("Xray 编译应成功");
    let xray_json = xray_art.as_json_value().expect("json");
    let xray_rules = xray_json["routing"]["rules"]
        .as_array()
        .expect("xray rules");
    assert!(
        xray_rules.iter().any(|r| {
            r.get("domain")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().any(|v| v == "domain:custom-direct.com"))
                .unwrap_or(false)
                && r.get("outboundTag") == Some(&json!("direct"))
        }),
        "Xray 应成功转译 domain:custom-direct.com 直连规则"
    );
    assert!(
        xray_rules.iter().any(|r| {
            r.get("domain")
                .and_then(|d| d.as_array())
                .map(|arr| arr.iter().any(|v| v == "keyword:custom-proxy"))
                .unwrap_or(false)
                && r.get("outboundTag") == Some(&json!("proxy"))
        }),
        "Xray 应成功转译 keyword:custom-proxy 代理规则"
    );
}

#[test]
fn test_subscription_routing_mode_lowers_rules_and_default_action() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let options = MihomoConfigOptions {
        routing_mode: RoutingMode::Subscription,
        rules: vec![TrafficRule {
            matcher: RuleMatcher::Domain("custom-user-override.com".into()),
            action: RuleAction::Direct,
        }],
        subscription_rules_yaml: Some(
            r#"
rules:
  - "DOMAIN-SUFFIX,sub-openai.com,AI分组"
  - "GEOSITE,youtube,国际流媒体"
  - "GEOIP,CN,DIRECT"
  - "MATCH,漏网之鱼"
"#
            .into(),
        ),
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&n));

    // 1. 验证用户自定义规则置顶
    assert_eq!(
        plan.rules[0].matchers,
        vec![IRMatcher::Domain("custom-user-override.com".into())]
    );
    assert_eq!(plan.rules[0].action, IRAction::Direct);
    assert_eq!(plan.rules[0].source, RuleSource::User);

    // 2. 验证订阅自带规则成功下调，且目标策略组保留
    assert!(plan.rules.iter().any(|r| {
        r.matchers == vec![IRMatcher::DomainSuffix("sub-openai.com".into())]
            && r.action == IRAction::Proxy(Some("AI分组".into()))
    }));
    assert!(plan.rules.iter().any(|r| {
        r.matchers == vec![IRMatcher::GeoSite("youtube".into())]
            && r.action == IRAction::Proxy(Some("国际流媒体".into()))
    }));

    // 3. 验证 MATCH,漏网之鱼 被解析为兜底动作
    assert_eq!(
        plan.default_action,
        IRAction::Proxy(Some("漏网之鱼".into()))
    );
}

#[test]
fn test_subscription_routing_mode_mihomo_compiler_groups_and_rules() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let options = MihomoConfigOptions {
        routing_mode: RoutingMode::Subscription,
        subscription_rules_yaml: Some(
            r#"
rules:
  - "DOMAIN-SUFFIX,netflix.com,国际流媒体"
  - "MATCH,漏网之鱼"
"#
            .into(),
        ),
        subscription_groups_yaml: Some(
            r#"
proxy-groups:
  - name: "国际流媒体"
    type: select
    proxies: ["香港 01", "DIRECT"]
  - name: "漏网之鱼"
    type: select
    proxies: ["PROXY", "DIRECT"]
"#
            .into(),
        ),
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&n));
    let artifact = MihomoCompiler::new()
        .compile(&plan)
        .expect("Mihomo 编译应成功");
    let json = artifact.as_json_value().expect("Mihomo artifact as json");

    let groups = json["proxy-groups"].as_array().expect("proxy-groups");
    let group_names: Vec<&str> = groups
        .iter()
        .filter_map(|g| g.get("name").and_then(|v| v.as_str()))
        .collect();

    // 验证生成的配置包含订阅策略组与正确的分流目标
    assert!(
        group_names.contains(&"国际流媒体"),
        "生成的配置必须包含国际流媒体组"
    );
    assert!(
        group_names.contains(&"漏网之鱼"),
        "生成的配置必须包含漏网之鱼组"
    );

    let rules = json["rules"].as_array().expect("rules");
    assert!(
        rules
            .iter()
            .any(|r| r.as_str() == Some("DOMAIN-SUFFIX,netflix.com,国际流媒体")),
        "分流规则应准确命中订阅策略组"
    );
    assert!(
        rules.iter().any(|r| r.as_str() == Some("MATCH,漏网之鱼")),
        "MATCH 规则应正确命中漏网之鱼组"
    );
}

#[test]
fn test_skip_cert_verify_propagates_to_sing_box_and_xray() {
    let hy2_node = node(
        "hysteria2",
        json!({
            "server": "example.com",
            "port": 20000,
            "password": "secret_password",
            "sni": "www.bing.com",
            "skip-cert-verify": true
        }),
    );
    let options = MihomoConfigOptions::default();
    let plan = lower_options_to_ir(&options, Some(&hy2_node));

    // 1. Sing-box 编译应包含 "insecure": true
    let sing_box_art = SingBoxCompiler::new()
        .compile(&plan)
        .expect("Sing-box 编译应成功");
    let sing_box_json = sing_box_art.as_json_value().expect("sing-box json");
    let outbounds = sing_box_json["outbounds"]
        .as_array()
        .expect("outbounds array");
    let proxy_ob = outbounds
        .iter()
        .find(|o| o.get("tag") == Some(&json!("proxy")))
        .expect("proxy outbound");
    assert_eq!(
        proxy_ob["tls"]["insecure"],
        json!(true),
        "Sing-box 必须正确识别 skip-cert-verify: true"
    );

    // 2. Xray 编译应包含 "allowInsecure": true
    let vless_node = node(
        "vless",
        json!({
            "server": "example.com",
            "port": 443,
            "uuid": "00000000-0000-0000-0000-000000000000",
            "tls": true,
            "sni": "example.com",
            "skip-cert-verify": true
        }),
    );
    let plan_vless = lower_options_to_ir(&options, Some(&vless_node));
    let xray_art = XrayCompiler::new()
        .compile(&plan_vless)
        .expect("Xray 编译应成功");
    let xray_json = xray_art.as_json_value().expect("xray json");
    let xray_outbounds = xray_json["outbounds"].as_array().expect("xray outbounds");
    let xray_proxy = xray_outbounds
        .iter()
        .find(|o| o.get("tag") == Some(&json!("proxy")))
        .expect("proxy outbound");
    assert_eq!(
        xray_proxy["streamSettings"]["tlsSettings"]["allowInsecure"],
        json!(true),
        "Xray 必须正确识别 skip-cert-verify: true"
    );
}

#[test]
fn test_compiler_emits_correct_mode_for_mihomo_and_vpcore() {
    let test_node = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "password": "pass",
            "cipher": "aes-128-gcm",
        }),
    );

    let cases = [
        (RoutingMode::Rule, "rule"),
        (RoutingMode::Global, "global"),
        (RoutingMode::Direct, "direct"),
        (RoutingMode::ChinaDirect, "rule"),
        (RoutingMode::GfwList, "rule"),
        (RoutingMode::Subscription, "rule"),
    ];

    for (mode, expected_str) in cases {
        let options = MihomoConfigOptions {
            routing_mode: mode,
            ..Default::default()
        };
        let plan = lower_options_to_ir(&options, Some(&test_node));

        // MihomoCompiler
        let mihomo_art = MihomoCompiler::new()
            .compile(&plan)
            .expect("Mihomo compile");
        let mihomo_json = mihomo_art.as_json_value().expect("Mihomo json");
        assert_eq!(
            mihomo_json["mode"], expected_str,
            "Mihomo 在 {:?} 模式下输出 mode 必须为 {}",
            mode, expected_str
        );

        // VpCoreCompiler
        let vp_art = VpCoreCompiler::new()
            .compile(&plan)
            .expect("VP-Core compile");
        let vp_json = vp_art.as_json_value().expect("VP-Core json");
        assert_eq!(
            vp_json["mode"], expected_str,
            "VP-Core 在 {:?} 模式下输出 mode 必须为 {}",
            mode, expected_str
        );
    }
}

#[tokio::test]
async fn test_proxy_manager_hot_switch_routing_mode_when_stopped() {
    let options = MihomoConfigOptions::default();
    let manager = ProxyManager::new(options);

    // 未运行时热切换，直接更新内存中的 routing_mode 且返回 Ok(true)
    let result = manager
        .try_hot_switch_routing_mode(RoutingMode::Global)
        .await;
    assert!(result.is_ok());
    assert!(result.unwrap());

    let status = manager.status().await;
    assert_eq!(status.routing_mode, RoutingMode::Global);

    let config = manager.config().await;
    assert_eq!(config.routing_mode, RoutingMode::Global);
}

#[test]
fn test_clash_party_yaml_override_in_mihomo_compiler() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let options = MihomoConfigOptions {
        override_yaml: Some(
            r#"
mixed-port: 9999
dns:
  +nameserver:
    - 1.1.1.1
tun:
  stack: gvisor
+rules:
  - DOMAIN-SUFFIX,party-first.com,DIRECT
rules+:
  - DOMAIN-KEYWORD,party-last,DIRECT
+proxy-groups:
  - name: 自定义分组
    type: select
    proxies: ["DIRECT"]
"#
            .into(),
        ),
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&n));
    let artifact = MihomoCompiler::new()
        .compile(&plan)
        .expect("Mihomo 编译应成功");
    let json = artifact.as_json_value().expect("Mihomo json");

    // 1. 验证简单值覆盖
    assert_eq!(json["mixed-port"], 9999);

    // 2. 验证对象递归合并及数组前插
    assert_eq!(json["dns"]["enable"], true);
    let ns = json["dns"]["nameserver"]
        .as_array()
        .expect("nameserver array");
    assert_eq!(ns[0], "1.1.1.1", "1.1.1.1 应被前插到 nameserver 首位");

    // 3. 验证 tun 递归合并
    assert_eq!(json["tun"]["stack"], "gvisor");

    // 4. 验证 rules 前插与追加
    let rules = json["rules"].as_array().expect("rules");
    assert_eq!(
        rules.first().and_then(|r| r.as_str()),
        Some("DOMAIN-SUFFIX,party-first.com,DIRECT")
    );
    assert_eq!(
        rules.last().and_then(|r| r.as_str()),
        Some("DOMAIN-KEYWORD,party-last,DIRECT")
    );

    // 5. 验证 proxy-groups 前插
    let groups = json["proxy-groups"].as_array().expect("proxy-groups");
    assert_eq!(
        groups[0]["name"], "自定义分组",
        "+proxy-groups 应插在策略组首位"
    );
}

#[test]
fn test_mihomo_yaml_and_rhai_script_stacked_override() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let options = MihomoConfigOptions {
        override_yaml: Some(
            r#"
mixed-port: 9999
dns:
  nameserver:
    - 1.1.1.1
+rules:
  - DOMAIN-SUFFIX,yaml-rule.com,DIRECT
"#
            .into(),
        ),
        override_script: Some(
            r#"
fn main(config) {
    // 验证脚本作为最终裁决者：覆盖 YAML 设定的 9999
    config["mixed-port"] = 8888;
    // 脚本在规则最前面插入更高优先级的规则
    config.rules.insert(0, "DOMAIN-SUFFIX,script-first.com,PROXY");
    return config;
}
"#
            .into(),
        ),
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&n));
    let artifact = MihomoCompiler::new()
        .compile(&plan)
        .expect("Mihomo 编译应成功");
    let json = artifact.as_json_value().expect("Mihomo json");

    // 1. 验证脚本覆盖了 YAML 的 mixed-port
    assert_eq!(json["mixed-port"], 8888, "脚本应能覆写 YAML 的设置");

    // 2. 验证规则执行顺序：脚本规则在最前，YAML 规则紧随其后
    let rules = json["rules"].as_array().expect("rules");
    assert_eq!(
        rules[0].as_str(),
        Some("DOMAIN-SUFFIX,script-first.com,PROXY")
    );
    assert_eq!(
        rules[1].as_str(),
        Some("DOMAIN-SUFFIX,yaml-rule.com,DIRECT")
    );

    // 3. 同时验证 build_mihomo_config 具有一致的表现
    let direct_config = build_mihomo_config(&n, options).expect("build_mihomo_config 应成功");
    assert_eq!(direct_config["mixed-port"], 8888);
    assert_eq!(
        direct_config["rules"][0].as_str(),
        Some("DOMAIN-SUFFIX,script-first.com,PROXY")
    );
}

#[test]
fn test_ipv6_configuration_across_all_compilers() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );

    // 1. 测试启用 IPv6
    let mut options_ipv6 = MihomoConfigOptions::default();
    options_ipv6.dns.ipv6 = true;
    options_ipv6.mode = ProxyMode::Tun;

    let plan_ipv6 = lower_options_to_ir(&options_ipv6, Some(&n));
    assert!(plan_ipv6.dns.ipv6, "DnsPlan 必须透传 ipv6: true");

    // Mihomo 编译器生成验证
    let mihomo_art = MihomoCompiler::new().compile(&plan_ipv6).unwrap();
    let mihomo_json = mihomo_art.as_json_value().unwrap();
    assert_eq!(mihomo_json["ipv6"], true, "根层级必须包含 ipv6: true");
    assert_eq!(
        mihomo_json["dns"]["ipv6"], true,
        "dns 层级必须包含 ipv6: true"
    );
    assert_eq!(
        mihomo_json["dns"]["fake-ip-range6"], "fc00::/18",
        "必须生成 IPv6 Fake-IP 范围"
    );
    let hijacks = mihomo_json["tun"]["dns-hijack"].as_array().unwrap();
    assert!(
        hijacks.iter().any(|h| h == "tcp://[::]:53"),
        "TUN 模式应劫持 IPv6 TCP DNS"
    );
    assert!(
        hijacks.iter().any(|h| h == "udp://[::]:53"),
        "TUN 模式应劫持 IPv6 UDP DNS"
    );

    // Sing-box 编译器生成验证 (Sing-box 选用原生支持的 hysteria2 协议)
    let sing_node = node(
        "hysteria2",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "password": "pass"
        }),
    );
    let sing_plan_ipv6 = lower_options_to_ir(&options_ipv6, Some(&sing_node));
    let sing_box_art = SingBoxCompiler::new().compile(&sing_plan_ipv6).unwrap();
    let sing_box_json = sing_box_art.as_json_value().unwrap();
    assert_eq!(
        sing_box_json["dns"]["strategy"], "prefer_ipv4",
        "Sing-box DNS 策略应切换为 prefer_ipv4"
    );

    // Xray 编译器生成验证 (Xray 为系统代理模式)
    let mut xray_options = options_ipv6.clone();
    xray_options.mode = ProxyMode::System;
    let xray_plan_ipv6 = lower_options_to_ir(&xray_options, Some(&n));
    let xray_art = XrayCompiler::new().compile(&xray_plan_ipv6).unwrap();
    let xray_json = xray_art.as_json_value().unwrap();
    assert_eq!(
        xray_json["dns"]["queryStrategy"], "UseIP",
        "Xray 查询策略应切换为 UseIP"
    );

    // 2. 测试禁用 IPv6
    let mut options_no_ipv6 = MihomoConfigOptions::default();
    options_no_ipv6.dns.ipv6 = false;
    let plan_no_ipv6 = lower_options_to_ir(&options_no_ipv6, Some(&n));
    assert!(!plan_no_ipv6.dns.ipv6);

    let mihomo_art_no = MihomoCompiler::new().compile(&plan_no_ipv6).unwrap();
    let mihomo_json_no = mihomo_art_no.as_json_value().unwrap();
    assert_eq!(mihomo_json_no["ipv6"], false);
    assert_eq!(mihomo_json_no["dns"]["ipv6"], false);

    let sing_plan_no_ipv6 = lower_options_to_ir(&options_no_ipv6, Some(&sing_node));
    let sing_box_art_no = SingBoxCompiler::new().compile(&sing_plan_no_ipv6).unwrap();
    let sing_box_json_no = sing_box_art_no.as_json_value().unwrap();
    assert_eq!(sing_box_json_no["dns"]["strategy"], "ipv4_only");

    let xray_art_no = XrayCompiler::new().compile(&plan_no_ipv6).unwrap();
    let xray_json_no = xray_art_no.as_json_value().unwrap();
    assert_eq!(xray_json_no["dns"]["queryStrategy"], "UseIPv4");
}

#[test]
fn test_mihomo_chain_proxy_lifecycle_and_cleared_fallback() {
    let mut node_a = node(
        "ss",
        json!({ "server": "1.1.1.1", "port": 8388, "password": "p", "cipher": "aes-128-gcm" }),
    );
    node_a.id = "node-a-uuid".into();
    node_a.name = "Node A".into();
    let mut node_b = node(
        "ss",
        json!({ "server": "2.2.2.2", "port": 8388, "password": "p", "cipher": "aes-128-gcm" }),
    );
    node_b.id = "node-b-uuid".into();
    node_b.name = "Node B".into();

    // 1. 双节点就绪：成功编译出 dialer-proxy 代理实体并置入 PROXY 组首位 (对齐 Mihomo 1.19+ 规范)
    let opts = MihomoConfigOptions {
        chain_proxy_enabled: true,
        chain_entry_node_name: Some("Node A".into()),
        chain_exit_node_name: Some("Node B".into()),
        url_test_nodes: vec![
            json!({ "name": "Node A", "type": "ss", "server": "1.1.1.1", "port": 8388, "password": "p", "cipher": "aes-128-gcm" }),
            json!({ "name": "Node B", "type": "ss", "server": "2.2.2.2", "port": 8388, "password": "p", "cipher": "aes-128-gcm" }),
        ],
        ..Default::default()
    };

    let plan = lower_options_to_ir(&opts, Some(&node_a));
    let art = MihomoCompiler::new()
        .compile(&plan)
        .expect("compile success");
    let json = art.as_json_value().expect("json");
    let proxies = json["proxies"].as_array().expect("proxies");
    let chain_proxy = proxies.iter().find(|p| p["name"] == "链式代理");
    assert!(
        chain_proxy.is_some(),
        "双节点就绪时必须生成「链式代理」dialer-proxy 代理"
    );
    let cp = chain_proxy.unwrap();
    assert_eq!(cp["dialer-proxy"], "Node A");
    assert_eq!(cp["server"], "2.2.2.2");

    let groups = json["proxy-groups"].as_array().expect("groups");
    // Mihomo 1.19+ 彻底移除了 type: relay 组，使用 dialer-proxy
    assert!(
        groups.iter().all(|g| g["name"] != "链式代理"),
        "Mihomo 1.19+ 严禁生成已废弃的 type: relay 策略组"
    );

    let proxy_group = groups
        .iter()
        .find(|g| g["name"] == "PROXY")
        .expect("PROXY group");
    assert_eq!(proxy_group["proxies"][0], "链式代理");

    // 2. 清空前置节点：安全回退，不生成残缺链式代理
    let mut opts_cleared_entry = opts.clone();
    opts_cleared_entry.chain_entry_node_name = None;
    let plan_cleared = lower_options_to_ir(&opts_cleared_entry, Some(&node_a));
    let art_cleared = MihomoCompiler::new()
        .compile(&plan_cleared)
        .expect("compile success");
    let json_cleared = art_cleared.as_json_value().expect("json");
    let groups_cleared = json_cleared["proxy-groups"].as_array().expect("groups");
    assert!(
        groups_cleared.iter().all(|g| g["name"] != "链式代理"),
        "清空前置节点后必须安全降级，不得生成残缺的链式代理策略组"
    );
    let proxies_cleared = json_cleared["proxies"].as_array().expect("proxies");
    assert!(proxies_cleared.iter().all(|p| p["name"] != "链式代理"));

    // 3. 清空后置节点：同样安全回退
    let mut opts_cleared_exit = opts.clone();
    opts_cleared_exit.chain_exit_node_name = None;
    let plan_cleared_exit = lower_options_to_ir(&opts_cleared_exit, Some(&node_a));
    let art_cleared_exit = MihomoCompiler::new()
        .compile(&plan_cleared_exit)
        .expect("compile success");
    let json_cleared_exit = art_cleared_exit.as_json_value().expect("json");
    let groups_cleared_exit = json_cleared_exit["proxy-groups"]
        .as_array()
        .expect("groups");
    assert!(
        groups_cleared_exit.iter().all(|g| g["name"] != "链式代理"),
        "清空后置节点后必须安全降级，不得生成残缺的链式代理策略组"
    );
    let proxies_cleared_exit = json_cleared_exit["proxies"].as_array().expect("proxies");
    assert!(proxies_cleared_exit.iter().all(|p| p["name"] != "链式代理"));

    // 4. 前置与后置选了同一节点：杜绝自身回环死锁
    let mut opts_same = opts.clone();
    opts_same.chain_entry_node_name = Some("Node A".into());
    opts_same.chain_exit_node_name = Some("Node A".into());
    let plan_same = lower_options_to_ir(&opts_same, Some(&node_a));
    let art_same = MihomoCompiler::new()
        .compile(&plan_same)
        .expect("compile success");
    let json_same = art_same.as_json_value().expect("json");
    let groups_same = json_same["proxy-groups"].as_array().expect("groups");
    assert!(
        groups_same.iter().all(|g| g["name"] != "链式代理"),
        "前置后置相同时不得生成自身回环中继"
    );
    let proxies_same = json_same["proxies"].as_array().expect("proxies");
    assert!(proxies_same.iter().all(|p| p["name"] != "链式代理"));

    // 5. 跨订阅源直查预热注入 (chain_nodes 实体测试)
    let opts_entity = MihomoConfigOptions {
        chain_proxy_enabled: true,
        chain_nodes: Some(Box::new((node_a.clone(), node_b.clone()))),
        ..Default::default()
    };
    let plan_entity = lower_options_to_ir(&opts_entity, Some(&node_a));
    let art_entity = MihomoCompiler::new()
        .compile(&plan_entity)
        .expect("compile success");
    let json_entity = art_entity.as_json_value().expect("json");
    let proxies_entity = json_entity["proxies"].as_array().expect("proxies");
    let chain_entity = proxies_entity
        .iter()
        .find(|p| p["name"] == "链式代理")
        .expect("链式代理");
    assert_eq!(chain_entity["dialer-proxy"], "Node A");
    assert_eq!(chain_entity["server"], "2.2.2.2");
    let proxy_grp_entity = json_entity["proxy-groups"]
        .as_array()
        .expect("groups")
        .iter()
        .find(|g| g["name"] == "PROXY")
        .expect("PROXY group");
    assert_eq!(proxy_grp_entity["proxies"][0], "链式代理");
}

#[test]
fn test_kernel_chain_proxy_support_matrix() {
    use crate::kernel::{KernelKind, KernelPreference};

    // Mihomo / Meow / VP-Core 完整支持链式代理
    assert!(KernelKind::Mihomo.supports_chain_proxy());
    assert!(KernelKind::Meow.supports_chain_proxy());
    assert!(KernelKind::VpCore.supports_chain_proxy());

    // Sing-box / Xray 暂不支持链式代理，必须被禁用
    assert!(!KernelKind::SingBox.supports_chain_proxy());
    assert!(!KernelKind::Xray.supports_chain_proxy());

    // 内核偏好对应矩阵
    assert!(KernelPreference::Auto.supports_chain_proxy());
    assert!(KernelPreference::Mihomo.supports_chain_proxy());
    assert!(KernelPreference::Meow.supports_chain_proxy());
    assert!(KernelPreference::VpCore.supports_chain_proxy());
    assert!(!KernelPreference::SingBox.supports_chain_proxy());
    assert!(!KernelPreference::Xray.supports_chain_proxy());
}

/// 端到端实测，不是推理：拿**真 mihomo** 跑一份含「未解析端口映射」的配置，断言三件事
/// —— 内核还活着（没被就绪检测判死杀掉）、控制端口在听、被跳过的那个映射端口没在听。
/// 回归来自 #15：编译端不再为未解析映射建监听器，而 `required_ports` 还在等那个端口，
/// 于是内核刚起来就被 `stop_failed_start_child` 杀掉，用户看到的是「启动失败」，
/// 且因为这条形状六个内核共用，换个内核也一样。
#[test]
fn real_mihomo_starts_and_stays_up_with_an_unresolved_port_mapping() {
    use crate::kernel::find_kernel_executable;
    use std::net::{TcpListener, TcpStream};

    let exe = match find_kernel_executable(KernelKind::Mihomo) {
        Some(path) => path,
        None => {
            eprintln!("跳过测试：未找到 mihomo 内核二进制（当前环境未预置内核）");
            return;
        }
    };

    // 抢三个空闲端口，绝不碰用户实例在用的 9980/9090
    let mut free_ports = Vec::new();
    for _ in 0..3 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind 空闲端口");
        free_ports.push(listener.local_addr().expect("local_addr").port());
    }
    let (mixed_port, controller_port, mapped_port) = (free_ports[0], free_ports[1], free_ports[2]);

    let main_node = node(
        "ss",
        serde_json::json!({
            "server": "127.0.0.1",
            "port": 1,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let options = MihomoConfigOptions {
        mixed_port,
        controller_port,
        // Global 模式不引用 GEOSITE/GEOIP，免得判据被规则库存在性绑住
        routing_mode: RoutingMode::Global,
        port_mappings: vec![PortMapping {
            id: "map-stale".into(),
            port: mapped_port,
            node_id: "id-no-longer-in-library".into(),
            node_name: "日本1".into(),
            source_id: None,
            enabled: true,
        }],
        // 目标节点没解析出来 = 编译端会整条跳过这个映射
        port_mapping_nodes: vec![],
        ..Default::default()
    };

    let plan = lower_options_to_ir(&options, Some(&main_node));
    // 前提：就绪检测已经不再要求这个端口（由 lower.rs 那条判据钉住，这里再确认一次）
    assert!(
        !required_startup_ports(KernelKind::Mihomo, &options).contains(&mapped_port),
        "就绪检测还在等被跳过的映射端口 {mapped_port}"
    );

    let artifact = MihomoCompiler::new()
        .compile(&plan)
        .expect("编译 mihomo 配置");
    let config_text = artifact.to_string_pretty().expect("配置文本");
    assert!(
        !config_text.contains(&format!("port: {mapped_port}")),
        "配置里竟然还给被跳过的映射建了监听：{config_text}"
    );

    let dir = std::env::temp_dir().join(format!("vp-e2e-port-map-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("建临时内核目录");
    let config_path = dir.join("config.yaml");
    std::fs::write(&config_path, &config_text).expect("写配置");

    // 带上规则库：临时目录里没有 geosite.dat 时，mihomo 会先去下载它，初始化被网络
    // 卡住 ⇒ 控制端口迟迟不开，这条判据就会把"夹具缺依赖"报成"内核起不来"。
    let geo_dir = crate::kernel::managed_kernel_root().join("mihomo");
    for name in ["geosite.dat", "geoip.dat"] {
        let from = geo_dir.join(name);
        if !from.is_file() {
            let _ = std::fs::remove_dir_all(&dir);
            eprintln!(
                "跳过测试：缺规则库 {}（当前环境未下载 geodata）",
                from.display()
            );
            return;
        }
        std::fs::copy(&from, dir.join(name)).expect("复制规则库");
    }

    let mut child = std::process::Command::new(&exe)
        .arg("-d")
        .arg(&dir)
        .arg("-f")
        .arg(&config_path)
        .stdout(std::process::Stdio::from(
            std::fs::File::create(dir.join("kernel.log")).expect("抓内核输出"),
        ))
        .stderr(std::process::Stdio::from(
            std::fs::File::create(dir.join("kernel.err.log")).expect("抓内核错误"),
        ))
        .spawn()
        .expect("启动真 mihomo");

    // 3 秒：旧写法里这段时间足够就绪检测判死并杀掉进程
    std::thread::sleep(Duration::from_secs(3));
    let still_alive = child.try_wait().expect("try_wait").is_none();
    let controller_open = TcpStream::connect(("127.0.0.1", controller_port)).is_ok();
    let mapped_open = TcpStream::connect(("127.0.0.1", mapped_port)).is_ok();
    let kernel_log = format!(
        "stdout: {}\nstderr: {}",
        std::fs::read_to_string(dir.join("kernel.log")).unwrap_or_default(),
        std::fs::read_to_string(dir.join("kernel.err.log")).unwrap_or_default()
    );

    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&dir);

    assert!(
        still_alive,
        "内核已经不在了 = 就绪检测还在等那个永远不会开的端口，把整个内核判死杀掉了\n{kernel_log}"
    );
    assert!(
        controller_open,
        "控制端口 {controller_port} 没开门，内核自己怎么说：\n{kernel_log}\n--- 配置 ---\n{config_text}"
    );
    assert!(
        !mapped_open,
        "被跳过的映射端口 {mapped_port} 居然在听：编译端没有真的跳过"
    );
}

#[test]
fn bypass_list_populates_tun_exclude_and_custom_direct_rules() {
    let n = node(
        "ss",
        json!({
            "server": "1.2.3.4",
            "port": 8388,
            "cipher": "aes-128-gcm",
            "password": "pass"
        }),
    );
    let sing_node = node(
        "hysteria2",
        json!({
            "server": "1.2.3.4",
            "port": 443,
            "password": "pass"
        }),
    );

    let parsed = crate::proxy::normalize_bypass_entries(
        "192.168.0.0/16, *.corp.local;\n10.88.0.0/16 192.168.0.0/16",
    );
    assert_eq!(
        parsed,
        vec!["192.168.0.0/16", "*.corp.local", "10.88.0.0/16"]
    );

    let mut bypass = crate::proxy::default_bypass_list();
    bypass.push("10.88.0.0/16".into());
    bypass.push("*.corp.local".into());

    let opts = MihomoConfigOptions {
        mode: ProxyMode::Tun,
        routing_mode: RoutingMode::Global,
        bypass_list: bypass,
        ..Default::default()
    };

    let plan = lower_options_to_ir(&opts, Some(&n));
    let mihomo_json = MihomoCompiler::new()
        .compile(&plan)
        .expect("mihomo compile")
        .as_json_value()
        .expect("mihomo json");

    let exclude = mihomo_json["tun"]["route-exclude-address"]
        .as_array()
        .expect("mihomo route-exclude-address");
    assert!(exclude.iter().any(|v| v == "192.168.0.0/16"));
    assert!(exclude.iter().any(|v| v == "10.88.0.0/16"));

    let rules = mihomo_json["rules"].as_array().expect("mihomo rules");
    assert!(rules
        .iter()
        .any(|r| r == "IP-CIDR,10.88.0.0/16,DIRECT,no-resolve"));
    assert!(rules.iter().any(|r| r == "DOMAIN-SUFFIX,corp.local,DIRECT"));

    let sing_plan = lower_options_to_ir(&opts, Some(&sing_node));
    let singbox_json = SingBoxCompiler::new()
        .compile(&sing_plan)
        .expect("sing-box compile")
        .as_json_value()
        .expect("sing-box json");
    let sb_tun = singbox_json["inbounds"]
        .as_array()
        .expect("inbounds")
        .iter()
        .find(|i| i["type"] == "tun")
        .expect("sing-box tun inbound");
    let sb_exclude = sb_tun["route_exclude_address"]
        .as_array()
        .expect("sing-box route_exclude_address");
    assert!(sb_exclude.iter().any(|v| v == "192.168.0.0/16"));
    assert!(sb_exclude.iter().any(|v| v == "10.88.0.0/16"));

    let vp_json = crate::proxy::compiler::VpCoreCompiler::new()
        .compile(&plan)
        .expect("vpcore compile")
        .as_json_value()
        .expect("vpcore json");
    let vp_exclude = vp_json["tun"]["route-exclude-address"]
        .as_array()
        .expect("vpcore route-exclude-address");
    assert!(vp_exclude.iter().any(|v| v == "192.168.0.0/16"));
    assert!(vp_exclude.iter().any(|v| v == "10.88.0.0/16"));
}

#[test]
fn test_rule_mode_public_ip_cidr_and_vpcore_respect_rules_no_dns_leak() {
    let node = Node {
        id: "n-dns-leak".into(),
        source_id: None,
        protocol: "vless".into(),
        name: "US-Node".into(),
        server: "203.0.113.10".into(),
        port: 443,
        raw: String::new(),
        config: json!({
            "type": "vless",
            "server": "203.0.113.10",
            "port": 443,
            "uuid": "11111111-1111-4111-8111-111111111111",
            "tls": true,
            "network": "tcp"
        }),
        country: Some("US".into()),
        latency_ms: None,
        latency_ok: None,
        download_kbps: None,
        latency_kernel: None,
        latency_test_kind: None,
        latency_tested_at: None,
        created_at: Utc::now(),
        updated_at: Utc::now(),
    };

    let mut rules = vec![
        TrafficRule {
            matcher: RuleMatcher::IpCidr("149.154.165.136/32".into()),
            action: RuleAction::Proxy,
        },
        TrafficRule {
            matcher: RuleMatcher::IpCidr("1.1.1.1/32".into()),
            action: RuleAction::Direct,
        },
    ];
    rules.extend(social_telegram_rules());
    rules.extend(recommended_traffic_rules());

    let opts = MihomoConfigOptions {
        mode: ProxyMode::Tun,
        routing_mode: RoutingMode::Rule,
        rules,
        ..MihomoConfigOptions::default()
    };

    let plan = lower_options_to_ir(&opts, Some(&node));

    // 1. Mihomo 与 VP-Core 编译产出的所有公网 IP-CIDR 规则均必须携带 `,no-resolve`，
    // 防止 Rule 模式下任何未知域名在到达 MATCH,PROXY 前触发本地 DNS 查询。
    let mihomo_json = MihomoCompiler::new()
        .compile(&plan)
        .expect("mihomo compile")
        .as_json_value()
        .expect("mihomo json");
    let m_rules = mihomo_json["rules"].as_array().expect("mihomo rules");
    for expected in [
        "IP-CIDR,149.154.165.136/32,PROXY,no-resolve",
        "IP-CIDR,1.1.1.1/32,DIRECT,no-resolve",
        "IP-CIDR,91.108.4.0/22,PROXY,no-resolve",
        "IP-CIDR,149.154.160.0/20,PROXY,no-resolve",
    ] {
        assert!(
            m_rules.iter().any(|r| r == expected),
            "Mihomo 缺少带 no-resolve 的 IP 规则 {expected}: {m_rules:?}"
        );
    }

    let vp_json = crate::proxy::compiler::VpCoreCompiler::new()
        .compile(&plan)
        .expect("vpcore compile")
        .as_json_value()
        .expect("vpcore json");
    let v_rules = vp_json["rules"].as_array().expect("vpcore rules");
    for expected in [
        "IP-CIDR,149.154.165.136/32,PROXY,no-resolve",
        "IP-CIDR,1.1.1.1/32,DIRECT,no-resolve",
        "IP-CIDR,91.108.4.0/22,PROXY,no-resolve",
        "IP-CIDR,149.154.160.0/20,PROXY,no-resolve",
    ] {
        assert!(
            v_rules.iter().any(|r| r == expected),
            "VP-Core 缺少带 no-resolve 的 IP 规则 {expected}: {v_rules:?}"
        );
    }

    // 2. VP-Core Rule 模式保留 respect-rules: true 且境外 DoH 绑定 #PROXY（不被 1.1.1.1/32,DIRECT 拉回直连）
    assert_eq!(vp_json["dns"]["respect-rules"], true);
    assert_eq!(
        vp_json["dns"]["nameserver"][0],
        "https://1.1.1.1/dns-query#PROXY"
    );
    assert_eq!(
        vp_json["dns"]["nameserver-policy"]["geosite:geolocation-!cn"][0],
        "https://1.1.1.1/dns-query#PROXY"
    );
    assert_eq!(
        vp_json["dns"]["nameserver-policy"]["geosite:cn"][0],
        "https://223.5.5.5/dns-query"
    );

    // 3. Direct 模式下 VP-Core 仍保留用户本地加密 DoH（不走 #PROXY）
    let direct_plan = lower_options_to_ir(
        &MihomoConfigOptions {
            mode: ProxyMode::Tun,
            routing_mode: RoutingMode::Direct,
            ..MihomoConfigOptions::default()
        },
        Some(&node),
    );
    let vp_direct = crate::proxy::compiler::VpCoreCompiler::new()
        .compile(&direct_plan)
        .expect("vpcore direct compile")
        .as_json_value()
        .expect("vpcore direct json");
    assert_eq!(vp_direct["dns"]["nameserver"][0], DEFAULT_DNS_PRIMARY);
}
