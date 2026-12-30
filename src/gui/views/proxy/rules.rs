use crate::gui::icons::{self, icon_label, Icon};
use crate::gui::theme;
use crate::gui::types::{RuleDraftKind, RulesTab};
use crate::gui::widgets::{
    card_frame, header_cell, panel_tab, primary_btn, routing_mode_description, routing_mode_detail,
    rule_action_label, rule_matcher_parts,
};
use crate::gui::VpnApp;
use crate::proxy::{
    gfwlist_traffic_rules, mihomo_dns_poison_overrides, optimize_traffic_rules,
    recommended_traffic_rules, RoutingMode, RuleAction, TrafficRule,
};
use eframe::egui::{self, CornerRadius, Frame, Margin, Pos2, RichText, Sense, Stroke, Ui, Vec2};

/// 分流规则那行表头右侧动作组（一键更新 Geo 规则 + 导入规则 + 导出 JSON）预留的宽度。
pub(crate) const RULES_ACTIONS_WIDTH: f32 = 320.0;

/// 两个分区标签（规则配置 / 命中记录）至少要占的宽度。
pub(crate) const RULES_TABS_MIN_WIDTH: f32 = 170.0;

/// `split_row` 两个闭包都要碰 `self`，所以动作先记成值、出框后再执行。
pub(crate) enum RulesHeaderAction {
    None,
    Export,
    Import,
    UpdateGeo,
}

impl VpnApp {
    pub(crate) fn ui_proxy_rules(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());

        // 两个闭包都要动 self，所以 tab 状态先取副本、动作先记成枚举，出框后再落地。
        let mut tab = self.rules_tab;
        // 动作组按"这一帧进来时"的分区决定画不画；`tab` 被左闭包可变借用，这里另存一份。
        let tab_now = self.rules_tab;
        let busy = self.proxy_busy;
        let geo_updating = self.geo_updating;
        let proxy_running = self.proxy_status.kernel_serving();
        let mut action = RulesHeaderAction::None;
        // 系统显示缩放 125%/150% 叠上字体 140% 时，960 物理最小宽只剩 550~460 逻辑点，
        // 中央面板不到 420 —— 一行放不下"两个分区标签 + 动作组"，右对齐那组会
        // 直接压到标签上。放不下就让它换一行。
        let one_row_fits =
            ui.max_rect().width() >= RULES_ACTIONS_WIDTH + RULES_TABS_MIN_WIDTH + 8.0;
        if one_row_fits {
            crate::gui::widgets::split_row(
                ui,
                "rules:tabs",
                RULES_ACTIONS_WIDTH,
                |ui| {
                    panel_tab(ui, &mut tab, RulesTab::Config, Icon::Rules, "规则配置");
                    panel_tab(ui, &mut tab, RulesTab::Hits, Icon::Radar, "命中记录");
                },
                |ui| {
                    Self::rules_actions(ui, tab_now, busy, geo_updating, proxy_running, &mut action)
                },
            );
        } else {
            let _ = ui.horizontal(|ui| {
                panel_tab(ui, &mut tab, RulesTab::Config, Icon::Rules, "规则配置");
                panel_tab(ui, &mut tab, RulesTab::Hits, Icon::Radar, "命中记录");
            });
            // 连一行都放不下时（200% 系统缩放 + 140% 字体）让它自己折，别越界。
            let _ = ui.horizontal_wrapped(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    Self::rules_actions(
                        ui,
                        tab_now,
                        busy,
                        geo_updating,
                        proxy_running,
                        &mut action,
                    );
                });
            });
        }
        self.rules_tab = tab;
        match action {
            RulesHeaderAction::None => {}
            RulesHeaderAction::Export => self.export_rules_as_json(),
            RulesHeaderAction::Import => self.show_rule_import = true,
            RulesHeaderAction::UpdateGeo => self.update_geo_data(),
        }
        ui.add_space(8.0);
        match self.rules_tab {
            RulesTab::Config => self.ui_proxy_rules_config(ui),
            RulesTab::Hits => self.ui_proxy_rules_hits(ui),
        }
        self.ui_rule_import(ui.ctx());
        self.ui_rule_import_help(ui.ctx());
    }

    fn button_small(text: &str) -> egui::Button<'_> {
        egui::Button::new(RichText::new(text).strong().size(theme::TEXT_CAPTION))
    }

    /// 分流规则表头右侧那组动作（一键更新 Geo 规则 / 导入规则 / 导出 JSON）。
    /// 两个闭包都要碰 `self`，所以这里只把点击记进 `action`，由调用方出框后再执行。
    fn rules_actions(
        ui: &mut Ui,
        tab: RulesTab,
        busy: bool,
        geo_updating: bool,
        proxy_running: bool,
        action: &mut RulesHeaderAction,
    ) {
        if tab != RulesTab::Config {
            return;
        }
        if ui
            .button("导出 JSON")
            .on_hover_text(
                "把当前规则表导成 mihomo 规则字符串数组：写进 data/exports 并复制到剪贴板",
            )
            .clicked()
        {
            *action = RulesHeaderAction::Export;
        }
        if ui
            .add_enabled(!busy, Self::button_small("导入规则"))
            .on_hover_text("贴 JSON 或一行一条的文本，解析后追加进规则表")
            .clicked()
        {
            *action = RulesHeaderAction::Import;
        }
        if geo_updating {
            ui.spinner();
            ui.label(
                RichText::new("更新 Geo 库中...")
                    .small()
                    .color(theme::accent()),
            );
        } else {
            let btn_resp = ui
                .add_enabled(!busy, Self::button_small("一键更新 Geo 规则"))
                .on_hover_text(if proxy_running {
                    "更新并热重载 Geo 数据库"
                } else {
                    "直连下载最新 GeoIP 与 GeoSite 数据库"
                });
            if btn_resp.clicked() {
                *action = RulesHeaderAction::UpdateGeo;
            }
        }
    }

    /// 命中记录：规则列表说的是"应该走哪"，这张表说的是"实际走了哪"。
    /// 连接是快照不是事件流，所以统计从本进程启动开始，重启前的那部分没有。
    fn ui_proxy_rules_hits(&mut self, ui: &mut Ui) {
        let total: i64 = self.rule_hits_today.iter().map(|hit| hit.hits).sum();
        let matched: i64 = self
            .rule_hits_today
            .iter()
            .filter(|hit| hit.rule.starts_with("MATCH"))
            .map(|hit| hit.hits)
            .sum();
        let pct = if total > 0 { matched * 100 / total } else { 0 };
        let empty = self.rule_hits_today.is_empty();
        let mut refresh = false;
        card_frame().show(ui, |ui| {
            // 说明并进表头那一行（原来它单独占一行 + 8pt 间隔），滚动区再吃满剩余高度，
            // 列表视口从 469 涨到 534（1330×800）、240 涨到 305（140% 字体）。
            crate::gui::widgets::split_row(
                ui,
                "rules:hits_header",
                96.0,
                |ui| {
                    icon_label(ui, Icon::Radar, 16.0, theme::accent());
                    ui.label(RichText::new("规则命中记录").strong().size(theme::TEXT_SECTION));
                    let summary_text = format!(
                        "{total} 条连接 · 兜底 MATCH {matched} 条（{pct}%） · \
                         占比按连接数算，一条连接只计一次"
                    );
                    let shown_summary = crate::gui::widgets::ellipsize(
                        ui,
                        &summary_text,
                        (ui.available_width() - 90.0).max(80.0),
                        egui::TextStyle::Small.resolve(ui.style()),
                    );
                    let tip = if shown_summary != summary_text {
                        format!(
                            "{}\n\n统计从本进程启动开始；命中每 30 秒自动落库一次。",
                            summary_text
                        )
                    } else {
                        "统计从本进程启动开始；命中每 30 秒自动落库一次。".to_string()
                    };
                    ui.add(egui::Label::new(
                        RichText::new(shown_summary)
                            .small()
                            .color(theme::text_secondary()),
                    ))
                    .on_hover_text(tip);
                },
                |ui| {
                    if ui
                        .button("立即刷新")
                        .on_hover_text("命中每 30 秒自动落库一次，这里手动拉最新那份")
                        .clicked()
                    {
                        refresh = true;
                    }
                },
            );
            ui.add_space(6.0);
            if empty {
                ui.label(
                    RichText::new("还没有命中记录：启动内核并跑点流量之后再回来看。")
                        .color(theme::muted()),
                );
                return;
            }

            // 规则命中分段分布条
            let mut direct_hits = 0f32;
            let mut proxy_hits = 0f32;
            let mut other_hits = 0f32;
            for hit in &self.rule_hits_today {
                if hit.target.eq_ignore_ascii_case("direct") || hit.rule.contains("DIRECT") {
                    direct_hits += hit.hits as f32;
                } else if hit.target.eq_ignore_ascii_case("proxy") || hit.target == "全部" {
                    proxy_hits += hit.hits as f32;
                } else {
                    other_hits += hit.hits as f32;
                }
            }
            let segments = [
                ("国内直连 (DIRECT)", direct_hits, theme::border()),
                ("出海代理 (PROXY)", proxy_hits, theme::accent()),
                ("智能策略分流", other_hits, theme::accent_strong()),
            ];
            crate::gui::widgets::render_distribution_bar(ui, &segments, total as f32, 7.0);
            ui.add_space(6.0);

            // 分组过滤与关键词搜索栏
            let mut distinct_targets: Vec<String> = Vec::new();
            for hit in &self.rule_hits_today {
                if !hit.target.is_empty() && !distinct_targets.contains(&hit.target) {
                    distinct_targets.push(hit.target.clone());
                }
            }
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("分组筛选").small().color(theme::muted()));
                for (code, label) in [
                    ("all", "全部"),
                    ("PROXY", "代理 PROXY"),
                    ("DIRECT", "直连 DIRECT"),
                    ("MATCH", "兜底 MATCH"),
                ] {
                    let selected = self.rule_hits_group_filter == code;
                    if ui.selectable_label(selected, label).clicked() {
                        self.rule_hits_group_filter = code.to_string();
                    }
                }
                if !distinct_targets.is_empty() {
                    let cur_label = match self.rule_hits_group_filter.as_str() {
                        "all" => "指定策略组…",
                        other => other,
                    };
                    egui::ComboBox::from_id_salt("rule_hits_target_combo")
                        .width(120.0)
                        .selected_text(cur_label)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut self.rule_hits_group_filter,
                                "all".to_string(),
                                "全部分组",
                            );
                            for t in &distinct_targets {
                                ui.selectable_value(
                                    &mut self.rule_hits_group_filter,
                                    t.clone(),
                                    t,
                                );
                            }
                        });
                }
                ui.separator();
                let kw = ui.add(
                    egui::TextEdit::singleline(&mut self.rule_hits_keyword)
                        .hint_text("过滤规则或策略组")
                        .desired_width(theme::INPUT_W_SM),
                );
                crate::gui::widgets::note_text_field(ui, &kw);
                if !self.rule_hits_keyword.is_empty() && ui.small_button("清空").clicked() {
                    self.rule_hits_keyword.clear();
                }
            });
            ui.add_space(6.0);

            ui.horizontal(|ui| {
                header_cell(ui, "命中的规则（点击行或左侧箭头展开最近连接明细）");
                header_cell(ui, "派给");
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    header_cell(ui, "条数 / 占比");
                });
            });
            let kw_lower = self.rule_hits_keyword.trim().to_ascii_lowercase();
            let group_filter = self.rule_hits_group_filter.clone();
            let hits_snapshot = self.rule_hits_today.clone();
            let mut copy_detail_text: Option<String> = None;

            egui::ScrollArea::vertical()
                .id_salt("rule_hits_table")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for hit in &hits_snapshot {
                        if !crate::gui::view_models::rule_hits_vm::rule_hit_matches_filter(
                            hit,
                            &group_filter,
                            &kw_lower,
                        ) {
                            continue;
                        }

                        let share = if total > 0 { hit.hits * 100 / total } else { 0 };
                        let key = (hit.rule.clone(), hit.target.clone());
                        let is_expanded = self.expanded_rule_hit.as_ref() == Some(&key);
                        let details = self.recent_rule_hit_details.get(&key);
                        let detail_count = details.map_or(0, std::collections::VecDeque::len);
                        let session_hits: u32 = details
                            .map(|list| list.iter().map(|d| d.hits.max(1)).sum())
                            .unwrap_or(0);

                        // 展开图标是否已在行内点击：防止容器 interact 同帧再触发一次
                        let mut arrow_toggled = false;
                        let row_resp = ui
                            .horizontal(|ui| {
                                // 独立展开/收起图标：矢量折线尖括号（› / ⌄），比实心小三角更清晰利落。
                                let (arrow_rect, arrow_resp) =
                                    ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::click());
                                let arrow_resp = arrow_resp
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(if is_expanded {
                                        "收起最近连接明细"
                                    } else {
                                        "展开最近连接明细"
                                    });
                                let icon_color = if is_expanded || arrow_resp.hovered() {
                                    theme::accent()
                                } else {
                                    theme::text_secondary()
                                };
                                if arrow_resp.hovered() {
                                    ui.painter().rect_filled(
                                        arrow_rect,
                                        CornerRadius::same(4),
                                        theme::accent().gamma_multiply(0.12),
                                    );
                                }
                                let c = arrow_rect.center();
                                let pts = if is_expanded {
                                    // 展开：向下折线尖括号 ⌄
                                    vec![
                                        Pos2::new(c.x - 4.0, c.y - 1.5),
                                        Pos2::new(c.x, c.y + 2.5),
                                        Pos2::new(c.x + 4.0, c.y - 1.5),
                                    ]
                                } else {
                                    // 收起：向右折线尖括号 ›
                                    vec![
                                        Pos2::new(c.x - 1.5, c.y - 4.0),
                                        Pos2::new(c.x + 2.5, c.y),
                                        Pos2::new(c.x - 1.5, c.y + 4.0),
                                    ]
                                };
                                ui.painter().add(egui::epaint::PathShape::line(
                                    pts,
                                    Stroke::new(1.6, icon_color),
                                ));
                                if arrow_resp.clicked() {
                                    arrow_toggled = true;
                                    if is_expanded {
                                        self.expanded_rule_hit = None;
                                    } else {
                                        self.expanded_rule_hit = Some(key.clone());
                                    }
                                }
                                ui.label(RichText::new(&hit.rule).color(theme::accent()).monospace());
                                ui.label(RichText::new(format!("→ {}", hit.target)));
                                if detail_count > 0 {
                                    let badge =
                                        crate::gui::view_models::rule_hits_vm::format_rule_hit_badge(
                                            detail_count,
                                            session_hits,
                                        );
                                    ui.label(
                                        RichText::new(badge)
                                            .small()
                                            .color(theme::muted()),
                                    );
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            RichText::new(format!("{} 条 · {}%", hit.hits, share))
                                                .strong()
                                                .color(theme::text_primary()),
                                        );
                                    },
                                );
                            })
                            .response
                            .interact(egui::Sense::click())
                            .on_hover_cursor(egui::CursorIcon::PointingHand);

                        if row_resp.clicked() && !arrow_toggled {
                            if is_expanded {
                                self.expanded_rule_hit = None;
                            } else {
                                self.expanded_rule_hit = Some(key.clone());
                            }
                        }

                        if is_expanded {
                            Frame::NONE
                                .fill(theme::sidebar())
                                .stroke(Stroke::new(1.0, theme::border_subtle()))
                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                .inner_margin(Margin::symmetric(
                                    theme::PAD_COMPACT_X,
                                    theme::PAD_COMPACT_Y,
                                ))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    if let Some(list) = details.filter(|l| !l.is_empty()) {
                                        ui.label(
                                            RichText::new(format!(
                                                "本轮捕获 {session_hits} 次连接、合并为 {detail_count} 个近期目标（单组最多保留 25 个；右侧 {} 条为今日含重启前总次数）",
                                                hit.hits
                                            ))
                                            .small()
                                            .color(theme::muted()),
                                        );
                                        ui.add_space(4.0);
                                        for (d_idx, item) in list.iter().enumerate() {
                                            ui.push_id(("rule_detail", &hit.rule, d_idx), |ui| {
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(&item.time_str)
                                                            .small()
                                                            .monospace()
                                                            .color(theme::muted()),
                                                    );
                                                    let target_host = if item.host.is_empty() {
                                                        item.destination.as_str()
                                                    } else {
                                                        item.host.as_str()
                                                    };
                                                    ui.label(
                                                        RichText::new(target_host)
                                                            .small()
                                                            .strong()
                                                            .color(theme::text_primary()),
                                                    );
                                                    if !item.host.is_empty()
                                                        && !item.destination.is_empty()
                                                        && item.host != item.destination
                                                    {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "({})",
                                                                item.destination
                                                            ))
                                                            .small()
                                                            .monospace()
                                                            .color(theme::muted()),
                                                        );
                                                    }
                                                    if !item.process.is_empty() {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "[{}]",
                                                                item.process
                                                            ))
                                                            .small()
                                                            .color(theme::text_secondary()),
                                                        );
                                                    }
                                                    ui.label(
                                                        RichText::new(&item.network)
                                                            .small()
                                                            .color(theme::muted()),
                                                    );
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(
                                                            egui::Align::Center,
                                                        ),
                                                        |ui| {
                                                            if ui.small_button("复制").clicked() {
                                                                copy_detail_text =
                                                                    Some(target_host.to_string());
                                                            }
                                                            let item_hits = item.hits.max(1);
                                                            ui.label(
                                                                RichText::new(format!("×{item_hits}"))
                                                                    .small()
                                                                    .monospace()
                                                                    .color(if item_hits > 1 {
                                                                        theme::accent()
                                                                    } else {
                                                                        theme::muted()
                                                                    }),
                                                            );
                                                        },
                                                    );
                                                });
                                            });
                                        }
                                    } else {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new("该统计行来自启动后累计计数，当前尚无本轮实时连接样本（新产生流量后将自动记录最近 25 条明细）。")
                                                    .small()
                                                    .color(theme::muted()),
                                            );
                                        });
                                    }
                                });
                            ui.add_space(4.0);
                        }
                    }
                });

            if let Some(txt) = copy_detail_text {
                ui.ctx().copy_text(txt.clone());
                self.status = format!("已复制命中目标: {txt}");
            }
        });
        if refresh {
            self.reload_rule_hits();
        }
    }

    pub(crate) fn ui_proxy_rules_config(&mut self, ui: &mut Ui) {
        let editable = !self.proxy_busy;
        let show_custom_rules = matches!(
            self.proxy_config.routing_mode,
            RoutingMode::Rule
                | RoutingMode::Subscription
                | RoutingMode::ChinaDirect
                | RoutingMode::GfwList
        );

        // 整个面板一起滚：精简后的单卡（顶部一行分流模式 + 下方自定义例外规则）
        egui::ScrollArea::vertical()
            .id_salt("proxy_rules_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let prev_mode = self.proxy_config.routing_mode;
                let mut mode_changed = false;
                card_frame().show(ui, |ui| {
                    ui.add_enabled_ui(editable, |ui| {
                        // 分流模式收口为紧凑一行：标签 + 下拉选择 + 简短说明（详情悬停可见）
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            ui.label(
                                RichText::new("分流模式")
                                    .strong()
                                    .color(theme::text_primary()),
                            );
                            let mode_options = [
                                (RoutingMode::Rule, "智能规则"),
                                (RoutingMode::Subscription, "订阅规则"),
                                (RoutingMode::ChinaDirect, "中国大陆直连"),
                                (RoutingMode::GfwList, "GFW 列表代理"),
                                (RoutingMode::Global, "全局代理"),
                                (RoutingMode::Direct, "全部直连"),
                            ];
                            let selected_label = mode_options
                                .iter()
                                .find(|(m, _)| *m == self.proxy_config.routing_mode)
                                .map(|(_, l)| *l)
                                .unwrap_or("智能规则");
                            egui::ComboBox::from_id_salt("rules_routing_mode_combo")
                                .selected_text(RichText::new(selected_label).strong())
                                .width(136.0)
                                .show_ui(ui, |ui| {
                                    for (m, lbl) in mode_options {
                                        if ui
                                            .selectable_value(
                                                &mut self.proxy_config.routing_mode,
                                                m,
                                                lbl,
                                            )
                                            .on_hover_text(routing_mode_detail(m))
                                            .clicked()
                                        {
                                            mode_changed = true;
                                        }
                                    }
                                });
                            ui.label(
                                RichText::new(routing_mode_description(
                                    self.proxy_config.routing_mode,
                                ))
                                .small()
                                .color(theme::muted()),
                            )
                            .on_hover_text(routing_mode_detail(self.proxy_config.routing_mode));
                        });
                        if self.proxy_config.chain_proxy_enabled
                            && self.supports_chain_proxy()
                            && self.proxy_config.routing_mode != RoutingMode::Direct
                        {
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new("🔗 已开启主界面「链式代理」：需走代理的流量将经 前置 ➔ 后置 双跳出站")
                                    .small()
                                    .color(theme::accent()),
                            );
                        }
                    });
                    if !editable {
                        ui.label(RichText::new("正在处理配置中...").color(theme::muted()));
                    }

                    // 选中分流模式后自动静默保存或热切，杜绝全屏 UI 锁定与重度重绘
                    if mode_changed || self.proxy_config.routing_mode != prev_mode {
                        let target_mode = self.proxy_config.routing_mode;
                        if target_mode == RoutingMode::Subscription {
                            let sid = self.proxy_config.subscription_rules_source_id.as_deref();
                            if let Some(src) = self.sources.iter().find(|s| sid == Some(s.id.as_str())) {
                                if let Some(ref y) = src.rules_yaml {
                                    self.custom_rules_text = y.clone();
                                }
                            }
                        } else if prev_mode == RoutingMode::Subscription {
                            if let Ok(lines) = crate::proxy::rule_io::export_lines(&self.proxy_config.rules) {
                                self.custom_rules_text = lines
                                    .into_iter()
                                    .map(|l| format!("- {l}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                            }
                        }
                        if self.proxy_status.local_proxy_active() {
                            self.hot_switch_routing_mode(target_mode);
                        } else {
                            self.save_proxy_config_quiet();
                        }
                    }

                    if self.proxy_config.routing_mode == RoutingMode::Subscription {
                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new("订阅分流规则与策略组模板").strong());
                        ui.add_space(4.0);

                        let valid_sources: Vec<(String, String, usize, bool)> = self
                            .sources
                            .iter()
                            .filter(|s| s.rules_yaml.is_some() || s.groups_yaml.is_some())
                            .map(|s| {
                                let lines = s.rules_yaml.as_deref().map(|y| y.as_bytes().iter().filter(|&&b| b == b'\n').count()).unwrap_or(0);
                                (
                                    s.id.clone(),
                                    s.name.clone(),
                                    lines,
                                    s.groups_yaml.is_some(),
                                )
                            })
                            .collect();

                        if valid_sources.is_empty() {
                            ui.label(
                                RichText::new("⚠️ 当前暂无包含分流规则/策略组的订阅源。拉取或导入 Clash YAML 订阅后即可在此选用。")
                                    .color(theme::warning())
                                    .small(),
                            );
                        } else {
                            let mut current_id = self
                                .proxy_config
                                .subscription_rules_source_id
                                .clone()
                                .unwrap_or_default();
                            if !valid_sources.iter().any(|(id, _, _, _)| id == &current_id) {
                                current_id = valid_sources[0].0.clone();
                                self.proxy_config.subscription_rules_source_id = Some(current_id.clone());
                            }

                            let current_name = valid_sources
                                .iter()
                                .find(|(id, _, _, _)| id == &current_id)
                                .map(|(_, name, _, _)| name.as_str())
                                .unwrap_or("未选择");

                            ui.horizontal(|ui| {
                                ui.label(RichText::new("当前选用模板：").strong());
                                let mut selected_changed = false;
                                egui::ComboBox::from_id_salt("subscription_rules_source_combo")
                                    .selected_text(current_name)
                                    .width(320.0)
                                    .show_ui(ui, |ui| {
                                        for (s_id, s_name, rule_lines, has_groups) in &valid_sources {
                                            let info = match (*rule_lines > 0, *has_groups) {
                                                (true, true) => format!(" ({rule_lines} 条规则 · 包含策略组)"),
                                                (true, false) => format!(" ({rule_lines} 条规则)"),
                                                (false, true) => " (包含策略组)".to_string(),
                                                (false, false) => String::new(),
                                            };
                                            let display = format!("{s_name}{info}");
                                            if ui.selectable_value(&mut current_id, s_id.to_string(), display).clicked() {
                                                selected_changed = true;
                                            }
                                        }
                                    });
                                if selected_changed {
                                    self.proxy_config.subscription_rules_source_id = Some(current_id.clone());
                                    if let Some(src) = self.sources.iter().find(|s| s.id == current_id) {
                                        if let Some(ref y) = src.rules_yaml {
                                            self.custom_rules_text = y.clone();
                                        } else {
                                            self.custom_rules_text.clear();
                                        }
                                    }
                                    self.save_proxy_config_quiet();
                                }
                            });

                            if let Some(src) = self.sources.iter().find(|s| s.id == current_id) {
                                ui.add_space(4.0);
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new("模板详情:").small().color(theme::muted()));
                                    if let Some(ref r) = src.rules_yaml {
                                        let count = r.as_bytes().iter().filter(|&&b| b == b'\n').count();
                                        ui.label(
                                            RichText::new(format!("{count} 条分流规则"))
                                                .small()
                                                .color(theme::accent()),
                                        );
                                    }
                                    if let Some(ref g) = src.groups_yaml {
                                        let groups = fast_extract_group_names(g);
                                        if !groups.is_empty() {
                                            let display_groups = if groups.len() > 5 {
                                                format!("{} 个策略组: {} 等", groups.len(), groups[..5].join(", "))
                                            } else {
                                                format!("{} 个策略组: {}", groups.len(), groups.join(", "))
                                            };
                                            ui.label(
                                                RichText::new(display_groups)
                                                    .small()
                                                    .color(theme::accent()),
                                            )
                                            .on_hover_text(format!("包含全部策略组 (共 {} 个):\n{}", groups.len(), groups.join("\n")));
                                        }
                                    }
                                });
                            }
                        }
                    }

                    if show_custom_rules {
                        // 首次进入时，按当前分流模式确保规则文本与结构化规则同步
                        if self.proxy_config.routing_mode == RoutingMode::Subscription {
                            if self.custom_rules_text.trim().is_empty() {
                                let sid = self.proxy_config.subscription_rules_source_id.as_deref();
                                if let Some(src) = self.sources.iter().find(|s| sid == Some(s.id.as_str())) {
                                    if let Some(ref yaml) = src.rules_yaml {
                                        self.custom_rules_text = yaml.clone();
                                    }
                                }
                            }
                        } else if self.custom_rules_text.trim().is_empty()
                            && !self.proxy_config.rules.is_empty()
                        {
                            if let Ok(lines) =
                                crate::proxy::rule_io::export_lines(&self.proxy_config.rules)
                            {
                                self.custom_rules_text = lines
                                    .into_iter()
                                    .map(|l| format!("- {l}"))
                                    .collect::<Vec<_>>()
                                    .join("\n");
                            }
                        }
                        if !self.rules_raw_editor
                            && self.proxy_config.rules.is_empty()
                            && !self.custom_rules_text.trim().is_empty()
                        {
                            let parsed =
                                crate::proxy::rule_io::parse_rules_text(&self.custom_rules_text);
                            if !parsed.rules.is_empty() {
                                self.proxy_config.rules = parsed.rules;
                            }
                        }

                        ui.add_space(6.0);
                        ui.separator();
                        ui.add_space(6.0);

                        let mut save_rules_clicked = false;
                        let mut auto_optimize = false;
                        let mut clear_rules = false;
                        let mut load_defaults = false;
                        let total_rule_count = self.proxy_config.rules.len();

                        // 精简顶部操作栏：自定义例外规则 + 条数 | 紧凑表格/文本框切换 | 清空/优化(/保存)
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new("自定义例外规则")
                                    .strong()
                                    .color(theme::text_primary()),
                            );
                            ui.label(
                                RichText::new(format!("({total_rule_count} 条)"))
                                    .small()
                                    .color(theme::muted()),
                            );
                            ui.add_space(6.0);

                            let mut editor_tab = self.rules_raw_editor;
                            if ui.selectable_label(!editor_tab, "表格").clicked() {
                                editor_tab = false;
                            }
                            if ui.selectable_label(editor_tab, "文本框").clicked() {
                                editor_tab = true;
                            }
                            if editor_tab != self.rules_raw_editor {
                                if editor_tab {
                                    if !self.proxy_config.rules.is_empty() {
                                        if let Ok(lines) = crate::proxy::rule_io::export_lines(
                                            &self.proxy_config.rules,
                                        ) {
                                            self.custom_rules_text = lines
                                                .into_iter()
                                                .map(|l| format!("- {l}"))
                                                .collect::<Vec<_>>()
                                                .join("\n");
                                        }
                                    } else if self.proxy_config.routing_mode
                                        != RoutingMode::Subscription
                                    {
                                        self.custom_rules_text.clear();
                                    }
                                    self.rules_raw_editor = true;
                                } else {
                                    let parsed = crate::proxy::rule_io::parse_rules_text(
                                        &self.custom_rules_text,
                                    );
                                    self.proxy_config.rules = parsed.rules;
                                    self.rules_raw_editor = false;
                                }
                            }

                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if self.rules_raw_editor
                                    && ui
                                        .add_enabled(
                                            editable,
                                            icons::button_with_icon(
                                                Icon::Check,
                                                "保存",
                                                theme::accent_strong(),
                                            ),
                                        )
                                        .on_hover_text("解析并保存文本框中的规则，立即生效")
                                        .clicked()
                                {
                                    save_rules_clicked = true;
                                }
                                if ui
                                    .add_enabled(
                                        editable,
                                        icons::button_with_icon(
                                            Icon::Lightning,
                                            "自动优化",
                                            theme::warning(),
                                        ),
                                    )
                                    .on_hover_text("自动去重并按标准优先级优化排序")
                                    .clicked()
                                {
                                    auto_optimize = true;
                                }
                                if ui
                                    .add_enabled(
                                        editable,
                                        icons::button_with_icon(
                                            Icon::Trash,
                                            "清空",
                                            theme::danger(),
                                        ),
                                    )
                                    .on_hover_text("清空全部自定义例外规则")
                                    .clicked()
                                {
                                    clear_rules = true;
                                }
                                if self.proxy_config.routing_mode != RoutingMode::Subscription
                                    && ui
                                        .add_enabled(
                                            editable,
                                            Self::button_small("载入默认规则"),
                                        )
                                        .on_hover_text("把当前模式的内置推荐规则导入到上方列表，方便逐条查看和自定义编辑")
                                        .clicked()
                                {
                                    load_defaults = true;
                                }
                            });
                        });
                        ui.add_space(6.0);

                        if self.rules_raw_editor {
                            egui::ScrollArea::vertical()
                                .auto_shrink([false, false])
                                .max_height(480.0)
                                .min_scrolled_height(300.0)
                                .id_salt("proxy_custom_rules_editor_scroll")
                                .show(ui, |ui| {
                                    ui.add_enabled_ui(editable, |ui| {
                                        ui.add(
                                            egui::TextEdit::multiline(&mut self.custom_rules_text)
                                                .font(egui::TextStyle::Monospace)
                                                .desired_width(f32::INFINITY)
                                                .desired_rows(20)
                                                .hint_text("# 可在此处粘贴或输入自定义规则，每行一条（支持 - 前缀与 # 注释）：\n- DOMAIN-SUFFIX,openai.com,PROXY\n- IP-CIDR,192.168.0.0/16,DIRECT\n- PROCESS-NAME,chrome.exe,PROXY"),
                                        );
                                    });
                                });
                        } else {
                            self.ui_custom_rules_table(ui, editable);
                        }

                        if auto_optimize {
                            if self.rules_raw_editor {
                                let import = crate::proxy::rule_io::parse_rules_text(
                                    &self.custom_rules_text,
                                );
                                let before = import.rules.len();
                                let optimized = optimize_traffic_rules(&import.rules);
                                let removed = before.saturating_sub(optimized.len());
                                if let Ok(lines) = crate::proxy::rule_io::export_lines(&optimized) {
                                    self.custom_rules_text = lines
                                        .into_iter()
                                        .map(|l| format!("- {l}"))
                                        .collect::<Vec<_>>()
                                        .join("\n");
                                }
                                self.status = if removed == 0 {
                                    "规则已经是最优顺序，没有发现重复项".into()
                                } else {
                                    format!("已自动移除 {removed} 条重复规则，点击「保存」生效")
                                };
                            } else {
                                let before = self.proxy_config.rules.len();
                                let optimized = optimize_traffic_rules(&self.proxy_config.rules);
                                let removed = before.saturating_sub(optimized.len());
                                self.proxy_config.rules = optimized;
                                if removed == 0 {
                                    self.status = "规则已经是最优顺序，没有发现重复项".into();
                                } else {
                                    self.sync_rules_text_and_save();
                                    self.status =
                                        format!("已自动移除 {removed} 条重复规则并保存生效");
                                }
                            }
                        }

                        if clear_rules {
                            if self.rules_raw_editor {
                                self.custom_rules_text.clear();
                                self.status = "已清空规则编辑框，点击「保存」生效".into();
                            } else {
                                self.proxy_config.rules.clear();
                                self.sync_rules_text_and_save();
                                self.status = "已清空全部自定义规则并保存生效".into();
                            }
                        }

                        if load_defaults {
                            let presets = if self.proxy_config.routing_mode == RoutingMode::GfwList {
                                gfwlist_traffic_rules()
                            } else {
                                recommended_traffic_rules()
                            };
                            if self.proxy_config.rules.is_empty() {
                                let count = presets.len();
                                self.proxy_config.rules = presets;
                                self.sync_rules_text_and_save();
                                self.status = format!("已载入 {count} 条内置智能规则，支持逐条修改");
                            } else {
                                self.show_recommended_rules_confirm = true;
                            }
                        }

                        if save_rules_clicked {
                            let import =
                                crate::proxy::rule_io::parse_rules_text(&self.custom_rules_text);
                            if self.proxy_config.routing_mode == RoutingMode::Subscription {
                                // Subscription 模式下编辑器编辑的是订阅规则文本，绝不能覆盖并重复写入 proxy_config.rules，
                                // 以免破坏 IP-CIDR6/DOMAIN-REGEX/策略组名并导致规则双倍生成。
                                self.proxy_config.subscription_rules_yaml =
                                    Some(self.custom_rules_text.clone());
                                crate::gui::views::proxy::connections::prune_recent_unmatched_by_rules(
                                    &mut self.recent_unmatched_connections,
                                    &import.rules,
                                );
                                self.pending_rule_conn_prune =
                                    import.rules.iter().map(|r| r.matcher.clone()).collect();
                            } else {
                                self.proxy_config.rules = import.rules.clone();
                                crate::gui::views::proxy::connections::prune_recent_unmatched_by_rules(
                                    &mut self.recent_unmatched_connections,
                                    &self.proxy_config.rules,
                                );
                                if crate::gui::views::proxy::connections::routing_mode_uses_user_rules(
                                    self.proxy_config.routing_mode,
                                ) {
                                    self.pending_rule_conn_prune = self
                                        .proxy_config
                                        .rules
                                        .iter()
                                        .map(|r| r.matcher.clone())
                                        .collect();
                                }
                            }
                            self.save_proxy_config();
                            if !import.unparsed.is_empty() {
                                self.status = format!(
                                    "正在保存 {} 条分流规则（{} 行无法识别，已跳过）",
                                    self.proxy_config.rules.len(),
                                    import.unparsed.len()
                                );
                            } else {
                                self.status = format!(
                                    "正在保存 {} 条分流规则并应用…",
                                    self.proxy_config.rules.len()
                                );
                            }
                        }
                    }
                });

                if !show_custom_rules {
                    return;
                }

                if matches!(
                    self.proxy_config.routing_mode,
                    RoutingMode::Rule | RoutingMode::ChinaDirect | RoutingMode::GfwList
                ) {
                    ui.add_space(10.0);
                    self.ui_builtin_preset_rules_card(ui, editable);
                }
            });

        self.ui_recommended_rules_confirm(ui.ctx());
    }

    /// 导出当前规则表：写一份 JSON 到 `data/exports/`，同时复制到剪贴板。
    /// 没有原生"另存为"对话框（不为此引依赖），所以走"文件 + 剪贴板"两条路，
    /// 哪条成了/没成都写在状态栏里，不假装成功。
    pub(crate) fn export_rules_as_json(&mut self) {
        let rules = &self.proxy_config.rules;
        let count = rules.len();
        let json = match crate::proxy::rule_io::export_json(rules) {
            Ok(json) => json,
            Err(error) => {
                self.status = format!("导出失败：{error}");
                return;
            }
        };
        let directory = std::env::current_dir()
            .unwrap_or_else(|_| std::path::PathBuf::from("."))
            .join("data")
            .join("exports");
        let name = format!(
            "rules-{}-{}.json",
            crate::app_update::current_version(),
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let written = std::fs::create_dir_all(&directory)
            .and_then(|_| std::fs::write(directory.join(&name), &json))
            .map(|_| directory.join(name))
            .map_err(|error| error.to_string());
        let copied = arboard::Clipboard::new()
            .and_then(|mut clipboard| clipboard.set_text(json))
            .map_err(|error| error.to_string());
        let mut parts = vec![format!("导出 {count} 条规则")];
        parts.push(match &written {
            Ok(path) => format!("已写入 {}", path.display()),
            Err(error) => format!("写文件失败：{error}"),
        });
        parts.push(match copied {
            Ok(_) => "并复制到剪贴板".to_string(),
            Err(error) => format!("但剪贴板复制失败：{error}"),
        });
        self.status = parts.join(" · ");
    }

    fn ui_custom_rules_table(&mut self, ui: &mut Ui, editable: bool) {
        // 1. 过滤栏与「+ 添加规则」弹窗触发按钮合并为一行
        let total = self.proxy_config.rules.len();
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut self.rules_filter_query)
                    .desired_width(theme::INPUT_W_LG)
                    .hint_text("过滤规则 (域名 / IP / 端口 / 进程 / 类型)…"),
            );
            if !self.rules_filter_query.is_empty()
                && ui.small_button("×").on_hover_text("清除过滤词").clicked()
            {
                self.rules_filter_query.clear();
            }
            ui.add_space(4.0);
            for (label, target) in [
                ("全部", None),
                ("直连", Some(RuleAction::Direct)),
                ("代理", Some(RuleAction::Proxy)),
                ("拒绝", Some(RuleAction::Reject)),
            ] {
                let active = self.rules_filter_action == target;
                let resp = ui.selectable_label(active, label);
                if resp.clicked() {
                    self.rules_filter_action = target;
                }
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add_enabled(editable, primary_btn("+ 添加规则"))
                    .clicked()
                {
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(Self::rule_add_modal_id(), true);
                        d.remove::<String>(Self::rule_add_error_id());
                    });
                }
            });
        });

        ui.add_space(6.0);

        // 3. 按关键词与动作计算匹配索引
        let query = self.rules_filter_query.trim().to_ascii_lowercase();
        let action_filter = self.rules_filter_action;
        let filtered_indices: Vec<usize> = self
            .proxy_config
            .rules
            .iter()
            .enumerate()
            .filter(|(_, rule)| {
                if let Some(target_action) = action_filter {
                    if rule.action != target_action {
                        return false;
                    }
                }
                if query.is_empty() {
                    return true;
                }
                let (kind, val) = rule_matcher_parts(&rule.matcher);
                let act = rule.action.as_target();
                let act_cn = rule_action_label(rule.action);
                kind.to_ascii_lowercase().contains(&query)
                    || val.to_ascii_lowercase().contains(&query)
                    || act.to_ascii_lowercase().contains(&query)
                    || act_cn.contains(&query)
            })
            .map(|(i, _)| i)
            .collect();

        let filtered_count = filtered_indices.len();
        if !query.is_empty() || action_filter.is_some() {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("筛选显示 {filtered_count} / {total} 条"))
                        .small()
                        .color(theme::muted()),
                );
                if ui.small_button("清除筛选").clicked() {
                    self.rules_filter_query.clear();
                    self.rules_filter_action = None;
                }
            });
            ui.add_space(2.0);
        }

        // 4. 表格头部
        const COL_IDX: f32 = 38.0;
        const COL_KIND: f32 = 118.0;
        const COL_ACTION: f32 = 86.0;
        const COL_OPS: f32 = 108.0;

        Frame::NONE
            .fill(theme::page_bg())
            .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
            .corner_radius(CornerRadius {
                nw: theme::RADIUS_NAV,
                ne: theme::RADIUS_NAV,
                sw: 0,
                se: 0,
            })
            .inner_margin(Margin::symmetric(
                theme::PAD_COMPACT_X,
                theme::PAD_COMPACT_Y,
            ))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_sized(
                        [COL_IDX, 18.0],
                        egui::Label::new(RichText::new("#").small().strong().color(theme::muted())),
                    );
                    ui.add_sized(
                        [COL_KIND, 18.0],
                        egui::Label::new(
                            RichText::new("类型").small().strong().color(theme::muted()),
                        ),
                    );
                    let val_w = (ui.available_width() - COL_ACTION - COL_OPS - 24.0).max(80.0);
                    ui.add_sized(
                        [val_w, 18.0],
                        egui::Label::new(
                            RichText::new("匹配值")
                                .small()
                                .strong()
                                .color(theme::muted()),
                        ),
                    );
                    ui.add_sized(
                        [COL_ACTION, 18.0],
                        egui::Label::new(
                            RichText::new("动作 (点按切换)")
                                .small()
                                .strong()
                                .color(theme::muted()),
                        ),
                    );
                    ui.add_sized(
                        [COL_OPS, 18.0],
                        egui::Label::new(
                            RichText::new("操作").small().strong().color(theme::muted()),
                        ),
                    );
                });
            });

        // 5. 表格主体（支持虚拟滚动）
        let mut op_delete: Option<usize> = None;
        let mut op_swap: Option<(usize, usize)> = None;
        let mut op_cycle_action: Option<usize> = None;

        Frame::NONE
            .fill(theme::panel())
            .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
            .corner_radius(CornerRadius {
                nw: 0,
                ne: 0,
                sw: theme::RADIUS_NAV,
                se: theme::RADIUS_NAV,
            })
            .inner_margin(Margin::symmetric(4, 4))
            .show(ui, |ui| {
                if filtered_indices.is_empty() {
                    ui.add_space(18.0);
                    ui.vertical_centered(|ui| {
                        let empty_msg = if total == 0 {
                            if self.proxy_config.routing_mode == RoutingMode::Subscription {
                                "暂无自定义例外规则，可点击右上「+ 添加规则」添加"
                            } else {
                                "暂无自定义例外规则 — 下方内置智能分流规则已自动生效，也可点右上「载入默认规则」导入编辑"
                            }
                        } else {
                            "没有符合当前过滤条件的规则"
                        };
                        ui.label(RichText::new(empty_msg).color(theme::muted()));
                    });
                    ui.add_space(18.0);
                    return;
                }

                egui::ScrollArea::vertical()
                    .id_salt("custom_rules_table_scroll")
                    .auto_shrink([false, false])
                    .max_height(430.0)
                    .min_scrolled_height(240.0)
                    .show_rows(ui, 30.0, filtered_indices.len(), |ui, row_range| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        for vis_i in row_range {
                            let idx = filtered_indices[vis_i];
                            let rule = &self.proxy_config.rules[idx];
                            let (kind, val) = rule_matcher_parts(&rule.matcher);
                            let (act_text, act_fg, act_bg) = rule_action_badge_style(rule.action);
                            let zebra = if vis_i % 2 == 1 {
                                theme::panel_hover().gamma_multiply(0.45)
                            } else {
                                egui::Color32::TRANSPARENT
                            };

                            Frame::NONE
                                .fill(zebra)
                                .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                                .inner_margin(Margin::symmetric(theme::PAD_PILL_X, 4))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        ui.add_sized(
                                            [COL_IDX, 22.0],
                                            egui::Label::new(
                                                RichText::new(format!("{}", idx + 1))
                                                    .small()
                                                    .monospace()
                                                    .color(theme::muted()),
                                            ),
                                        );

                                        ui.add_sized(
                                            [COL_KIND, 22.0],
                                            egui::Label::new(
                                                RichText::new(kind)
                                                    .small()
                                                    .monospace()
                                                    .strong()
                                                    .color(theme::text_secondary()),
                                            )
                                            .truncate(),
                                        );

                                        let val_w =
                                            (ui.available_width() - COL_ACTION - COL_OPS - 24.0)
                                                .max(80.0);
                                        let val_resp = ui
                                            .add_sized(
                                                [val_w, 22.0],
                                                egui::Label::new(
                                                    RichText::new(val)
                                                        .small()
                                                        .monospace()
                                                        .color(theme::text_primary()),
                                                )
                                                .truncate()
                                                .sense(Sense::click()),
                                            )
                                            .on_hover_text(format!(
                                                "{kind},{val},{act_text}\n点击复制匹配值"
                                            ));
                                        if val_resp.clicked() {
                                            ui.ctx().copy_text(val.to_string());
                                            self.status = format!("已复制规则匹配值: {val}");
                                        }

                                        let act_btn = egui::Button::new(
                                            RichText::new(act_text).small().strong().color(act_fg),
                                        )
                                        .fill(act_bg)
                                        .stroke(Stroke::new(1.0_f32, act_fg.gamma_multiply(0.35)))
                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                        .min_size(Vec2::new(COL_ACTION - 8.0, 22.0));
                                        if ui
                                            .add_enabled(editable, act_btn)
                                            .on_hover_text(
                                                "点击在 DIRECT / PROXY / REJECT 间切换并保存",
                                            )
                                            .clicked()
                                        {
                                            op_cycle_action = Some(idx);
                                        }

                                        ui.allocate_ui_with_layout(
                                            Vec2::new(COL_OPS, 22.0),
                                            egui::Layout::left_to_right(egui::Align::Center),
                                            |ui| {
                                                ui.spacing_mut().item_spacing.x = 4.0;
                                                if ui
                                                    .add_enabled(
                                                        editable && idx > 0,
                                                        egui::Button::new(
                                                            RichText::new("↑").small(),
                                                        )
                                                        .min_size(Vec2::new(22.0, 20.0)),
                                                    )
                                                    .on_hover_text("上移优先级")
                                                    .clicked()
                                                {
                                                    op_swap = Some((idx, idx - 1));
                                                }
                                                if ui
                                                    .add_enabled(
                                                        editable && idx + 1 < total,
                                                        egui::Button::new(
                                                            RichText::new("↓").small(),
                                                        )
                                                        .min_size(Vec2::new(22.0, 20.0)),
                                                    )
                                                    .on_hover_text("下移优先级")
                                                    .clicked()
                                                {
                                                    op_swap = Some((idx, idx + 1));
                                                }
                                                let del_btn = egui::Button::new(
                                                    RichText::new("删除")
                                                        .small()
                                                        .color(theme::danger()),
                                                )
                                                .fill(theme::danger_bg())
                                                .stroke(Stroke::new(
                                                    1.0_f32,
                                                    theme::danger().gamma_multiply(0.35),
                                                ))
                                                .corner_radius(CornerRadius::same(
                                                    theme::RADIUS_PILL,
                                                ))
                                                .min_size(Vec2::new(42.0, 20.0));
                                                if ui
                                                    .add_enabled(editable, del_btn)
                                                    .on_hover_text("删除此规则并保存生效")
                                                    .clicked()
                                                {
                                                    op_delete = Some(idx);
                                                }
                                            },
                                        );
                                    });
                                });
                        }
                    });
            });

        if let Some(idx) = op_cycle_action {
            if let Some(rule) = self.proxy_config.rules.get_mut(idx) {
                rule.action = match rule.action {
                    RuleAction::Direct => RuleAction::Proxy,
                    RuleAction::Proxy => RuleAction::Reject,
                    RuleAction::Reject => RuleAction::Direct,
                };
                self.sync_rules_text_and_save();
                self.status = "已切换规则动作并保存生效".to_string();
            }
        } else if let Some((a, b)) = op_swap {
            if a < total && b < total {
                self.proxy_config.rules.swap(a, b);
                self.sync_rules_text_and_save();
                self.status = "已调整规则优先级并保存生效".to_string();
            }
        } else if let Some(idx) = op_delete {
            if idx < total {
                let removed = self.proxy_config.rules.remove(idx);
                let (kind, val) = rule_matcher_parts(&removed.matcher);
                let msg = format!("已删除规则 {kind},{val} 并保存生效");
                self.sync_rules_text_and_save();
                self.status = msg;
            }
        }
    }

    fn rule_add_modal_id() -> egui::Id {
        egui::Id::new("vproxy:rule_add_modal_open")
    }

    fn rule_add_error_id() -> egui::Id {
        egui::Id::new("vproxy:rule_add_modal_error")
    }

    pub(crate) fn is_rule_add_modal_open(&self, ctx: &egui::Context) -> bool {
        self.dashboard_drawer == Some(crate::gui::types::DashboardDrawer::Rules)
            && ctx.data(|d| {
                d.get_temp::<bool>(Self::rule_add_modal_id())
                    .unwrap_or(false)
            })
    }

    /// 添加自定义规则弹框（根层独立绘制：Foreground 遮罩 + Tooltip 弹框，避免同层或最小化 0×0 视口导致遮罩压住控件卡死）。
    pub(crate) fn ui_rule_add_modal(&mut self, ctx: &egui::Context) {
        let is_open = ctx.data(|d| {
            d.get_temp::<bool>(Self::rule_add_modal_id())
                .unwrap_or(false)
        });
        if !is_open {
            return;
        }
        if self.dashboard_drawer != Some(crate::gui::types::DashboardDrawer::Rules) {
            ctx.data_mut(|d| {
                d.insert_temp(Self::rule_add_modal_id(), false);
                d.remove::<String>(Self::rule_add_error_id());
            });
            return;
        }

        let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let screen = ctx.viewport_rect();
        if is_minimized || screen.width() < 80.0 || screen.height() < 80.0 {
            return;
        }

        let editable = !self.proxy_busy;
        let mut window_open = true;
        let mut cancel = false;
        let mut submit = false;
        let mut error_msg = ctx.data(|d| d.get_temp::<String>(Self::rule_add_error_id()));

        // 遮罩置于 Order::Foreground 并移到该层最顶（覆盖右侧抽屉与缩放手柄），弹窗本体处于更高的 Order::Tooltip，
        // 两者分处不同 Order 层级，彻底杜绝最小化/恢复后遮罩压在弹框之上导致全屏点不动。
        let backdrop_id = egui::Id::new("rule_add_modal_backdrop");
        egui::Area::new(backdrop_id)
            .fixed_pos(screen.min)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                ui.set_width(screen.width());
                ui.set_height(screen.height());
                ui.painter()
                    .rect_filled(screen, 0.0, egui::Color32::from_black_alpha(100));
                if ui
                    .interact(screen, backdrop_id.with("click"), Sense::click())
                    .clicked()
                {
                    cancel = true;
                }
            });
        ctx.move_to_top(egui::LayerId::new(egui::Order::Foreground, backdrop_id));

        let modal_w = (screen.width() - 48.0).clamp(320.0, theme::MODAL_W_SM);
        egui::Window::new("添加自定义规则")
            .id(egui::Id::new("vproxy:rule-add-modal"))
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .order(egui::Order::Tooltip)
            .default_width(modal_w)
            .max_width(modal_w)
            .collapsible(false)
            .resizable(false)
            .open(&mut window_open)
            .show(ctx, |ui| {
                ui.set_width(modal_w);
                Frame::NONE
                    .inner_margin(Margin::symmetric(6, 4))
                    .show(ui, |ui| {
                        ui.add_enabled_ui(editable, |ui| {
                            ui.spacing_mut().item_spacing.y = 10.0;
                            ui.label(
                                RichText::new(
                                    "为域名、IP 网段、端口或进程配置例外分流规则，保存后自动生效。",
                                )
                                .small()
                                .color(theme::muted()),
                            );

                            let inner_w = ui.available_width();
                            let label_w = 68.0_f32;
                            let col_gap = 12.0_f32;
                            let ctrl_w = (inner_w - label_w - col_gap).max(200.0);

                            let needs_val = self.new_rule_kind.needs_value();
                            let placeholder = match self.new_rule_kind {
                                RuleDraftKind::Domain => "例：api.openai.com",
                                RuleDraftKind::DomainSuffix => "例：openai.com",
                                RuleDraftKind::DomainKeyword => "例：google",
                                RuleDraftKind::GeoSite => "例：cn / category-ads-all",
                                RuleDraftKind::GeoIp => "例：CN",
                                RuleDraftKind::IpCidr => "例：192.168.1.0/24",
                                RuleDraftKind::DestinationPort => "例：443 或 8000-9000",
                                RuleDraftKind::ProcessName => "例：chrome.exe",
                                RuleDraftKind::RuleSet => "例：private",
                                RuleDraftKind::Tcp | RuleDraftKind::Udp | RuleDraftKind::Quic => {
                                    "当前类型无需输入值"
                                }
                            };

                            egui::Grid::new("vproxy:rule_add_form_grid")
                                .num_columns(2)
                                .spacing([col_gap, 12.0])
                                .show(ui, |ui| {
                                    // 1. 规则类型
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(label_w, 28.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new("规则类型")
                                                    .strong()
                                                    .color(theme::text_primary()),
                                            );
                                        },
                                    );
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(ctrl_w, 28.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            let kind_btn = ui.add(
                                                egui::Button::new(format!(
                                                    "{}   ▾",
                                                    self.new_rule_kind.label()
                                                ))
                                                .min_size(Vec2::new(ctrl_w, 28.0)),
                                            );
                                            egui::Popup::menu(&kind_btn)
                                                .id(egui::Id::new("vproxy:rule_add_kind_popup"))
                                                .kind(egui::PopupKind::Tooltip)
                                                .width(ctrl_w)
                                                .close_behavior(
                                                    egui::PopupCloseBehavior::CloseOnClick,
                                                )
                                                .show(|ui| {
                                                    for kind in RuleDraftKind::ALL {
                                                        let selected = self.new_rule_kind == kind;
                                                        if ui
                                                            .selectable_label(
                                                                selected,
                                                                kind.label(),
                                                            )
                                                            .clicked()
                                                        {
                                                            self.new_rule_kind = kind;
                                                            error_msg = None;
                                                        }
                                                    }
                                                });
                                        },
                                    );
                                    ui.end_row();

                                    // 2. 匹配值
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(label_w, 28.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new("匹配值")
                                                    .strong()
                                                    .color(theme::text_primary()),
                                            );
                                        },
                                    );
                                    let val_resp = ui.add_enabled(
                                        needs_val,
                                        egui::TextEdit::singleline(&mut self.new_rule_value)
                                            .desired_width(ctrl_w)
                                            .min_size(Vec2::new(ctrl_w, 28.0))
                                            .vertical_align(egui::Align::Center)
                                            .hint_text(placeholder),
                                    );
                                    crate::gui::widgets::note_text_field(ui, &val_resp);
                                    if val_resp.changed() {
                                        error_msg = None;
                                    }
                                    if val_resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        submit = true;
                                    }
                                    ui.end_row();

                                    // 3. 路由动作（三枚等宽对齐按钮，严格铺满 ctrl_w）
                                    ui.allocate_ui_with_layout(
                                        Vec2::new(label_w, 28.0),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new("路由动作")
                                                    .strong()
                                                    .color(theme::text_primary()),
                                            );
                                        },
                                    );
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 8.0;
                                        let btn_w = ((ctrl_w - 16.0) / 3.0).floor().max(64.0);
                                        for (act, accent, accent_bg) in [
                                            (
                                                RuleAction::Direct,
                                                theme::success(),
                                                theme::success_bg(),
                                            ),
                                            (
                                                RuleAction::Proxy,
                                                theme::accent_strong(),
                                                theme::accent_bg(),
                                            ),
                                            (
                                                RuleAction::Reject,
                                                theme::danger(),
                                                theme::danger_bg(),
                                            ),
                                        ] {
                                            let active = self.new_rule_action == act;
                                            let (fill, stroke, text_col) = if active {
                                                (accent_bg, Stroke::new(1.2_f32, accent), accent)
                                            } else {
                                                (
                                                    theme::page_bg(),
                                                    Stroke::new(1.0_f32, theme::border()),
                                                    theme::text_secondary(),
                                                )
                                            };
                                            let btn = egui::Button::new(
                                                RichText::new(format!(
                                                    "{} · {}",
                                                    act.as_target(),
                                                    rule_action_label(act)
                                                ))
                                                .small()
                                                .strong()
                                                .color(text_col),
                                            )
                                            .fill(fill)
                                            .stroke(stroke)
                                            .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                            .min_size(Vec2::new(btn_w, 28.0));
                                            if ui.add(btn).clicked() {
                                                self.new_rule_action = act;
                                            }
                                        }
                                    });
                                    ui.end_row();
                                });

                            if let Some(ref err) = error_msg {
                                ui.label(RichText::new(err).small().color(theme::danger()));
                            }

                            ui.separator();

                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.add(primary_btn("确认添加")).clicked() {
                                        submit = true;
                                    }
                                    if ui.button("取消").clicked() {
                                        cancel = true;
                                    }
                                },
                            );
                        });
                    });
            });

        if submit && editable {
            let val = self.new_rule_value.trim();
            if self.new_rule_kind.needs_value() && val.is_empty() {
                error_msg = Some("请输入规则匹配值后再添加".to_string());
            } else {
                let new_rule = TrafficRule {
                    matcher: self.new_rule_kind.matcher(val),
                    action: self.new_rule_action,
                };
                self.proxy_config
                    .rules
                    .retain(|existing| existing.matcher != new_rule.matcher);
                crate::gui::views::proxy::connections::prune_recent_unmatched_by_rule(
                    &mut self.recent_unmatched_connections,
                    &new_rule.matcher,
                );
                self.pending_rule_conn_prune.push(new_rule.matcher.clone());
                self.proxy_config.rules.insert(0, new_rule);
                self.new_rule_value.clear();
                self.sync_rules_text_and_save();
                self.status = format!(
                    "已添加规则并保存生效（当前共 {} 条）",
                    self.proxy_config.rules.len()
                );
                window_open = false;
                error_msg = None;
            }
        }

        if cancel || !window_open || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.data_mut(|d| {
                d.insert_temp(Self::rule_add_modal_id(), false);
                d.remove::<String>(Self::rule_add_error_id());
            });
        } else {
            ctx.data_mut(|d| {
                if let Some(err) = error_msg {
                    d.insert_temp(Self::rule_add_error_id(), err);
                } else {
                    d.remove::<String>(Self::rule_add_error_id());
                }
            });
        }
    }

    /// 展示当前分流模式下后台自动生效的内置智能规则清单，避免默认 0 条自定义规则时用户误以为没有分流规则。
    fn ui_builtin_preset_rules_card(&mut self, ui: &mut Ui, editable: bool) {
        let mut entries: Vec<(TrafficRule, &'static str)> = Vec::new();
        if self.proxy_config.routing_mode == RoutingMode::GfwList {
            for r in gfwlist_traffic_rules() {
                entries.push((r, "GFW 预设"));
            }
        } else {
            for r in mihomo_dns_poison_overrides() {
                entries.push((r, "防污染优先"));
            }
            for r in recommended_traffic_rules() {
                entries.push((r, "内置智能"));
            }
        }
        let fallback_action = if self.proxy_config.routing_mode == RoutingMode::GfwList {
            RuleAction::Direct
        } else {
            RuleAction::Proxy
        };
        let total_builtin = entries.len() + 1;
        let mode_title = match self.proxy_config.routing_mode {
            RoutingMode::ChinaDirect => "大陆直连默认规则",
            RoutingMode::GfwList => "GFW 列表默认规则",
            _ => "内置智能分流规则",
        };
        let mut draft_override: Option<(RuleDraftKind, String, RuleAction)> = None;

        card_frame().show(ui, |ui| {
            let header = format!("{mode_title}（后台自动生效 · 共 {total_builtin} 条）");
            egui::CollapsingHeader::new(RichText::new(header).strong().color(theme::text_primary()))
                .id_salt((
                    "builtin_smart_rules_collapse",
                    self.proxy_config.routing_mode.short_label(),
                ))
                .default_open(true)
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(
                            "以上方「自定义例外规则」优先匹配，未命中则按下方内置智能规则依次放行局域网/国内流量、拦截广告与 QUIC、代理海外服务。",
                        )
                        .small()
                        .color(theme::muted()),
                    );
                    ui.add_space(6.0);

                    const COL_IDX: f32 = 34.0;
                    const COL_KIND: f32 = 118.0;
                    const COL_ACTION: f32 = 76.0;
                    const COL_TAG: f32 = 148.0;

                    for (idx, (rule, source_tag)) in entries.iter().enumerate() {
                        let (kind, val) = rule_matcher_parts(&rule.matcher);
                        let (act_text, act_fg, act_bg) = rule_action_badge_style(rule.action);
                        let overridden = self
                            .proxy_config
                            .rules
                            .iter()
                            .any(|u| u.matcher == rule.matcher);
                        let zebra = if idx % 2 == 1 {
                            theme::panel_hover().gamma_multiply(0.35)
                        } else {
                            egui::Color32::TRANSPARENT
                        };
                        Frame::NONE
                            .fill(zebra)
                            .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                            .inner_margin(Margin::symmetric(theme::PAD_PILL_X, 3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    ui.add_sized(
                                        [COL_IDX, 20.0],
                                        egui::Label::new(
                                            RichText::new(format!("{}", idx + 1))
                                                .small()
                                                .monospace()
                                                .color(theme::muted()),
                                        ),
                                    );
                                    ui.add_sized(
                                        [COL_KIND, 20.0],
                                        egui::Label::new(
                                            RichText::new(kind)
                                                .small()
                                                .strong()
                                                .color(theme::text_secondary()),
                                        ),
                                    );
                                    let val_w =
                                        (ui.available_width() - COL_ACTION - COL_TAG - 24.0)
                                            .max(80.0);
                                    ui.add_sized(
                                        [val_w, 20.0],
                                        egui::Label::new(
                                            RichText::new(if val.is_empty() { "—" } else { val })
                                                .small()
                                                .monospace()
                                                .color(theme::text_primary()),
                                        )
                                        .truncate(),
                                    );
                                    ui.add_sized(
                                        [COL_ACTION, 20.0],
                                        egui::Button::new(
                                            RichText::new(act_text)
                                                .small()
                                                .strong()
                                                .color(act_fg),
                                        )
                                        .fill(act_bg)
                                        .stroke(Stroke::NONE)
                                        .corner_radius(CornerRadius::same(theme::RADIUS_PILL)),
                                    );
                                    ui.add_sized([COL_TAG, 20.0], |ui: &mut Ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                RichText::new(if overridden {
                                                    "已覆写"
                                                } else {
                                                    source_tag
                                                })
                                                .small()
                                                .color(if overridden {
                                                    theme::accent_strong()
                                                } else {
                                                    theme::muted()
                                                }),
                                            );
                                            if let Some((dk, dv)) =
                                                RuleDraftKind::from_matcher(&rule.matcher)
                                            {
                                                if ui
                                                    .add_enabled(
                                                        editable,
                                                        egui::Button::new(
                                                            RichText::new("+ 例外").small(),
                                                        )
                                                        .corner_radius(CornerRadius::same(
                                                            theme::RADIUS_PILL,
                                                        )),
                                                    )
                                                    .on_hover_text("基于此条创建高优先级自定义例外规则")
                                                    .clicked()
                                                {
                                                    let flipped = match rule.action {
                                                        RuleAction::Direct => RuleAction::Proxy,
                                                        RuleAction::Proxy => RuleAction::Direct,
                                                        RuleAction::Reject => RuleAction::Proxy,
                                                    };
                                                    draft_override = Some((dk, dv, flipped));
                                                }
                                            }
                                        })
                                        .response
                                    });
                                });
                            });
                    }

                    // 末尾兜底 MATCH 行
                    let (fb_text, fb_fg, fb_bg) = rule_action_badge_style(fallback_action);
                    Frame::NONE
                        .fill(theme::panel_hover().gamma_multiply(0.35))
                        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                        .inner_margin(Margin::symmetric(theme::PAD_PILL_X, 3))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                ui.add_sized(
                                    [COL_IDX, 20.0],
                                    egui::Label::new(
                                        RichText::new(format!("{total_builtin}"))
                                            .small()
                                            .monospace()
                                            .color(theme::muted()),
                                    ),
                                );
                                ui.add_sized(
                                    [COL_KIND, 20.0],
                                    egui::Label::new(
                                        RichText::new("MATCH")
                                            .small()
                                            .strong()
                                            .color(theme::text_secondary()),
                                    ),
                                );
                                let val_w =
                                    (ui.available_width() - COL_ACTION - COL_TAG - 24.0).max(80.0);
                                ui.add_sized(
                                    [val_w, 20.0],
                                    egui::Label::new(
                                        RichText::new("其余未命中流量（最终兜底）")
                                            .small()
                                            .color(theme::muted()),
                                    )
                                    .truncate(),
                                );
                                ui.add_sized(
                                    [COL_ACTION, 20.0],
                                    egui::Button::new(
                                        RichText::new(fb_text).small().strong().color(fb_fg),
                                    )
                                    .fill(fb_bg)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(CornerRadius::same(theme::RADIUS_PILL)),
                                );
                                ui.add_sized(
                                    [COL_TAG, 20.0],
                                    egui::Label::new(
                                        RichText::new("兜底策略").small().color(theme::muted()),
                                    ),
                                );
                            });
                        });
                });
        });

        if let Some((dk, dv, act)) = draft_override {
            self.new_rule_kind = dk;
            self.new_rule_value = dv;
            self.new_rule_action = act;
            ui.ctx().data_mut(|d| {
                d.insert_temp(Self::rule_add_modal_id(), true);
                d.remove::<String>(Self::rule_add_error_id());
            });
        }
    }
}

fn rule_action_badge_style(action: RuleAction) -> (&'static str, egui::Color32, egui::Color32) {
    match action {
        RuleAction::Direct => ("DIRECT", theme::success(), theme::success_bg()),
        RuleAction::Proxy => ("PROXY", theme::accent_strong(), theme::accent_bg()),
        RuleAction::Reject => ("REJECT", theme::danger(), theme::danger_bg()),
    }
}

/// 高性能纯文本流式扫描 YAML 策略组名，避免每帧反序列化重载阻塞 UI
fn fast_extract_group_names(yaml: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut in_groups = false;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("proxy-groups:") || trimmed.starts_with("proxy-groups :") {
            in_groups = true;
            continue;
        }
        if in_groups {
            if !line.starts_with(' ')
                && !line.starts_with('\t')
                && trimmed.contains(':')
                && !trimmed.starts_with('-')
            {
                break;
            }
            if let Some(rest) = trimmed.strip_prefix("- name:") {
                let name = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'' || c == ' ');
                if !name.is_empty() {
                    names.push(name.to_string());
                }
            } else if trimmed.starts_with("name:") {
                let name = trimmed
                    .trim_start_matches("name:")
                    .trim()
                    .trim_matches(|c| c == '"' || c == '\'' || c == ' ');
                if !name.is_empty() {
                    names.push(name.to_string());
                }
            }
        }
    }
    if names.is_empty() {
        names = crate::gui::views::proxy::groups::override_group_names(Some(yaml));
    }
    names
}

#[cfg(test)]
mod tests {
    use crate::proxy::RoutingMode;
    use eframe::egui;

    #[test]
    fn smart_rule_mode_shows_builtin_rules_and_load_button_when_custom_empty() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.proxy_config.routing_mode = RoutingMode::Rule;
        app.proxy_config.rules.clear();

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 2400.0),
            )),
            ..Default::default()
        };
        let mut joined = String::new();
        let _ = crate::gui::run_test_ui(&ctx, input, |ui| {
            app.ui_proxy_rules(ui);
            let ids: Vec<egui::LayerId> = ctx.memory(|m| m.layer_ids().collect());
            joined = ctx.graphics_mut(|g| {
                let mut out = String::new();
                for id in &ids {
                    let Some(list) = g.get(*id) else {
                        continue;
                    };
                    for shape in list.all_entries() {
                        if let egui::Shape::Text(text) = &shape.shape {
                            out.push_str(text.galley.text());
                            out.push('\n');
                        }
                    }
                }
                out
            });
        });
        assert!(
            joined.contains("载入默认规则"),
            "智能规则界面应保留载入默认规则按钮: {joined}"
        );
        assert!(
            joined.contains("内置智能分流规则（后台自动生效"),
            "智能规则界面应展示后台自动生效的内置智能分流规则: {joined}"
        );
        assert!(
            joined.contains("category-ads-all") && joined.contains("MATCH"),
            "内置智能规则清单应展示实际默认规则项: {joined}"
        );
    }
}
