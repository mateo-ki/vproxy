//! WireGuard 原生 `.conf`（INI：`[Interface]` / `[Peer]`）配置解析器。

use std::net::IpAddr;

use serde_json::{json, Value};

use super::make_node;
use crate::models::Node;

/// 判断输入文本是否包含标准 WireGuard INI 配置段（`[Interface]` 与 `[Peer]`）。
pub fn looks_like_wireguard_conf(content: &str) -> bool {
    let mut has_interface = false;
    let mut has_peer = false;
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.eq_ignore_ascii_case("[interface]") {
            has_interface = true;
        } else if line.eq_ignore_ascii_case("[peer]") {
            has_peer = true;
        }
        if has_interface && has_peer {
            return true;
        }
    }
    false
}

#[derive(Default)]
struct WgPeerIni {
    public_key: Option<String>,
    preshared_key: Option<String>,
    endpoint: Option<String>,
    allowed_ips: Vec<String>,
    persistent_keepalive: Option<u64>,
    reserved: Option<Vec<u64>>,
    remark: Option<String>,
}

/// 解析标准 WireGuard `.conf`（INI）文本；支持单/多 `[Peer]`、纯 IPv6 `Address`、`MTU`、`PersistentKeepalive` 与 `AllowedIPs`。
pub fn parse_wireguard_conf(content: &str, source_id: Option<&str>) -> Vec<Node> {
    if !looks_like_wireguard_conf(content) {
        return Vec::new();
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        Interface,
        Peer,
    }

    let mut section = Section::None;
    let mut private_key: Option<String> = None;
    let mut v4_addrs: Vec<String> = Vec::new();
    let mut v6_addrs: Vec<String> = Vec::new();
    let mut dns_list: Vec<String> = Vec::new();
    let mut mtu: Option<u64> = None;
    let mut iface_name: Option<String> = None;
    let mut awg_opts = serde_json::Map::new();
    let mut peers: Vec<WgPeerIni> = Vec::new();
    let mut pending_comment: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#').or_else(|| line.strip_prefix(';')) {
            let trimmed_c = comment.trim();
            if let Some(rest) = trimmed_c
                .strip_prefix("Name:")
                .or_else(|| trimmed_c.strip_prefix("name:"))
                .or_else(|| trimmed_c.strip_prefix("Remarks:"))
                .or_else(|| trimmed_c.strip_prefix("remarks:"))
            {
                let name_val = rest.trim();
                if !name_val.is_empty() {
                    pending_comment = Some(name_val.to_string());
                }
            }
            continue;
        }

        if line.eq_ignore_ascii_case("[interface]") {
            section = Section::Interface;
            pending_comment = None;
            continue;
        }
        if line.eq_ignore_ascii_case("[peer]") {
            section = Section::Peer;
            peers.push(WgPeerIni {
                remark: pending_comment.take(),
                ..Default::default()
            });
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = Section::None;
            continue;
        }

        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim().to_ascii_lowercase();
        let val = strip_inline_comment(v_raw).trim();
        if val.is_empty() {
            continue;
        }

        match section {
            Section::Interface => match key.as_str() {
                "privatekey" | "private-key" | "private_key" => {
                    private_key = Some(val.to_string());
                }
                "address" | "ip" => {
                    for part in val.split(',') {
                        let entry = part.trim();
                        if entry.is_empty() {
                            continue;
                        }
                        let bare = entry
                            .split('/')
                            .next()
                            .unwrap_or("")
                            .trim()
                            .trim_start_matches('[')
                            .trim_end_matches(']');
                        if let Ok(ip) = bare.parse::<IpAddr>() {
                            match ip {
                                IpAddr::V4(_) => {
                                    if !v4_addrs.iter().any(|x| x == entry) {
                                        v4_addrs.push(entry.to_string());
                                    }
                                }
                                IpAddr::V6(_) => {
                                    if !v6_addrs.iter().any(|x| x == entry) {
                                        v6_addrs.push(entry.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
                "dns" => {
                    for part in val.split(',') {
                        let trimmed = part.trim();
                        if !trimmed.is_empty() {
                            dns_list.push(trimmed.to_string());
                        }
                    }
                }
                "mtu" => {
                    if let Ok(m) = val.parse::<u64>() {
                        mtu = Some(m);
                    }
                }
                "name" | "remarks" => {
                    iface_name = Some(val.to_string());
                }
                "jc" | "jmin" | "jmax" | "s1" | "s2" | "h1" | "h2" | "h3" | "h4" => {
                    if let Ok(num) = val.parse::<u64>() {
                        awg_opts.insert(key, json!(num));
                    }
                }
                _ => {}
            },
            Section::Peer => {
                let Some(peer) = peers.last_mut() else {
                    continue;
                };
                match key.as_str() {
                    "publickey" | "public-key" | "public_key" => {
                        peer.public_key = Some(val.to_string());
                    }
                    "presharedkey" | "pre-shared-key" | "pre_shared_key" | "psk" => {
                        peer.preshared_key = Some(val.to_string());
                    }
                    "endpoint" => {
                        peer.endpoint = Some(val.to_string());
                    }
                    "allowedips" | "allowed-ips" | "allowed_ips" => {
                        for part in val.split(',') {
                            let item = part.trim();
                            if !item.is_empty() {
                                peer.allowed_ips.push(item.to_string());
                            }
                        }
                    }
                    "persistentkeepalive" | "persistent-keepalive" | "persistent_keepalive" => {
                        if let Ok(ka) = val.parse::<u64>() {
                            if ka > 0 {
                                peer.persistent_keepalive = Some(ka);
                            }
                        }
                    }
                    "reserved" => {
                        let bytes: Vec<u64> = val
                            .split(&[',', ' '][..])
                            .filter_map(|p| p.trim().parse::<u64>().ok())
                            .collect();
                        if bytes.len() == 3 && bytes.iter().all(|&b| b <= 255) {
                            peer.reserved = Some(bytes);
                        }
                    }
                    "name" | "remarks" => {
                        peer.remark = Some(val.to_string());
                    }
                    _ => {}
                }
            }
            Section::None => {}
        }
    }

    let Some(priv_key) = private_key.filter(|k| !k.is_empty()) else {
        return Vec::new();
    };
    if v4_addrs.is_empty() && v6_addrs.is_empty() {
        return Vec::new();
    }

    let mut combined_addrs = Vec::with_capacity(v4_addrs.len() + v6_addrs.len());
    combined_addrs.extend(v4_addrs.iter().cloned());
    combined_addrs.extend(v6_addrs.iter().cloned());

    let mut nodes = Vec::new();
    for peer in peers {
        let Some(pub_key) = peer.public_key.filter(|k| !k.is_empty()) else {
            continue;
        };
        let Some(endpoint_raw) = peer.endpoint.as_deref() else {
            continue;
        };
        let Some((host, port)) = parse_wg_endpoint(endpoint_raw) else {
            continue;
        };

        let name = peer
            .remark
            .or_else(|| iface_name.clone())
            .unwrap_or_else(|| format!("WG-{host}:{port}"));

        let mut cfg = json!({
            "type": "wireguard",
            "name": name,
            "server": host,
            "port": port,
            "private-key": priv_key,
            "public-key": pub_key,
            "udp": true,
        });
        if let Some(obj) = cfg.as_object_mut() {
            if let Some(v4) = v4_addrs.first() {
                obj.insert("ip".into(), json!(v4));
            }
            if let Some(v6) = v6_addrs.first() {
                obj.insert("ipv6".into(), json!(v6));
            }
            if !combined_addrs.is_empty() {
                obj.insert("address".into(), json!(combined_addrs));
            }
            if v4_addrs.is_empty() && !v6_addrs.is_empty() {
                obj.insert("ip-version".into(), json!("ipv6"));
            }
            if let Some(psk) = peer.preshared_key {
                obj.insert("pre-shared-key".into(), json!(psk));
            }
            if let Some(m) = mtu {
                obj.insert("mtu".into(), json!(m));
            }
            if !peer.allowed_ips.is_empty() {
                obj.insert("allowed-ips".into(), json!(peer.allowed_ips));
            }
            if let Some(ka) = peer.persistent_keepalive {
                obj.insert("persistent-keepalive".into(), json!(ka));
            }
            if let Some(res) = peer.reserved {
                obj.insert("reserved".into(), json!(res));
            }
            if !dns_list.is_empty() {
                obj.insert("dns".into(), json!(dns_list));
            }
            if !awg_opts.is_empty() {
                obj.insert("amnezia-wg-option".into(), Value::Object(awg_opts.clone()));
            }
        }

        nodes.push(make_node(
            "wireguard",
            &name,
            &host,
            port,
            content,
            cfg,
            source_id,
        ));
    }

    nodes
}

fn strip_inline_comment(val: &str) -> &str {
    // 仅剥离以空白+`#`/`;`起头的行内注释，避免误伤 Base64/其他字符
    let trimmed = val.trim();
    for (idx, _) in trimmed.char_indices() {
        let rest = &trimmed[idx..];
        if (rest.starts_with('#') || rest.starts_with(';'))
            && (idx == 0
                || trimmed[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_whitespace))
        {
            return trimmed[..idx].trim_end();
        }
    }
    trimmed
}

fn parse_wg_endpoint(raw: &str) -> Option<(String, u16)> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(sa) = s.parse::<std::net::SocketAddr>() {
        return Some((sa.ip().to_string(), sa.port()));
    }
    if let Some(rest) = s.strip_prefix('[') {
        let (host, after) = rest.split_once(']')?;
        let port = after
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(51820);
        return (!host.is_empty()).then(|| (host.to_string(), port));
    }
    if let Some((host, port_str)) = s.rsplit_once(':') {
        if !host.contains(':') {
            if let Ok(port) = port_str.parse::<u16>() {
                let h = host.trim();
                return (!h.is_empty()).then(|| (h.to_string(), port));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_subscription;

    #[test]
    fn parses_route64_ipv6_only_wireguard_conf() {
        let conf = r#"
[Interface]
PrivateKey = MNjiaOAeMt6npC+m4GO2gPogD4ucOWKvViQ2NZcbh1o=
Address = 2a11:6c7:f09:1e9::2/64
MTU = 1420

[Peer]
PublicKey = Sf5wYW3CJ8SMrWDjC6eiX4iduyi0U4ISmXqtFTU4918=
AllowedIPs = ::/1, 8000::/1
Endpoint = 148.59.165.6:20470
PersistentKeepalive = 15

# --- Test connectivity ---
# ping 2a11:6c7:f09:1e9::1
"#;
        let nodes = parse_subscription(conf, Some("route64"));
        assert_eq!(nodes.len(), 1);
        let n = &nodes[0];
        assert_eq!(n.protocol, "wireguard");
        assert_eq!(n.server, "148.59.165.6");
        assert_eq!(n.port, 20470);
        assert!(n.config.get("ip").is_none(), "纯 IPv6 配置不得伪造 ip 字段");
        assert_eq!(n.config["ipv6"], "2a11:6c7:f09:1e9::2/64");
        assert_eq!(n.config["ip-version"], "ipv6");
        assert_eq!(n.config["mtu"], 1420);
        assert_eq!(n.config["persistent-keepalive"], 15);
        assert_eq!(n.config["allowed-ips"], json!(["::/1", "8000::/1"]));
    }

    #[test]
    fn parses_dual_stack_and_ipv6_endpoint_wireguard_conf() {
        let conf = r#"
# Name: HK-WG
[Interface]
PrivateKey = privKeyBase64==
Address = 172.16.0.2/32, fd00::2/128
DNS = 1.1.1.1, 2606:4700:4700::1111

# Name: v6-endpoint-peer
[Peer]
PublicKey = pubKeyBase64==
PresharedKey = pskBase64==
Endpoint = [2001:db8::1]:51820
AllowedIPs = 0.0.0.0/0, ::/0
PersistentKeepalive = 25
"#;
        let nodes = parse_subscription(conf, None);
        assert_eq!(nodes.len(), 1);
        let n = &nodes[0];
        assert_eq!(n.name, "v6-endpoint-peer");
        assert_eq!(n.server, "2001:db8::1");
        assert_eq!(n.port, 51820);
        assert_eq!(n.config["ip"], "172.16.0.2/32");
        assert_eq!(n.config["ipv6"], "fd00::2/128");
        assert!(
            n.config.get("ip-version").is_none(),
            "双栈节点默认不锁定 ip-version"
        );
        assert_eq!(n.config["pre-shared-key"], "pskBase64==");
        assert_eq!(n.config["persistent-keepalive"], 25);
        assert_eq!(n.config["dns"], json!(["1.1.1.1", "2606:4700:4700::1111"]));
    }

    #[test]
    fn route64_conf_compiles_for_vpcore_and_exports_uri_with_ipv6() {
        let conf = r#"[Interface]
PrivateKey = MNjiaOAeMt6npC+m4GO2gPogD4ucOWKvViQ2NZcbh1o=
Address = 2a11:6c7:f09:1e9::2/64

[Peer]
PublicKey = Sf5wYW3CJ8SMrWDjC6eiX4iduyi0U4ISmXqtFTU4918=
AllowedIPs = ::/1, 8000::/1
Endpoint = 148.59.165.6:20470
PersistentKeepalive = 15

# --- Test connectivity ---
ping 2a11:6c7:f09:1e9::1"#;

        let nodes = parse_subscription(conf, None);
        assert_eq!(nodes.len(), 1);
        let node = &nodes[0];

        // 编译为 VP-Core 配置验证端到端兼容性
        use crate::proxy::compiler::BackendCompiler;
        let options = crate::proxy::MihomoConfigOptions::default();
        let plan = crate::proxy::ir::lower_options_to_ir(&options, Some(node));
        let val = crate::proxy::compiler::vp_core::VpCoreCompiler
            .compile(&plan)
            .expect("route64 wireguard.conf 编译 vpcore 应成功")
            .as_json_value()
            .expect("json value");
        let wg = val["proxies"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["type"] == "wireguard")
            .expect("wg proxy present");
        assert!(wg.get("ip").is_none());
        assert_eq!(wg["ipv6"], "2a11:6c7:f09:1e9::2/64");
        assert_eq!(wg["ip-version"], "ipv6");
        assert_eq!(wg["mtu"], 1280);

        // 导出分享链接保留 ipv6 地址
        let exported = crate::export::nodes_to_share_uris(std::slice::from_ref(node));
        assert_eq!(exported.len(), 1);
        assert!(exported[0].starts_with("wireguard://"));
        assert!(exported[0].contains("2a11%3A6c7%3Af09%3A1e9%3A%3A2%2F64"));
    }
}
