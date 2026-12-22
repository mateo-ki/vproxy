use super::{BackendCompiler, CompiledArtifact, CompilerCapabilities};
use crate::kernel::KernelKind;
use crate::models::Node;
use crate::proxy::ir::{IRAction, IRMatcher, RoutingPlan};
use anyhow::{anyhow, Result};
use serde_json::{json, Map, Value};

pub struct XrayCompiler {
    capabilities: CompilerCapabilities,
}

impl Default for XrayCompiler {
    fn default() -> Self {
        Self::new()
    }
}

impl XrayCompiler {
    pub fn new() -> Self {
        Self {
            capabilities: CompilerCapabilities {
                supports_tun: false,
                supports_process_name: false,
                supports_domain_keyword: true,
                supports_proxy_groups: false,
                supports_url_test: false,
                supported_geosite_categories: None,
                supported_geoip_countries: None,
            },
        }
    }
}

impl BackendCompiler for XrayCompiler {
    fn kernel(&self) -> KernelKind {
        KernelKind::Xray
    }

    fn capabilities(&self) -> &CompilerCapabilities {
        &self.capabilities
    }

    fn compile(&self, plan: &RoutingPlan) -> Result<CompiledArtifact> {
        if plan.inbounds.mode.has_tun() {
            return Err(anyhow!("Xray 暂不支持 TUN 模式"));
        }

        let node = plan
            .outbounds
            .primary_node
            .as_ref()
            .ok_or_else(|| anyhow!("Xray 编译缺少主节点"))?;

        let outbound = build_outbound(node, plan.outbounds.client_fingerprint.as_deref())?;

        let dns_servers = if !plan.dns.nameservers.is_empty() {
            plan.dns.nameservers.clone()
        } else {
            vec!["localhost".into()]
        };

        let mut inbounds = vec![json!({
            "tag": "local-http",
            "listen": if plan.inbounds.allow_lan { "0.0.0.0" } else { "127.0.0.1" },
            "port": plan.inbounds.mixed_port,
            "protocol": "http",
            "settings": { "allowTransparent": false }
        })];

        for mapping in &plan.inbounds.port_mappings {
            if !mapping.enabled {
                continue;
            }
            let in_tag = format!("inbound-{}", mapping.port);
            inbounds.push(json!({
                "tag": in_tag,
                "listen": if plan.inbounds.allow_lan { "0.0.0.0" } else { "127.0.0.1" },
                "port": mapping.port,
                "protocol": "socks",
                "settings": { "auth": "noauth", "udp": true }
            }));
        }

        let mut routing_rules = Vec::new();

        for ir_rule in &plan.rules {
            if ir_rule.action == IRAction::HijackDns {
                continue;
            }

            let outbound_tag = match &ir_rule.action {
                IRAction::Direct => "direct",
                IRAction::Proxy(_) => "proxy",
                IRAction::Reject => "blocked",
                IRAction::HijackDns => "direct",
            };

            for matcher in &ir_rule.matchers {
                let mut rule_obj = Map::new();
                rule_obj.insert("type".into(), json!("field"));
                rule_obj.insert("outboundTag".into(), json!(outbound_tag));

                match matcher {
                    IRMatcher::Domain(d) => {
                        rule_obj.insert("domain".into(), json!([format!("full:{d}")]));
                    }
                    IRMatcher::DomainSuffix(d) => {
                        rule_obj.insert("domain".into(), json!([format!("domain:{d}")]));
                    }
                    IRMatcher::DomainKeyword(k) => {
                        rule_obj.insert("domain".into(), json!([format!("keyword:{k}")]));
                    }
                    IRMatcher::DomainRegex(r) => {
                        rule_obj.insert("domain".into(), json!([format!("regexp:{r}")]));
                    }
                    IRMatcher::GeoSite(c) => {
                        rule_obj.insert("domain".into(), json!([format!("geosite:{c}")]));
                    }
                    IRMatcher::GeoIp(c) => {
                        rule_obj.insert(
                            "ip".into(),
                            json!([format!("geoip:{}", c.to_ascii_lowercase())]),
                        );
                    }
                    IRMatcher::IpCidr(c) => {
                        rule_obj.insert("ip".into(), json!([c]));
                    }
                    IRMatcher::Port(p) => {
                        rule_obj.insert("port".into(), json!(p.to_string()));
                    }
                    IRMatcher::PortRange(s, e) => {
                        rule_obj.insert("port".into(), json!(format!("{s}-{e}")));
                    }
                    IRMatcher::ProcessName(name) => {
                        tracing::warn!("Xray 不支持进程名分流规则: {name}，已自动跳过该规则");
                        continue;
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
                        rule_obj.insert("inboundTag".into(), json!([tag]));
                    }
                    IRMatcher::Quic => {
                        rule_obj.insert("network".into(), json!("udp"));
                        rule_obj.insert("port".into(), json!("443"));
                    }
                    IRMatcher::RuleSet(tag) => {
                        rule_obj.insert("domain".into(), json!([format!("geosite:{tag}")]));
                    }
                }

                routing_rules.push(Value::Object(rule_obj));
            }
        }

        let fallback_tag = match plan.default_action {
            IRAction::Direct => "direct",
            _ => "proxy",
        };

        routing_rules.push(json!({
            "type": "field",
            "inboundTag": ["local-http"],
            "outboundTag": fallback_tag
        }));

        let config = json!({
            "log": { "loglevel": "warning" },
            "dns": {
                "servers": dns_servers,
                "queryStrategy": if plan.dns.ipv6 { "UseIP" } else { "UseIPv4" }
            },
            "inbounds": inbounds,
            "outbounds": [
                outbound,
                { "tag": "direct", "protocol": "freedom", "settings": {} },
                { "tag": "blocked", "protocol": "blackhole", "settings": {} }
            ],
            "routing": {
                "domainStrategy": "AsIs",
                "rules": routing_rules
            }
        });

        Ok(CompiledArtifact::Json(config))
    }
}

fn build_outbound(node: &Node, client_fingerprint: Option<&str>) -> Result<Value> {
    let cfg = node.config.as_object().cloned().unwrap_or_default();
    let protocol = node.protocol.to_ascii_lowercase();
    let settings = match protocol.as_str() {
        "ss" | "shadowsocks" => json!({"servers": [{
            "address": node.server,
            "port": node.port,
            "method": required(&cfg, &["cipher", "method"])?,
            "password": required(&cfg, &["password"])?,
            "uot": false
        }]}),
        "vmess" => json!({"vnext": [{
            "address": node.server,
            "port": node.port,
            "users": [{
                "id": required(&cfg, &["uuid", "id"])?,
                "alterId": number(&cfg, &["alterId", "alter-id"]).unwrap_or(0),
                "security": string(&cfg, &["cipher", "security"]).unwrap_or("auto")
            }]
        }]}),
        "vless" => {
            let network = string(&cfg, &["network", "net"])
                .map(str::to_ascii_lowercase)
                .unwrap_or_else(|| "tcp".to_string());
            let is_tcp_family = matches!(network.as_str(), "" | "tcp" | "raw");
            let flow = if is_tcp_family {
                string(&cfg, &["flow"])
                    .filter(|f| !f.eq_ignore_ascii_case("none"))
                    .unwrap_or("")
            } else {
                ""
            };
            let encryption = string(&cfg, &["encryption"]).unwrap_or("none");
            json!({"vnext": [{
                "address": node.server,
                "port": node.port,
                "users": [{
                    "id": required(&cfg, &["uuid", "id"])?,
                    "encryption": encryption,
                    "flow": flow
                }]
            }]})
        }
        "trojan" => json!({"servers": [{
            "address": node.server,
            "port": node.port,
            "password": required(&cfg, &["password"])?
        }]}),
        "http" | "https" => json!({"servers": [server_with_users(node, &cfg)]}),
        "socks" | "socks5" => json!({"servers": [server_with_users(node, &cfg)]}),
        _ => return Err(anyhow!("Xray 不支持协议: {}", node.protocol)),
    };
    let xray_protocol = match protocol.as_str() {
        "ss" | "shadowsocks" => "shadowsocks",
        "socks5" => "socks",
        "https" => "http",
        value => value,
    };
    let mut outbound = json!({
        "tag": "proxy",
        "protocol": xray_protocol,
        "settings": settings
    });
    if matches!(protocol.as_str(), "vmess" | "vless" | "trojan") {
        outbound["streamSettings"] = build_stream_settings(&cfg, client_fingerprint);
    }
    Ok(outbound)
}

fn server_with_users(node: &Node, cfg: &Map<String, Value>) -> Value {
    let mut server = json!({"address": node.server, "port": node.port});
    let user = string(cfg, &["username", "user"]);
    let pass = string(cfg, &["password", "pass"]);
    if user.is_some() || pass.is_some() {
        server["users"] = json!([{
            "user": user.unwrap_or(""),
            "pass": pass.unwrap_or("")
        }]);
    }
    server
}

fn nested_string_owned(cfg: &Map<String, Value>, pointer: &str) -> Option<String> {
    let mut parts = pointer.split('/').skip(1);
    let first = parts.next()?;
    let mut cur = cfg.get(first)?;
    for seg in parts {
        cur = cur.get(seg)?;
    }
    match cur {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn build_stream_settings(cfg: &Map<String, Value>, client_fingerprint: Option<&str>) -> Value {
    let raw_network = string(cfg, &["network", "net"])
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "tcp".to_string());
    let network = match raw_network.as_str() {
        "" | "raw" => "tcp",
        "websocket" => "ws",
        "splithttp" => "xhttp",
        other => other,
    };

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
    let has_reality_opts =
        has_non_empty_reality_opts || string(cfg, &["public-key", "publicKey", "pbk"]).is_some();
    let security = string(cfg, &["security"])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|value| matches!(value.as_str(), "tls" | "reality"))
        .or_else(|| {
            if has_reality_opts {
                Some("reality".to_string())
            } else if bool_val(cfg, &["tls"]).unwrap_or(false) {
                Some("tls".to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| "none".to_string());

    let mut stream = json!({"network": network, "security": security});
    match network {
        "ws" => {
            let path = nested_string_owned(cfg, "/ws-opts/path")
                .or_else(|| string(cfg, &["path"]).map(str::to_string))
                .unwrap_or_else(|| "/".to_string());
            let host = nested_string_owned(cfg, "/ws-opts/headers/Host")
                .or_else(|| nested_string_owned(cfg, "/ws-opts/headers/host"))
                .or_else(|| string(cfg, &["host"]).map(str::to_string));
            let mut ws = json!({ "path": path });
            if let Some(host_val) = host {
                ws["host"] = json!(host_val);
                ws["headers"] = json!({ "Host": host_val });
            }
            stream["wsSettings"] = ws;
        }
        "httpupgrade" => {
            let path = nested_string_owned(cfg, "/ws-opts/path")
                .or_else(|| string(cfg, &["path"]).map(str::to_string))
                .unwrap_or_else(|| "/".to_string());
            let host = nested_string_owned(cfg, "/ws-opts/headers/Host")
                .or_else(|| nested_string_owned(cfg, "/ws-opts/headers/host"))
                .or_else(|| string(cfg, &["host"]).map(str::to_string));
            let mut hu = json!({ "path": path });
            if let Some(host_val) = host {
                hu["host"] = json!(host_val);
            }
            stream["httpupgradeSettings"] = hu;
        }
        "xhttp" => {
            let path = nested_string_owned(cfg, "/xhttp-opts/path")
                .or_else(|| string(cfg, &["path"]).map(str::to_string))
                .unwrap_or_else(|| "/".to_string());
            let host = nested_string_owned(cfg, "/xhttp-opts/host")
                .or_else(|| nested_string_owned(cfg, "/xhttp-opts/headers/Host"))
                .or_else(|| nested_string_owned(cfg, "/xhttp-opts/headers/host"))
                .or_else(|| string(cfg, &["host"]).map(str::to_string));
            let mode = nested_string_owned(cfg, "/xhttp-opts/mode")
                .or_else(|| string(cfg, &["mode"]).map(str::to_string));
            let mut xhttp = json!({ "path": path });
            if let Some(host_val) = host {
                xhttp["host"] = json!(host_val);
            }
            if let Some(mode_val) = mode {
                xhttp["mode"] = json!(mode_val);
            }
            if let Some(extra_val) = cfg.get("xhttp-opts").and_then(|v| v.get("extra")) {
                match extra_val {
                    Value::Object(_) => {
                        xhttp["extra"] = extra_val.clone();
                    }
                    Value::String(raw) => {
                        let trimmed = raw.trim();
                        if !trimmed.is_empty() {
                            if let Ok(parsed @ Value::Object(_)) =
                                serde_json::from_str::<Value>(trimmed)
                            {
                                xhttp["extra"] = parsed;
                            }
                        }
                    }
                    _ => {}
                }
            }
            stream["xhttpSettings"] = xhttp;
        }
        "h2" | "http" => {
            let path = nested_string_owned(cfg, "/h2-opts/path")
                .or_else(|| nested_string_owned(cfg, "/http-opts/path"))
                .or_else(|| string(cfg, &["path"]).map(str::to_string))
                .unwrap_or_else(|| "/".to_string());
            let mut hosts: Vec<String> = cfg
                .get("h2-opts")
                .or_else(|| cfg.get("http-opts"))
                .and_then(|v| v.get("host"))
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
                if let Some(h) = string(cfg, &["host"]) {
                    hosts.push(h.to_string());
                }
            }
            let mut http = json!({ "path": path });
            if !hosts.is_empty() {
                http["host"] = json!(hosts);
            }
            stream["httpSettings"] = http;
        }
        "grpc" => {
            let service_name = nested_string_owned(cfg, "/grpc-opts/grpc-service-name")
                .or_else(|| nested_string_owned(cfg, "/grpc-opts/service-name"))
                .or_else(|| {
                    string(cfg, &["serviceName", "service-name", "servicename"]).map(str::to_string)
                })
                .unwrap_or_default();
            stream["grpcSettings"] = json!({ "serviceName": service_name });
        }
        _ => {}
    }

    let fp = client_fingerprint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| string(cfg, &["client-fingerprint", "fingerprint", "fp"]));
    let server_name =
        string(cfg, &["servername", "sni", "server-name", "server_name"]).unwrap_or("");
    if security == "tls" {
        let allow_insecure = bool_val(
            cfg,
            &[
                "skip-cert-verify",
                "skip_cert_verify",
                "allowInsecure",
                "allow_insecure",
                "insecure",
            ],
        )
        .unwrap_or(false);
        let mut tls = json!({
            "serverName": server_name,
            "allowInsecure": allow_insecure
        });
        if let Some(fp_str) = fp {
            tls["fingerprint"] = json!(fp_str);
        }
        let alpn_list: Vec<String> = match cfg.get("alpn") {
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
            tls["alpn"] = json!(alpn_list);
        }
        stream["tlsSettings"] = tls;
    } else if security == "reality" {
        let fp_str = fp.unwrap_or("chrome");
        let public_key = nested_string_owned(cfg, "/reality-opts/public-key")
            .or_else(|| string(cfg, &["public-key", "publicKey", "pbk"]).map(str::to_string))
            .unwrap_or_default();
        let short_id = nested_string_owned(cfg, "/reality-opts/short-id")
            .or_else(|| string(cfg, &["short-id", "shortId", "sid"]).map(str::to_string))
            .unwrap_or_default();
        stream["realitySettings"] = json!({
            "serverName": server_name,
            "publicKey": public_key,
            "shortId": short_id,
            "fingerprint": fp_str
        });
    }
    stream
}

fn required<'a>(cfg: &'a Map<String, Value>, keys: &[&str]) -> Result<&'a str> {
    string(cfg, keys).ok_or_else(|| anyhow!("Xray 配置缺少字段: {}", keys.join("/")))
}

fn string<'a>(cfg: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a str> {
    keys.iter().find_map(|key| {
        cfg.get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
    })
}

fn number(cfg: &Map<String, Value>, keys: &[&str]) -> Option<u64> {
    keys.iter()
        .find_map(|key| cfg.get(*key).and_then(Value::as_u64))
}

fn bool_val(cfg: &Map<String, Value>, keys: &[&str]) -> Option<bool> {
    keys.iter().find_map(|key| match cfg.get(*key)? {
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
mod tests {
    use super::*;
    use crate::proxy::ir::lower_options_to_ir;
    use crate::proxy::{MihomoConfigOptions, ProxyMode};

    #[test]
    fn xray_compiler_allows_none_and_system_but_rejects_tun_and_both() {
        let now = chrono::Utc::now();
        let node = Node {
            id: "xray-mode-test".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "vless-reality".into(),
            server: "example.com".into(),
            port: 443,
            raw: String::new(),
            config: json!({
                "type": "vless",
                "uuid": "11111111-1111-1111-1111-111111111111",
                "security": "reality",
                "public-key": "test-pbk",
                "sni": "www.apple.com"
            }),
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        };
        let compiler = XrayCompiler::new();
        for mode in [ProxyMode::None, ProxyMode::System] {
            let opts = MihomoConfigOptions {
                mode,
                ..Default::default()
            };
            let plan = lower_options_to_ir(&opts, Some(&node));
            assert!(compiler.compile(&plan).is_ok(), "Xray 应支持 {mode:?} 模式");
        }
        for mode in [ProxyMode::Tun, ProxyMode::Both] {
            let opts = MihomoConfigOptions {
                mode,
                ..Default::default()
            };
            let plan = lower_options_to_ir(&opts, Some(&node));
            assert!(
                compiler.compile(&plan).is_err(),
                "Xray 不支持带 TUN 的 {mode:?} 模式"
            );
        }
    }

    #[test]
    fn xray_compiles_clash_vless_ws_xhttp_grpc_and_reality_opts() {
        let now = chrono::Utc::now();
        let mk = |config: Value| Node {
            id: "xray-vless".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "vless".into(),
            server: "1.2.3.4".into(),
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
            created_at: now,
            updated_at: now,
        };
        let compiler = XrayCompiler::new();

        // Clash 风格 ws-opts + flow 错填在 ws 上时自动清零 + reality-opts 嵌套读取
        let ws_node = mk(json!({
            "type": "vless",
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "ws",
            "flow": "xtls-rprx-vision",
            "servername": "cdn.example.com",
            "tls": true,
            "ws-opts": {
                "path": "/vless-ws",
                "headers": { "Host": "ws.example.com" }
            }
        }));
        let ws_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&ws_node),
            ))
            .expect("compile ws")
            .as_json_value()
            .unwrap();
        let proxy = &ws_out["outbounds"][0];
        assert_eq!(proxy["settings"]["vnext"][0]["users"][0]["flow"], "");
        assert_eq!(proxy["streamSettings"]["network"], "ws");
        assert_eq!(proxy["streamSettings"]["wsSettings"]["path"], "/vless-ws");
        assert_eq!(
            proxy["streamSettings"]["wsSettings"]["headers"]["Host"],
            "ws.example.com"
        );
        assert_eq!(
            proxy["streamSettings"]["tlsSettings"]["serverName"],
            "cdn.example.com"
        );

        let reality_node = mk(json!({
            "type": "vless",
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "raw",
            "flow": "xtls-rprx-vision",
            "servername": "www.microsoft.com",
            "reality-opts": {
                "public-key": "TepNujm-9RJYXvQTB3CGDCnSccm05k6p_NmaHhj1C2c",
                "short-id": 987654
            }
        }));
        let reality_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&reality_node),
            ))
            .expect("compile reality")
            .as_json_value()
            .unwrap();
        let rproxy = &reality_out["outbounds"][0];
        assert_eq!(
            rproxy["settings"]["vnext"][0]["users"][0]["flow"],
            "xtls-rprx-vision"
        );
        assert_eq!(rproxy["streamSettings"]["network"], "tcp");
        assert_eq!(rproxy["streamSettings"]["security"], "reality");
        assert_eq!(
            rproxy["streamSettings"]["realitySettings"]["publicKey"],
            "TepNujm-9RJYXvQTB3CGDCnSccm05k6p_NmaHhj1C2c"
        );
        assert_eq!(
            rproxy["streamSettings"]["realitySettings"]["shortId"],
            "987654"
        );

        let xhttp_node = mk(json!({
            "type": "vless",
            "uuid": "11111111-1111-4111-8111-111111111111",
            "network": "xhttp",
            "tls": true,
            "xhttp-opts": {
                "path": "/xh",
                "mode": "auto",
                "headers": { "Host": "xh.example.com" }
            }
        }));
        let xhttp_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&xhttp_node),
            ))
            .expect("compile xhttp")
            .as_json_value()
            .unwrap();
        assert_eq!(
            xhttp_out["outbounds"][0]["streamSettings"]["xhttpSettings"]["path"],
            "/xh"
        );
        assert_eq!(
            xhttp_out["outbounds"][0]["streamSettings"]["xhttpSettings"]["mode"],
            "auto"
        );
    }

    #[test]
    fn xray_compiles_uri_parsed_vless_without_empty_reality_false_positive() {
        let compiler = XrayCompiler::new();
        let plain_uri = "vless://11111111-1111-4111-8111-111111111111@1.2.3.4:443?encryption=none&type=tcp#plain";
        let plain_node = crate::parser::parse_uri(plain_uri, None).expect("parse plain vless");
        let plain_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&plain_node),
            ))
            .expect("compile plain vless")
            .as_json_value()
            .unwrap();
        assert_eq!(
            plain_out["outbounds"][0]["streamSettings"]["network"],
            "tcp"
        );
        assert_eq!(
            plain_out["outbounds"][0]["streamSettings"]["security"],
            "none"
        );

        let tls_uri = "vless://11111111-1111-4111-8111-111111111111@1.2.3.4:443?security=tls&type=ws&path=%2Fws&host=ws.example.com&sni=tls.example.com&alpn=h2,http/1.1#tls-ws";
        let tls_node = crate::parser::parse_uri(tls_uri, None).expect("parse tls ws vless");
        let tls_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&tls_node),
            ))
            .expect("compile tls ws vless")
            .as_json_value()
            .unwrap();
        assert_eq!(tls_out["outbounds"][0]["streamSettings"]["security"], "tls");
        assert_eq!(
            tls_out["outbounds"][0]["streamSettings"]["tlsSettings"]["alpn"],
            json!(["h2", "http/1.1"])
        );

        let now = chrono::Utc::now();
        let xhttp_extra_node = Node {
            id: "xray-xhttp-extra".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "xhttp-extra".into(),
            server: "1.2.3.4".into(),
            port: 443,
            raw: String::new(),
            config: json!({
                "type": "vless",
                "uuid": "11111111-1111-4111-8111-111111111111",
                "network": "xhttp",
                "tls": true,
                "xhttp-opts": {
                    "path": "/xh",
                    "host": "direct.example.com",
                    "extra": "{\"noGRPCHeader\":true}"
                }
            }),
            country: None,
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: now,
            updated_at: now,
        };
        let xhttp_out = compiler
            .compile(&lower_options_to_ir(
                &MihomoConfigOptions::default(),
                Some(&xhttp_extra_node),
            ))
            .expect("compile xhttp extra")
            .as_json_value()
            .unwrap();
        assert_eq!(
            xhttp_out["outbounds"][0]["streamSettings"]["xhttpSettings"]["host"],
            "direct.example.com"
        );
        assert_eq!(
            xhttp_out["outbounds"][0]["streamSettings"]["xhttpSettings"]["extra"]["noGRPCHeader"],
            true
        );
    }
}
