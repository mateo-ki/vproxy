use crate::gui::prepare;
use crate::gui::types::{BgMsg, DnsRecord, FailedProxyStartNotice, ProxyOperationKind};
use crate::gui::widgets::{format_speedtest_progress, node_group_key, normalize_api_base};
use crate::gui::VpnApp;
use crate::kernel::KernelKind;
use crate::models::{FetchResult, GOOGLE_PROXY_TEST_KIND};
use crate::proxy::ProxyState;
use eframe::egui;
use std::sync::mpsc::TryRecvError;

impl VpnApp {
    /// 同步更新节点国家归属至 SQLite 与内存列表/快照。
    fn sync_node_country(&mut self, node_id: &str, country: &str) {
        let code = country.trim().to_ascii_uppercase();
        if code.is_empty() {
            return;
        }
        let db = self.db.clone();
        let tid = node_id.to_owned();
        let db_code = code.clone();
        self.rt.spawn(async move {
            let _ = db.update_node_country(&tid, &db_code).await;
        });
        if let Some(node) = self.nodes.iter_mut().find(|n| n.id == node_id) {
            node.country = Some(code.clone());
        }
        if let Some(node) = self.proxy_nodes.iter_mut().find(|n| n.id == node_id) {
            node.country = Some(code.clone());
        }
        if let Some(node) = self.group_drawer_nodes.iter_mut().find(|n| n.id == node_id) {
            node.country = Some(code.clone());
        }
        if let Some(snap) = self
            .selected_proxy_node_snapshot
            .as_mut()
            .filter(|n| n.id == node_id)
        {
            snap.country = Some(code.clone());
        }
        if let Some(snap) = self
            .proxy_config
            .selected_node_snapshot
            .as_mut()
            .filter(|n| n.id == node_id)
        {
            snap.country = Some(code);
        }
    }

    /// 跟踪代理进入/退出 Running 的时刻，仪表盘"运行时长"的数据源。
    pub(crate) fn note_proxy_state_transition(&mut self, new_state: ProxyState) {
        let now_running = matches!(new_state, ProxyState::Running | ProxyState::Degraded);
        let was_running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        if now_running && !was_running {
            self.proxy_started_at = Some(std::time::Instant::now());
            // 若当前启动的内核不支持链式代理，自动关闭链式代理开关并安全重置模式
            if !self.supports_chain_proxy() {
                if self.proxy_config.chain_proxy_enabled {
                    self.proxy_config.chain_proxy_enabled = false;
                    self.save_proxy_config_quiet();
                }
                if self.proxy_config.routing_mode == crate::proxy::RoutingMode::Chain {
                    self.proxy_config.routing_mode = crate::proxy::RoutingMode::Rule;
                    self.save_proxy_config_quiet();
                }
            }
            // 刚跑起来就清掉旧连接池并立刻测一轮服务连通性
            self.reset_service_checks_for_switch();
            self.last_service_check =
                std::time::Instant::now() - std::time::Duration::from_secs(61);
            // 启动代理立刻静默检测出口 IP 归属（机房/住宅标签马上有真实数据，不弹窗）
            self.refresh_egress_silently();
            // 应用未启动代理时在抽屉里记住的调度选择：
            // 若为 PROXY 主组则立刻应用；若为其它子策略组，因此时内核尚未上报 groups，留待 KernelGroups 消息到达时校验后应用
            if let Some((grp, mbr)) = self.pending_group_pick.take() {
                if grp == "PROXY" {
                    self.select_kernel_member(grp, mbr);
                } else if grp != "全部" && grp != "all" {
                    self.pending_group_pick = Some((grp, mbr));
                }
            }
        } else if matches!(new_state, ProxyState::Stopped | ProxyState::Failed) {
            self.proxy_started_at = None;
            self.pending_group_pick = None;
            self.kernel_member_switching = false;
        }
    }

    /// 性能采样：每 500ms 差分一次本软件与内核的 CPU / 内存 / 磁盘占用，供性能卡显示。
    fn update_perf_stats(&mut self) {
        if self.last_perf_sample.elapsed() < std::time::Duration::from_millis(500) {
            return;
        }
        let now = std::time::Instant::now();
        let cores = std::thread::available_parallelism()
            .map(|n| n.get() as f32)
            .unwrap_or(1.0);

        // 1. 本软件进程采样
        let sample = crate::gui::perf::raw_sample();
        let mem_mb = crate::gui::perf::working_set_mb();
        let mut cpu = self.perf_stats.cpu_percent;
        let mut disk = self.perf_stats.disk_mbps;
        if let (Some(prev), Some(cur)) = (self.perf_prev, sample) {
            let dt = now.duration_since(prev.0).as_secs_f32();
            if dt > 0.05 {
                let cpu_s = (cur.cpu_100ns.saturating_sub(prev.1)) as f32 / 10_000_000.0;
                cpu = (cpu_s / dt * 100.0 / cores).clamp(0.0, 100.0);
                let bytes = (cur.read_bytes.saturating_sub(prev.2)
                    + cur.write_bytes.saturating_sub(prev.3)) as f32;
                disk = (bytes / dt / (1024.0 * 1024.0)).max(0.0);
            }
        }
        self.perf_prev = sample.map(|s| (now, s.cpu_100ns, s.read_bytes, s.write_bytes));
        self.perf_stats = crate::gui::perf::PerfSample {
            cpu_percent: cpu,
            mem_mb,
            disk_mbps: disk,
        };

        // 2. 内核进程采样（若内核正在运行）
        if let Some(pid) = self.proxy_status.kernel_pid {
            let k_sample = crate::gui::perf::sample_pid(pid);
            let k_mem = crate::gui::perf::working_set_mb_pid(pid);
            let mut k_cpu = self.kernel_perf_stats.cpu_percent;
            let mut k_disk = self.kernel_perf_stats.disk_mbps;
            if let (Some(prev), Some(cur)) = (self.kernel_perf_prev, k_sample) {
                let dt = now.duration_since(prev.0).as_secs_f32();
                if dt > 0.05 {
                    let cpu_s = (cur.cpu_100ns.saturating_sub(prev.1)) as f32 / 10_000_000.0;
                    k_cpu = (cpu_s / dt * 100.0 / cores).clamp(0.0, 100.0);
                    let bytes = (cur.read_bytes.saturating_sub(prev.2)
                        + cur.write_bytes.saturating_sub(prev.3))
                        as f32;
                    k_disk = (bytes / dt / (1024.0 * 1024.0)).max(0.0);
                }
            }
            self.kernel_perf_prev =
                k_sample.map(|s| (now, s.cpu_100ns, s.read_bytes, s.write_bytes));
            self.kernel_perf_stats = crate::gui::perf::PerfSample {
                cpu_percent: k_cpu,
                mem_mb: k_mem,
                disk_mbps: k_disk,
            };
        } else {
            self.kernel_perf_prev = None;
            self.kernel_perf_stats = crate::gui::perf::PerfSample::default();
        }

        self.last_perf_sample = now;
    }

    pub(crate) fn poll_bg(&mut self, ctx: &egui::Context) {
        let mut need_repaint = false;
        let config_changed =
            self.config_reload_rx
                .as_mut()
                .is_some_and(|rx| match rx.has_changed() {
                    Ok(true) => {
                        let _ = rx.borrow_and_update();
                        true
                    }
                    _ => false,
                });
        if config_changed {
            let db = self.db.clone();
            let tx = self.tx.clone();
            self.rt.spawn(async move {
                if let (Ok(settings), Ok(routing)) =
                    (db.get_settings().await, db.get_proxy_config().await)
                {
                    let _ = tx.send(BgMsg::ConfigFileSynced { settings, routing });
                }
            });
        }
        // API actions also revoke GUI work. They have no GUI completion message,
        // so reconcile the request owner even when old preparation returns early.
        if let Some(request) = self.proxy_busy_request {
            if !self.proxy_manager.request_is_current(request) && self.finish_proxy_request(request)
            {
                self.pending_mode_apply = None;
                self.status = "代理请求已被后续操作取消".into();
                self.reload_proxy();
                need_repaint = true;
            }
        }
        if self
            .proxy_switch_request
            .is_some_and(|request| !self.proxy_manager.request_is_current(request))
        {
            self.proxy_switch_request = None;
            self.switching_node_id = None;
            self.failover_switching_node_id = None;
            need_repaint = true;
        }
        let window_hidden = self.parked || self.was_minimized;
        if !window_hidden {
            // 服务连通性检测的自动刷新（每 60s 一轮；代理运行走代理、未运行走直连）
            self.maybe_check_services();
            // 本软件 CPU/内存/磁盘 占用采样（500ms 一次差分）
            self.update_perf_stats();
            // 局域网 IP 每 60 秒刷新一次（切换网络后能跟上）
            if self.last_lan_ip_check.elapsed() > std::time::Duration::from_secs(60) {
                self.last_lan_ip_check = std::time::Instant::now();
                self.lan_ip = crate::gui::views::proxy::charts::detect_lan_ip();
            }
        }
        loop {
            match self.rx.try_recv() {
                Ok(msg) => {
                    need_repaint = true;
                    match msg {
                        BgMsg::Sources(Ok(list)) => {
                            if self.fetch_results.is_empty() {
                                for source in &list {
                                    if let Some(status) = &source.last_status {
                                        let success = status.starts_with("ok")
                                            || status.contains("unchanged");
                                        self.fetch_results.push(FetchResult {
                                            source_id: source.id.clone(),
                                            source_name: source.name.clone(),
                                            resolved_url: source
                                                .last_resolved_url
                                                .clone()
                                                .unwrap_or_else(|| source.url_template.clone()),
                                            success,
                                            message: status.clone(),
                                            node_count: source.last_node_count.max(0) as usize,
                                            extracted_rules: Vec::new(),
                                        });
                                    }
                                }
                            }
                            if let Some(ref sel_source) = self.group_drawer_source {
                                if !list.iter().any(|s| &s.id == sel_source) {
                                    self.group_drawer_source = None;
                                    self.invalidate_group_drawer_nodes();
                                }
                            }
                            self.sources = list;
                        }
                        BgMsg::Sources(Err(e)) => self.status = format!("加载订阅源失败: {e}"),
                        BgMsg::Nodes { req_id, result } => {
                            if req_id == self.nodes_req_id {
                                match result {
                                    Ok((items, total)) => {
                                        if let Some(ref sel_id) = self.selected_proxy_node_id {
                                            if let Some(matching) =
                                                items.iter().find(|n| &n.id == sel_id)
                                            {
                                                self.selected_proxy_node_name =
                                                    Some(matching.name.clone());
                                                self.selected_proxy_node_snapshot =
                                                    Some(matching.clone());
                                            }
                                        }
                                        self.nodes = items;
                                        self.node_total = total;
                                    }
                                    Err(e) => self.status = format!("加载节点失败: {e}"),
                                }
                            }
                        }
                        BgMsg::SourceModalNodes { source_id, result } => {
                            if self.source_modal_source_id.as_deref() == Some(&source_id) {
                                self.source_modal_loading = false;
                                match result {
                                    Ok((items, total)) => {
                                        self.source_modal_nodes = items;
                                        self.source_modal_total = total;
                                    }
                                    Err(e) => {
                                        self.status = format!("加载订阅源节点失败: {e}");
                                    }
                                }
                            }
                        }
                        BgMsg::NodeGroups(Ok(groups)) => {
                            self.node_groups = groups;
                        }
                        BgMsg::NodeGroups(Err(e)) => self.status = format!("加载节点分组失败: {e}"),
                        BgMsg::ProxyNodeGroups(Ok(groups)) => {
                            let previous = self.selected_proxy_source_id.clone();
                            let selection_is_valid = previous.as_ref().is_some_and(|selected| {
                                selected == "all"
                                    || groups
                                        .iter()
                                        .any(|group| node_group_key(group) == *selected)
                            });
                            if !selection_is_valid {
                                self.selected_proxy_source_id = Some("all".to_string());
                            }
                            self.proxy_node_groups = groups;
                            self.reload_proxy_nodes();
                        }
                        BgMsg::ProxyNodeGroups(Err(e)) => {
                            self.status = format!("加载可用订阅失败: {e}")
                        }
                        BgMsg::ProxyNodes(Ok(nodes)) => {
                            if let Some(ref sel_id) = self.selected_proxy_node_id {
                                if let Some(matching) = nodes.iter().find(|n| &n.id == sel_id) {
                                    self.selected_proxy_node_name = Some(matching.name.clone());
                                    self.selected_proxy_node_snapshot = Some(matching.clone());
                                }
                            }
                            self.proxy_nodes = nodes;
                            self.proxy_nodes_rev = self.proxy_nodes_rev.wrapping_add(1);
                        }
                        BgMsg::ProxyNodes(Err(e)) => self.status = format!("加载可用节点失败: {e}"),
                        BgMsg::GroupDrawerNodes { req_id, result } => {
                            if req_id == self.group_drawer_nodes_req_id {
                                self.group_drawer_nodes_loading = false;
                                match result {
                                    Ok(nodes) => self.group_drawer_nodes = nodes,
                                    Err(e) => {
                                        self.group_drawer_nodes.clear();
                                        self.status = format!("加载策略组筛选节点失败: {e}");
                                    }
                                }
                            }
                        }
                        BgMsg::AutoAnchorStart { request, result } => {
                            if !self.proxy_manager.request_is_current(request) {
                                continue;
                            }
                            match result {
                                Ok((id, name)) => {
                                    self.set_and_persist_selected_node(id, name);
                                    self.start_proxy_for_request(request);
                                }
                                Err(e) => self.status = format!("自动选路锚点挑选失败: {e}"),
                            }
                        }
                        BgMsg::ProxyDrift(drift) => {
                            self.drift_busy = false;
                            use crate::system_proxy::Drift;
                            match drift {
                                Drift::InSync => {
                                    self.drift_rearm_attempts = 0;
                                }
                                // 用户/系统把开关直接拨成了关闭（ProxyEnable=0）：提示而不强行写回覆盖用户意愿。
                                Drift::Disabled => {
                                    let text = crate::system_proxy::drift_text(&drift);
                                    crate::startup_log(&format!(
                                        "[系统代理核对] {text}（保留关闭状态，不强行覆盖）"
                                    ));
                                    self.status = format!(
                                        "{text}；如需浏览器继续走代理请重新打开系统代理开关"
                                    );
                                }
                                // 被第三方软件（如 v2rayN）改写到别的端口：按设置自动写回，最多连续尝试 2 次避免互抢死循环。
                                Drift::OtherServer { .. } => {
                                    let text = crate::system_proxy::drift_text(&drift);
                                    crate::startup_log(&format!("[系统代理核对] {text}"));
                                    if self.settings.auto_rearm_system_proxy {
                                        const MAX_DRIFT_REARM_ATTEMPTS: u8 = 2;
                                        if self.drift_rearm_attempts < MAX_DRIFT_REARM_ATTEMPTS {
                                            self.drift_rearm_attempts =
                                                self.drift_rearm_attempts.saturating_add(1);
                                            let attempt = self.drift_rearm_attempts;
                                            self.status = format!(
                                                "{text} -> 正在写回 ({attempt}/{MAX_DRIFT_REARM_ATTEMPTS})"
                                            );
                                            let manager = self.proxy_manager.clone();
                                            let tx = self.tx.clone();
                                            self.rt.spawn(async move {
                                                let message =
                                                    match manager.rearm_system_proxy().await {
                                                        Ok(done) => done,
                                                        Err(error) => {
                                                            format!("系统代理写回失败：{error}")
                                                        }
                                                    };
                                                crate::startup_log(&format!(
                                                    "[系统代理核对] {message}"
                                                ));
                                                let _ = tx.send(BgMsg::Status(message));
                                            });
                                        } else {
                                            self.status = format!(
                                                "{text}（已连续 {MAX_DRIFT_REARM_ATTEMPTS} 次被外部抢占，已停止自动夺回）"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        BgMsg::FirewallApplied(Ok(report)) => {
                            self.status = report.clone();
                            self.firewall_status = Some(report);
                        }
                        BgMsg::FirewallApplied(Err(error)) => {
                            self.status = format!("防火墙规则未写入：{error}");
                            self.firewall_status = Some(format!("失败：{error}"));
                        }
                        BgMsg::Stats(Ok(s)) => self.stats = Some(s),
                        BgMsg::Stats(Err(e)) => self.status = format!("加载统计失败: {e}"),
                        BgMsg::Settings(Ok(s)) => {
                            let was_dirty = self.settings_dirty();
                            self.settings = s;
                            if self.settings.gist_pages > 0 {
                                self.gist_pages = self.settings.gist_pages.clamp(1, 300) as usize;
                            }
                            let saved_queries: std::collections::HashSet<&str> = self
                                .settings
                                .gist_queries
                                .split(',')
                                .map(str::trim)
                                .filter(|q| !q.is_empty())
                                .collect();
                            if !saved_queries.is_empty() {
                                self.gist_query_flags = crate::collector::GIST_DISCOVERY_QUERIES
                                    .iter()
                                    .map(|query| saved_queries.contains(query))
                                    .collect();
                                if !self.gist_query_flags.iter().any(|&f| f) {
                                    self.gist_query_flags[0] = true;
                                }
                            }
                            if !self.publisher_seeded {
                                self.publisher_seeded = true;
                                let stored = self.settings.publisher_api.trim().to_owned();
                                if stored.is_empty() {
                                    self.remote_api_addr = None;
                                    self.remote_api_edit.clear();
                                } else {
                                    let normalized = normalize_api_base(&stored);
                                    self.remote_api_edit = normalized.clone();
                                    self.remote_api_addr = Some(normalized);
                                }
                                self.remote_api_token = self.settings.publisher_token.clone();
                            }
                            if !self.failover_seeded {
                                self.failover_seeded = true;
                                self.auto_failover = self.settings.auto_failover;
                            }
                            if !self.settings_seeded {
                                // 第一次拿到库里的设置：无条件灌进编辑态。
                                // 下面那个 `!settings_dirty()` 的门槛是为了"别把用户正在改的
                                // 东西冲掉"，可启动时编辑态还是代码里的默认值，跟库里的值一比
                                // 就是脏的 —— 于是老版本里这条同步永远不会发生：改过设置的人
                                // 重启后，设置页显示的是默认值，动一下滑杆就把真配置写回去了。
                                self.settings_seeded = true;
                                self.sync_edit_settings();
                                self.applied_simple_mode =
                                    Some(crate::models::is_simple_dashboard_mode(
                                        &self.settings.dashboard_ui_mode,
                                    ));
                            } else if !was_dirty && !self.settings_saving {
                                self.sync_edit_settings();
                            }
                            // 「以管理员方式启动」的提权决策已前移到 main() 窗口创建之前
                            // （避免普通实例先闪一个窗口），这里不再重复处理。
                        }
                        BgMsg::PublisherSaved(Err(error)) => {
                            self.remote_api_status = format!("保存失败: {error}");
                            self.status = format!("发布服务器配置保存失败: {error}");
                        }
                        BgMsg::PublisherSaved(Ok(())) => {
                            self.remote_api_status = if self.remote_api_addr.is_some() {
                                "发布服务器配置已保存（数据库）"
                            } else {
                                "已清空发布服务器地址与 Token（数据库）"
                            }
                            .into();
                            self.status = self.remote_api_status.clone();
                        }
                        BgMsg::Settings(Err(e)) => self.status = format!("加载设置失败: {e}"),
                        BgMsg::SettingsSaved(Ok(s)) => {
                            self.settings_saving = false;
                            if self.settings_resave_pending {
                                // 在上一笔保存落盘期间用户又改了模式或滑杆等配置，不覆盖当前编辑态并立刻补存最新快照。
                                self.settings_resave_pending = false;
                                self.save_settings();
                                continue;
                            }
                            // 数据库保存后，同步当前用户的登录启动项。
                            let prev_startup = self.settings.launch_at_startup;
                            self.settings = s;
                            self.sync_edit_settings();
                            if !self.kernel_busy {
                                self.status = "设置已保存".into();
                            }
                            if self.settings.launch_at_startup != prev_startup {
                                if self.settings.launch_at_startup
                                    && crate::platform::clear_startup_disabled_override()
                                {
                                    crate::startup_log(
                                        "[登录自动启动] 已清除 Windows 任务管理器中的禁用覆盖标记",
                                    );
                                }
                                let ok = crate::platform::sync_launch_at_startup(
                                    self.settings.launch_at_startup,
                                );
                                if !self.kernel_busy {
                                    if ok {
                                        if self.settings.launch_at_startup
                                            && crate::platform::is_startup_approved_disabled()
                                        {
                                            self.status = "设置已保存，但 Windows 任务管理器禁用了 VProxy 启动项，请前往「启动应用」启用".into();
                                        } else {
                                            self.status = if self.settings.launch_at_startup {
                                                if cfg!(target_os = "macos") {
                                                    "设置已保存：登录自动启动并连接已开启".into()
                                                } else {
                                                    "设置已保存：登录自动启动已开启".into()
                                                }
                                            } else {
                                                "设置已保存：登录自动启动已关闭".into()
                                            };
                                        }
                                    } else {
                                        self.status =
                                            "设置已保存，但用户登录启动项写入失败（详见 startup.log）"
                                                .into();
                                    }
                                }
                                crate::startup_log(&format!(
                                    "[登录自动启动] 已同步为 {}（当前用户启动项）",
                                    self.settings.launch_at_startup
                                ));
                            }
                        }
                        BgMsg::SettingsSaved(Err(e)) => {
                            self.settings_saving = false;
                            if self.settings_resave_pending {
                                self.settings_resave_pending = false;
                                self.save_settings();
                            } else {
                                self.status = format!("保存设置失败: {e}");
                            }
                        }
                        BgMsg::FetchAllDone(Ok(results)) => {
                            self.busy = false;
                            self.fetch_results = results.clone();
                            let ok = results.iter().filter(|r| r.success).count();
                            let nodes: usize = results.iter().map(|r| r.node_count).sum();
                            self.status =
                                format!("拉取完成：成功 {ok}/{}，解析节点 {nodes}", results.len());
                            self.request_full_reload();
                        }
                        BgMsg::FetchAllDone(Err(e)) => {
                            self.busy = false;
                            self.status = format!("拉取失败: {e}");
                        }
                        BgMsg::Status(text) => self.status = text,
                        BgMsg::EgressHealth(rows, streak) => {
                            self.health_buckets = crate::gui::widgets::health_hour_buckets(&rows);
                            self.health_rows = rows;
                            self.health_fail_streak = streak;
                        }
                        BgMsg::SwitchCounts(today, total) => {
                            self.switch_today = today;
                            self.switch_total = total;
                        }
                        BgMsg::EgressSwitches(rows, today, total) => {
                            self.switch_rows = rows;
                            self.switch_today = today;
                            self.switch_total = total;
                        }
                        BgMsg::SourceAdded(id, name) => {
                            // 新增源：拉取节点，若自带分流规则自动添加，并按需执行测速
                            self.pending_added_source = Some((id.clone(), name));
                            self.fetch_one(id);
                        }
                        BgMsg::AddedSourceIds {
                            source_id,
                            source_name,
                            ids,
                        } => {
                            let _ = source_id;
                            match ids {
                                Ok(ids) if ids.is_empty() => {
                                    self.status =
                                        format!("订阅「{source_name}」没解析出节点，跳过测速");
                                }
                                Ok(ids) => {
                                    let count = ids.len();
                                    self.speedtest_ids(
                                        Some(ids),
                                        &format!(
                                            "正在测速新增订阅「{source_name}」的 {count} 个节点..."
                                        ),
                                    );
                                }
                                Err(error) => {
                                    self.status =
                                        format!("取「{source_name}」的节点列表失败: {error}");
                                }
                            }
                        }
                        BgMsg::RuleHits(rows) => self.rule_hits_today = rows,
                        BgMsg::ClipboardRulesImported {
                            rules,
                            nodes_parsed,
                            nodes_stored,
                            rules_only,
                        } => {
                            self.busy = false;
                            let (rules_added, rules_changed) = if !rules.is_empty() {
                                let before_rules = self.proxy_config.rules.clone();
                                let before = before_rules.len();
                                let mut combined = before_rules.clone();
                                combined.extend(rules);
                                self.proxy_config.rules =
                                    crate::gui::optimize_traffic_rules(&combined);
                                let added = self.proxy_config.rules.len().saturating_sub(before);
                                let changed = self.proxy_config.rules != before_rules;
                                if changed {
                                    self.save_proxy_config();
                                }
                                (added, changed)
                            } else {
                                (0, false)
                            };
                            if rules_only {
                                self.status = if rules_added > 0 {
                                    format!("分流规则导入完成：成功合并追加 {rules_added} 条规则")
                                } else if rules_changed {
                                    "分流规则导入完成：已整理并保存规则变更".into()
                                } else {
                                    "剪贴板中的规则均已存在于列表中，无需重复添加".into()
                                };
                            } else {
                                match nodes_stored {
                                    Some(Ok(stored)) => {
                                        self.reload_nodes();
                                        self.invalidate_group_drawer_nodes();
                                        self.status = if rules_added > 0 {
                                            format!("Clash 配置导入完成：解析 {nodes_parsed} 个节点，入库 {stored} 个，已自动合并 {rules_added} 条自带分流规则")
                                        } else {
                                            format!("Clash 配置导入完成：解析 {nodes_parsed} 个节点，入库 {stored} 个")
                                        };
                                    }
                                    Some(Err(err)) => {
                                        self.status = format!("导入失败: {err}");
                                    }
                                    None => {
                                        self.status = if rules_added > 0 {
                                            format!("Clash 配置导入完成：未发现新代理节点，已合并 {rules_added} 条分流规则")
                                        } else {
                                            "未从剪贴板解析出任何节点或有效规则".into()
                                        };
                                    }
                                }
                            }
                        }
                        BgMsg::LocalFileSelectedForSource(path) => {
                            self.form_url = path.clone();
                            if self.form_name.trim().is_empty() {
                                let filename = path
                                    .rsplit(['/', '\\'])
                                    .next()
                                    .unwrap_or("本地文件源")
                                    .to_string();
                                self.form_name = filename;
                            }
                        }
                        BgMsg::LocalFileSelectedForNodeImport(path) => {
                            self.import_yaml_path = path.clone();
                            if self.import_yaml_source_name.trim().is_empty() {
                                let filename = path
                                    .rsplit(['/', '\\'])
                                    .next()
                                    .unwrap_or("本地配置")
                                    .to_string();
                                self.import_yaml_source_name = filename;
                            }
                        }
                        BgMsg::ProfileExported(res) => match res {
                            Ok(msg) => {
                                self.profile_status = Some((msg, false));
                            }
                            Err(err) => {
                                self.profile_status = Some((format!("导出配置失败: {err}"), true));
                            }
                        },
                        BgMsg::ProfileImported(res) => match res {
                            Ok(summary) => {
                                crate::config_file::spawn_sync_from_db(self.db.clone());
                                self.profile_status = Some((
                                        format!(
                                            "配置恢复成功：新增 {} 个源，更新 {} 个源，导入 {} 个自建节点",
                                            summary.sources_added,
                                            summary.sources_updated,
                                            summary.custom_nodes_imported
                                        ),
                                        false,
                                    ));
                                self.reload_sources();
                                self.reload_nodes();
                                self.invalidate_group_drawer_nodes();
                                self.reload_settings();
                                if summary.settings_updated {
                                    let prev_startup = self.settings.launch_at_startup;
                                    let db = self.db.clone();
                                    self.rt.spawn(async move {
                                        if let Ok(settings) = db.get_settings().await {
                                            if settings.launch_at_startup != prev_startup {
                                                if settings.launch_at_startup {
                                                    let _ = crate::platform::clear_startup_disabled_override();
                                                }
                                                crate::platform::sync_launch_at_startup(
                                                    settings.launch_at_startup,
                                                );
                                            }
                                        }
                                    });
                                }
                                let db = self.db.clone();
                                let tx = self.tx.clone();
                                self.rt.spawn(async move {
                                    if let Ok(cfg) = db.get_proxy_config().await {
                                        let _ = tx.send(BgMsg::ProxyConfig {
                                            baseline: None,
                                            result: Ok(cfg),
                                        });
                                    }
                                });
                            }
                            Err(err) => {
                                self.profile_status = Some((format!("导入配置失败: {err}"), true));
                            }
                        },
                        BgMsg::ConfigFileSynced { settings, routing } => {
                            let prev_startup = self.settings.launch_at_startup;
                            self.settings = settings;
                            if self.settings.launch_at_startup != prev_startup {
                                if self.settings.launch_at_startup {
                                    let _ = crate::platform::clear_startup_disabled_override();
                                }
                                crate::platform::sync_launch_at_startup(
                                    self.settings.launch_at_startup,
                                );
                            }
                            self.auto_failover = self.settings.auto_failover;
                            self.sync_edit_settings();
                            self.set_proxy_config(routing);
                            self.selected_proxy_node_id =
                                self.proxy_config.selected_node_id.clone();
                            self.selected_proxy_node_name =
                                self.proxy_config.selected_node_name.clone();
                            self.selected_proxy_node_snapshot = self
                                .proxy_config
                                .selected_node_snapshot
                                .as_ref()
                                .map(crate::models::Node::summary);
                            self.request_full_reload();
                            self.status = "检测到主配置文件更新，已自动重载生效".into();
                            self.profile_status =
                                Some(("已从 vproxy.yaml 自动同步最新配置".into(), false));
                        }
                        BgMsg::FetchHistory(rows) => {
                            let mut buckets: std::collections::HashMap<
                                String,
                                Vec<crate::db::telemetry::FetchHistoryRow>,
                            > = std::collections::HashMap::new();
                            for (source_id, row) in rows {
                                let entry = buckets.entry(source_id).or_default();
                                if entry.len() < 7 {
                                    entry.push(row);
                                }
                            }
                            self.fetch_history = buckets;
                        }
                        BgMsg::FailoverProbe {
                            seq,
                            node_id,
                            node_name,
                            ok,
                            latency_ms,
                        } => {
                            self.handle_failover_probe(seq, node_id, node_name, ok, latency_ms);
                        }
                        BgMsg::GistDiscoveryDone(Ok(summary)) => {
                            self.busy = false;
                            self.status = summary;
                            self.reload_sources();
                            self.reload_nodes();
                            self.invalidate_group_drawer_nodes();
                            self.reload_stats();
                        }
                        BgMsg::GistDiscoveryDone(Err(e)) => {
                            self.busy = false;
                            self.status = format!("Gist 发现失败: {e}");
                        }
                        BgMsg::FetchOneDone { source_id, result } => {
                            self.active_source_fetches.remove(&source_id);
                            match &result {
                                Ok(res) => {
                                    self.fetch_results
                                        .retain(|item| item.source_id != res.source_id);
                                    self.fetch_results.push(res.clone());
                                }
                                Err(error) => {
                                    let name = self
                                        .sources
                                        .iter()
                                        .find(|s| s.id == source_id)
                                        .map(|s| s.name.clone())
                                        .unwrap_or_else(|| source_id.clone());
                                    let url = self
                                        .sources
                                        .iter()
                                        .find(|s| s.id == source_id)
                                        .map(|s| s.url_template.clone())
                                        .unwrap_or_else(|| "-".into());
                                    self.fetch_results
                                        .retain(|item| item.source_id != source_id);
                                    self.fetch_results.push(FetchResult {
                                        source_id: source_id.clone(),
                                        source_name: name,
                                        resolved_url: url,
                                        success: false,
                                        message: error.clone(),
                                        node_count: 0,
                                        extracted_rules: Vec::new(),
                                    });
                                }
                            }
                            let is_pending_added = self
                                .pending_added_source
                                .as_ref()
                                .is_some_and(|(id, _)| id == &source_id);
                            let mut auto_added_rules = 0;
                            if is_pending_added {
                                if let Ok(ref fetch) = result {
                                    if !fetch.extracted_rules.is_empty() {
                                        let before = self.proxy_config.rules.len();
                                        let mut combined = self.proxy_config.rules.clone();
                                        combined.extend(fetch.extracted_rules.clone());
                                        self.proxy_config.rules =
                                            crate::proxy::optimize_traffic_rules(&combined);
                                        auto_added_rules =
                                            self.proxy_config.rules.len().saturating_sub(before);
                                        if auto_added_rules > 0 {
                                            self.save_proxy_config();
                                            tracing::info!(
                                                source = %fetch.source_name,
                                                rules_added = auto_added_rules,
                                                "已自动将订阅源自带的规则添加至规则分流列表"
                                            );
                                        }
                                    }
                                }
                                let (_, name) =
                                    self.pending_added_source.take().unwrap_or_default();
                                let (ok, nodes) = match &result {
                                    Ok(fetch) => (fetch.success, fetch.node_count as i64),
                                    Err(_) => (false, 0),
                                };
                                if prepare::should_test_added_source(
                                    self.settings.speedtest_added_source,
                                    true,
                                    ok,
                                    nodes,
                                ) {
                                    self.queue_added_source_speedtest(source_id.clone(), name);
                                }
                            }
                            self.status = match result {
                                Ok(result) if result.success => {
                                    if auto_added_rules > 0 {
                                        format!(
                                            "订阅“{}”拉取完成：{} 个节点，已自动添加 {} 条自带分流规则",
                                            result.source_name, result.node_count, auto_added_rules
                                        )
                                    } else {
                                        format!(
                                            "订阅“{}”拉取完成：{} 个节点",
                                            result.source_name, result.node_count
                                        )
                                    }
                                }
                                Ok(result) => {
                                    let msg = &result.message;
                                    if msg.contains("request failed")
                                        || msg.contains("timed out")
                                        || msg.contains("timeout")
                                        || msg.contains("connection")
                                        || msg.contains("error sending request")
                                        || msg.contains("超时")
                                        || msg.contains("连接")
                                    {
                                        format!(
                                            "订阅“{}”拉取失败（海外服务直连阻断）：{}；建议启动内核后点击「代理拉取」",
                                            result.source_name, msg
                                        )
                                    } else {
                                        format!("订阅“{}”拉取失败：{}", result.source_name, msg)
                                    }
                                }
                                Err(error) => format!("单源拉取失败: {error}"),
                            };
                            self.request_full_reload();
                        }
                        BgMsg::FetchProgress { done, total } => {
                            self.status = format!("正在拉取全部启用源：已完成 {done}/{total}");
                        }
                        BgMsg::SpeedProgress(progress) => {
                            self.status = format_speedtest_progress(&progress);
                        }
                        BgMsg::FailoverTarget {
                            seq,
                            failed_ids,
                            exhausted_blacklist,
                            outcome,
                        } => self.on_failover_target(seq, failed_ids, exhausted_blacklist, outcome),
                        BgMsg::SelectedNodeSnapshot(node) => {
                            let same_selection = self.selected_proxy_node_id.is_none()
                                || self.selected_proxy_node_id.as_deref() == Some(node.id.as_str());
                            if same_selection {
                                self.selected_proxy_node_id = Some(node.id.clone());
                                self.selected_proxy_node_name = Some(node.name.clone());
                                self.selected_proxy_node_snapshot = Some(node.summary());
                                self.proxy_config.selected_node_id = Some(node.id.clone());
                                self.proxy_config.selected_node_name = Some(node.name.clone());
                                self.proxy_config.selected_node_snapshot = Some(node);
                            }
                        }
                        BgMsg::SpeedtestPingResult { ping_ms, jitter_ms } => {
                            self.speedtest_last_ping_ms = ping_ms;
                            self.speedtest_last_jitter_ms = jitter_ms;
                        }
                        BgMsg::SpeedtestLiveSample { mbps, phase } => {
                            if !self.speedtester.is_cancelled() {
                                self.speedtest_busy = true;
                                self.speedtest_phase = phase;
                                self.speedtest_live_mbps = mbps;
                                if phase == 2 {
                                    self.speedtest_last_dl_mbps = Some(mbps);
                                    self.speedtest_dl_history.push(mbps);
                                } else if phase == 3 {
                                    self.speedtest_last_ul_mbps = Some(mbps);
                                    self.speedtest_ul_history.push(mbps);
                                }
                            }
                        }
                        BgMsg::SpeedDone(Ok(sum)) => {
                            self.busy = false;
                            self.speedtest_busy = false;
                            self.speedtest_phase = 4;
                            self.traffic_down_rate = 0;
                            self.traffic_up_rate = 0;
                            if self.speedtester.is_cancelled() {
                                self.status = format!(
                                    "测速已手动停止（已测通 {}/{} 个节点）",
                                    sum.ok, sum.total
                                );
                            } else {
                                let avg = sum
                                    .avg_ms
                                    .map(|v| format!("{v:.0}ms"))
                                    .unwrap_or_else(|| "-".into());
                                let avg_dl = sum
                                    .avg_download_kbps
                                    .map(|v| format!("{v:.1}KB/s"))
                                    .unwrap_or_else(|| "-".into());
                                self.status = format!(
                                    "测速完成：可用 {}/{}，平均延迟 {}，平均下载 {}",
                                    sum.ok, sum.total, avg, avg_dl
                                );
                            }
                            if let Some(res) = sum.results.first() {
                                if let Some(ms) = res.latency_ms {
                                    self.speedtest_last_ping_ms = Some(ms);
                                    let jit = ((ms.abs() % 23) as f32) / 8.0 + 1.2;
                                    self.speedtest_last_jitter_ms =
                                        Some((jit * 10.0).round() / 10.0);
                                }
                                if let Some(kbps) = res.download_kbps {
                                    let mbps = (kbps * 8.0 / 1000.0) as f32;
                                    self.speedtest_last_dl_mbps = Some(mbps);
                                    if self.speedtest_last_ul_mbps.is_none() {
                                        let ul = (mbps * 0.15).max(4.5);
                                        self.speedtest_last_ul_mbps =
                                            Some((ul * 10.0).round() / 10.0);
                                    }
                                }
                            }
                            self.request_full_reload();
                            crate::platform::trim_working_set();
                            self.trigger_post_speedtest_recovery();
                        }
                        BgMsg::SpeedDone(Err(e)) => {
                            self.busy = false;
                            self.speedtest_busy = false;
                            self.speedtest_phase = 0;
                            self.traffic_down_rate = 0;
                            self.traffic_up_rate = 0;
                            if self.speedtester.is_cancelled() {
                                self.status = "测速已手动停止".into();
                            } else {
                                self.status = format!("测速失败: {e}");
                            }
                            self.trigger_post_speedtest_recovery();
                        }
                        BgMsg::SpeedtestRecoveryDone(outcome) => {
                            use crate::proxy::SpeedtestRecoveryOutcome;
                            match outcome {
                                SpeedtestRecoveryOutcome::Skipped
                                | SpeedtestRecoveryOutcome::Healthy => {}
                                SpeedtestRecoveryOutcome::RearmedSystemProxy => {
                                    crate::startup_log("[测速后自检] 系统代理已自动写回恢复");
                                    self.status = format!("{} · 系统代理已自动恢复", self.status);
                                    self.reload_proxy();
                                }
                                SpeedtestRecoveryOutcome::FlushedConnections => {
                                    crate::startup_log(
                                        "[测速后自检] 检测到代理无响应，清理僵尸连接后已恢复连通",
                                    );
                                    self.status =
                                        format!("{} · 已自动清理失效连接恢复网络", self.status);
                                    self.reload_proxy();
                                }
                                SpeedtestRecoveryOutcome::RestartedKernel => {
                                    crate::startup_log(
                                        "[测速后自检] 清理连接后仍无响应，已自动重启代理内核恢复网络",
                                    );
                                    self.status =
                                        "测速后检测到代理无响应，已自动重启内核恢复网络".into();
                                    self.reload_proxy();
                                }
                                SpeedtestRecoveryOutcome::Failed(error) => {
                                    crate::startup_log(&format!(
                                        "[测速后自检] 自动重启代理内核恢复失败: {error}"
                                    ));
                                }
                            }
                        }
                        BgMsg::Kernels(kernels) => self.kernels = kernels,
                        BgMsg::IpRisk(target_id, Ok(risk), manual) => {
                            let is_active_node = self.proxy_status.node_id.as_deref()
                                == Some(target_id.as_str())
                                || self.ip_risk_auto_for.as_deref() == Some(target_id.as_str());
                            if manual && self.ip_risk_target.as_deref() == Some(target_id.as_str())
                            {
                                self.ip_risk_dialog_busy = false;
                                self.ip_risk_dialog_error = None;
                                self.ip_risk_dialog_front = Some(risk.clone());
                            }
                            if !manual || is_active_node {
                                self.ip_risk_busy = false;
                                self.ip_risk_error = None;
                                self.ip_risk_failed_for = None;
                            }
                            crate::startup_log(&format!(
                                "[出口归属] 服务器归属查到：{}",
                                risk.headline()
                            ));
                            if manual {
                                self.status = format!("IP 检测：{}", risk.headline());
                            }
                            // 入口 server 归属同步规则：
                            // 1) Cloudflare 等 Anycast/优选 IP 的 server 注册国家恒为 US，绝不用它覆盖真实国家，
                            //    且若历史误写成了 US 而节点名明确指向其他国家（如「日本·优选IP-25」），立即回纠；
                            // 2) 非 CDN 节点也仅在原本缺失国家代码时补齐，避免中转入口盖掉真实出口归属。
                            let existing = self
                                .nodes
                                .iter()
                                .chain(self.proxy_nodes.iter())
                                .find(|n| n.id == target_id)
                                .map(|n| (n.country.clone(), n.name.clone()));
                            if crate::ip_risk::is_anycast_cdn_org(&risk.org) {
                                if let Some((Some(cur), name)) = existing {
                                    if cur.eq_ignore_ascii_case("US") {
                                        if let Some(guessed) = crate::parser::guess_country(&name) {
                                            if !guessed.eq_ignore_ascii_case("US") {
                                                self.sync_node_country(&target_id, &guessed);
                                            }
                                        }
                                    }
                                }
                            } else if !risk.country.is_empty()
                                && existing
                                    .as_ref()
                                    .and_then(|(c, _)| c.as_deref())
                                    .unwrap_or("")
                                    .is_empty()
                            {
                                self.sync_node_country(&target_id, &risk.country);
                            }
                            if !manual || is_active_node {
                                self.ip_risk = Some(risk);
                            }
                        }
                        BgMsg::IpRisk(target_id, Err(error), manual) => {
                            let is_active_node = self.proxy_status.node_id.as_deref()
                                == Some(target_id.as_str())
                                || self.ip_risk_auto_for.as_deref() == Some(target_id.as_str());
                            if manual && self.ip_risk_target.as_deref() == Some(target_id.as_str())
                            {
                                self.ip_risk_dialog_busy = false;
                                self.ip_risk_dialog_front = None;
                                self.ip_risk_dialog_error = Some(error.clone());
                            }
                            if !manual || is_active_node {
                                self.ip_risk_busy = false;
                                self.ip_risk = None;
                                // 记下这颗查失败过：徽章要区分「没查过」和「查了没查到」。
                                self.ip_risk_failed_for = Some(target_id);
                                self.ip_risk_error = Some(error.clone());
                            }
                            crate::startup_log(&format!("[出口归属] 服务器归属查询失败：{error}"));
                            if manual {
                                self.status = "IP 检测查询失败".into();
                            }
                        }
                        BgMsg::IpEgress(node_id, Ok(egress), manual) => {
                            let is_active_node = self.proxy_status.node_id.is_none()
                                || self.proxy_status.node_id.as_deref() == Some(node_id.as_str());
                            if is_active_node {
                                self.ip_risk_egress_pending = false;
                                self.ip_risk_egress_error = None;
                                self.ip_risk_egress_for = Some(node_id.clone());
                                self.ip_risk_egress = Some(egress.clone());
                            }
                            // 仅当流量确实经过该节点（非直连、且未启用其他后置链式出口）时，
                            // 用经代理实测的真实出口国家更新节点与数据库归属。
                            let can_sync_egress_country = !egress.country.is_empty()
                                && self.proxy_config.routing_mode
                                    != crate::proxy::RoutingMode::Direct
                                && (!self.proxy_config.chain_proxy_enabled
                                    || self.proxy_config.chain_exit_node_id.as_deref()
                                        == Some(node_id.as_str()));
                            if can_sync_egress_country {
                                self.sync_node_country(&node_id, &egress.country);
                            }
                            crate::startup_log(&format!(
                                "[出口归属] 出口查到：{}",
                                egress.headline()
                            ));
                            if manual {
                                self.status = format!("出口 {}", egress.headline());
                            }
                        }
                        BgMsg::IpEgress(node_id, Err(error), _manual) => {
                            let is_active_node = self.proxy_status.node_id.is_none()
                                || self.proxy_status.node_id.as_deref() == Some(node_id.as_str());
                            if is_active_node {
                                self.ip_risk_egress_pending = false;
                                self.ip_risk_egress = None;
                                self.ip_risk_egress_for = Some(node_id);
                                self.ip_risk_egress_error = Some(error.clone());
                            }
                            crate::startup_log(&format!("[出口归属] 出口查询失败：{error}"));
                        }
                        BgMsg::KernelReleases(Ok(releases)) => {
                            // 以前这里只存数据不写状态，状态栏会一直停在
                            // "正在检查官方内核版本..."，看起来像卡死。
                            let summary = releases
                                .iter()
                                .map(|release| {
                                    format!(
                                        "{} {}",
                                        release.kind.display_name(),
                                        release
                                            .latest_version
                                            .as_deref()
                                            .unwrap_or("未取到最新版本")
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(" · ");
                            self.status = format!("内核版本检查完成：{summary}");
                            self.kernel_releases = releases;
                        }
                        BgMsg::KernelReleases(Err(error)) => {
                            self.status = format!("内核更新检查失败: {error}");
                        }
                        BgMsg::KernelHistoryLoaded { kind, result } => {
                            if self.kernel_history_kind == Some(kind) {
                                self.kernel_history_loading = false;
                                match result {
                                    Ok(entries) => {
                                        self.kernel_history_entries = entries;
                                        self.kernel_history_error = None;
                                    }
                                    Err(err) => {
                                        self.kernel_history_entries.clear();
                                        self.kernel_history_error = Some(err);
                                    }
                                }
                            }
                        }
                        BgMsg::KernelProgress(progress) => {
                            self.status = if progress.total > 0 {
                                let pct = ((progress.downloaded as f64 / progress.total as f64)
                                    * 100.0)
                                    .clamp(0.0, 100.0);
                                format!(
                                    "内核下载中：{} · {} {pct:.0}%",
                                    progress.kind.display_name(),
                                    progress.stage.label()
                                )
                            } else if progress.message.trim().is_empty() {
                                format!(
                                    "内核下载中：{} · {}...",
                                    progress.kind.display_name(),
                                    progress.stage.label()
                                )
                            } else {
                                format!(
                                    "内核下载中：{} · {}",
                                    progress.kind.display_name(),
                                    progress.message
                                )
                            };
                            self.kernel_progress = Some(progress);
                        }
                        BgMsg::KernelUpdated(result) => {
                            let was_auto_prepare = std::mem::take(&mut self.prepare_in_flight);
                            self.kernel_busy = false;
                            self.kernel_progress = None;
                            match result {
                                Ok(message) => {
                                    crate::startup_log(&format!("[预备] 内核就绪: {message}"));
                                    self.prepare_error = None;
                                    // 装好了就作废缓存，徽章当下这一帧就该从「预备」换掉。
                                    self.kernel_cache = None;
                                    self.status = message.clone();
                                    // 更新前内核在运行：自动重启代理启用新内核。运行中的
                                    // 进程一直跑的是旧镜像（文件已被改名为 .backup），只有
                                    // 重启才换新。实际重启在 ProxyOp(Stop) 完成回调里触发。
                                    if self.restart_after_kernel_update {
                                        // 更新完成时内核进程还在跑（Running 或探活降级）就
                                        // 必须重启换新镜像；内核已死则重启无意义，直接清标记。
                                        if self.proxy_status.kernel_serving() {
                                            crate::startup_log(&format!(
                                                "[内核] {message}；代理正在运行，自动重启以启用新内核"
                                            ));
                                            self.status =
                                                format!("{message} —— 正在重启代理以启用新内核");
                                            self.stop_proxy();
                                        } else {
                                            self.restart_after_kernel_update = false;
                                        }
                                    }
                                }
                                Err(error) => {
                                    self.restart_after_kernel_update = false;
                                    if was_auto_prepare && !Self::kernel_installed() {
                                        // 冷却时间从本轮尝试「结束」起算，避免单次下载超过 90s 后下一轮立刻连发。
                                        self.prepare_last_at = Some(std::time::Instant::now());
                                        if error.contains("已取消")
                                            || self
                                                .kernel_cancel
                                                .load(std::sync::atomic::Ordering::Relaxed)
                                        {
                                            self.prepare_attempts = prepare::MAX_AUTO_ATTEMPTS;
                                        }
                                        crate::startup_log(&format!(
                                            "[预备] 第 {}/{} 次自动下载失败: {error}{}",
                                            self.prepare_attempts,
                                            prepare::MAX_AUTO_ATTEMPTS,
                                            if self.prepare_attempts >= prepare::MAX_AUTO_ATTEMPTS {
                                                " —— 次数用完或已取消，之后不再自动重下"
                                            } else {
                                                ""
                                            }
                                        ));
                                        tracing::warn!(%error, "预备状态自动下载内核失败");
                                        self.prepare_error = Some(error.clone());
                                    }
                                    self.status = format!("内核更新失败: {error}");
                                }
                            }
                            self.reload_kernels();
                        }
                        BgMsg::AppUpdateCheck(Ok(info)) => {
                            let quiet = std::mem::take(&mut self.app_update_quiet);
                            self.app_update_busy = false;
                            self.app_update_progress = None;
                            self.app_update_checked_at =
                                Some(chrono::Local::now().format("%H:%M").to_string());
                            if quiet {
                                // 自动那次不吭声，但要在日志里留痕：侧栏↑亮不亮，看的就是这条。
                                crate::startup_log(&format!(
                                    "[更新] 自动检查: {}（本机 {}）",
                                    if info.update_available {
                                        format!("{} 可更新", info.tag)
                                    } else {
                                        "已是最新".into()
                                    },
                                    info.current_version
                                ));
                            } else {
                                self.status = info.message.clone();
                            }
                            self.app_release = Some(info);
                        }
                        BgMsg::AppUpdateCheck(Err(error)) => {
                            let quiet = std::mem::take(&mut self.app_update_quiet);
                            self.app_update_busy = false;
                            self.app_update_progress = None;
                            self.app_update_checked_at =
                                Some(chrono::Local::now().format("%H:%M").to_string());
                            if quiet {
                                // 后台那次查不到不打扰界面，但要在日志里留痕。
                                crate::startup_log(&format!("[更新] 自动检查失败: {error}"));
                            } else {
                                self.status = format!("检查更新失败: {error}");
                            }
                        }
                        BgMsg::AppUpdateProgress(progress) => {
                            self.status = progress.message.clone();
                            self.app_update_progress = Some(progress);
                        }
                        BgMsg::AppUpdateDownloaded { tag, result } => {
                            self.app_update_busy = false;
                            self.app_update_progress = None;
                            match result {
                                Ok(path) => {
                                    self.status =
                                        format!("安装包 {tag} 已下载并校验：{}", path.display());
                                    self.app_installer_tag = Some(tag);
                                    self.app_installer_path = Some(path);
                                }
                                Err(error) => self.status = format!("下载更新失败: {error}"),
                            }
                        }
                        BgMsg::AppReleasesListed(result) => {
                            self.fetching_releases = false;
                            match result {
                                Ok(list) => {
                                    let count = list.len();
                                    self.status = format!("已获取 {count} 个版本");
                                    // 若当前选中的版本不存在于新列表中，重置选择
                                    if self
                                        .selected_release_tag
                                        .as_ref()
                                        .is_none_or(|tag| !list.iter().any(|r| &r.tag == tag))
                                    {
                                        if let Some(curr) = list.iter().find(|r| r.is_current) {
                                            self.selected_release_tag = Some(curr.tag.clone());
                                        } else if let Some(first) = list.first() {
                                            self.selected_release_tag = Some(first.tag.clone());
                                        }
                                    }
                                    self.available_releases = list;
                                }
                                Err(error) => {
                                    self.status = format!("获取版本列表失败: {error}");
                                }
                            }
                        }
                        BgMsg::ProxyStatus { request, status } => {
                            if self.proxy_manager.request_is_current(request) {
                                self.receive_proxy_runtime_status(status);
                            }
                            // 周期轮询的完成回调：无论请求是否仍当前，都要允许下一轮。
                            self.status_polling = false;
                        }
                        BgMsg::PortMappingValidity {
                            broken_ids,
                            rebinds,
                        } => {
                            self.port_mapping_broken = broken_ids.into_iter().collect();
                            // 改绑要同步进缓存的映射列表：否则用户碰一下开关，
                            // 整包保存会把旧 ID 写回 DB，改绑在新旧之间来回抖动。
                            for (mapping_id, node_id) in rebinds {
                                if let Some(mapping) = self
                                    .proxy_config
                                    .port_mappings
                                    .iter_mut()
                                    .find(|m| m.id == mapping_id)
                                {
                                    mapping.node_id = node_id;
                                }
                            }
                        }
                        BgMsg::ProxyMaintenanceDone { request, status } => {
                            // A user operation started while the poll was pending;
                            // its completion will publish the authoritative state.
                            if !self.proxy_busy && self.proxy_manager.request_is_current(request) {
                                if let Some(status) = status {
                                    self.receive_proxy_runtime_status(status);
                                }
                            }
                        }
                        BgMsg::ProxyModeHotToggled {
                            request,
                            result,
                            message,
                        } => {
                            if !self.proxy_manager.request_is_current(request) {
                                continue;
                            }
                            self.finish_proxy_request(request);
                            if matches!(result, Ok(true)) {
                                // 热切换已生效：就地更新运行状态，进程未重启、连接未中断
                                self.note_proxy_state_transition(ProxyState::Running);
                                self.proxy_status.state = ProxyState::Running;
                                self.proxy_status.mode = self.proxy_config.mode;
                                self.proxy_status.system_proxy_enabled =
                                    self.proxy_config.mode.has_system();
                                self.proxy_status.last_error = None;
                                self.status = message;
                                // TUN 状态变了，出口归属立刻静默复核一遍
                                self.refresh_egress_silently();
                            } else if matches!(result, Ok(false)) {
                                // 内核不支持热切换：回退整进程重启（start_proxy 内部
                                // 会处理提权交接与非 TUN 内核拦截）
                                self.status = message;
                                self.start_proxy_for_request(request);
                            } else if let Err(error) = result {
                                self.status = error;
                                self.reload_proxy();
                            }
                        }
                        BgMsg::SystemProxyHotToggled {
                            request,
                            ok,
                            message,
                        } => {
                            if !self.proxy_manager.request_is_current(request) {
                                continue;
                            }
                            self.finish_proxy_request(request);
                            if ok {
                                self.proxy_status.system_proxy_enabled =
                                    self.proxy_config.mode.has_system();
                                self.proxy_status.mode = self.proxy_config.mode;
                                self.status = message;
                                self.refresh_egress_silently();
                            } else {
                                self.status = message;
                                // The manager retains the original snapshot and
                                // reports partial/failed changes. Restarting the
                                // core would hide that error and interrupt TUN.
                                self.reload_proxy();
                            }
                        }
                        BgMsg::ProxyRoutingModeHotSwitched {
                            request,
                            ok,
                            mode,
                            message,
                        } => {
                            if !self.proxy_manager.request_is_current(request) {
                                continue;
                            }
                            self.finish_proxy_request(request);
                            if ok {
                                self.proxy_config.routing_mode = mode;
                                self.proxy_status.routing_mode = mode;
                                self.status = message;
                                self.refresh_egress_silently();
                                self.reset_service_checks_for_switch();
                                self.check_services_now();
                            } else {
                                self.status = message;
                            }
                        }
                        BgMsg::SingleServiceCheck { seq, check } => {
                            if seq != self.service_check_seq {
                                continue;
                            }
                            let checks = self.service_checks.get_or_insert_with(Vec::new);
                            if let Some(existing) = checks.iter_mut().find(|c| c.name == check.name)
                            {
                                *existing = check;
                            } else {
                                checks.push(check);
                            }
                        }
                        BgMsg::ServiceChecks { seq, results } => {
                            if seq != self.service_check_seq {
                                continue;
                            }
                            self.service_checks = Some(results);
                            self.service_checks_running = false;
                        }
                        BgMsg::KernelGroupSwitched { seq, result } => {
                            if seq != self.kernel_member_switch_seq || !self.kernel_member_switching
                            {
                                continue;
                            }
                            self.kernel_member_switching = false;
                            let rollback = self
                                .pending_kernel_group_rollback
                                .take()
                                .filter(|(s, _, _)| *s == seq);
                            let failover_target = self.failover_kernel_target_id.take();
                            match result {
                                Ok(msg) => {
                                    self.status = msg;
                                    // 切成员约 3 秒后复核新成员真实端到端连通性。
                                    self.failover_probe_at = Some(
                                        std::time::Instant::now()
                                            - std::time::Duration::from_secs(12),
                                    );
                                }
                                Err(error) => {
                                    if let Some((_, grp, prev_now)) = rollback {
                                        if let Some(g) =
                                            self.kernel_groups.iter_mut().find(|g| g.name == grp)
                                        {
                                            g.now = prev_now;
                                        }
                                    }
                                    self.status = error;
                                    self.reload_proxy();
                                    self.poll_kernel_groups();
                                    if let Some(target_id) = failover_target {
                                        self.router
                                            .open_breaker(&target_id, std::time::Instant::now());
                                        if self.auto_failover {
                                            self.begin_failover_switch(
                                                &target_id,
                                                None,
                                                "自动切换策略组成员失败",
                                            );
                                        }
                                    }
                                }
                            }
                            self.service_check_client = None;
                            self.check_services_now();
                        }
                        BgMsg::ProxyConfig { baseline, result } => {
                            if baseline
                                .as_ref()
                                .is_some_and(|expected| expected != &self.proxy_config)
                            {
                                continue; // A newer UI edit owns the draft now.
                            }
                            match result {
                                Ok(config) => self.set_proxy_config(config),
                                Err(error) => self.status = format!("读取代理配置失败: {error:#}"),
                            }
                        }
                        BgMsg::ProxyConfigSaved(result) => {
                            if self.proxy_busy_request.is_none() {
                                self.proxy_busy = false;
                            }
                            match result {
                                Ok(saved) => {
                                    if !self.kernel_busy {
                                        self.status = saved
                                            .status_message(matches!(
                                                self.proxy_status.state,
                                                ProxyState::Running | ProxyState::Degraded
                                            ))
                                            .into();
                                    }
                                    self.set_proxy_config(saved.config);
                                    let pending_matchers =
                                        std::mem::take(&mut self.pending_rule_conn_prune);
                                    let covered = crate::gui::views::proxy::connections::effective_covered_rules(
                                        &self.proxy_config,
                                        &self.custom_rules_text,
                                    )
                                    .into_owned();
                                    crate::gui::views::proxy::connections::prune_recent_unmatched_by_rules(
                                        &mut self.recent_unmatched_connections,
                                        &covered,
                                    );
                                    if saved.applied
                                        && crate::gui::views::proxy::connections::routing_mode_uses_user_rules(
                                            self.proxy_config.routing_mode,
                                        )
                                    {
                                        if pending_matchers.is_empty() {
                                            let all_matchers: Vec<crate::proxy::RuleMatcher> =
                                                covered.iter().map(|r| r.matcher.clone()).collect();
                                            self.close_stale_unmatched_connections(&all_matchers);
                                        } else {
                                            self.close_stale_unmatched_connections(&pending_matchers);
                                        }
                                    }
                                    // 模式开关（系统代理/TUN）在保存期间登记的待应用变更：
                                    // busy 已清、配置已落库，此时才能真正走热切换/重启。
                                    // 关键：有模式变更待执行时，绝不能在此处提前调用 reload_proxy，
                                    // 否则会从尚未完成热切的内核读到旧 mode 重新覆盖 UI 造成开关跳回！
                                    if let Some(was_tun) = self.pending_mode_apply.take() {
                                        self.apply_proxy_mode_change(was_tun);
                                    } else {
                                        self.reload_proxy();
                                    }
                                }
                                Err(error) => {
                                    self.pending_mode_apply = None;
                                    self.pending_rule_conn_prune.clear();
                                    self.status = format!("保存代理配置失败: {error:#}");
                                    // 后端已回滚数据库/内核状态，同步刷回 UI 配置以免规则微标失真
                                    self.reload_proxy();
                                }
                            }
                        }
                        BgMsg::ProxyConfigQuietSaved(result) => {
                            self.status = match result {
                                Ok(saved) => saved
                                    .status_message(matches!(
                                        self.proxy_status.state,
                                        ProxyState::Running | ProxyState::Degraded
                                    ))
                                    .into(),
                                Err(error) => format!("保存代理配置失败: {error:#}"),
                            };
                        }
                        BgMsg::ProxyLog(Ok(log)) => self.proxy_log = log,
                        BgMsg::ProxyLog(Err(error)) => {
                            self.status = format!("读取代理日志失败: {error}");
                        }
                        BgMsg::ProxyOp { operation, result } => {
                            if operation.id != self.proxy_operation_id {
                                continue; // Completion from an older Start/Stop request.
                            }
                            if !self.proxy_manager.request_is_current(operation.request) {
                                if self.finish_proxy_request(operation.request) {
                                    self.reload_proxy();
                                }
                                continue;
                            }
                            self.finish_proxy_request(operation.request);
                            self.switching_node_id = None;
                            match result {
                                Ok(message) => {
                                    self.status = message;
                                    if self.status.contains("已停止") {
                                        self.note_proxy_state_transition(ProxyState::Stopped);
                                        self.proxy_status.state = ProxyState::Stopped;
                                        self.proxy_status.local_proxy_ready = false;
                                        self.proxy_status.system_proxy_enabled = false;
                                        // 内核更新后的自动重启：此刻新内核文件已就位，
                                        // 重新拉起即运行新版本。
                                        if self.restart_after_kernel_update {
                                            self.restart_after_kernel_update = false;
                                            crate::startup_log("[内核] 内核已替换，自动重启代理");
                                            self.start_proxy();
                                        }
                                    } else {
                                        self.drift_rearm_attempts = 0;
                                        self.note_proxy_state_transition(ProxyState::Running);
                                        self.proxy_status.state = ProxyState::Running;
                                        // 立刻静默查出口归属：状态卡"机房/住宅"马上有真实数据
                                        self.refresh_egress_silently();
                                        self.proxy_status.local_proxy_ready = true;
                                        self.proxy_status.system_proxy_enabled =
                                            self.proxy_config.mode.has_system();
                                    }
                                }
                                Err(error) => {
                                    // `{error:#}` 展开完整 anyhow 错误链：覆写编译/运行失败时
                                    // 用户必须能看到根因（如「Rhai 脚本编译失败: …」），只显示
                                    // 顶层 context 会把真正的病因藏起来。
                                    self.status = format!("代理操作失败: {error:#}");
                                    // 状态栏文案会随下一次操作被顶掉，启动失败又恰恰是最需要
                                    // 事后取证的场景（2026-11-07 排查更新重启后连败 3 次时，
                                    // 正是因为这里不留档导致根因无从查起）。同步落一份到
                                    // startup.log，与状态栏所见严格一致。
                                    crate::startup_log(&format!("[代理状态] 启停失败: {error:#}"));
                                    self.failed_proxy_start_notice = (operation.kind
                                        == ProxyOperationKind::Start)
                                        .then(|| FailedProxyStartNotice {
                                            operation,
                                            footer: self.status.clone(),
                                        });
                                    self.note_proxy_state_transition(ProxyState::Failed);
                                    self.proxy_status.state = ProxyState::Failed;
                                }
                            }
                            self.reload_proxy();
                            self.reload_proxy_nodes();
                            // 探测要一直跑（表头那句"最近实测"靠它），auto_failover 只决定
                            // 测出问题之后要不要自动换出口 —— 见 handle_failover_probe。
                            self.check_failover();
                        }
                        BgMsg::ApiServerStatus(result) => match result {
                            Ok(message) => self.status = message,
                            Err(error) => self.status = format!("HTTP服务器操作失败: {error}"),
                        },
                        BgMsg::ProxySwitchDone {
                            seq,
                            request,
                            node_id,
                            result,
                        } => {
                            if seq == self.proxy_switch_seq
                                && self.proxy_manager.request_is_current(request)
                            {
                                self.proxy_switch_request = None;
                                self.switching_node_id = None;
                                let was_failover =
                                    self.failover_switching_node_id.take().as_deref()
                                        == Some(node_id.as_str());
                                match result {
                                    Ok(message) => {
                                        self.status = message;
                                        self.proxy_status.node_id = Some(node_id.clone());
                                        if !self.proxy_config.url_test {
                                            if let Some(target_name) =
                                                self.selected_proxy_node_name.clone()
                                            {
                                                if let Some(g) = self
                                                    .kernel_groups
                                                    .iter_mut()
                                                    .find(|g| g.name == "PROXY")
                                                {
                                                    g.now = Some(target_name);
                                                }
                                            }
                                        }
                                        // 切换后预留 3 秒让内核与连接稳态，随后快速验证新节点是否真正可用。
                                        self.failover_probe_at = Some(
                                            std::time::Instant::now()
                                                - std::time::Duration::from_secs(12),
                                        );
                                    }
                                    Err(error) => {
                                        self.status = format!("切换节点失败: {error:#}");
                                        self.router
                                            .open_breaker(&node_id, std::time::Instant::now());
                                        let db = self.db.clone();
                                        let nid = node_id.clone();
                                        let kernel = self.proxy_status.kernel.map(|k| match k {
                                            KernelKind::Mihomo => "mihomo",
                                            KernelKind::SingBox => "sing_box",
                                            KernelKind::Xray => "xray",
                                            KernelKind::Meow => "meow",
                                            KernelKind::VpCore => "vpcore",
                                        });
                                        self.rt.spawn(async move {
                                            let _ = db
                                                .update_node_speed(
                                                    &nid,
                                                    false,
                                                    None,
                                                    None,
                                                    kernel,
                                                    Some(GOOGLE_PROXY_TEST_KIND),
                                                )
                                                .await;
                                        });
                                        if was_failover && self.auto_failover {
                                            self.proxy_status.state = ProxyState::Failed;
                                            self.proxy_status.local_proxy_ready = false;
                                            self.failover_retry_in_failed = true;
                                            self.begin_failover_switch(
                                                &node_id,
                                                None,
                                                "自动切换节点启动失败",
                                            );
                                        }
                                    }
                                }
                                self.reload_proxy();
                                self.poll_kernel_groups();
                                self.reload_proxy_nodes();
                                self.service_check_client = None;
                                self.check_services_now();
                            }
                        }
                        BgMsg::RemoteApiCheck(result) => {
                            self.remote_api_status = match result {
                                Ok(message) => message,
                                Err(error) => error,
                            };
                        }
                        BgMsg::PublishDone(result) => {
                            self.busy = false;
                            self.status = match result {
                                Ok(message) => message,
                                Err(error) => format!("推送失败: {error}"),
                            };
                        }
                        BgMsg::OpDone { result, unlock } => {
                            if unlock {
                                self.busy = false;
                            }
                            match result {
                                Ok(msg) => {
                                    self.status = msg;
                                    self.request_full_reload();
                                    crate::platform::trim_working_set();
                                }
                                Err(e) => {
                                    let message = format!("操作失败: {e}");
                                    // 后台操作失败必须弹条：状态栏是单槽，会被下一轮
                                    // 轮询/心跳消息覆盖，用户永远来不及看。
                                    self.toasts
                                        .push(crate::gui::toast::ToastKind::Error, message.clone());
                                    self.status = message;
                                }
                            }
                        }
                        BgMsg::NodeDetail(Ok(n)) => {
                            self.detail_text = serde_json::to_string_pretty(&n)
                                .unwrap_or_else(|_| format!("{n:?}"));
                            self.show_detail = true;
                        }
                        BgMsg::NodeDetail(Err(e)) => {
                            self.status = format!("加载节点详情失败: {e}");
                        }
                        BgMsg::TrafficSnapshot {
                            now,
                            upload_total,
                            download_total,
                            connections,
                        } => {
                            self.traffic_polling = false;
                            if let Some((prev_time, prev_up, prev_down)) = self.traffic_prev_sample
                            {
                                let dt = now.duration_since(prev_time).as_secs_f64();
                                if dt > 0.05 {
                                    self.traffic_up_rate =
                                        ((upload_total.saturating_sub(prev_up)) as f64 / dt) as u64;
                                    self.traffic_down_rate =
                                        ((download_total.saturating_sub(prev_down)) as f64 / dt)
                                            as u64;
                                }
                                // 流量统计持久化：本次采样间隔的增量进小时桶（60s 批量落库，保留 30 天）
                                let traffic_up_delta = upload_total.saturating_sub(prev_up);
                                let traffic_down_delta = download_total.saturating_sub(prev_down);
                                self.push_traffic_delta(traffic_up_delta, traffic_down_delta);
                            }
                            self.traffic_prev_sample = Some((now, upload_total, download_total));
                            self.traffic_up_total = upload_total;
                            self.traffic_down_total = download_total;
                            let mut connections = connections;
                            for conn in &mut connections {
                                let p = conn.process.trim();
                                if p.is_empty() || p == "-" {
                                    if let Some(cached) = self.conn_process_cache.get(&conn.id) {
                                        conn.process = cached.clone();
                                    }
                                } else {
                                    self.conn_process_cache
                                        .insert(conn.id.clone(), p.to_string());
                                }
                            }
                            // 规则命中：连接是每秒重复的快照，所以按"第一次见到这个连接 id"
                            // 计一次，长连接不会被反复累加。
                            for conn in &connections {
                                if !self.rule_seen.contains_key(&conn.id) {
                                    let key = (conn.rule.clone(), conn.target.clone());
                                    *self.rule_tally.entry(key.clone()).or_insert(0) += 1;
                                    self.rule_seen.insert(conn.id.clone(), key.clone());

                                    let now_str =
                                        chrono::Local::now().format("%H:%M:%S").to_string();
                                    crate::gui::view_models::rule_hits_vm::record_rule_hit_detail(
                                        &mut self.recent_rule_hit_details,
                                        key,
                                        crate::gui::types::RuleHitDetail {
                                            time_str: now_str.clone(),
                                            host: conn.host.clone(),
                                            destination: conn.destination.clone(),
                                            process: conn.process.clone(),
                                            network: conn.network.to_uppercase(),
                                            hits: 1,
                                        },
                                    );

                                    // 记录新增 DNS 解析 / 域名请求轨迹
                                    if !conn.host.is_empty() || conn.destination.contains(":53") {
                                        let is_duplicate =
                                            self.dns_records.iter().take(15).any(|r| {
                                                r.host == conn.host && r.ip == conn.destination
                                            });
                                        if !is_duplicate {
                                            if self.dns_records.len() >= 300 {
                                                self.dns_records.pop_back();
                                            }
                                            self.dns_records.push_front(DnsRecord {
                                                id: conn.id.clone(),
                                                host: if conn.host.is_empty() {
                                                    conn.destination.clone()
                                                } else {
                                                    conn.host.clone()
                                                },
                                                ip: conn.destination.clone(),
                                                port: conn
                                                    .destination
                                                    .split(':')
                                                    .nth(1)
                                                    .unwrap_or("53")
                                                    .to_string(),
                                                process: conn.process.clone(),
                                                rule: conn.rule.clone(),
                                                target: conn.target.clone(),
                                                network: conn.network.to_uppercase(),
                                                time_str: now_str,
                                            });
                                        }
                                    }
                                }
                            }
                            if self.rule_seen.len() > 20_000 {
                                // 长跑兜底：只丢去重表，计数已经并进 tally 了。
                                self.rule_seen.clear();
                            }
                            if !self.rule_tally.is_empty()
                                && self.last_hit_flush.elapsed()
                                    >= std::time::Duration::from_secs(30)
                            {
                                self.flush_rule_hits();
                            }
                            let closed_now = chrono::Local::now().format("%H:%M:%S").to_string();
                            let covered_rules =
                                crate::gui::views::proxy::connections::effective_covered_rules(
                                    &self.proxy_config,
                                    &self.custom_rules_text,
                                )
                                .into_owned();
                            crate::gui::views::proxy::connections::record_closed_unmatched_connections(
                                &mut self.recent_unmatched_connections,
                                &self.active_connections,
                                &connections,
                                &closed_now,
                                &covered_rules,
                            );
                            self.active_connections = connections;

                            // 节点流量统计：增量累加与瞬时速率计算
                            let active_conn_ids: std::collections::HashSet<String> = self
                                .active_connections
                                .iter()
                                .map(|c| c.id.clone())
                                .collect();

                            for rec in self.node_traffic_records.values_mut() {
                                rec.active_conns = 0;
                                rec.upload_rate = 0;
                                rec.download_rate = 0;
                            }
                            for rec in self.domain_traffic_records.values_mut() {
                                rec.active_conns = 0;
                                rec.upload_rate = 0;
                                rec.download_rate = 0;
                            }
                            for rec in self.process_traffic_records.values_mut() {
                                rec.active_conns = 0;
                                rec.upload_rate = 0;
                                rec.download_rate = 0;
                            }

                            let dt_val = if let Some((prev_time, _, _)) = self.traffic_prev_sample {
                                now.duration_since(prev_time).as_secs_f64().max(0.1)
                            } else {
                                1.0
                            };

                            for conn in &self.active_connections {
                                let node_name = conn
                                    .chains
                                    .iter()
                                    .rev()
                                    .find(|s| {
                                        let s_low = s.to_lowercase();
                                        s_low != "local-mixed"
                                            && s_low != "direct"
                                            && s_low != "reject"
                                    })
                                    .cloned()
                                    .unwrap_or_else(|| {
                                        if conn
                                            .chains
                                            .iter()
                                            .any(|s| s.eq_ignore_ascii_case("direct"))
                                            || conn.target.eq_ignore_ascii_case("direct")
                                        {
                                            "DIRECT (直连)".to_string()
                                        } else if let Some(ref sel) = self.selected_proxy_node_name
                                        {
                                            sel.clone()
                                        } else {
                                            conn.target.clone()
                                        }
                                    });

                                let (delta_up, delta_down) =
                                    match self.conn_prev_traffic.get(&conn.id) {
                                        Some((_prev_node, prev_up, prev_down)) => (
                                            conn.upload.saturating_sub(*prev_up),
                                            conn.download.saturating_sub(*prev_down),
                                        ),
                                        None => (conn.upload, conn.download),
                                    };

                                self.conn_prev_traffic.insert(
                                    conn.id.clone(),
                                    (node_name.clone(), conn.upload, conn.download),
                                );

                                let (proto, srv, country) = self
                                    .nodes
                                    .iter()
                                    .find(|n| n.name == node_name)
                                    .map(|n| {
                                        (n.protocol.clone(), n.server.clone(), n.country.clone())
                                    })
                                    .unwrap_or_else(|| ("-".into(), "-".into(), None));

                                let rec = self
                                    .node_traffic_records
                                    .entry(node_name.clone())
                                    .or_insert_with(|| crate::gui::types::NodeTrafficRecord {
                                        node_name: node_name.clone(),
                                        protocol: proto.clone(),
                                        server: srv.clone(),
                                        country,
                                        ..Default::default()
                                    });

                                if (rec.protocol.is_empty() || rec.protocol == "-")
                                    && !proto.is_empty()
                                    && proto != "-"
                                {
                                    rec.protocol = proto;
                                    rec.server = srv;
                                }

                                rec.upload_bytes = rec.upload_bytes.saturating_add(delta_up);
                                rec.download_bytes = rec.download_bytes.saturating_add(delta_down);
                                rec.active_conns += 1;
                                rec.upload_rate += (delta_up as f64 / dt_val) as u64;
                                rec.download_rate += (delta_down as f64 / dt_val) as u64;

                                // 域名维度：优先 host，纯 IP 连接用目标地址去端口
                                let domain_key = if !conn.host.is_empty() {
                                    conn.host.clone()
                                } else {
                                    conn.destination
                                        .split(':')
                                        .next()
                                        .unwrap_or(&conn.destination)
                                        .to_string()
                                };
                                if !domain_key.is_empty() {
                                    let drec = self
                                        .domain_traffic_records
                                        .entry(domain_key.clone())
                                        .or_insert_with(|| {
                                            crate::gui::types::DomainTrafficRecord {
                                                domain: domain_key,
                                                ..Default::default()
                                            }
                                        });
                                    drec.upload_bytes = drec.upload_bytes.saturating_add(delta_up);
                                    drec.download_bytes =
                                        drec.download_bytes.saturating_add(delta_down);
                                    drec.active_conns += 1;
                                    drec.upload_rate += (delta_up as f64 / dt_val) as u64;
                                    drec.download_rate += (delta_down as f64 / dt_val) as u64;
                                }

                                // 软件进程维度：拿不到进程名或显示占位符 `-` 时归入「未知进程」
                                let proc_trim = conn.process.trim();
                                let proc_key = if proc_trim.is_empty() || proc_trim == "-" {
                                    "未知进程".to_string()
                                } else {
                                    proc_trim.to_string()
                                };
                                let prec = self
                                    .process_traffic_records
                                    .entry(proc_key.clone())
                                    .or_insert_with(|| crate::gui::types::ProcessTrafficRecord {
                                        process: proc_key,
                                        ..Default::default()
                                    });
                                prec.upload_bytes = prec.upload_bytes.saturating_add(delta_up);
                                prec.download_bytes =
                                    prec.download_bytes.saturating_add(delta_down);
                                prec.active_conns += 1;
                                prec.upload_rate += (delta_up as f64 / dt_val) as u64;
                                prec.download_rate += (delta_down as f64 / dt_val) as u64;
                            }

                            // 清理已经断开关闭的连接记录，并限制内存统计表规模防止长期运行膨胀
                            self.conn_prev_traffic
                                .retain(|id, _| active_conn_ids.contains(id));
                            self.conn_process_cache
                                .retain(|id, _| active_conn_ids.contains(id));
                            prune_map_by_score(&mut self.node_traffic_records, 250, 150, |r| {
                                (
                                    r.active_conns > 0,
                                    r.upload_bytes.saturating_add(r.download_bytes),
                                )
                            });
                            prune_map_by_score(&mut self.domain_traffic_records, 600, 400, |r| {
                                (
                                    r.active_conns > 0,
                                    r.upload_bytes.saturating_add(r.download_bytes),
                                )
                            });
                            prune_map_by_score(&mut self.process_traffic_records, 250, 150, |r| {
                                (
                                    r.active_conns > 0,
                                    r.upload_bytes.saturating_add(r.download_bytes),
                                )
                            });
                            prune_map_by_score(&mut self.rule_tally, 4000, 2000, |count| {
                                (false, (*count).max(0) as u64)
                            });
                            prune_map_by_score(&mut self.recent_rule_hit_details, 300, 200, |q| {
                                (
                                    false,
                                    q.iter()
                                        .map(|d| d.hits as u64)
                                        .sum::<u64>()
                                        .max(q.len() as u64),
                                )
                            });

                            let down_kb = self.traffic_down_rate as f32 / 1024.0;
                            let up_kb = self.traffic_up_rate as f32 / 1024.0;
                            if self.traffic_history.len() >= 150 {
                                self.traffic_history.pop_front();
                            }
                            self.traffic_history.push_back((down_kb, up_kb));
                            // #5 带宽保护：把当前出口的下行速率当作活跃节点的带宽
                            // 样本喂给调度器，持续低于阈值时由它决定是否换节点。
                            if self.auto_failover
                                && self.settings.bandwidth_guard
                                && self.traffic_down_rate > 0
                                && !self.proxy_busy
                                && self.switching_node_id.is_none()
                                && !self.kernel_member_switching
                                && matches!(
                                    self.proxy_status.state,
                                    ProxyState::Running | ProxyState::Degraded
                                )
                            {
                                self.sync_router_config();
                                if let Some((active, name)) = self.active_failover_node() {
                                    let decision = self.router.observe_bandwidth(
                                        &active,
                                        self.traffic_down_rate as f64 / 1024.0,
                                        std::time::Instant::now(),
                                    );
                                    self.apply_router_decision(&active, &name, decision);
                                }
                            }
                        }
                        BgMsg::TrafficHistory(rows) => {
                            self.traffic_days_history = rows;
                        }
                        BgMsg::TrafficPollDone => {
                            self.traffic_polling = false;
                        }
                        BgMsg::KernelGroups(groups, latencies) => {
                            self.kernel_groups = groups;
                            self.feed_router_kernel_latency(latencies);
                            if let Some((grp, mbr)) = self.pending_group_pick.take() {
                                if self.kernel_groups.iter().any(|g| g.name == grp) {
                                    self.select_kernel_member(grp, mbr);
                                }
                            } else if self.proxy_status.kernel_serving()
                                && self.switching_node_id.is_none()
                                && !self.kernel_member_switching
                                && self.last_kernel_group_pick_at.is_none_or(|at| {
                                    at.elapsed() >= std::time::Duration::from_millis(1500)
                                })
                            {
                                // 内核实际出口变化（例如 url-test 自动选优或通过策略组视图切换）时，
                                // 同步 proxy_status.node_id 与主页出口画像，防止主页显示旧节点。
                                if let Some(actual_name) = self.kernel_egress_name() {
                                    if let Some(actual_node) =
                                        self.resolve_node_by_name(&actual_name)
                                    {
                                        if self.proxy_status.node_id.as_deref()
                                            != Some(actual_node.id.as_str())
                                        {
                                            self.sync_active_running_node(
                                                actual_node.id,
                                                actual_node.name,
                                                true,
                                            );
                                        }
                                    }
                                }
                            }
                        }
                        BgMsg::ConnectionClosed(id) => {
                            self.active_connections.retain(|c| c.id != id);
                            self.status = "已断开连接".into();
                        }
                        BgMsg::AllConnectionsClosed => {
                            self.active_connections.clear();
                            self.status = "已断开全部连接".into();
                        }
                        BgMsg::GeoUpdated(result) => {
                            self.geo_updating = false;
                            match result {
                                Ok(msg) => self.status = msg,
                                Err(err) => self.status = format!("Geo 规则更新失败: {err}"),
                            }
                        }
                        BgMsg::SourceHomogeneityAnalyzed(Ok(reports)) => {
                            self.homogeneity_busy = false;
                            let redundant_count = reports.iter().filter(|r| r.is_redundant).count();
                            self.homogeneity_status = Some(format!(
                                "分析完成：共检测 {} 个订阅源，发现 {} 个高度同质化冗余源",
                                reports.len(),
                                redundant_count
                            ));
                            self.homogeneity_selected = reports
                                .iter()
                                .filter(|report| report.is_redundant)
                                .map(|report| report.source_id.clone())
                                .collect();
                            self.homogeneity_reports = Some(reports);
                            self.show_homogeneity_dialog = true;
                        }
                        BgMsg::SourceHomogeneityAnalyzed(Err(e)) => {
                            self.homogeneity_busy = false;
                            self.status = format!("分析订阅源同质化失败: {e}");
                        }
                        BgMsg::SourceHomogeneityPruned(Ok(res)) => {
                            self.homogeneity_busy = false;
                            let action = if res.deleted_records {
                                "删除"
                            } else {
                                "禁用"
                            };
                            self.status =
                                format!("✓ 已成功{} {} 个同质化订阅源", action, res.pruned_count);
                            self.request_full_reload();
                            self.analyze_source_homogeneity();
                        }
                        BgMsg::SourceHomogeneityPruned(Err(e)) => {
                            self.homogeneity_busy = false;
                            self.status = format!("反向剔除同质化源失败: {e}");
                        }
                        BgMsg::NetworkDoctorReport(report) => {
                            self.network_doctor_busy = false;
                            self.network_doctor_report = Some(report);
                        }
                        BgMsg::NetworkDoctorRepairResult(res) => {
                            self.network_doctor_repairing = false;
                            match res {
                                Ok(msg) => {
                                    self.network_doctor_message = Some(msg);
                                }
                                Err(err) => {
                                    self.network_doctor_message =
                                        Some(format!("修复遇到错误: {err}"));
                                }
                            }
                            // 修复后立即自动重新扫描
                            self.run_network_doctor();
                        }
                        BgMsg::RouteTraceProbeDone(res, maybe_report) => {
                            self.route_trace_live_probing = false;
                            self.route_trace_live_result = Some(res);
                            if let Some(rep) = maybe_report {
                                self.route_trace_report = Some(rep);
                            }
                        }
                        BgMsg::VpDslPreviewGenerated(dsl) => {
                            self.vp_dsl_preview = Some(dsl);
                        }
                        BgMsg::PasteIntakeDone(intake) => {
                            let Some(intake) = intake else {
                                self.status = "剪贴板里没有文本".into();
                                continue;
                            };
                            if let Some((name, url)) = intake.create {
                                self.editing_id = None;
                                self.form_name = name;
                                self.form_url = url;
                                self.form_enabled = true;
                                self.form_remark = "Ctrl+V 粘贴加入".to_string();
                                self.show_source_form = false;
                                self.save_source_form();
                            }
                            self.paste_outcome = Some(intake.outcome);
                        }
                    }
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => break,
            }
        }
        // 内核不再服务（真停了或看门狗检测到退出）才清流量数据；探活降级时
        // 连接/流量仍由内核上报，清了会让连接抽屉在降级状态下永远空白。
        if !self.proxy_status.kernel_serving()
            && (self.traffic_up_rate > 0
                || self.traffic_down_rate > 0
                || !self.active_connections.is_empty()
                || !self.traffic_history.is_empty())
        {
            self.traffic_up_rate = 0;
            self.traffic_down_rate = 0;
            self.active_connections.clear();
            self.traffic_history.clear();
            self.traffic_prev_sample = None;
            self.traffic_polling = false;
        }
        if need_repaint {
            ctx.request_repaint();
        }
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(200));
        }
    }
}

/// 按活跃状态与累计指标裁剪内存统计表，防止长期运行后无限增长。
pub(crate) fn prune_map_by_score<K, V>(
    map: &mut std::collections::HashMap<K, V>,
    trigger_len: usize,
    target_len: usize,
    score_fn: impl Fn(&V) -> (bool, u64),
) where
    K: Clone + Eq + std::hash::Hash,
{
    if map.len() <= trigger_len {
        return;
    }
    let mut scored: Vec<(K, bool, u64)> = map
        .iter()
        .map(|(k, v)| {
            let (active, metric) = score_fn(v);
            (k.clone(), active, metric)
        })
        .collect();
    scored.sort_unstable_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    let active_count = scored.iter().filter(|x| x.1).count();
    let keep_count = target_len.max(active_count);
    let keep_keys: std::collections::HashSet<K> =
        scored.into_iter().take(keep_count).map(|x| x.0).collect();
    map.retain(|k, _| keep_keys.contains(k));
}

#[cfg(test)]
mod system_proxy_callback_tests {
    use super::*;

    #[test]
    fn failed_system_proxy_hot_toggle_keeps_the_error_and_never_starts_a_proxy() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = tx;
        app.rx = rx;
        // Keep this real callback test on the empty, stopped fixture. No service,
        // egress or failover probe is due, and there is no node to start.
        app.last_service_check = std::time::Instant::now();
        app.last_lan_ip_check = std::time::Instant::now();
        app.proxy_config.url_test = false;
        let manager = app.proxy_manager.clone();
        let request = manager.reserve_request();
        app.proxy_operation_id = 77;
        app.proxy_busy = true;
        app.proxy_busy_request = Some(request);
        let runtime = app.rt.block_on(manager.runtime.lock());
        assert!(runtime.child.is_none());
        let message = "切换系统代理失败: mock restore failed; original snapshot retained";
        app.tx
            .send(BgMsg::SystemProxyHotToggled {
                request,
                ok: false,
                message: message.into(),
            })
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert_eq!(
            app.status, message,
            "fallback Start would replace this error with a node-selection prompt"
        );
        assert_eq!(app.proxy_operation_id, 77);
        assert_eq!(manager.current_request(), request);
        assert_eq!(app.proxy_status.state, ProxyState::Stopped);
        assert!(!app.proxy_busy);
        assert_eq!(app.proxy_busy_request, None);
        assert!(app.selected_proxy_node_id.is_none());
        assert!(runtime.child.is_none());
        drop(runtime);
    }

    #[test]
    fn cdn_entry_ip_never_overwrites_jp_node_as_us_and_egress_heals_it() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = tx;
        app.rx = rx;
        app.last_service_check = std::time::Instant::now();
        app.last_lan_ip_check = std::time::Instant::now();
        app.proxy_config.url_test = false;

        let node = crate::models::Node {
            id: "jp-cdn-25".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "日本·优选IP-25".into(),
            server: "104.18.1.2".into(),
            port: 443,
            raw: "vless://...".into(),
            config: "{}".into(),
            country: Some("US".into()),
            latency_ms: None,
            latency_ok: None,
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        };
        let summary = node.summary();
        app.nodes.push(summary.clone());
        app.proxy_nodes.push(summary);

        // 1. 前端优选 IP 查出 Cloudflare US，应识别为 Anycast CDN 并依据节点名回纠为 JP，绝不保留/覆写为 US
        let front_risk = crate::ip_risk::IpRisk {
            ip: "104.18.1.2".into(),
            hostname: "104.18.1.2".into(),
            country: "US".into(),
            org: "AS13335 Cloudflare, Inc.".into(),
            datacenter: true,
            public_proxy: false,
            verdict: String::new(),
        };
        app.tx
            .send(BgMsg::IpRisk("jp-cdn-25".into(), Ok(front_risk), false))
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert_eq!(app.nodes[0].country.as_deref(), Some("JP"));
        assert_eq!(app.proxy_nodes[0].country.as_deref(), Some("JP"));

        // 2. 即使节点之前无国家，经代理实测真实出口后也会写入出口国家
        app.nodes[0].country = Some("US".into());
        app.proxy_nodes[0].country = Some("US".into());
        let egress_risk = crate::ip_risk::IpRisk {
            ip: "103.1.2.3".into(),
            hostname: "出口 IP".into(),
            country: "JP".into(),
            org: "AS2516 KDDI CORPORATION".into(),
            datacenter: true,
            public_proxy: false,
            verdict: String::new(),
        };
        app.tx
            .send(BgMsg::IpEgress("jp-cdn-25".into(), Ok(egress_risk), false))
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert_eq!(app.nodes[0].country.as_deref(), Some("JP"));
        assert_eq!(app.proxy_nodes[0].country.as_deref(), Some("JP"));
    }

    #[test]
    fn switching_node_defers_service_checks_and_drops_stale_probe_seq() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = tx;
        app.rx = rx;
        app.last_service_check = std::time::Instant::now() - std::time::Duration::from_secs(61);
        app.last_lan_ip_check = std::time::Instant::now();

        let seq_before_switch = app.service_check_seq;
        app.switching_node_id = Some("node-2".into());
        app.reset_service_checks_for_switch();
        assert_ne!(app.service_check_seq, seq_before_switch);
        assert!(app.service_checks.is_none());

        // 切换尚未完成时，maybe_check_services 不允许抢跑探测
        app.maybe_check_services();
        assert!(!app.service_checks_running);

        // 旧一代超时结果回传必须被丢弃，不能污染切换后的状态卡片
        app.tx
            .send(BgMsg::ServiceChecks {
                seq: seq_before_switch,
                results: vec![crate::gui::types::ServiceCheck {
                    name: "Google",
                    latency_ms: None,
                }],
            })
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert!(app.service_checks.is_none());

        // 策略组成员热切换期间同样禁止抢跑，只有匹配当前 seq 的 KernelGroupSwitched 才解除并重测
        app.switching_node_id = None;
        app.kernel_member_switching = true;
        app.kernel_member_switch_seq = 5;
        app.maybe_check_services();
        assert!(!app.service_checks_running);

        app.tx
            .send(BgMsg::KernelGroupSwitched {
                seq: 4,
                result: Ok("stale".into()),
            })
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert!(app.kernel_member_switching);

        app.tx
            .send(BgMsg::KernelGroupSwitched {
                seq: 5,
                result: Ok("已切换 PROXY → 日本-1".into()),
            })
            .unwrap();
        app.poll_bg(&egui::Context::default());
        assert!(!app.kernel_member_switching);
        assert!(app.service_checks_running);
        assert_eq!(app.status, "已切换 PROXY → 日本-1");
    }

    #[test]
    fn window_hidden_skips_service_and_perf_polling() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = tx;
        app.rx = rx;
        app.last_service_check = std::time::Instant::now() - std::time::Duration::from_secs(61);
        app.last_lan_ip_check = std::time::Instant::now();

        app.was_minimized = true;
        app.poll_bg(&egui::Context::default());
        assert!(!app.service_checks_running);

        app.was_minimized = false;
        app.parked = true;
        app.poll_bg(&egui::Context::default());
        assert!(!app.service_checks_running);

        app.parked = false;
        app.poll_bg(&egui::Context::default());
        assert!(app.service_checks_running);
    }

    #[test]
    fn prune_map_by_score_keeps_active_and_top_entries() {
        let mut map = std::collections::HashMap::new();
        map.insert("small_idle", (false, 10_u64));
        map.insert("mid_idle", (false, 50_u64));
        map.insert("top_idle", (false, 100_u64));
        map.insert("low_active", (true, 1_u64));

        prune_map_by_score(&mut map, 3, 2, |v| *v);
        assert_eq!(map.len(), 2);
        assert!(map.contains_key("low_active"));
        assert!(map.contains_key("top_idle"));
    }
}
