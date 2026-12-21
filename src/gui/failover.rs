use super::{BgMsg, VpnApp};
use crate::gui::types::{FailoverTargetPick, KernelLatency};
use crate::proxy::ProxyState;
use std::collections::{HashMap, HashSet};

impl VpnApp {
    /// 当前实际正在承载流量的节点 `(id, name)`：优先采用运行态同步的真实出口 `proxy_status.node_id`，
    /// 避免在自动选路 / 策略组热切之后把错误记在静态启动锚点 `selected_proxy_node_id` 头上。
    pub(crate) fn active_failover_node(&self) -> Option<(String, String)> {
        if let Some(id) = self.proxy_status.node_id.clone() {
            let name = self
                .proxy_nodes
                .iter()
                .chain(self.nodes.iter())
                .find(|n| n.id == id)
                .map(|n| n.name.clone())
                .or_else(|| self.kernel_egress_name())
                .or_else(|| self.selected_proxy_node_name.clone())
                .unwrap_or_else(|| id.clone());
            return Some((id, name));
        }
        let id = self.selected_proxy_node_id.clone()?;
        let name = self
            .selected_proxy_node_name
            .clone()
            .unwrap_or_else(|| id.clone());
        Some((id, name))
    }

    /// 把内核 url-test 的成员延迟喂给调度器：两边共用一份延迟口径，app 层不再自己
    /// 逐个探测。配置里的成员名可能带 ` #2` 去重后缀，先剥掉再按节点名匹配。
    pub(crate) fn feed_router_kernel_latency(&mut self, latencies: Vec<KernelLatency>) {
        if latencies.is_empty() {
            return;
        }
        let now = std::time::Instant::now();
        let mut delay_by_name: HashMap<String, u64> = HashMap::new();
        for item in &latencies {
            if item.delay_ms == 0 {
                continue;
            }
            let base = item
                .name
                .split(" #")
                .next()
                .unwrap_or(item.name.as_str())
                .to_owned();
            delay_by_name.insert(base, item.delay_ms);
        }
        let updates: Vec<(String, u64)> = self
            .proxy_nodes
            .iter()
            .chain(self.nodes.iter())
            .filter_map(|node| {
                delay_by_name
                    .get(&node.name)
                    .map(|delay| (node.id.clone(), *delay))
            })
            .collect();
        for (id, delay) in updates {
            self.router.note_kernel_latency(&id, delay, now);
        }
    }

    pub(crate) fn check_failover(&mut self) {
        // 探测本身不受 `auto_failover` 影响：表头要说实话，就必须一直有实测在跑。
        // 那个开关只决定"测出问题之后要不要自动换出口"（见 handle_failover_probe）。
        if self.proxy_busy || self.switching_node_id.is_some() || self.kernel_member_switching {
            return;
        }
        if self.proxy_status.state == ProxyState::Failed {
            if self.auto_failover
                && self.failover_retry_in_failed
                && !self.failover_searching
                && self
                    .failover_cooldown_until
                    .is_none_or(|until| std::time::Instant::now() >= until)
            {
                if let Some((node_id, _)) = self.active_failover_node() {
                    self.begin_failover_switch(&node_id, None, "备用节点未能成功拉起");
                }
            }
            return;
        }
        if !matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        ) {
            return;
        }
        let Some((node_id, node_name)) = self.active_failover_node() else {
            return;
        };
        let router_failures = self
            .router
            .health(&node_id)
            .map_or(0, |h| h.consecutive_failures);
        // 动态自适应保活频率：
        // 1. 若开启了 auto_failover 且当前有失败累积（本地连续失败/DB 连续失败/降级态），给予 4 秒快速复核；
        // 2. 若开启了 auto_failover 且正常，以 15 秒心跳保活；
        // 3. 若未开启 auto_failover（仅表头展示），以 60 秒低频运行节约资源。
        let probe_interval = if self.auto_failover {
            if router_failures > 0
                || self.health_fail_streak > 0
                || self.proxy_status.state == ProxyState::Degraded
            {
                std::time::Duration::from_secs(4)
            } else {
                std::time::Duration::from_secs(15)
            }
        } else {
            std::time::Duration::from_secs(60)
        };
        if self
            .failover_probe_at
            .is_some_and(|at| at.elapsed() < probe_interval)
        {
            return;
        }
        // 先占位，避免结果回来前重复探测。
        self.failover_probe_at = Some(std::time::Instant::now());
        self.sync_router_config();
        self.seed_router_candidates();
        self.router.set_active(&node_id);
        let probe_seq = self.failover_probe_seq;
        let manager = self.proxy_manager.clone();
        let tx = self.tx.clone();
        let timeout = std::time::Duration::from_millis(
            (self.settings.failover_latency_ms as u64 * 2).clamp(3_000, 8_000),
        );
        self.rt.spawn(async move {
            let (ok, latency_ms) = manager.probe_health(timeout).await;
            let _ = tx.send(BgMsg::FailoverProbe {
                seq: probe_seq,
                node_id,
                node_name,
                ok,
                latency_ms,
            });
        });
    }

    pub(crate) fn handle_failover_probe(
        &mut self,
        seq: u64,
        node_id: String,
        node_name: String,
        ok: bool,
        latency_ms: u64,
    ) {
        if seq != self.failover_probe_seq
            || self.proxy_busy
            || self.switching_node_id.is_some()
            || self.kernel_member_switching
            || !matches!(
                self.proxy_status.state,
                ProxyState::Running | ProxyState::Degraded
            )
        {
            return;
        }
        // 探测期间用户可能已经手动换节点，或内核自动切到了别的节点，旧结果直接丢弃。
        let matches_active = self
            .active_failover_node()
            .as_ref()
            .is_some_and(|(id, _)| id == &node_id);
        if !matches_active {
            return;
        }
        if ok {
            self.failover_cooldown_until = None;
            self.failover_retry_in_failed = false;
        }
        // 每一次实测都落库并刷回界面 —— 表头那句"已连通"从此只信这条，不信 ProxyState。
        let db = self.db.clone();
        let tx = self.tx.clone();
        let probe_node_id = node_id.clone();
        let probe_node_name = node_name.clone();
        self.rt.spawn(async move {
            let _ = db
                .record_egress_health(
                    ok,
                    Some(latency_ms),
                    if ok {
                        None
                    } else {
                        Some("实测未在时限内取到 204")
                    },
                    Some(&probe_node_id),
                    Some(&probe_node_name),
                    "periodic",
                )
                .await;
            let streak = db.egress_fail_streak().await.unwrap_or(0);
            let rows = db
                .egress_health_since(chrono::Utc::now() - chrono::Duration::hours(24))
                .await
                .unwrap_or_default();
            let _ = tx.send(BgMsg::EgressHealth(rows, streak));
        });
        if !self.auto_failover {
            // 只测不换：开关关掉时，健康数据照记，出口绝不自动被换走。
            return;
        }
        self.sync_router_config();
        let decision = self.router.observe(
            &node_id,
            crate::router::Sample {
                ok,
                latency_ms: Some(latency_ms),
                download_kbps: None,
            },
            std::time::Instant::now(),
        );
        self.apply_router_decision(&node_id, &node_name, decision);
    }

    /// 把调度器的判定翻译成界面文案 + 实际切换动作。
    /// 不论 `url_test` 是否启用，一旦真实端到端探测触发熔断或劣化，都要执行真实替补选拔与切换，
    /// 否则在 `VP-Core (lazy: true)` 或全部预设成员均已失效时会永久卡死在当前死节点。
    pub(crate) fn apply_router_decision(
        &mut self,
        node_id: &str,
        node_name: &str,
        decision: crate::router::Decision,
    ) {
        use crate::router::Decision;
        match decision {
            Decision::Stay => {}
            Decision::BreakerOpened { reason, .. } => {
                self.failover_last_reason = Some(format!("{node_name} {reason}，正在寻找替补节点"));
                self.status = self
                    .failover_last_reason
                    .clone()
                    .unwrap_or_else(|| "代理节点被拉黑".into());
                self.begin_failover_switch(node_id, None, "当前节点已失联熔断");
            }
            Decision::SwitchTo {
                node_id: target,
                reason,
            } => {
                self.begin_failover_switch(node_id, Some(&target), &reason);
            }
        }
    }

    /// 自动切换：先按优先级筛候选，再做真实代理连通性复检，复检通过后立即切换。
    pub(crate) fn begin_failover_switch(
        &mut self,
        current_id: &str,
        preferred: Option<&str>,
        reason: &str,
    ) {
        if self.failover_searching {
            self.failover_last_reason = Some("替补复检还在进行中，这一轮的判定先不重复触发".into());
            return;
        }
        let now = std::time::Instant::now();
        if let Some(until) = self.failover_cooldown_until {
            if now < until {
                let left = (until - now).as_secs().max(1);
                self.failover_last_reason =
                    Some(format!("全部候选刚完成复检，{left} 秒后自动重试探测"));
                return;
            }
        }
        let blacklisted: HashSet<String> = self.router.blacklisted(now).into_iter().collect();

        let mut seen_ids = HashSet::new();
        let mut combined_summaries = Vec::new();
        for node in self.proxy_nodes.iter().chain(self.nodes.iter()) {
            if seen_ids.insert(node.id.clone()) {
                combined_summaries.push(node.clone());
            }
        }
        let all: Vec<crate::router::BackupCandidate> = combined_summaries
            .iter()
            .map(|node| crate::router::BackupCandidate {
                id: node.id.clone(),
                name: node.name.clone(),
                host: node.server.clone(),
                port: node.port,
                last_latency_ms: node.latency_ms.map(|ms| ms.max(0) as u64),
            })
            .collect();
        let mut shortlist = crate::router::pick_backups(
            &all,
            current_id,
            &blacklisted,
            &self.settings.exclude_keywords,
            12,
        );
        if let Some(want) = preferred {
            if let Some(position) = shortlist.iter().position(|node| node.id == want) {
                let chosen = shortlist.remove(position);
                shortlist.insert(0, chosen);
            } else if let Some(extra) = combined_summaries.iter().find(|n| {
                n.id == want
                    && n.id != current_id
                    && !blacklisted.contains(&n.id)
                    && !crate::models::name_excluded(&n.name, &self.settings.exclude_keywords)
            }) {
                shortlist.insert(
                    0,
                    crate::router::BackupCandidate {
                        id: extra.id.clone(),
                        name: extra.name.clone(),
                        host: extra.server.clone(),
                        port: extra.port,
                        last_latency_ms: extra.latency_ms.map(|ms| ms.max(0) as u64),
                    },
                );
                shortlist.truncate(12);
            }
        }
        let fallback_untested_ids: Vec<String> = if shortlist.is_empty() {
            combined_summaries
                .iter()
                .filter(|node| node.id != current_id)
                .filter(|node| !blacklisted.contains(&node.id))
                .filter(|node| {
                    !crate::models::name_excluded(&node.name, &self.settings.exclude_keywords)
                })
                .take(12)
                .map(|node| node.id.clone())
                .collect()
        } else {
            Vec::new()
        };

        self.failover_search_seq = self.failover_search_seq.wrapping_add(1);
        let seq = self.failover_search_seq;
        self.failover_searching = true;
        self.failover_from = Some((
            current_id.to_string(),
            self.active_failover_node()
                .map(|(_, n)| n)
                .or_else(|| self.selected_proxy_node_name.clone())
                .unwrap_or_default(),
        ));
        self.status = if shortlist.is_empty() {
            format!("{reason}，正在从节点库寻找并验证可用替补节点...")
        } else {
            format!(
                "{reason}，正在对 {} 个替补节点做连通性复检...",
                shortlist.len()
            )
        };

        let db = self.db.clone();
        let tx = self.tx.clone();
        let current = current_id.to_string();
        let preferred_owned = preferred.map(str::to_owned);
        let exclude_keywords = self.settings.exclude_keywords.clone();
        let active_kernel = self
            .proxy_status
            .kernel
            .or_else(|| Some(self.active_or_preferred_kernel()));
        let has_controller = matches!(
            self.proxy_status.kernel,
            Some(
                crate::kernel::KernelKind::Mihomo
                    | crate::kernel::KernelKind::VpCore
                    | crate::kernel::KernelKind::Meow
            )
        );
        let controller = if self.proxy_status.kernel_serving()
            && has_controller
            && self.proxy_status.controller_port > 0
        {
            Some((
                self.proxy_status.controller_port,
                self.proxy_status.controller_secret.clone(),
            ))
        } else {
            None
        };
        let tun_active = self.proxy_status.mode.has_tun() && self.proxy_status.kernel_serving();

        self.rt.spawn(async move {
            let shortlist_ids: Vec<String> = shortlist.iter().map(|c| c.id.clone()).collect();
            let mut candidate_nodes: Vec<crate::models::Node> = if !shortlist_ids.is_empty() {
                let fetched = db.get_nodes(&shortlist_ids).await.unwrap_or_default();
                let mut by_id: HashMap<String, crate::models::Node> =
                    fetched.into_iter().map(|n| (n.id.clone(), n)).collect();
                shortlist_ids
                    .iter()
                    .filter_map(|id| by_id.remove(id))
                    .collect()
            } else {
                Vec::new()
            };

            if candidate_nodes.is_empty() {
                if let Ok(verified) = db.top_verified_nodes(24, Some(&current)).await {
                    candidate_nodes = verified
                        .into_iter()
                        .filter(|n| !blacklisted.contains(&n.id))
                        .filter(|n| !crate::models::name_excluded(&n.name, &exclude_keywords))
                        .take(12)
                        .collect();
                }
            }

            if candidate_nodes.is_empty() && !fallback_untested_ids.is_empty() {
                if let Ok(fetched) = db.get_nodes(&fallback_untested_ids).await {
                    candidate_nodes = fetched;
                }
            }

            if candidate_nodes.is_empty() {
                if let Ok(page) = db
                    .list_nodes(None, None, None, None, None, 1, 24, None)
                    .await
                {
                    let ids: Vec<String> = page
                        .items
                        .into_iter()
                        .filter(|n| n.id != current)
                        .filter(|n| !blacklisted.contains(&n.id))
                        .filter(|n| !crate::models::name_excluded(&n.name, &exclude_keywords))
                        .take(12)
                        .map(|n| n.id)
                        .collect();
                    if !ids.is_empty() {
                        candidate_nodes = db.get_nodes(&ids).await.unwrap_or_default();
                    }
                }
            }

            if candidate_nodes.is_empty() {
                let exhausted_blacklist = !blacklisted.is_empty();
                let msg = if exhausted_blacklist {
                    "全部备用节点近期均已连续异常，将在下轮自动重置重试".to_string()
                } else {
                    "节点库里找不到第二个可切换节点".to_string()
                };
                let _ = tx.send(BgMsg::FailoverTarget {
                    seq,
                    failed_ids: Vec::new(),
                    exhausted_blacklist,
                    outcome: Err(msg),
                });
                return;
            }

            let probed_count = candidate_nodes.len();
            let probe = crate::proxy_probe::probe_backup_candidates(
                candidate_nodes,
                preferred_owned.as_deref(),
                active_kernel,
                controller,
                tun_active,
                std::time::Duration::from_millis(3_500),
            )
            .await;

            let exhausted_blacklist = probe.picked.is_none();
            let outcome = match probe.picked {
                Some((id, name, _)) => Ok(FailoverTargetPick {
                    id,
                    name,
                    passed_ids: probe.passed_ids,
                    tun_unverified_fallback: probe.tun_unverified_fallback,
                }),
                None => Err(format!("实测过 {probed_count} 个候选，均未能连通目标")),
            };
            let _ = tx.send(BgMsg::FailoverTarget {
                seq,
                failed_ids: probe.failed_ids,
                exhausted_blacklist,
                outcome,
            });
        });
    }

    pub(crate) fn on_failover_target(
        &mut self,
        seq: u64,
        failed_ids: Vec<String>,
        exhausted_blacklist: bool,
        outcome: Result<FailoverTargetPick, String>,
    ) {
        if seq != self.failover_search_seq {
            return;
        }
        self.failover_searching = false;
        let from = self.failover_from.take();
        if !self.auto_failover
            || self.proxy_busy
            || self.switching_node_id.is_some()
            || self.kernel_member_switching
            || matches!(
                self.proxy_status.state,
                ProxyState::Stopped | ProxyState::Stopping | ProxyState::Starting
            )
        {
            return;
        }
        let now = std::time::Instant::now();
        for bad_id in failed_ids {
            self.router.open_breaker(&bad_id, now);
        }
        match outcome {
            Ok(pick) => {
                for (ok_id, ms) in &pick.passed_ids {
                    self.router.note_kernel_latency(ok_id, *ms, now);
                }
                self.failover_cooldown_until = None;
                self.failover_switches += 1;
                self.failover_last_reason = Some(if pick.tun_unverified_fallback {
                    format!(
                        "TUN 自动切换 → {} · 本次运行第 {} 次",
                        pick.name, self.failover_switches
                    )
                } else {
                    format!(
                        "复检通过 → 已切到 {} · 本次运行第 {} 次",
                        pick.name, self.failover_switches
                    )
                });
                self.status = self.failover_last_reason.clone().unwrap_or_default();
                self.failover_retry_in_failed = true;
                self.failover_switching_node_id = Some(pick.id.clone());
                self.switch_proxy_node(pick.id, pick.name, "自动切换");
            }
            Err(reason) => {
                if exhausted_blacklist {
                    // 全部候选都暂不可用后清空黑名单并静默冷却 60 秒，既避免无网空转循环，又能在网络恢复后自动重测。
                    self.router.clear_breakers();
                    self.failover_cooldown_until = Some(now + std::time::Duration::from_secs(60));
                }
                self.failover_last_reason = Some(format!("判定该换出口，但{reason}"));
                self.status = self.failover_last_reason.clone().unwrap_or_default();
                if let Some((from_id, from_name)) = from {
                    self.record_failover_miss(&from_id, &from_name, &reason);
                }
            }
        }
    }

    /// "该切但没切成"也进切换历史。以前这种只写在一行状态栏里，滑过去就查无实据，
    /// 于是"我开了自动切换为什么没换"只能靠人翻库猜。
    pub(crate) fn record_failover_miss(&mut self, from_id: &str, from_name: &str, reason: &str) {
        let db = self.db.clone();
        let record = crate::db::telemetry::SwitchRecord {
            from_node: Some(from_id.to_string()),
            from_name: Some(from_name.to_string()),
            // 空串而不是 NULL：DAO 用 (to_node, reason) 去重连续相同记录，
            // NULL 参与拼接会永远不相等，抖动时每两分钟刷一条一模一样的。
            to_node: Some(String::new()),
            to_name: None,
            reason: format!("没有可用替补：{reason}"),
            latency_ms: None,
        };
        self.rt.spawn(async move {
            let _ = db.record_egress_switch(&record).await;
        });
    }

    /// 调度器参数跟随系统设置，避免两处真相。
    pub(crate) fn sync_router_config(&mut self) {
        let mut cfg = self.router.cfg.clone();
        cfg.latency_threshold_ms = self.settings.failover_latency_ms.max(200) as u64;
        cfg.bandwidth_threshold_kbps = if self.settings.bandwidth_guard {
            self.settings.bandwidth_min_kbps.max(1) as f64
        } else {
            0.0
        };
        cfg.breaker_failures = 3;
        self.router.cfg = cfg;
    }

    /// 用数据库里最近一次测速结果给调度器播种候选，否则刚启动时它谁都不认识。
    pub(crate) fn seed_router_candidates(&mut self) {
        let keywords = self.settings.exclude_keywords.clone();
        let now = std::time::Instant::now();
        let mut rows: Vec<(String, i64)> = self
            .proxy_nodes
            .iter()
            .filter(|node| node.latency_ok == Some(true))
            .filter(|node| !crate::models::name_excluded(&node.name, &keywords))
            .filter_map(|node| node.latency_ms.map(|ms| (node.id.clone(), ms)))
            .collect();
        rows.sort_by_key(|(_, ms)| *ms);
        for (id, ms) in rows.into_iter().take(60) {
            self.router.seed(&id, ms.max(0) as u64, true, now);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::gui::types::FailoverTargetPick;
    use crate::proxy::ProxyState;
    use std::time::Instant;

    fn test_node(id: &str, name: &str) -> crate::models::NodeSummary {
        crate::models::NodeSummary {
            id: id.into(),
            source_id: None,
            protocol: "vless".into(),
            name: name.into(),
            server: "1.2.3.4".into(),
            port: 443,
            country: Some("JP".into()),
            latency_ms: Some(120),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn breaker_opened_with_url_test_triggers_real_backup_search() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.auto_failover = true;
        app.proxy_config.url_test = true;
        app.proxy_status.state = ProxyState::Running;
        app.proxy_nodes = vec![test_node("a", "Node-A"), test_node("b", "Node-B")];
        app.selected_proxy_node_id = Some("a".into());
        app.selected_proxy_node_name = Some("Node-A".into());

        app.apply_router_decision(
            "a",
            "Node-A",
            crate::router::Decision::BreakerOpened {
                node_id: "a".into(),
                reason: "连续 3 次验证失败".into(),
            },
        );
        assert!(app.failover_searching);
    }

    #[test]
    fn on_failover_target_ignores_stale_seq_and_clears_exhausted_blacklist() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.auto_failover = true;
        app.proxy_status.state = ProxyState::Running;
        app.failover_search_seq = 5;
        app.failover_searching = true;
        app.router.open_breaker("dead-1", Instant::now());

        // Stale seq must not clear searching or mutate state
        app.on_failover_target(
            4,
            vec!["dead-2".into()],
            false,
            Ok(FailoverTargetPick {
                id: "b".into(),
                name: "Node-B".into(),
                passed_ids: vec![],
                tun_unverified_fallback: false,
            }),
        );
        assert!(app.failover_searching);

        // Current seq with exhausted_blacklist clears breakers and sets cooldown
        app.on_failover_target(5, vec!["dead-2".into()], true, Err("全部候选失败".into()));
        assert!(!app.failover_searching);
        assert!(app.router.blacklisted(Instant::now()).is_empty());
        assert!(app.failover_cooldown_until.is_some());
    }

    #[test]
    fn handle_failover_probe_ignores_stopping_and_stale_seq() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.auto_failover = true;
        app.proxy_status.state = ProxyState::Stopping;
        app.proxy_status.node_id = Some("a".into());
        app.failover_probe_seq = 3;

        app.handle_failover_probe(3, "a".into(), "Node-A".into(), false, 5000);
        assert!(app.router.health("a").is_none());

        app.proxy_status.state = ProxyState::Running;
        app.handle_failover_probe(2, "a".into(), "Node-A".into(), false, 5000);
        assert!(app.router.health("a").is_none());

        app.handle_failover_probe(3, "a".into(), "Node-A".into(), false, 5000);
        assert_eq!(app.router.health("a").unwrap().consecutive_failures, 1);
    }
}
