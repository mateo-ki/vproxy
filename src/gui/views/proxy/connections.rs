use crate::gui::icons::{icon_label, Icon};
use crate::gui::theme;
use crate::gui::types::{
    ActiveConnectionInfo, ConnectionsTab, DnsRecord, QuickRuleModalState, QuickRuleType,
    RecentUnmatchedConnection,
};
use crate::gui::widgets::{
    card_frame, danger_btn, format_bytes, header_cell, macos_segmented_tabs, panel_frame,
    primary_btn,
};
use crate::gui::VpnApp;
use crate::proxy::DnsEnhancedMode;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Stroke, Ui, Vec2};

/// 判断一条规则是否属于兜底规则 (MATCH / FINAL) - 零堆内存分配
pub(crate) fn is_unmatched_rule(rule: &str) -> bool {
    let r = rule.trim();
    if r.is_empty() {
        return true;
    }
    let b = r.as_bytes();
    b.len() >= 5 && (b[..5].eq_ignore_ascii_case(b"MATCH") || b[..5].eq_ignore_ascii_case(b"FINAL"))
}

const MAX_RECENT_UNMATCHED: usize = 150;

fn unmatched_dedup_key(c: &ActiveConnectionInfo) -> (String, String) {
    let host = c.host.trim();
    let target = if !host.is_empty() {
        host.to_ascii_lowercase()
    } else {
        let ip = extract_ip_from_dest(&c.destination);
        if !ip.is_empty() {
            ip.to_ascii_lowercase()
        } else {
            c.id.clone()
        }
    };
    (target, c.process.trim().to_ascii_lowercase())
}

/// 提取当前路由模式下实际生效的用户分流规则列表：
/// - `Rule` / `ChinaDirect` / `GfwList`：仅返回 `config.rules`（避免误用未保存草稿或订阅规则）。
/// - `Subscription`：合并用户新增规则 `config.rules` 与当前订阅原生规则文本（带缓存，避免 60FPS 重复解析）。
pub(crate) fn effective_covered_rules<'a>(
    config: &'a crate::proxy::MihomoConfigOptions,
    custom_rules_text: &str,
) -> std::borrow::Cow<'a, [crate::proxy::TrafficRule]> {
    if !routing_mode_uses_user_rules(config.routing_mode) {
        return std::borrow::Cow::Borrowed(&[]);
    }
    if config.routing_mode != crate::proxy::RoutingMode::Subscription {
        return std::borrow::Cow::Borrowed(&config.rules);
    }

    let sub_text = config
        .subscription_rules_yaml
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(custom_rules_text);
    if sub_text.trim().is_empty() {
        return std::borrow::Cow::Borrowed(&config.rules);
    }

    thread_local! {
        static SUB_RULE_CACHE: std::cell::RefCell<Option<(String, Vec<crate::proxy::TrafficRule>)>> =
            const { std::cell::RefCell::new(None) };
    }
    let parsed_sub = SUB_RULE_CACHE.with(|cell| {
        let mut guard = cell.borrow_mut();
        if let Some((cached_src, cached_rules)) = guard.as_ref() {
            if cached_src == sub_text {
                return cached_rules.clone();
            }
        }
        let parsed = crate::proxy::rule_io::parse_rules_text(sub_text).rules;
        *guard = Some((sub_text.to_string(), parsed.clone()));
        parsed
    });

    if parsed_sub.is_empty() {
        return std::borrow::Cow::Borrowed(&config.rules);
    }
    if config.rules.is_empty() {
        return std::borrow::Cow::Owned(parsed_sub);
    }
    let mut combined = Vec::with_capacity(config.rules.len() + parsed_sub.len());
    combined.extend(config.rules.iter().cloned());
    combined.extend(parsed_sub);
    std::borrow::Cow::Owned(combined)
}

/// 判断连接是否仍属于「未匹配规则」：
/// 除内核标签仍为 MATCH/FINAL 外，还要求尚未被当前已保存/待热重载的用户规则覆盖。
pub(crate) fn connection_is_still_unmatched(
    c: &ActiveConnectionInfo,
    covered_rules: &[crate::proxy::TrafficRule],
) -> bool {
    is_unmatched_rule(&c.rule)
        && !covered_rules
            .iter()
            .any(|rule| connection_matches_rule_matcher(c, &rule.matcher))
}

/// 判断 DNS 记录是否仍属于「未匹配规则」（同连接列表逻辑，复用共享匹配器）。
pub(crate) fn dns_record_is_unmatched(
    r: &DnsRecord,
    covered_rules: &[crate::proxy::TrafficRule],
) -> bool {
    is_unmatched_rule(&r.rule)
        && !covered_rules.iter().any(|rule| {
            fields_match_rule_matcher(&r.host, &r.ip, &r.process, &r.network, &rule.matcher)
        })
}

/// 将本轮快照里刚刚断开且曾命中兜底 (MATCH/FINAL) 的连接记入历史环形队列，按目标+进程去重并置顶。
/// 若该连接已经被 `covered_rules` 中的现有用户规则覆盖，则不再回写进历史未匹配列表。
pub(crate) fn record_closed_unmatched_connections(
    recent: &mut std::collections::VecDeque<RecentUnmatchedConnection>,
    previous: &[ActiveConnectionInfo],
    current: &[ActiveConnectionInfo],
    now_str: &str,
    covered_rules: &[crate::proxy::TrafficRule],
) {
    let current_ids: std::collections::HashSet<&str> =
        current.iter().map(|c| c.id.as_str()).collect();
    for prev in previous {
        if current_ids.contains(prev.id.as_str())
            || !is_unmatched_rule(&prev.rule)
            || covered_rules
                .iter()
                .any(|r| connection_matches_rule_matcher(prev, &r.matcher))
        {
            continue;
        }
        let key = unmatched_dedup_key(prev);
        let mut merged = prev.clone();
        if let Some(pos) = recent
            .iter()
            .position(|entry| unmatched_dedup_key(&entry.info) == key)
        {
            if let Some(old) = recent.remove(pos) {
                if old.info.id == merged.id {
                    merged.upload = merged.upload.max(old.info.upload);
                    merged.download = merged.download.max(old.info.download);
                } else {
                    merged.upload = merged.upload.saturating_add(old.info.upload);
                    merged.download = merged.download.saturating_add(old.info.download);
                }
            }
        }
        recent.push_front(RecentUnmatchedConnection {
            info: merged,
            last_seen: now_str.to_string(),
        });
        while recent.len() > MAX_RECENT_UNMATCHED {
            recent.pop_back();
        }
    }
}

fn ip_in_cidr(ip: std::net::IpAddr, cidr: &str) -> bool {
    let Some((net_str, prefix_str)) = cidr.trim().split_once('/') else {
        return cidr.trim().parse::<std::net::IpAddr>().ok() == Some(ip);
    };
    let (Ok(net_ip), Ok(prefix)) = (
        net_str.trim().parse::<std::net::IpAddr>(),
        prefix_str.trim().parse::<u32>(),
    ) else {
        return false;
    };
    match (ip, net_ip) {
        (std::net::IpAddr::V4(a), std::net::IpAddr::V4(b)) if prefix <= 32 => {
            let mask = if prefix == 0 {
                0
            } else {
                u32::MAX << (32 - prefix)
            };
            (u32::from(a) & mask) == (u32::from(b) & mask)
        }
        (std::net::IpAddr::V6(a), std::net::IpAddr::V6(b)) if prefix <= 128 => {
            let mask = if prefix == 0 {
                0
            } else {
                u128::MAX << (128 - prefix)
            };
            (u128::from(a) & mask) == (u128::from(b) & mask)
        }
        _ => false,
    }
}

pub(crate) fn routing_mode_uses_user_rules(mode: crate::proxy::RoutingMode) -> bool {
    !matches!(
        mode,
        crate::proxy::RoutingMode::Global
            | crate::proxy::RoutingMode::Direct
            | crate::proxy::RoutingMode::Chain
    )
}

/// 判断一条连接记录是否能被给定的 `RuleMatcher` 命中。
pub(crate) fn connection_matches_rule_matcher(
    c: &ActiveConnectionInfo,
    matcher: &crate::proxy::RuleMatcher,
) -> bool {
    fields_match_rule_matcher(&c.host, &c.destination, &c.process, &c.network, matcher)
}

fn fields_match_rule_matcher(
    host: &str,
    destination: &str,
    process: &str,
    network: &str,
    matcher: &crate::proxy::RuleMatcher,
) -> bool {
    let host = host.trim();
    match matcher {
        crate::proxy::RuleMatcher::Domain(domain) => host.eq_ignore_ascii_case(domain.trim()),
        crate::proxy::RuleMatcher::DomainSuffix(suffix) => {
            let s = suffix.trim().trim_start_matches('.');
            if s.is_empty() || host.is_empty() {
                return false;
            }
            if host.len() == s.len() {
                host.eq_ignore_ascii_case(s)
            } else if host.len() > s.len() {
                let split = host.len() - s.len();
                host.as_bytes()[split - 1] == b'.' && host[split..].eq_ignore_ascii_case(s)
            } else {
                false
            }
        }
        crate::proxy::RuleMatcher::DomainKeyword(kw) => {
            let k = kw.trim();
            !k.is_empty() && contains_ignore_case(host, k)
        }
        crate::proxy::RuleMatcher::IpCidr(cidr) => {
            // 用户手动添加的 IP-CIDR 规则带 `no-resolve` 编译（见 lower.rs），仅当连接无域名或 host 本身就是 IP 字面量时才会命中
            if !host.is_empty() && host.parse::<std::net::IpAddr>().is_err() {
                return false;
            }
            let raw_ip = extract_connection_ip(host, destination);
            raw_ip
                .parse::<std::net::IpAddr>()
                .ok()
                .is_some_and(|ip| ip_in_cidr(ip, cidr))
        }
        crate::proxy::RuleMatcher::ProcessName(proc_name) => {
            process.trim().eq_ignore_ascii_case(proc_name.trim())
        }
        crate::proxy::RuleMatcher::DestinationPort(spec) => {
            let Some(port) = extract_connection_port(destination) else {
                return false;
            };
            let spec = spec.trim();
            if let Some((start_s, end_s)) = spec.split_once('-').or_else(|| spec.split_once(':')) {
                if let (Ok(start), Ok(end)) =
                    (start_s.trim().parse::<u16>(), end_s.trim().parse::<u16>())
                {
                    return port >= start && port <= end;
                }
            }
            spec.parse::<u16>().ok() == Some(port)
        }
        crate::proxy::RuleMatcher::Network(proto) => match proto {
            crate::proxy::NetworkProtocol::Tcp => network.eq_ignore_ascii_case("tcp"),
            crate::proxy::NetworkProtocol::Udp => network.eq_ignore_ascii_case("udp"),
        },
        crate::proxy::RuleMatcher::Quic => {
            network.eq_ignore_ascii_case("udp") && extract_connection_port(destination) == Some(443)
        }
        _ => false,
    }
}

/// 快捷添加规则后，从「最近已断开的未匹配记录」中清理已被该规则覆盖的条目。
pub(crate) fn prune_recent_unmatched_by_rule(
    recent: &mut std::collections::VecDeque<RecentUnmatchedConnection>,
    matcher: &crate::proxy::RuleMatcher,
) {
    recent.retain(|entry| !connection_matches_rule_matcher(&entry.info, matcher));
}

/// 批量按当前生效规则集合清理「最近已断开的未匹配记录」。
pub(crate) fn prune_recent_unmatched_by_rules(
    recent: &mut std::collections::VecDeque<RecentUnmatchedConnection>,
    rules: &[crate::proxy::TrafficRule],
) {
    if rules.is_empty() {
        return;
    }
    recent.retain(|entry| {
        !rules
            .iter()
            .any(|r| connection_matches_rule_matcher(&entry.info, &r.matcher))
    });
}

/// 零堆内存分配的大小写无关子串搜索（针对 ASCII 路径执行零拷贝字节滑动窗口，非 ASCII 自动平滑回退）
fn contains_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    if haystack.len() < needle.len() {
        return false;
    }
    if haystack.is_ascii() && needle.is_ascii() {
        let n_bytes = needle.as_bytes();
        let h_bytes = haystack.as_bytes();
        return h_bytes
            .windows(n_bytes.len())
            .any(|w| w.eq_ignore_ascii_case(n_bytes));
    }
    haystack.to_lowercase().contains(&needle.to_lowercase())
}

/// 智能推导适合 DOMAIN-SUFFIX 的主域名
fn infer_domain_suffix(host: &str) -> String {
    let host = host.trim();
    let parts: Vec<&str> = host.split('.').collect();
    // 纯 IP 地址直接原样返回
    if parts
        .iter()
        .all(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()))
    {
        return host.to_string();
    }
    if parts.len() >= 2 {
        if parts.len() >= 3
            && matches!(
                parts[parts.len() - 2],
                "com" | "edu" | "gov" | "org" | "net"
            )
        {
            format!(
                "{}.{}.{}",
                parts[parts.len() - 3],
                parts[parts.len() - 2],
                parts[parts.len() - 1]
            )
        } else {
            format!("{}.{}", parts[parts.len() - 2], parts[parts.len() - 1])
        }
    } else {
        host.to_string()
    }
}

/// 从形如 "104.21.5.12:443" 或 "[::1]:80" 中提取纯 IP
fn extract_ip_from_dest(dest: &str) -> String {
    let dest = dest.trim();
    if dest.parse::<std::net::IpAddr>().is_ok() {
        return dest.to_string();
    }
    if let Some(rest) = dest.strip_prefix('[') {
        if let Some((ip, _)) = rest.split_once(']') {
            return ip.to_string();
        }
    }
    if let Some(idx) = dest.rfind(':') {
        dest[..idx]
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_string()
    } else {
        dest.to_string()
    }
}

/// 优先从 `destination` 提取真实 IP，若 `destination` 仅含端口（如 VP-Core 未回填 destinationIP 时）
/// 且 `host` 本身是 IP 字面量，则回退提取 `host`。
fn extract_connection_ip(host: &str, dest: &str) -> String {
    let raw = extract_ip_from_dest(dest);
    if raw.parse::<std::net::IpAddr>().is_ok() {
        return raw;
    }
    let host_ip = extract_ip_from_dest(host);
    if host_ip.parse::<std::net::IpAddr>().is_ok() {
        return host_ip;
    }
    raw
}

/// 从 `destination`（支持 "ip:port"、"443" 或 "[::1]:443"）解析目标端口号，排除裸 IPv6 地址误匹配。
fn extract_connection_port(dest: &str) -> Option<u16> {
    let dest = dest.trim();
    if let Ok(port) = dest.parse::<u16>() {
        return Some(port);
    }
    if dest.parse::<std::net::IpAddr>().is_ok() {
        return None;
    }
    if dest.starts_with('[') {
        return dest
            .rsplit_once("]:")
            .and_then(|(_, port_str)| port_str.trim().parse::<u16>().ok());
    }
    dest.rsplit_once(':')
        .and_then(|(_, port_str)| port_str.trim().parse::<u16>().ok())
}

impl VpnApp {
    /// 独立的"活跃连接"标签页（抽屉内全宽展示：Tab + 工具栏 + 概览 + 表格）。
    pub(crate) fn ui_proxy_connections(&mut self, ui: &mut Ui) {
        ui.set_min_width(ui.available_width());
        ui.set_width(ui.available_width());

        // 降级运行时内核进程依然在跑（连接/DNS 数据照常上报），必须与 Running
        // 同等对待，否则界面会把运行中的内核误报成"代理内核未运行"。
        let is_running = self.proxy_status.kernel_serving();
        let mut close_id = None;
        let mut close_all = false;
        let mut close_process_name: Option<String> = None;
        let mut copy_text_payload: Option<String> = None;
        let mut open_quick_rule: Option<(String, String, String, bool)> = None;

        // 零堆内存分配聚合活跃进程数据：直接借用 &str 作为 Key，预分配容量
        let mut process_map: std::collections::HashMap<&str, (u64, u64, usize, usize, usize)> =
            std::collections::HashMap::with_capacity(32);
        let mut direct_conns = 0usize;
        let mut proxy_conns = 0usize;
        let mut direct_bytes = 0u64;
        let mut proxy_bytes = 0u64;

        for c in &self.active_connections {
            let total_traffic = c.download + c.upload;
            let is_direct = c.target.eq_ignore_ascii_case("direct") || c.rule.contains("DIRECT");
            if is_direct {
                direct_conns += 1;
                direct_bytes += total_traffic;
            } else {
                proxy_conns += 1;
                proxy_bytes += total_traffic;
            }

            let proc_trim = c.process.trim();
            let proc_name = if proc_trim.is_empty() || proc_trim == "-" {
                "未知进程"
            } else {
                proc_trim
            };
            let entry = process_map.entry(proc_name).or_insert((0, 0, 0, 0, 0));
            entry.0 += c.upload;
            entry.1 += c.download;
            entry.2 += 1;
            if is_direct {
                entry.3 += 1;
            } else {
                entry.4 += 1;
            }
        }

        let process_count = process_map.len();
        let total_traffic = direct_bytes + proxy_bytes;
        let total_conns = (direct_conns + proxy_conns) as f32;

        // 仅在进程视图才真正物化并排序进程列表，其它 Tab 下跳过无谓的向量创建与排序开销
        let process_list: Vec<(&str, u64, u64, usize, usize, usize)> =
            if self.connections_tab == ConnectionsTab::Processes {
                let mut list: Vec<(&str, u64, u64, usize, usize, usize)> = process_map
                    .into_iter()
                    .map(|(k, v)| (k, v.0, v.1, v.2, v.3, v.4))
                    .collect();
                list.sort_unstable_by_key(|p| std::cmp::Reverse(p.1 + p.2));
                list
            } else {
                Vec::new()
            };

        // 顶部 macOS 风格次级 Tab 切换栏：连接列表 / 连接进程 / DNS 记录
        ui.horizontal(|ui| {
            let conn_str = format!("连接列表 ({})", self.active_connections.len());
            let proc_str = format!("连接进程 ({process_count})");
            let dns_str = format!("DNS 记录 ({})", self.dns_records.len());
            let tabs = [
                (ConnectionsTab::List, Icon::Radar, conn_str.as_str()),
                (ConnectionsTab::Processes, Icon::Cpu, proc_str.as_str()),
                (ConnectionsTab::Dns, Icon::Globe, dns_str.as_str()),
            ];
            macos_segmented_tabs(ui, &mut self.connections_tab, &tabs);
        });

        ui.add_space(8.0);

        if !is_running {
            ui.add_space(20.0);
            card_frame().show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.vertical_centered(|ui| {
                    ui.add_space(40.0);
                    ui.label(
                        RichText::new("代理内核未运行")
                            .strong()
                            .size(theme::TEXT_SUBHEAD)
                            .color(theme::text_primary()),
                    );
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new("启动内核后，此处将实时展示各网络连接的目标地址、所属进程、分流规则及上传下载速率。")
                            .small()
                            .color(theme::muted()),
                    );
                    ui.add_space(40.0);
                });
            });
            return;
        }

        egui::ScrollArea::vertical()
            .id_salt("proxy_connections_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                match self.connections_tab {
            ConnectionsTab::List => {
                const MAX_VISIBLE_CONNS: usize = 150;
                let mut clear_recent_unmatched = false;
                let filter = self.connections_filter.trim().to_string();
                let matches_conn_filter = |c: &ActiveConnectionInfo| -> bool {
                    filter.is_empty()
                        || contains_ignore_case(&c.process, &filter)
                        || contains_ignore_case(&c.host, &filter)
                        || contains_ignore_case(&c.destination, &filter)
                        || contains_ignore_case(&c.rule, &filter)
                };

                let covered_rules =
                    effective_covered_rules(&self.proxy_config, &self.custom_rules_text);
                let filtered: Vec<&ActiveConnectionInfo> = self
                    .active_connections
                    .iter()
                    .filter(|c| {
                        if self.connections_unmatched_only
                            && !connection_is_still_unmatched(c, covered_rules.as_ref())
                        {
                            return false;
                        }
                        matches_conn_filter(c)
                    })
                    .collect();

                let active_unmatched_keys: std::collections::HashSet<(String, String)> = self
                    .active_connections
                    .iter()
                    .filter(|c| connection_is_still_unmatched(c, covered_rules.as_ref()))
                    .map(unmatched_dedup_key)
                    .collect();
                let active_unmatched_count = self
                    .active_connections
                    .iter()
                    .filter(|c| connection_is_still_unmatched(c, covered_rules.as_ref()))
                    .count();
                let recent_unmatched_all: Vec<&RecentUnmatchedConnection> = self
                    .recent_unmatched_connections
                    .iter()
                    .filter(|r| {
                        !active_unmatched_keys.contains(&unmatched_dedup_key(&r.info))
                            && !covered_rules.iter().any(|rule| {
                                connection_matches_rule_matcher(&r.info, &rule.matcher)
                            })
                    })
                    .collect();
                let recent_unmatched_total = recent_unmatched_all.len();
                let filtered_recent_unmatched: Vec<&RecentUnmatchedConnection> = if self.connections_unmatched_only {
                    recent_unmatched_all
                        .into_iter()
                        .filter(|r| matches_conn_filter(&r.info))
                        .collect()
                } else {
                    Vec::new()
                };
                let unmatched_count = active_unmatched_count + recent_unmatched_total;

                // 1. 工具栏：筛选 + 统计 + 批量断开（两端对齐充实 100% 宽度）
                ui.horizontal_wrapped(|ui| {
                    ui.label("筛选");
                    let conn_filter_field = ui.add(
                        egui::TextEdit::singleline(&mut self.connections_filter)
                            .hint_text("按进程、域名或 IP 过滤")
                            .desired_width(theme::INPUT_W_MD),
                    );
                    crate::gui::widgets::note_text_field(ui, &conn_filter_field);
                    if !self.connections_filter.is_empty() && ui.button("清空").clicked() {
                        self.connections_filter.clear();
                    }

                    // 显式高辨识度实体筛选按钮：具备清晰边框、背景、点击状态与手型光标，杜绝纯文本标签认知模糊
                    let (btn_text, btn_fill, btn_stroke, text_color, hint_text) = if self.connections_unmatched_only {
                        (
                            format!("⚡ 仅看未匹配规则 ({unmatched_count}) ✕"),
                            theme::warning().gamma_multiply(0.20),
                            Stroke::new(1.0, theme::warning()),
                            theme::warning(),
                            format!("当前已开启筛选：展示活跃 ({active_unmatched_count}) 与最近已断开 ({recent_unmatched_total}) 的 MATCH/FINAL 连接。\n点击可取消筛选，恢复查看全部连接。"),
                        )
                    } else if unmatched_count > 0 {
                        (
                            format!("⚠️ 筛选未匹配规则 ({unmatched_count})"),
                            theme::warning_bg(),
                            Stroke::new(1.0, theme::warning().gamma_multiply(0.65)),
                            theme::warning(),
                            format!("点击开启筛选：展示走 MATCH/FINAL 兜底的连接（当前活跃 {active_unmatched_count} 条 + 最近已断开 {recent_unmatched_total} 条），方便事后点「➕ 规则」补充规则。"),
                        )
                    } else {
                        (
                            "✓ 未匹配规则 (0)".to_string(),
                            theme::panel_hover(),
                            Stroke::new(1.0, theme::border_subtle()),
                            theme::muted(),
                            "当前活跃及最近已断开的连接均已命中专属规则，没有走 MATCH/FINAL 兜底的记录。".to_string(),
                        )
                    };

                    let filter_btn = egui::Button::new(
                        RichText::new(btn_text)
                            .small()
                            .strong()
                            .color(text_color),
                    )
                    .fill(btn_fill)
                    .stroke(btn_stroke)
                    .corner_radius(CornerRadius::same(6));

                    let btn_resp = ui.add_enabled(unmatched_count > 0 || self.connections_unmatched_only, filter_btn);
                    if btn_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(hint_text)
                        .clicked()
                    {
                        self.connections_unmatched_only = !self.connections_unmatched_only;
                    }

                    if self.connections_unmatched_only
                        && recent_unmatched_total > 0
                        && ui
                            .small_button("清空已断开记录")
                            .on_hover_text("清除已断开的历史未匹配记录，仅保留当前仍活跃的连接")
                            .clicked()
                    {
                        clear_recent_unmatched = true;
                    }

                    ui.separator();
                    let total_count = self.active_connections.len();
                    let filtered_count = filtered.len();
                    let count_text = if self.connections_unmatched_only {
                        format!(
                            "未匹配: {} 条 (活跃 {} + 已断开 {})",
                            filtered_count + filtered_recent_unmatched.len(),
                            filtered_count,
                            filtered_recent_unmatched.len()
                        )
                    } else if !filter.is_empty() {
                        format!("活跃连接: {filtered_count} / {total_count} 条 (已筛选)")
                    } else {
                        format!("活跃连接: {total_count} 条")
                    };
                    ui.label(RichText::new(count_text).small().color(theme::text_secondary()));

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!self.active_connections.is_empty(), danger_btn("断开全部连接"))
                            .on_hover_text("向内核发送指令关闭所有活动的网络连接")
                            .clicked()
                        {
                            close_all = true;
                        }
                    });
                });

                ui.add_space(8.0);

                // 2. 分流流向概览
                if total_conns > 0.0 {
                    Frame::NONE
                        .fill(theme::panel())
                        .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
                        .inner_margin(Margin::symmetric(
                            theme::PAD_TOOLBAR_X,
                            theme::PAD_TOOLBAR_Y,
                        ))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    icon_label(ui, Icon::Radar, 13.0, theme::accent());
                                    ui.label(RichText::new("分流流向监控").small().strong().color(theme::text_primary()));
                                });
                                ui.add_space(4.0);

                                let segments = [
                                    ("代理分流 (Proxy)", proxy_conns as f32, theme::accent()),
                                    ("国内直连 (Direct)", direct_conns as f32, theme::border()),
                                ];
                                crate::gui::widgets::render_distribution_bar(ui, &segments, total_conns, 8.0);
                                ui.add_space(4.0);

                                ui.horizontal(|ui| {
                                    ui.label(
                                        RichText::new(format!(
                                            "代理: {} 连 ({})",
                                            proxy_conns,
                                            format_bytes(proxy_bytes)
                                        ))
                                        .small()
                                        .color(theme::accent_strong()),
                                    );
                                    ui.separator();
                                    ui.label(
                                        RichText::new(format!(
                                            "直连: {} 连 ({})",
                                            direct_conns,
                                            format_bytes(direct_bytes)
                                        ))
                                        .small()
                                        .color(theme::text_secondary()),
                                    );
                                });
                            });
                        });
                    ui.add_space(8.0);
                }

                // 3. 连接列表表格
                let has_rows = !filtered.is_empty()
                    || (self.connections_unmatched_only && !filtered_recent_unmatched.is_empty());
                if !has_rows {
                    ui.add_space(16.0);
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(32.0);
                            if self.active_connections.is_empty() {
                                ui.label(
                                    RichText::new("当前暂无活动的网络连接")
                                        .strong()
                                        .size(theme::TEXT_SUBHEAD)
                                        .color(theme::text_secondary()),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("当有网络请求经由内核转发时，此处将实时呈现连接明细")
                                        .small()
                                        .color(theme::muted()),
                                );
                            } else if self.connections_unmatched_only {
                                ui.label(
                                    RichText::new("🎉 太棒了！当前没有未匹配规则的连接")
                                        .strong()
                                        .size(theme::TEXT_SUBHEAD)
                                        .color(theme::success()),
                                );
                                ui.add_space(6.0);
                                ui.label(
                                    RichText::new("所有活跃网络连接均已精准命中专属分流规则")
                                        .small()
                                        .color(theme::muted()),
                                );
                                ui.add_space(10.0);
                                if ui.button("恢复查看全部连接").clicked() {
                                    self.connections_unmatched_only = false;
                                }
                            } else {
                                ui.label(
                                    RichText::new("没有匹配筛选条件的网络连接")
                                        .strong()
                                        .size(theme::TEXT_SUBHEAD)
                                        .color(theme::text_secondary()),
                                );
                                ui.add_space(6.0);
                                if ui.button("清空筛选条件").clicked() {
                                    self.connections_filter.clear();
                                    self.connections_unmatched_only = false;
                                }
                            }
                            ui.add_space(32.0);
                        });
                    });
                } else {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let total_rows = filtered.len() + filtered_recent_unmatched.len();
                        let grid_w = ui.available_width();
                        let proc_w = (grid_w * 0.16).clamp(100.0, 180.0);
                        let rule_w = (grid_w * 0.14).clamp(80.0, 150.0);
                        let other_cols_w = 44.0 + proc_w + rule_w + 80.0 + 85.0 + 110.0 + (6.0 * 12.0);
                        let dest_w = (grid_w - other_cols_w).max(200.0);

                        egui::ScrollArea::horizontal()
                            .id_salt("active_connections_hscroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(grid_w);
                                egui::Grid::new("active_connections_grid")
                                    .striped(true)
                                    .min_col_width(44.0)
                                    .spacing([12.0, 7.0])
                                    .show(ui, |ui| {
                                        header_cell(ui, "网络");
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(proc_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(proc_w);
                                                ui.set_max_width(proc_w);
                                                header_cell(ui, "进程");
                                            },
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(dest_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(dest_w);
                                                ui.set_max_width(dest_w);
                                                header_cell(ui, "目标地址");
                                            },
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(rule_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(rule_w);
                                                ui.set_max_width(rule_w);
                                                header_cell(ui, "分流规则");
                                            },
                                        );
                                        header_cell(ui, "上传流量");
                                        header_cell(ui, "下载流量");
                                        header_cell(ui, "操作");
                                        ui.end_row();

                                        let mut all_rows: Vec<(&ActiveConnectionInfo, Option<&str>)> =
                                            Vec::with_capacity(
                                                filtered.len() + filtered_recent_unmatched.len(),
                                            );
                                        for c in &filtered {
                                            all_rows.push((*c, None));
                                        }
                                        for recent in &filtered_recent_unmatched {
                                            all_rows.push((&recent.info, Some(recent.last_seen.as_str())));
                                        }
                                        let displayed_conns = if all_rows.len() > MAX_VISIBLE_CONNS {
                                            &all_rows[..MAX_VISIBLE_CONNS]
                                        } else {
                                            &all_rows[..]
                                        };

                                        for (c, closed_at) in displayed_conns {
                                            // 1. 网络协议微晶徽标 (零堆分配静态映射)
                                            let (net_label, net_fill, net_color) = if c.network.eq_ignore_ascii_case("tcp") {
                                                ("TCP", theme::accent_bg(), theme::accent_strong())
                                            } else if c.network.eq_ignore_ascii_case("udp") {
                                                ("UDP", theme::panel_hover(), theme::text_secondary())
                                            } else {
                                                (c.network.as_str(), theme::sidebar(), theme::muted())
                                            };
                                            Frame::NONE
                                                .fill(net_fill)
                                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                .inner_margin(Margin::symmetric(
                                                    theme::PAD_PILL_X,
                                                    theme::PAD_PILL_Y,
                                                ))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new(net_label).small().strong().color(net_color));
                                                });

                                            // 2. 进程胶囊
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(proc_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(proc_w);
                                                    ui.set_max_width(proc_w);
                                                    Frame::NONE
                                                        .fill(theme::sidebar())
                                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                        .inner_margin(Margin::symmetric(
                                                            theme::PAD_PILL_X,
                                                            theme::PAD_PILL_Y,
                                                        ))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                icon_label(ui, Icon::Terminal, 10.0, theme::muted());
                                                                ui.add(egui::Label::new(RichText::new(&c.process).strong().small().color(theme::text_primary())).truncate());
                                                            });
                                                        });
                                                },
                                            );

                                            // 3. 目标地址（长域名自适应展开，悬浮查看完整地址与目标 IP）
                                            let full_target = if !c.host.is_empty() {
                                                format!("{} ({})", c.host, c.destination)
                                            } else {
                                                c.destination.clone()
                                            };
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(dest_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(dest_w);
                                                    ui.set_max_width(dest_w);
                                                    let small_font = egui::TextStyle::Small.resolve(ui.style());
                                                    let shown_target = crate::gui::widgets::ellipsize(
                                                        ui,
                                                        &full_target,
                                                        dest_w,
                                                        small_font,
                                                    );
                                                    let target_resp = ui.add(
                                                        egui::Label::new(
                                                            RichText::new(shown_target).small().color(theme::text_primary()),
                                                        ),
                                                    );
                                                    if target_resp.hovered() {
                                                        let hover_text = if !c.host.is_empty() {
                                                            format!("主机: {}\n目标: {}", c.host, c.destination)
                                                        } else {
                                                            format!("目标: {}", c.destination)
                                                        };
                                                        target_resp.on_hover_text(hover_text);
                                                    }
                                                },
                                            );

                                            // 4. 分流规则微标 (零堆分配引用与惰性气泡提示)
                                            let is_kernel_unmatched = is_unmatched_rule(&c.rule);
                                            let is_unmatched = connection_is_still_unmatched(c, covered_rules.as_ref());
                                            let is_direct = c.target.eq_ignore_ascii_case("direct") || c.rule.contains("DIRECT");
                                            let (rule_fill, rule_color) = if is_unmatched {
                                                (theme::warning().gamma_multiply(0.18), theme::warning())
                                            } else if is_direct {
                                                (theme::panel_hover(), theme::text_secondary())
                                            } else {
                                                (theme::accent_bg(), theme::accent_strong())
                                            };
                                            let rule_label: &str = if is_unmatched {
                                                "⚠️ 兜底 (MATCH)"
                                            } else if is_kernel_unmatched {
                                                "✓ 已加规则"
                                            } else {
                                                c.rule.as_str()
                                            };
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(rule_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(rule_w);
                                                    ui.set_max_width(rule_w);
                                                    Frame::NONE
                                                        .fill(rule_fill)
                                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                        .inner_margin(Margin::symmetric(
                                                            theme::PAD_PILL_X,
                                                            theme::PAD_PILL_Y,
                                                        ))
                                                        .show(ui, |ui| {
                                                            let rule_resp = ui.add(egui::Label::new(RichText::new(rule_label).small().strong().color(rule_color)).truncate());
                                                            if rule_resp.hovered() {
                                                                if is_unmatched {
                                                                    rule_resp.on_hover_text("该连接未命中任何专属分流规则，当前由默认兜底规则 (MATCH) 接管。可点击右侧「➕ 规则」为其添加专属分流规则。");
                                                                } else if is_kernel_unmatched {
                                                                    rule_resp.on_hover_text(format!("已添加覆盖规则（等待旧连接重连后生效）\n原规则: {}\n派发目标: {}", c.rule, c.target));
                                                                } else {
                                                                    rule_resp.on_hover_text(format!("命中分流规则: {}\n派发目标: {}", c.rule, c.target));
                                                                }
                                                            }
                                                        });
                                                },
                                            );

                                            // 5. 上传
                                            ui.label(
                                                RichText::new(format!("↑ {}", format_bytes(c.upload)))
                                                    .small()
                                                    .color(theme::text_secondary()),
                                            );

                                            // 6. 下载
                                            ui.label(
                                                RichText::new(format!("↓ {}", format_bytes(c.download)))
                                                    .small()
                                                    .strong()
                                                    .color(theme::accent_strong()),
                                            );

                                            // 7. 操作
                                            ui.horizontal(|ui| {
                                                if is_unmatched
                                                    && ui
                                                        .small_button("➕ 规则")
                                                        .on_hover_text("为此目标地址或进程快捷添加分流规则并热重载生效")
                                                        .clicked()
                                                {
                                                    open_quick_rule = Some((
                                                        c.host.clone(),
                                                        c.destination.clone(),
                                                        c.process.clone(),
                                                        is_direct,
                                                    ));
                                                }
                                                if let Some(ended_time) = closed_at {
                                                    ui.label(
                                                        RichText::new(format!("已断开 {ended_time}"))
                                                            .small()
                                                            .color(theme::muted()),
                                                    )
                                                    .on_hover_text("该连接已断开结束，这里保留记录方便你事后补充规则");
                                                } else if ui
                                                    .add(danger_btn("断开"))
                                                    .on_hover_text("断开此连接")
                                                    .clicked()
                                                {
                                                    close_id = Some(c.id.clone());
                                                }
                                            });
                                            ui.end_row();
                                        }
                                    });
                            });
                        if total_rows > MAX_VISIBLE_CONNS {
                            ui.add_space(6.0);
                            ui.horizontal(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "💡 为保证 60 FPS 丝滑渲染，当前优先展示前 {MAX_VISIBLE_CONNS} 条连接（共 {total_rows} 条）。可使用上方搜索框过滤精确定位。"
                                    ))
                                    .small()
                                    .color(theme::muted()),
                                );
                            });
                        }
                    });
                }
                if clear_recent_unmatched {
                    self.recent_unmatched_connections.clear();
                }
            }
            ConnectionsTab::Processes => {
                // 1. 工具栏
                ui.horizontal_wrapped(|ui| {
                    ui.label("筛选进程");
                    let proc_filter_field = ui.add(
                        egui::TextEdit::singleline(&mut self.connections_process_filter)
                            .hint_text("按进程名过滤")
                            .desired_width(theme::INPUT_W_MD),
                    );
                    crate::gui::widgets::note_text_field(ui, &proc_filter_field);
                    if !self.connections_process_filter.is_empty() && ui.button("清空").clicked() {
                        self.connections_process_filter.clear();
                    }
                    ui.separator();
                    ui.label(format!("当前活跃进程: {} 个", process_list.len()));
                    ui.separator();
                    ui.label(RichText::new(format!("进程产生总流量: {}", format_bytes(total_traffic))).small().color(theme::muted()));
                });

                ui.add_space(8.0);

                // 2. Top 进程矩阵卡片
                let top_matrix: Vec<(&str, u64, usize)> = process_list
                    .iter()
                    .map(|p| (p.0, p.1 + p.2, p.3))
                    .collect();
                if !top_matrix.is_empty() {
                    Frame::NONE
                        .fill(theme::panel())
                        .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
                        .inner_margin(Margin::symmetric(
                            theme::PAD_TOOLBAR_X,
                            theme::PAD_TOOLBAR_Y,
                        ))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    icon_label(ui, Icon::Cpu, 13.0, theme::accent());
                                    ui.label(RichText::new("Top 进程流量与带宽占比").small().strong().color(theme::text_primary()));
                                });
                                ui.add_space(4.0);
                                crate::gui::widgets::render_top_processes_card(ui, &top_matrix, total_traffic);
                            });
                        });
                    ui.add_space(8.0);
                }

                // 3. 进程详细聚合表
                let p_filter = self.connections_process_filter.trim();
                let filtered_procs: Vec<&(&str, u64, u64, usize, usize, usize)> = process_list
                    .iter()
                    .filter(|p| p_filter.is_empty() || contains_ignore_case(p.0, p_filter))
                    .collect();

                if filtered_procs.is_empty() {
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(20.0);
                            ui.label(RichText::new("当前暂无进程产生网络连接").color(theme::muted()));
                            ui.add_space(20.0);
                        });
                    });
                } else {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let p_grid_w = ui.available_width();
                        let p_other_w = 85.0 + 110.0 + 85.0 + 85.0 + 90.0 + 75.0 + (6.0 * 14.0);
                        let p_name_w = (p_grid_w - p_other_w).max(160.0);

                        egui::ScrollArea::horizontal()
                            .id_salt("process_connections_hscroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(p_grid_w);
                                egui::Grid::new("process_connections_grid")
                                    .striped(true)
                                    .min_col_width(70.0)
                                    .spacing([14.0, 8.0])
                                    .show(ui, |ui| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(p_name_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(p_name_w);
                                                ui.set_max_width(p_name_w);
                                                header_cell(ui, "进程");
                                            },
                                        );
                                        header_cell(ui, "活跃连接数");
                                        header_cell(ui, "分流分布");
                                        header_cell(ui, "上行流量");
                                        header_cell(ui, "下行流量");
                                        header_cell(ui, "总流量");
                                        header_cell(ui, "操作");
                                        ui.end_row();

                                        for p in filtered_procs {
                                            let proc_name = &p.0;
                                            let upload = p.1;
                                            let download = p.2;
                                            let conn_count = p.3;
                                            let dir_count = p.4;
                                            let prx_count = p.5;
                                            let proc_traffic = upload + download;

                                            // 1. 进程名称（自适应展开，超出智能截断）
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(p_name_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(p_name_w);
                                                    ui.set_max_width(p_name_w);
                                                    Frame::NONE
                                                        .fill(theme::sidebar())
                                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                        .inner_margin(Margin::symmetric(8, 4))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                icon_label(ui, Icon::Terminal, 11.0, theme::accent());
                                                                ui.add(egui::Label::new(RichText::new(*proc_name).strong().color(theme::text_primary())).truncate());
                                                            });
                                                        });
                                                },
                                            );

                                            // 2. 活跃连接数
                                            ui.label(RichText::new(format!("{conn_count} 条")).strong().color(theme::text_primary()));

                                            // 3. 分流分布
                                            ui.horizontal(|ui| {
                                                if prx_count > 0 {
                                                    ui.label(RichText::new(format!("代理:{prx_count}")).small().color(theme::accent_strong()));
                                                }
                                                if dir_count > 0 {
                                                    ui.label(RichText::new(format!("直连:{dir_count}")).small().color(theme::text_secondary()));
                                                }
                                            });

                                            // 4. 上行
                                            ui.label(RichText::new(format!("↑ {}", format_bytes(upload))).small().color(theme::text_secondary()));

                                            // 5. 下行
                                            ui.label(RichText::new(format!("↓ {}", format_bytes(download))).small().strong().color(theme::accent_strong()));

                                            // 6. 总流量
                                            ui.label(RichText::new(format_bytes(proc_traffic)).strong().color(theme::text_primary()));

                                            // 7. 操作：关闭该进程的所有连接
                                            if ui
                                                .add(danger_btn("断开全部"))
                                                .on_hover_text(format!("关闭进程 {proc_name} 的全部活动连接"))
                                                .clicked()
                                            {
                                                close_process_name = Some(proc_name.to_string());
                                            }
                                            ui.end_row();
                                        }
                                    });
                            });
                    });
                }
            }
            ConnectionsTab::Dns => {
                let covered_rules =
                    effective_covered_rules(&self.proxy_config, &self.custom_rules_text);
                // 统计各分流目标分组数量，便于排查某一个分组的 DNS 记录
                let mut dns_group_counts: Vec<(String, usize)> = Vec::new();
                for r in &self.dns_records {
                    let grp = if r.target.trim().is_empty() {
                        "未分组".to_string()
                    } else {
                        r.target.clone()
                    };
                    if let Some(entry) = dns_group_counts.iter_mut().find(|(g, _)| g == &grp) {
                        entry.1 += 1;
                    } else {
                        dns_group_counts.push((grp, 1));
                    }
                }
                dns_group_counts.sort_by_key(|a| std::cmp::Reverse(a.1));

                // 1. 工具栏：筛选 + 分组排查 + 清空
                ui.horizontal_wrapped(|ui| {
                    ui.label("筛选记录");
                    let dns_filter_field = ui.add(
                        egui::TextEdit::singleline(&mut self.connections_dns_filter)
                            .hint_text("按域名、解析 IP、规则或进程过滤")
                            .desired_width(theme::INPUT_W_MD),
                    );
                    crate::gui::widgets::note_text_field(ui, &dns_filter_field);
                    if !self.connections_dns_filter.is_empty() && ui.button("清空").clicked() {
                        self.connections_dns_filter.clear();
                    }
                    ui.separator();
                    ui.label("分流分组:");
                    let group_label = match self.connections_dns_group_filter.as_str() {
                        "all" => format!("全部 ({})", self.dns_records.len()),
                        "MATCH" => "兜底 MATCH".to_string(),
                        other => other.to_string(),
                    };
                    egui::ComboBox::from_id_salt("dns_group_filter_combo")
                        .width(theme::INPUT_W_SM)
                        .selected_text(group_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.connections_dns_group_filter,
                                "all".to_string(),
                                format!("全部 ({})", self.dns_records.len()),
                            );
                            ui.selectable_value(
                                &mut self.connections_dns_group_filter,
                                "MATCH".to_string(),
                                "兜底 MATCH/FINAL",
                            );
                            for (grp, cnt) in &dns_group_counts {
                                ui.selectable_value(
                                    &mut self.connections_dns_group_filter,
                                    grp.clone(),
                                    format!("{grp} ({cnt})"),
                                );
                            }
                        });
                    if self.connections_dns_group_filter != "all"
                        && ui.small_button("重置分组").clicked()
                    {
                        self.connections_dns_group_filter = "all".to_string();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button("清空全部记录").clicked() {
                            self.dns_records.clear();
                            self.connections_dns_group_filter = "all".to_string();
                        }
                    });
                });

                ui.add_space(8.0);

                // 2. DNS 运行配置摘要
                Frame::NONE
                    .fill(theme::panel())
                    .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
                    .corner_radius(CornerRadius::same(10))
                    .inner_margin(Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            icon_label(ui, Icon::Globe, 14.0, theme::accent());
                            ui.label(RichText::new("DNS 架构状态:").strong().color(theme::text_primary()));
                            let (mode_str, mode_color) = match self.proxy_config.dns.enhanced_mode {
                                DnsEnhancedMode::FakeIp => ("Fake-IP (秒级并发映射)", theme::accent_strong()),
                                DnsEnhancedMode::RedirHost => ("Redir-Host (真实解析直通)", theme::accent()),
                            };
                            ui.label(RichText::new(mode_str).strong().color(mode_color));
                            ui.separator();
                            let ns = self.proxy_config.dns.nameservers.first().map(|s| s.as_str()).unwrap_or("doh.pub");
                            ui.label(RichText::new(format!("主上游: {ns}")).small().color(theme::muted()));
                        });
                    });

                ui.add_space(8.0);

                // 3. DNS 记录表格
                let d_filter = self.connections_dns_filter.trim();
                let g_filter = self.connections_dns_group_filter.as_str();
                let mut clicked_group_filter: Option<String> = None;
                let filtered_dns: Vec<&DnsRecord> = self
                    .dns_records
                    .iter()
                    .filter(|r| {
                        let group_match = match g_filter {
                            "all" | "" => true,
                            "MATCH" => dns_record_is_unmatched(r, covered_rules.as_ref()),
                            other => {
                                let tgt = if r.target.trim().is_empty() {
                                    "未分组"
                                } else {
                                    r.target.as_str()
                                };
                                tgt.eq_ignore_ascii_case(other)
                            }
                        };
                        group_match
                            && (d_filter.is_empty()
                                || contains_ignore_case(&r.host, d_filter)
                                || contains_ignore_case(&r.ip, d_filter)
                                || contains_ignore_case(&r.process, d_filter)
                                || contains_ignore_case(&r.rule, d_filter)
                                || contains_ignore_case(&r.target, d_filter))
                    })
                    .collect();

                if filtered_dns.is_empty() {
                    card_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.vertical_centered(|ui| {
                            ui.add_space(20.0);
                            ui.label(
                                RichText::new(if self.dns_records.is_empty() {
                                    "暂无实时 DNS 记录（发起网页浏览或网络请求时将在此自动捕获）"
                                } else {
                                    "没有匹配筛选条件的 DNS 记录"
                                })
                                .color(theme::muted()),
                            );
                            ui.add_space(20.0);
                        });
                    });
                } else {
                    panel_frame().show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let dns_grid_w = ui.available_width();
                        let dns_proc_w = (dns_grid_w * 0.14).clamp(100.0, 160.0);
                        let dns_rule_w = (dns_grid_w * 0.12).clamp(70.0, 120.0);
                        let dns_other_w = 75.0 + dns_proc_w + 44.0 + dns_rule_w + 50.0 + (6.0 * 12.0);
                        let dns_remaining = (dns_grid_w - dns_other_w).max(320.0);
                        let dns_host_w = (dns_remaining * 0.55).max(170.0);
                        let dns_ip_w = (dns_remaining * 0.45).max(140.0);

                        egui::ScrollArea::horizontal()
                            .id_salt("dns_records_hscroll")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.set_min_width(dns_grid_w);
                                egui::Grid::new("dns_records_grid")
                                    .striped(true)
                                    .min_col_width(44.0)
                                    .spacing([12.0, 7.0])
                                    .show(ui, |ui| {
                                        header_cell(ui, "时间");
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(dns_host_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(dns_host_w);
                                                ui.set_max_width(dns_host_w);
                                                header_cell(ui, "查询域名");
                                            },
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(dns_ip_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(dns_ip_w);
                                                ui.set_max_width(dns_ip_w);
                                                header_cell(ui, "解析目标 IP");
                                            },
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(dns_proc_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(dns_proc_w);
                                                ui.set_max_width(dns_proc_w);
                                                header_cell(ui, "发起进程");
                                            },
                                        );
                                        header_cell(ui, "网络");
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(dns_rule_w, 20.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.set_min_width(dns_rule_w);
                                                ui.set_max_width(dns_rule_w);
                                                header_cell(ui, "分流动作");
                                            },
                                        );
                                        header_cell(ui, "操作");
                                        ui.end_row();

                                        for r in filtered_dns {
                                            // 1. 时间
                                            ui.label(RichText::new(&r.time_str).small().monospace().color(theme::muted()));

                                            // 2. 域名（自适应铺满展开）
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(dns_host_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(dns_host_w);
                                                    ui.set_max_width(dns_host_w);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&r.host).strong().small().color(theme::text_primary()),
                                                        )
                                                        .truncate(),
                                                    );
                                                },
                                            );

                                            // 3. 解析目标 IP（自适应铺满展开）
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(dns_ip_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(dns_ip_w);
                                                    ui.set_max_width(dns_ip_w);
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&r.ip).small().monospace().color(theme::text_secondary()),
                                                        )
                                                        .truncate(),
                                                    );
                                                },
                                            );

                                            // 4. 发起进程
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(dns_proc_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(dns_proc_w);
                                                    ui.set_max_width(dns_proc_w);
                                                    Frame::NONE
                                                        .fill(theme::sidebar())
                                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                        .inner_margin(Margin::symmetric(
                                                            theme::PAD_PILL_X,
                                                            theme::PAD_PILL_Y,
                                                        ))
                                                        .show(ui, |ui| {
                                                            ui.horizontal(|ui| {
                                                                icon_label(ui, Icon::Terminal, 9.0, theme::muted());
                                                                ui.add(egui::Label::new(RichText::new(&r.process).small().color(theme::text_primary())).truncate());
                                                            });
                                                        });
                                                },
                                            );

                                            // 5. 协议
                                            let (net_fill, net_color) = if r.network == "UDP" {
                                                (theme::panel_hover(), theme::text_secondary())
                                            } else {
                                                (theme::accent_bg(), theme::accent_strong())
                                            };
                                            Frame::NONE
                                                .fill(net_fill)
                                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                                .inner_margin(Margin::symmetric(
                                                    theme::PAD_PILL_X,
                                                    theme::PAD_PILL_Y,
                                                ))
                                                .show(ui, |ui| {
                                                    ui.label(RichText::new(&r.network).small().strong().color(net_color));
                                                });

                                            // 6. 分流动作（同时展示出站分组 + 命中规则，点击可直筛该分组）
                                            let is_kernel_unmatched = is_unmatched_rule(&r.rule);
                                            let dns_unmatched =
                                                dns_record_is_unmatched(r, covered_rules.as_ref());
                                            let is_direct = r.target.eq_ignore_ascii_case("direct")
                                                || r.rule.contains("DIRECT");
                                            let (rule_fill, rule_color) = if dns_unmatched {
                                                (
                                                    theme::warning().gamma_multiply(0.18),
                                                    theme::warning(),
                                                )
                                            } else if is_direct {
                                                (theme::panel_hover(), theme::text_secondary())
                                            } else {
                                                (theme::accent_bg(), theme::accent_strong())
                                            };
                                            let action_label = if is_kernel_unmatched && !dns_unmatched {
                                                "✓ 已加规则".to_string()
                                            } else if r.target.trim().is_empty() {
                                                r.rule.clone()
                                            } else {
                                                format!("{} · {}", r.target, r.rule)
                                            };
                                            let target_group = if r.target.trim().is_empty() {
                                                "未分组".to_string()
                                            } else {
                                                r.target.clone()
                                            };
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(dns_rule_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_min_width(dns_rule_w);
                                                    ui.set_max_width(dns_rule_w);
                                                    let small_font = egui::TextStyle::Small.resolve(ui.style());
                                                    let shown_action = crate::gui::widgets::ellipsize(
                                                        ui,
                                                        &action_label,
                                                        (dns_rule_w - 14.0).max(36.0),
                                                        small_font,
                                                    );
                                                    let badge_resp = ui
                                                        .add(
                                                            egui::Button::new(
                                                                RichText::new(shown_action)
                                                                    .small()
                                                                    .strong()
                                                                    .color(rule_color),
                                                            )
                                                            .fill(rule_fill)
                                                            .stroke(Stroke::NONE)
                                                            .corner_radius(CornerRadius::same(6)),
                                                        )
                                                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                                                        .on_hover_text(format!(
                                                            "出站分组: {}\n命中规则: {}\n点击只看此分组",
                                                            target_group, r.rule
                                                        ));
                                                    if badge_resp.clicked() {
                                                        clicked_group_filter = Some(target_group);
                                                    }
                                                },
                                            );

                                            // 7. 操作与复制
                                            ui.horizontal(|ui| {
                                                if dns_unmatched
                                                    && ui
                                                        .small_button("➕ 规则")
                                                        .on_hover_text("为此解析域名快捷添加分流规则并热重载生效")
                                                        .clicked()
                                                {
                                                    open_quick_rule = Some((
                                                        r.host.clone(),
                                                        r.ip.clone(),
                                                        r.process.clone(),
                                                        is_direct,
                                                    ));
                                                }
                                                if ui.small_button("复制域名").clicked() {
                                                    copy_text_payload = Some(r.host.clone());
                                                }
                                                if ui.small_button("复制IP").clicked() {
                                                    copy_text_payload = Some(r.ip.clone());
                                                }
                                            });
                                            ui.end_row();
                                        }
                                    });
                            });
                    });
                }
                if let Some(grp) = clicked_group_filter {
                    self.connections_dns_group_filter = grp;
                }
            }
        }
        ui.add_space(16.0);
    });

        if let Some(id) = close_id {
            self.close_connection(id);
        } else if close_all {
            self.close_all_connections();
        } else if let Some(proc_name) = close_process_name {
            let ids_to_close: Vec<String> = self
                .active_connections
                .iter()
                .filter(|c| c.process == proc_name)
                .map(|c| c.id.clone())
                .collect();
            for id in ids_to_close {
                self.close_connection(id);
            }
        }

        if let Some(text) = copy_text_payload {
            ui.ctx().copy_text(text);
            self.status = "已复制到剪贴板".into();
        }

        if let Some((host, dest, proc, direct)) = open_quick_rule {
            let raw_ip = extract_connection_ip(&host, &dest);
            let valid_ip = raw_ip.parse::<std::net::IpAddr>().is_ok();
            let host_is_ip = !host.trim().is_empty()
                && extract_ip_from_dest(&host)
                    .parse::<std::net::IpAddr>()
                    .is_ok();
            let (rule_type, payload) = if !host.is_empty() && !host_is_ip {
                (QuickRuleType::DomainSuffix, infer_domain_suffix(&host))
            } else if valid_ip {
                (QuickRuleType::IpCidr, format!("{raw_ip}/32"))
            } else {
                (QuickRuleType::ProcessName, proc.clone())
            };
            let action = if direct {
                crate::proxy::RuleAction::Proxy
            } else {
                crate::proxy::RuleAction::Direct
            };
            self.quick_rule_modal = Some(QuickRuleModalState {
                rule_type,
                host,
                ip: if valid_ip { raw_ip } else { String::new() },
                process: proc,
                payload,
                action,
            });
        }
    }

    /// 快捷添加分流规则对话框
    pub(crate) fn ui_quick_rule_modal(&mut self, ctx: &egui::Context) {
        let Some(mut state) = self.quick_rule_modal.clone() else {
            return;
        };

        let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let screen = ctx.viewport_rect();
        if is_minimized || screen.width() < 80.0 || screen.height() < 80.0 {
            return;
        }

        let mut close_modal = false;
        let mut save_rule = false;
        let mut is_open = true;

        // 监听 Escape 键快速关闭当前弹窗
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            close_modal = true;
        }

        // 半透明遮罩置 Foreground 顶层，弹窗本体在 Tooltip 层，避免最小化恢复后同层遮挡卡死
        let backdrop_id = egui::Id::new("quick_rule_modal_backdrop");
        egui::Area::new(backdrop_id)
            .fixed_pos(screen.min)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_width(screen.width());
                ui.set_height(screen.height());
                ui.painter()
                    .rect_filled(screen, 0.0, Color32::from_black_alpha(110));
                if ui
                    .interact(screen, backdrop_id.with("click"), egui::Sense::click())
                    .clicked()
                {
                    close_modal = true;
                }
            });
        ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, backdrop_id));

        egui::Window::new("➕ 快捷添加分流规则")
            .id(egui::Id::new("quick_rule_modal_window"))
            .order(egui::Order::Tooltip)
            .collapsible(false)
            .resizable(false)
            .default_width(theme::MODAL_W_SM)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut is_open)
            .show(ctx, |ui| {
                ui.set_width(theme::MODAL_W_SM);
                Frame::NONE
                    .fill(theme::panel())
                    .stroke(Stroke::new(1.0, theme::border_subtle()))
                    .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
                    .inner_margin(Margin::same(theme::PAD_MODAL))
                    .show(ui, |ui| {
                        ui.vertical(|ui| {
                            ui.label(
                                RichText::new("为当前目标地址或活动进程快速生成分流规则，保存后内核将立即热重载生效：")
                                    .small()
                                    .color(theme::text_secondary()),
                            );
                            ui.add_space(8.0);

                            // 1. 规则匹配类型选择
                            ui.label(RichText::new("规则匹配类型:").strong().small());
                            ui.horizontal_wrapped(|ui| {
                                if !state.host.is_empty() {
                                    if ui.selectable_label(
                                        state.rule_type == QuickRuleType::DomainSuffix,
                                        "域名后缀 (DOMAIN-SUFFIX)",
                                    ).clicked() {
                                        state.rule_type = QuickRuleType::DomainSuffix;
                                        state.payload = infer_domain_suffix(&state.host);
                                    }
                                    if ui.selectable_label(
                                        state.rule_type == QuickRuleType::Domain,
                                        "完整域名 (DOMAIN)",
                                    ).clicked() {
                                        state.rule_type = QuickRuleType::Domain;
                                        state.payload = state.host.clone();
                                    }
                                }
                                if !state.ip.is_empty()
                                    && ui.selectable_label(
                                        state.rule_type == QuickRuleType::IpCidr,
                                        "IP网段 (IP-CIDR)",
                                    ).clicked() {
                                        state.rule_type = QuickRuleType::IpCidr;
                                        state.payload = format!("{}/32", state.ip);
                                    }
                                if !state.process.is_empty()
                                    && ui.selectable_label(
                                        state.rule_type == QuickRuleType::ProcessName,
                                        "发起进程 (PROCESS-NAME)",
                                    ).clicked() {
                                        state.rule_type = QuickRuleType::ProcessName;
                                        state.payload = state.process.clone();
                                    }
                            });

                            ui.add_space(6.0);

                            // 2. 匹配表达式
                            ui.label(RichText::new("匹配表达式:").strong().small());
                            let edit_resp = ui.add(
                                egui::TextEdit::singleline(&mut state.payload)
                                    .desired_width(f32::INFINITY)
                                    .font(egui::TextStyle::Monospace),
                            );
                            if edit_resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                && !state.payload.trim().is_empty()
                            {
                                save_rule = true;
                            }

                            ui.add_space(8.0);

                            // 3. 路由分流动作选择
                            ui.label(RichText::new("分流动作:").strong().small());
                            ui.horizontal(|ui| {
                                if ui.selectable_label(
                                    state.action == crate::proxy::RuleAction::Direct,
                                    "🟢 国内直连 (DIRECT)",
                                ).clicked() {
                                    state.action = crate::proxy::RuleAction::Direct;
                                }
                                if ui.selectable_label(
                                    state.action == crate::proxy::RuleAction::Proxy,
                                    "⚡ 走代理 (PROXY)",
                                ).clicked() {
                                    state.action = crate::proxy::RuleAction::Proxy;
                                }
                                if ui.selectable_label(
                                    state.action == crate::proxy::RuleAction::Reject,
                                    "🛑 拦截广告 (REJECT)",
                                ).clicked() {
                                    state.action = crate::proxy::RuleAction::Reject;
                                }
                            });

                            ui.add_space(10.0);
                            ui.separator();
                            ui.add_space(8.0);

                            // 4. 操作按钮组
                            ui.horizontal(|ui| {
                                if ui.button("取消").clicked() {
                                    close_modal = true;
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    let can_save = !state.payload.trim().is_empty();
                                    if ui
                                        .add_enabled(can_save, primary_btn("确认添加并热生效"))
                                        .clicked()
                                    {
                                        save_rule = true;
                                    }
                                });
                            });
                        });
                    });
            });

        if !is_open || close_modal {
            self.quick_rule_modal = None;
        } else if save_rule {
            let payload = state.payload.trim().to_string();
            if payload.is_empty() {
                self.status = "规则匹配内容不能为空".to_string();
                return;
            }
            let matcher = match state.rule_type {
                QuickRuleType::DomainSuffix => crate::proxy::RuleMatcher::DomainSuffix(payload),
                QuickRuleType::Domain => crate::proxy::RuleMatcher::Domain(payload),
                QuickRuleType::IpCidr => crate::proxy::RuleMatcher::IpCidr(payload),
                QuickRuleType::ProcessName => crate::proxy::RuleMatcher::ProcessName(payload),
            };
            let new_rule = crate::proxy::TrafficRule {
                matcher,
                action: state.action,
            };
            if self.proxy_config.routing_mode != crate::proxy::RoutingMode::Subscription
                && self.proxy_config.rules.is_empty()
                && !self.custom_rules_text.trim().is_empty()
            {
                self.proxy_config.rules =
                    crate::proxy::rule_io::parse_rules_text(&self.custom_rules_text).rules;
            }
            self.proxy_config
                .rules
                .retain(|existing| existing.matcher != new_rule.matcher);
            prune_recent_unmatched_by_rule(
                &mut self.recent_unmatched_connections,
                &new_rule.matcher,
            );
            self.pending_rule_conn_prune.push(new_rule.matcher.clone());
            self.proxy_config.rules.insert(0, new_rule);
            if self.proxy_config.routing_mode != crate::proxy::RoutingMode::Subscription {
                if let Ok(lines) = crate::proxy::rule_io::export_lines(&self.proxy_config.rules) {
                    self.custom_rules_text = lines
                        .into_iter()
                        .map(|l| format!("- {l}"))
                        .collect::<Vec<_>>()
                        .join("\n");
                }
            }
            self.save_proxy_config();
            self.quick_rule_modal = None;
        } else {
            self.quick_rule_modal = Some(state);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_is_unmatched_rule() {
        assert!(is_unmatched_rule(""));
        assert!(is_unmatched_rule("   "));
        assert!(is_unmatched_rule("MATCH"));
        assert!(is_unmatched_rule("MATCH(PROXY)"));
        assert!(is_unmatched_rule("match(direct)"));
        assert!(is_unmatched_rule("FINAL"));
        assert!(is_unmatched_rule("FINAL(DIRECT)"));

        assert!(!is_unmatched_rule("DOMAIN-SUFFIX(github.com, PROXY)"));
        assert!(!is_unmatched_rule("IP-CIDR(192.168.1.1/32, DIRECT)"));
        assert!(!is_unmatched_rule("GEOSITE(cn, DIRECT)"));
        assert!(!is_unmatched_rule("GEOIP(CN, DIRECT)"));
    }

    #[test]
    fn test_infer_domain_suffix() {
        assert_eq!(infer_domain_suffix("api.github.com"), "github.com");
        assert_eq!(infer_domain_suffix("sub.deep.example.com"), "example.com");
        assert_eq!(infer_domain_suffix("news.sina.com.cn"), "sina.com.cn");
        assert_eq!(infer_domain_suffix("localhost"), "localhost");
        assert_eq!(infer_domain_suffix("1.1.1.1"), "1.1.1.1");
    }

    #[test]
    fn test_extract_ip_from_dest() {
        assert_eq!(extract_ip_from_dest("104.21.5.12:443"), "104.21.5.12");
        assert_eq!(
            extract_ip_from_dest("[2606:4700::6815:50c]:443"),
            "2606:4700::6815:50c"
        );
        assert_eq!(extract_ip_from_dest("1.1.1.1"), "1.1.1.1");
    }

    #[test]
    fn test_contains_ignore_case() {
        assert!(contains_ignore_case("api.github.com", "github"));
        assert!(contains_ignore_case("api.GITHUB.com", "github"));
        assert!(contains_ignore_case("chrome.exe", "CHROME"));
        assert!(contains_ignore_case("127.0.0.1:8080", "8080"));
        assert!(!contains_ignore_case("api.github.com", "gitlab"));
        assert!(contains_ignore_case("任意内容", ""));
        assert!(!contains_ignore_case("", "a"));
        assert!(contains_ignore_case("微信.exe", "微信"));
    }

    #[test]
    fn record_closed_unmatched_remembers_match_and_dedups() {
        let mut recent = std::collections::VecDeque::new();
        let make = |id: &str, host: &str, rule: &str, up: u64, down: u64| ActiveConnectionInfo {
            id: id.into(),
            network: "tcp".into(),
            host: host.into(),
            destination: "1.2.3.4:443".into(),
            process: "chrome.exe".into(),
            rule: rule.into(),
            target: "proxy-美国".into(),
            chains: vec![],
            upload: up,
            download: down,
        };

        let prev = vec![
            make("1", "983698.xyz", "Match", 100, 200),
            make("2", "baidu.com", "GEOIP(CN)", 50, 50),
            make("3", "still-open.com", "MATCH", 10, 20),
        ];
        let curr = vec![make("3", "still-open.com", "MATCH", 15, 25)];
        record_closed_unmatched_connections(&mut recent, &prev, &curr, "09:05:00", &[]);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].info.host, "983698.xyz");
        assert_eq!(recent[0].last_seen, "09:05:00");

        // Second short connection to the same host merges traffic and refreshes timestamp.
        let prev2 = vec![make("4", "983698.xyz", "MATCH", 40, 80)];
        record_closed_unmatched_connections(&mut recent, &prev2, &curr, "09:06:10", &[]);
        assert_eq!(recent.len(), 1);
        assert_eq!(recent[0].info.upload, 140);
        assert_eq!(recent[0].info.download, 280);
        assert_eq!(recent[0].last_seen, "09:06:10");

        // Adding a DomainSuffix rule clears it from remembered unmatched records, and
        // subsequent disconnects covered by user rules are not re-added.
        let added_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::DomainSuffix("983698.xyz".into()),
            action: crate::proxy::RuleAction::Proxy,
        };
        prune_recent_unmatched_by_rule(&mut recent, &added_rule.matcher);
        assert!(recent.is_empty());

        record_closed_unmatched_connections(&mut recent, &prev2, &curr, "09:07:00", &[added_rule]);
        assert!(recent.is_empty());
    }

    #[test]
    fn vpcore_ip_and_active_unmatched_are_covered_by_rules() {
        let conn_ip = ActiveConnectionInfo {
            id: "vp-1".into(),
            network: "tcp".into(),
            host: "1.1.1.1".into(),
            destination: "443".into(),
            process: "chrome.exe".into(),
            rule: "MATCH".into(),
            target: "PROXY".into(),
            chains: vec![],
            upload: 0,
            download: 0,
        };
        let ip_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::IpCidr("1.1.1.1/32".into()),
            action: crate::proxy::RuleAction::Direct,
        };
        let port_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::DestinationPort("443".into()),
            action: crate::proxy::RuleAction::Proxy,
        };
        assert!(connection_matches_rule_matcher(&conn_ip, &ip_rule.matcher));
        assert!(connection_matches_rule_matcher(
            &conn_ip,
            &port_rule.matcher
        ));
        assert!(connection_is_still_unmatched(&conn_ip, &[]));
        assert!(!connection_is_still_unmatched(&conn_ip, &[ip_rule]));

        let conn_domain = ActiveConnectionInfo {
            id: "c-2".into(),
            network: "tcp".into(),
            host: "api.bilibili.com".into(),
            destination: "1.2.3.4:443".into(),
            process: "chrome.exe".into(),
            rule: "MATCH(PROXY)".into(),
            target: "PROXY".into(),
            chains: vec![],
            upload: 10,
            download: 20,
        };
        let bili_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::DomainSuffix("bilibili.com".into()),
            action: crate::proxy::RuleAction::Direct,
        };
        assert!(!connection_is_still_unmatched(&conn_domain, &[bili_rule]));

        let cfg = crate::proxy::MihomoConfigOptions {
            routing_mode: crate::proxy::RoutingMode::Subscription,
            ..Default::default()
        };
        let covered = effective_covered_rules(&cfg, "- DOMAIN-SUFFIX,983698.xyz,DIRECT");
        assert_eq!(covered.len(), 1);
        assert_eq!(
            covered[0].matcher,
            crate::proxy::RuleMatcher::DomainSuffix("983698.xyz".into())
        );

        let matched_conn = ActiveConnectionInfo {
            rule: "DOMAIN-SUFFIX(github.com, PROXY)".into(),
            ..conn_domain.clone()
        };
        assert!(!connection_is_still_unmatched(&matched_conn, &[]));

        let dns_matched = DnsRecord {
            id: "d-1".into(),
            host: "github.com".into(),
            ip: "1.2.3.4:443".into(),
            port: "443".into(),
            process: "chrome.exe".into(),
            rule: "DOMAIN-SUFFIX(github.com)".into(),
            target: "PROXY".into(),
            network: "TCP".into(),
            time_str: "10:00:00".into(),
        };
        let dns_unmatched = DnsRecord {
            id: "d-2".into(),
            host: "sub.983698.xyz".into(),
            rule: "MATCH".into(),
            ..dns_matched.clone()
        };
        assert!(!dns_record_is_unmatched(&dns_matched, &[]));
        assert!(dns_record_is_unmatched(&dns_unmatched, &[]));
        assert!(!dns_record_is_unmatched(&dns_unmatched, &covered));
    }

    #[test]
    fn rule_matcher_quic_colon_port_and_no_resolve_cidr() {
        let udp_quic = ActiveConnectionInfo {
            id: "q-1".into(),
            network: "udp".into(),
            host: "www.google.com".into(),
            destination: "142.250.1.1:443".into(),
            process: "chrome.exe".into(),
            rule: "MATCH".into(),
            target: "PROXY".into(),
            chains: vec![],
            upload: 0,
            download: 0,
        };
        let quic_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::Quic,
            action: crate::proxy::RuleAction::Reject,
        };
        assert!(connection_matches_rule_matcher(
            &udp_quic,
            &quic_rule.matcher
        ));

        let colon_port_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::DestinationPort("400:500".into()),
            action: crate::proxy::RuleAction::Proxy,
        };
        assert!(connection_matches_rule_matcher(
            &udp_quic,
            &colon_port_rule.matcher
        ));

        // 带 no-resolve 的 IP-CIDR 规则不会命中含真实域名的连接（即使 destination 是 IP:443）
        let cidr_rule = crate::proxy::TrafficRule {
            matcher: crate::proxy::RuleMatcher::IpCidr("142.250.0.0/16".into()),
            action: crate::proxy::RuleAction::Proxy,
        };
        assert!(!connection_matches_rule_matcher(
            &udp_quic,
            &cidr_rule.matcher
        ));

        // 裸 IPv6 地址（未带端口）不应把最后一段解析为端口
        assert_eq!(extract_connection_port("fe80::443"), None);
        assert_eq!(extract_connection_port("[fe80::443]:8443"), Some(8443));

        // Subscription 模式同时覆盖 user rules + subscription_rules_yaml；Rule 模式绝不读取订阅文本
        let sub_cfg = crate::proxy::MihomoConfigOptions {
            routing_mode: crate::proxy::RoutingMode::Subscription,
            rules: vec![quic_rule.clone()],
            subscription_rules_yaml: Some("- DOMAIN-SUFFIX,983698.xyz,DIRECT".into()),
            ..Default::default()
        };
        let sub_covered = effective_covered_rules(&sub_cfg, "");
        assert_eq!(sub_covered.len(), 2);

        let rule_cfg = crate::proxy::MihomoConfigOptions {
            routing_mode: crate::proxy::RoutingMode::Rule,
            rules: vec![],
            subscription_rules_yaml: Some("- DOMAIN-SUFFIX,983698.xyz,DIRECT".into()),
            ..Default::default()
        };
        assert!(effective_covered_rules(&rule_cfg, "- DOMAIN-SUFFIX,foo.com,PROXY").is_empty());
    }
}
