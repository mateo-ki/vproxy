use crate::gui::icons::{self, icon_label, Icon};
use crate::gui::theme;
use crate::gui::types::{SourceStatusFilter, SourcesPanel};
use crate::gui::view_models::nodes_vm::{NodeCardAction, NodesViewModel};
use crate::gui::widgets::{
    card_frame, format_duration_ms, header_cell, primary_btn, render_fetch_ticks, section_title,
    source_status_failed, status_badge, toolbar_frame,
};
use crate::gui::VpnApp;
use eframe::egui::{
    self, Color32, CornerRadius, Frame, Margin, Pos2, RichText, Stroke, StrokeKind, Ui, Vec2,
};

/// 订阅源行操作菜单动作：右键菜单与操作列「更多」下拉共用。
#[derive(Debug, Clone)]
enum SourceRowMenuAction {
    Fetch(String),
    ProxyFetch(String),
    /// `Source` 本体约 432 字节，装箱避免枚举尺寸差（clippy::large_enum_variant）
    Edit(Box<crate::models::Source>),
    ToggleEnabled((String, bool)),
    TogglePush((String, bool)),
    Speedtest((String, String)),
    OpenNodes((String, String)),
    CopyUrl(String),
    Delete(String),
    ClearUngrouped,
}

impl VpnApp {
    pub(crate) fn ui_sources(&mut self, ui: &mut Ui) {
        self.ui_clear_sources_confirm(ui.ctx());
        if self.is_plugin_installed("gist") {
            self.ui_gist_config_modal(ui.ctx());
        }

        section_title(ui, self.tr("订阅源"), "多源汇聚 · 自动拉取 · 节点解析");

        ui.horizontal(|ui| {
            if ui
                .selectable_label(
                    self.sources_panel == SourcesPanel::List,
                    self.tr("订阅列表"),
                )
                .clicked()
            {
                self.sources_panel = SourcesPanel::List;
            }
            if ui
                .selectable_label(
                    self.sources_panel == SourcesPanel::Results,
                    self.tr("订阅拉取结果"),
                )
                .clicked()
            {
                self.sources_panel = SourcesPanel::Results;
            }

            // 「刷新」原来钉在这一行的最右，现在跟着过滤条件走（见第 3 行）。
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.settings.auto_fetch_enabled {
                    ui.horizontal(|ui| {
                        icon_label(ui, Icon::Sync, 12.0, theme::accent_strong());
                        ui.label(
                            RichText::new(format!(
                                "自动拉取 每 {} 分钟",
                                self.settings.auto_fetch_interval_min
                            ))
                            .color(theme::accent_strong())
                            .small(),
                        );
                    });
                }
            });
        });
        ui.add_space(6.0);
        if self.sources_panel == SourcesPanel::Results {
            self.ui_fetch_results(ui);
            return;
        }

        // 顶部整合卡片：将操作按钮与搜索筛选条件统一包裹在一个圆角卡片内（与节点池风格一致）
        toolbar_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            // 第 1 行（聚焦主操作，次要工具收进下拉菜单）：新建 / 拉取全部 / 代理拉取全部 + 扩展获取 ▼ + 批量管理 ▼
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if ui
                    .add_enabled(
                        !self.busy,
                        icons::primary_icon_btn(Icon::Plus, self.tr("新建")),
                    )
                    .on_hover_text("新增订阅源配置")
                    .clicked()
                {
                    self.open_create_form();
                }
                if ui
                    .add_enabled(
                        !self.busy,
                        icons::button_with_icon(
                            Icon::Sync,
                            self.tr("拉取全部"),
                            theme::text_primary(),
                        ),
                    )
                    .on_hover_text("后台拉取全部已启用的订阅源")
                    .clicked()
                {
                    self.fetch_all();
                }
                if ui
                    .add_enabled(
                        !self.busy,
                        icons::button_with_icon(
                            Icon::Shield,
                            self.tr("代理拉取全部"),
                            theme::text_primary(),
                        ),
                    )
                    .on_hover_text("通过当前运行中的本地代理拉取全部启用源")
                    .clicked()
                {
                    self.fetch_all_via_proxy();
                }

                let tools_btn = ui
                    .add(icons::button_with_icon(
                        Icon::Lightning,
                        "扩展获取 ▼",
                        theme::text_primary(),
                    ))
                    .on_hover_text("OpenRung / WARP / Gist 发现与同质化源清理");
                egui::Popup::menu(&tools_btn)
                    .id(ui.make_persistent_id("sources_tools_menu"))
                    .gap(4.0)
                    .width(176.0)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                    .show(|ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(self.tr("接入 OpenRung 节点")),
                            )
                            .on_hover_text("接入 OpenRung 公开 VLESS-REALITY 节点服务")
                            .clicked()
                        {
                            self.add_openrung_source();
                        }
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(self.tr("原生注册 WARP 节点")),
                            )
                            .on_hover_text("向 Cloudflare 注册并获取 WARP MASQUE 节点")
                            .clicked()
                        {
                            self.fetch_warp_masque_native();
                        }
                        if self.is_plugin_installed("gist") {
                            ui.separator();
                            if ui
                                .add_enabled(!self.busy, egui::Button::new(self.tr("Gist 发现")))
                                .on_hover_text("扫描 GitHub Gist 发现公开节点与订阅")
                                .clicked()
                            {
                                self.discover_gists();
                            }
                            if ui
                                .button(self.tr("Gist 配置"))
                                .on_hover_text("配置 Gist 发现协议与翻页深度")
                                .clicked()
                            {
                                self.show_gist_config_modal = true;
                            }
                        }
                        ui.separator();
                        let prune_enabled = !self.busy && !self.homogeneity_busy;
                        let prune_label = if self.homogeneity_busy {
                            "同质化源分析中..."
                        } else {
                            "反向剔除同质化源"
                        };
                        if ui
                            .add_enabled(prune_enabled, egui::Button::new(prune_label))
                            .on_hover_text("分析重合率并批量禁用或删除无独有可用节点的同质化源")
                            .clicked()
                        {
                            self.analyze_source_homogeneity();
                        }
                    });

                let more_btn = ui
                    .add(icons::button_with_icon(
                        Icon::Gear,
                        "批量管理 ▼",
                        theme::text_primary(),
                    ))
                    .on_hover_text("导入、导出、刷新与清空订阅源");
                egui::Popup::menu(&more_btn)
                    .id(ui.make_persistent_id("sources_more_menu"))
                    .gap(4.0)
                    .width(168.0)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                    .show(|ui| {
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                        if ui
                            .add_enabled(
                                !self.busy,
                                egui::Button::new(self.tr("导入订阅（剪贴板）")),
                            )
                            .on_hover_text("从剪贴板导入 JSON 格式订阅源，自动跳过重复项")
                            .clicked()
                        {
                            self.import_sources_from_clipboard();
                        }
                        if ui
                            .button(self.tr("导出订阅（剪贴板）"))
                            .on_hover_text("导出全部订阅源至剪贴板")
                            .clicked()
                        {
                            self.export_sources_to_clipboard();
                        }
                        if ui
                            .add_enabled(!self.busy, egui::Button::new(self.tr("刷新列表")))
                            .on_hover_text("重新加载订阅源与节点状态")
                            .clicked()
                        {
                            self.reload_all();
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                !self.busy && !self.sources.is_empty(),
                                egui::Button::new(
                                    RichText::new(self.tr("清空全部")).color(theme::danger()),
                                ),
                            )
                            .on_hover_text("清空全部订阅源及关联节点")
                            .clicked()
                        {
                            self.show_clear_sources_confirm = true;
                        }
                    });
            });

            ui.add_space(6.0);

            // 第 2 行：名称搜索 + 状态过滤
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icon_label(ui, Icon::Search, 13.0, theme::muted());
                let name_hint = self.tr("按名称过滤");
                let name_field = ui.add(
                    egui::TextEdit::singleline(&mut self.source_name_filter)
                        .desired_width(theme::INPUT_W_MD)
                        .min_size(egui::vec2(0.0, theme::CONTROL_H))
                        .vertical_align(egui::Align::Center)
                        .hint_text(name_hint),
                );
                crate::gui::widgets::note_text_field(ui, &name_field);
                for filter in SourceStatusFilter::ALL {
                    let label = match filter {
                        SourceStatusFilter::All => self.tr("全部"),
                        SourceStatusFilter::Enabled => self.tr("启用"),
                        SourceStatusFilter::Disabled => self.tr("停用"),
                        SourceStatusFilter::Failed => self.tr("拉取失败"),
                        SourceStatusFilter::NoNodes => self.tr("无节点"),
                    };
                    let (accent_color, accent_bg) = match filter {
                        SourceStatusFilter::All => (theme::accent_strong(), theme::accent_bg()),
                        SourceStatusFilter::Enabled => (theme::success(), theme::success_bg()),
                        SourceStatusFilter::Disabled => (theme::muted(), theme::panel_hover()),
                        SourceStatusFilter::Failed => (theme::danger(), theme::danger_bg()),
                        SourceStatusFilter::NoNodes => (theme::warning(), theme::warning_bg()),
                    };
                    if render_source_status_chip(
                        ui,
                        self.source_status_filter == filter,
                        label,
                        accent_color,
                        accent_bg,
                    )
                    .clicked()
                    {
                        self.source_status_filter = filter;
                    }
                }
            });
        });
        ui.add_space(8.0);

        // 过滤只作用于这张表：底下那行会说"没有匹配"，不会去动库里的源。
        let visible_sources: Vec<crate::models::Source> = self
            .sources
            .iter()
            .filter(|source| {
                source_passes_filter(source, &self.source_name_filter, self.source_status_filter)
            })
            .cloned()
            .collect();

        card_frame().show(ui, |ui| {
            if visible_sources.is_empty() && !self.sources.is_empty() {
                ui.label(
                    RichText::new(self.tr("当前过滤条件下没有匹配的订阅源"))
                        .color(theme::muted()),
                );
                return;
            }
            egui::ScrollArea::both()
                .id_salt("sources_grid_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    let mut action_fetch: Option<String> = None;
                    let mut action_proxy_fetch: Option<String> = None;
                    let mut action_edit: Option<crate::models::Source> = None;
                    let mut action_toggle_enabled: Option<(String, bool)> = None;
                    let mut action_toggle_push: Option<(String, bool)> = None;
                    let mut action_speedtest: Option<(String, String)> = None;
                    let mut action_open_nodes: Option<(String, String)> = None;
                    let mut action_copy_url: Option<String> = None;
                    let mut action_delete: Option<String> = None;
                    let mut action_clear_ungrouped: bool = false;

                    let grid_spacing = 10.0_f32;
                    let avail_w = ui.available_width() - 4.0;
                    let total_spacing = grid_spacing * 5.0;
                    let content_w = (avail_w - total_spacing).max(600.0);

                    // 精准列宽配比：大幅放宽名称列宽度（120~240px），右侧流量配额吸纳全部剩余宽度
                    let w0 = (content_w * 0.18).clamp(120.0, 240.0);         // 名称（充裕放宽，长名称完整展示）
                    let w1 = (content_w * 0.18).clamp(130.0, 200.0);         // URL 模板（克制宽度并截断，杜绝挤占其余列）
                    let w2 = ((content_w * 0.08) - 10.0).clamp(50.0, 75.0);  // 状态（紧凑）
                    let w3 = (content_w * 0.12).clamp(95.0, 125.0);          // 最近拉取
                    let w4 = (content_w * 0.12).clamp(95.0, 125.0);          // 健康度
                    let w6 = 76.0_f32;                                       // 操作（更多下拉）
                    let w5 = (content_w - w0 - w1 - w2 - w3 - w4 - w6).max(150.0); // 流量配额（吸纳剩余宽度）

                    let row_h = 40.0_f32;

                    egui::Grid::new("sources_grid")
                        .striped(true)
                        .num_columns(7)
                        .spacing([grid_spacing, 6.0])
                        .min_col_width(40.0)
                        .show(ui, |ui| {
                            let col_header = |ui: &mut Ui, text: &str, w: f32| {
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w, 24.0),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w, 24.0));
                                        ui.set_max_size(egui::vec2(w, 24.0));
                                        ui.label(
                                            RichText::new(text)
                                                .strong()
                                                .color(theme::text_secondary())
                                                .small(),
                                        );
                                    },
                                );
                            };
                            col_header(ui, self.tr("名称"), w0);
                            col_header(ui, "URL 模板", w1);
                            col_header(ui, self.tr("状态"), w2);
                            col_header(ui, "最近拉取", w3);
                            col_header(ui, "健康度", w4);
                            col_header(ui, "流量配额", w5);
                            col_header(ui, self.tr("操作"), w6);
                            ui.end_row();

                            for s in &visible_sources {
                                let source_active = self.active_source_fetches.contains(&s.id)
                                    || self.tasks.is_source_active(&s.id);
                                let fetch_operation_allowed = !self.busy;
                                let retry =
                                    s.last_status.as_deref().is_some_and(source_status_failed);
                                let has_proxy = self.subscription_proxy_url().is_some();
                                // 本帧该行弹出的菜单动作（操作列「更多」下拉 / 右键菜单同源共用）
                                let mut row_menu_action: Option<SourceRowMenuAction> = None;

                                // 1. 名称（上下垂直居中）
                                let hover_msg = if s.name.chars().count() > 18 {
                                    format!("{}\n\n点击查看此订阅源的节点列表（右键弹出操作菜单）", s.name)
                                } else {
                                    "点击查看此订阅源的节点列表（右键弹出操作菜单）".to_string()
                                };
                                let col0_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w0, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w0, row_h));
                                        ui.set_max_size(egui::vec2(w0, row_h));
                                        let shown_name = crate::gui::widgets::ellipsize(
                                            ui,
                                            &s.name,
                                            w0,
                                            egui::FontId::proportional(14.0),
                                        );
                                        ui.label(
                                            RichText::new(shown_name).strong().color(theme::accent()),
                                        );
                                    },
                                );
                                let col0_rect = col0_cell.response.rect;
                                col0_cell
                                    .response
                                    .on_hover_text(hover_msg)
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 2. URL 模板（上下垂直居中，自动截断）
                                let is_imported = s.is_imported();
                                let mut url_truncated = false;
                                let col1_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w1, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w1, row_h));
                                        ui.set_max_size(egui::vec2(w1, row_h));
                                        let small_font = egui::TextStyle::Small.resolve(ui.style());
                                        let url_display = if is_imported {
                                            "本地导入 / 剪贴板".to_string()
                                        } else {
                                            s.url_template.clone()
                                        };
                                        let shown_url = crate::gui::widgets::ellipsize(
                                            ui,
                                            &url_display,
                                            w1,
                                            small_font,
                                        );
                                        url_truncated = shown_url != s.url_template;
                                        ui.label(
                                            RichText::new(shown_url).small().color(theme::accent()),
                                        );
                                    },
                                );
                                let url_hover = if is_imported {
                                    "本地导入 / 剪贴板自建节点池（点击编辑配置，右键弹出操作菜单）".to_string()
                                } else if url_truncated {
                                    format!("{}\n\n点击编辑此订阅源配置（右键弹出操作菜单）", s.url_template)
                                } else {
                                    "点击编辑此订阅源配置（右键弹出操作菜单）".to_string()
                                };
                                let col1_rect = col1_cell.response.rect;
                                col1_cell
                                    .response
                                    .on_hover_text(url_hover)
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 3. 状态（上下垂直居中）
                                let col2_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w2, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w2, row_h));
                                        ui.set_max_size(egui::vec2(w2, row_h));
                                        ui.vertical(|ui| {
                                            ui.set_max_width(w2);
                                            let badge = if s.enabled { self.tr("启用") } else { self.tr("停用") };
                                            let color = if s.enabled { theme::accent_strong() } else { theme::muted() };
                                            ui.label(RichText::new(badge).color(color));
                                            if s.is_imported() {
                                                ui.label(RichText::new("本地源").small().color(theme::accent_strong()));
                                            } else if s.url_template.starts_with("gist://") {
                                                ui.label(RichText::new("插件源").small().color(theme::accent()));
                                            }
                                            if s.push_disabled {
                                                ui.label(RichText::new(self.tr("不推送")).small().color(theme::warning()));
                                            }
                                            if let Some(reports) = &self.homogeneity_reports {
                                                if let Some(rep) = reports.iter().find(|r| r.source_id == s.id) {
                                                    // 同质化/独有徽标已按需求移除（完整分析仍在
                                                    // 「反向剔除同质化源」弹窗里），仅保留空源失效预警
                                                    if rep.total_nodes == 0 {
                                                        status_badge(ui, "⚠️ 空源", theme::warning());
                                                    }
                                                }
                                            }
                                        });
                                    },
                                );
                                let col2_rect = col2_cell.response.rect;
                                col2_cell
                                    .response
                                    .on_hover_text("点击编辑此订阅源配置（右键弹出操作菜单）")
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 4. 最近拉取（上下垂直居中）
                                let col3_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w3, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w3, row_h));
                                        ui.set_max_size(egui::vec2(w3, row_h));
                                        ui.vertical(|ui| {
                                            ui.set_max_width(w3);
                                            if s.is_imported() {
                                                ui.label(
                                                    RichText::new("无需拉取")
                                                        .small()
                                                        .color(theme::muted()),
                                                );
                                                ui.label(
                                                    RichText::new("本地自建")
                                                        .size(theme::TEXT_MICRO)
                                                        .color(theme::muted()),
                                                );
                                            } else {
                                                ui.label(
                                                    RichText::new(
                                                        s.last_fetch_at
                                                            .map(|t| {
                                                                t.with_timezone(&chrono::Local)
                                                                    .format("%m-%d %H:%M")
                                                                    .to_string()
                                                            })
                                                            .unwrap_or_else(|| "-".into()),
                                                    )
                                                    .small(),
                                                );
                                                render_fetch_ticks(ui, self.fetch_history.get(&s.id));
                                            }
                                        });
                                    },
                                );
                                let col3_rect = col3_cell.response.rect;
                                col3_cell
                                    .response
                                    .on_hover_text(if s.is_imported() {
                                        "本地导入自建节点池，无需网络拉取（右键弹出操作菜单）"
                                    } else if source_active {
                                        "正在拉取中...（右键弹出操作菜单）"
                                    } else {
                                        "点击立即拉取此订阅源（右键弹出操作菜单）"
                                    })
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 5. 健康度（上下垂直居中）
                                let col4_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w4, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w4, row_h));
                                        ui.set_max_size(egui::vec2(w4, row_h));
                                        ui.vertical(|ui| {
                                            ui.set_max_width(w4);
                                            let (total, alive) = if let Some(grp) = self.node_groups.iter().find(|group| {
                                                group.source_id.as_deref() == Some(s.id.as_str())
                                                    || (s.id == crate::db::UNGROUPED_SOURCE_ID
                                                        && (group.source_id.is_none() || group.source_id.as_deref() == Some(crate::db::UNGROUPED_SOURCE_ID)))
                                            }) {
                                                (grp.total.max(s.last_node_count.max(0)), grp.alive)
                                            } else {
                                                (s.last_node_count.max(0), 0)
                                            };
                                            if total == 0 {
                                                ui.horizontal(|ui| {
                                                    Frame::NONE
                                                        .fill(theme::warning_bg())
                                                        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                                                        .inner_margin(Margin::symmetric(
                                                            theme::PAD_PILL_X,
                                                            theme::PAD_PILL_Y,
                                                        ))
                                                        .show(ui, |ui| {
                                                            ui.label(
                                                                RichText::new("无节点")
                                                                    .size(theme::TEXT_MICRO)
                                                                    .color(theme::warning()),
                                                            );
                                                        });
                                                });
                                            } else {
                                                let ratio = (alive as f32 / total as f32).clamp(0.0, 1.0);
                                                let pct = ratio * 100.0;
                                                let color = if pct >= 80.0 {
                                                    Color32::from_rgb(52, 199, 89)
                                                } else if pct >= 50.0 {
                                                    Color32::from_rgb(0, 122, 255)
                                                } else if pct >= 20.0 {
                                                    Color32::from_rgb(255, 149, 0)
                                                } else {
                                                    Color32::from_rgb(255, 59, 48)
                                                };
                                                let bar_w = (w4 - 44.0).clamp(48.0, 85.0);

                                                // 柱状图 + 百分比读数
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 5.0;
                                                    render_bar_chart(
                                                        ui,
                                                        ratio,
                                                        bar_w,
                                                        9.0,
                                                        color,
                                                        format!("成活率: {:.1}% ({alive}/{total} 节点可用)", pct),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("{:.0}%", pct))
                                                            .small()
                                                            .strong()
                                                            .color(color),
                                                    );
                                                });
                                                ui.add_space(2.0);
                                                // 次级节点数量统计
                                                ui.label(
                                                    RichText::new(format!("{alive}/{total} 节点"))
                                                        .size(10.0)
                                                        .color(theme::text_secondary()),
                                                );
                                            }
                                        });
                                    },
                                );
                                let col4_rect = col4_cell.response.rect;
                                col4_cell
                                    .response
                                    .on_hover_text("点击立即测速此订阅源全部节点（右键弹出操作菜单）")
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 6. 流量配额（单条进度条：已用/总量一条线呈现，上下垂直居中）
                                let col5_cell = ui.allocate_ui_with_layout(
                                    egui::vec2(w5, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w5, row_h));
                                        ui.set_max_size(egui::vec2(w5, row_h));
                                        ui.vertical(|ui| {
                                            ui.set_max_width(w5);
                                            if let Some(total) = s.total_bytes {
                                                let upload = s.upload_bytes.unwrap_or(0);
                                                let download = s.download_bytes.unwrap_or(0);
                                                let used = upload + download;
                                                let remaining = total.saturating_sub(used);
                                                let used_ratio = if total > 0 {
                                                    (used as f32 / total as f32).clamp(0.0, 1.0)
                                                } else {
                                                    0.0
                                                };
                                                let rem_ratio = if total > 0 {
                                                    (remaining as f32 / total as f32).clamp(0.0, 1.0)
                                                } else {
                                                    0.0
                                                };

                                                let bar_color = if rem_ratio <= 0.10 {
                                                    Color32::from_rgb(255, 59, 48)   // 剩余不足 10% 红色警告
                                                } else if rem_ratio <= 0.25 {
                                                    Color32::from_rgb(255, 149, 0)   // 剩余不足 25% 橙色提示
                                                } else {
                                                    Color32::from_rgb(0, 122, 255)   // 正常蓝色
                                                };

                                                let bar_width = (w5 - 55.0).clamp(55.0, 140.0);

                                                // 单条进度线 + 百分比读数
                                                ui.horizontal(|ui| {
                                                    ui.spacing_mut().item_spacing.x = 5.0;
                                                    render_bar_chart(
                                                        ui,
                                                        used_ratio,
                                                        bar_width,
                                                        9.0,
                                                        bar_color,
                                                        format!(
                                                            "已用流量: {} ({:.1}%)\n剩余流量: {} ({:.1}%)\n总额度: {}",
                                                            crate::gui::widgets::format_bytes(used),
                                                            used_ratio * 100.0,
                                                            crate::gui::widgets::format_bytes(remaining),
                                                            rem_ratio * 100.0,
                                                            crate::gui::widgets::format_bytes(total),
                                                        ),
                                                    );
                                                    ui.label(
                                                        RichText::new(format!("{:.0}%", used_ratio * 100.0))
                                                            .small()
                                                            .strong()
                                                            .color(bar_color),
                                                    );
                                                });

                                                ui.add_space(2.0);

                                                // 次级单行文本：已用 / 总量 及 到期日
                                                ui.horizontal(|ui| {
                                                    ui.label(
                                                        RichText::new(format!(
                                                            "{} / {}",
                                                            crate::gui::widgets::format_bytes(used),
                                                            crate::gui::widgets::format_bytes(total)
                                                        ))
                                                        .size(theme::TEXT_MICRO)
                                                        .color(theme::text_primary()),
                                                    );
                                                    if let Some(exp) = s.expire_at {
                                                        ui.label(
                                                            RichText::new(format!(
                                                                "· {}",
                                                                exp.with_timezone(&chrono::Local).format("%m-%d")
                                                            ))
                                                            .size(theme::TEXT_MICRO)
                                                            .color(theme::muted()),
                                                        );
                                                    }
                                                });
                                            } else {
                                                Frame::NONE
                                                    .fill(theme::panel())
                                                    .stroke(Stroke::new(0.6_f32, theme::border_subtle()))
                                                    .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                                                    .inner_margin(Margin::symmetric(
                                                        theme::PAD_PILL_X,
                                                        theme::PAD_PILL_Y,
                                                    ))
                                                    .show(ui, |ui| {
                                                        ui.label(
                                                            RichText::new("不限流量")
                                                                .size(theme::TEXT_MICRO)
                                                                .color(theme::muted()),
                                                        );
                                                    });
                                            }
                                        });
                                    },
                                );
                                let col5_rect = col5_cell.response.rect;
                                col5_cell
                                    .response
                                    .on_hover_text("流量配额（右键或操作列「更多」弹出菜单）")
                                    .on_hover_cursor(egui::CursorIcon::PointingHand);

                                // 7. 操作：更多下拉（与右键菜单同一套条目）
                                ui.allocate_ui_with_layout(
                                    egui::vec2(w6, row_h),
                                    egui::Layout::left_to_right(egui::Align::Center),
                                    |ui| {
                                        ui.set_min_size(egui::vec2(w6, row_h));
                                        ui.set_max_size(egui::vec2(w6, row_h));
                                        // 纯文字标题：⌄（U+2304）不在 eframe 内置字体覆盖内，会渲染成缺字形方框
                                        ui.menu_button(
                                            RichText::new("更多").size(theme::TEXT_CAPTION),
                                            |ui| {
                                            ui.set_min_width(160.0);
                                            if let Some(a) = self.source_row_menu(
                                                ui,
                                                s,
                                                source_active,
                                                retry,
                                                fetch_operation_allowed,
                                                has_proxy,
                                            ) {
                                                row_menu_action = Some(a);
                                            }
                                        });
                                    },
                                );

                                // 聚合行范围：包括全部列、列间距空白以及右侧所有横向延伸空白区域。
                                // 注意不含操作列：「更多」按钮自己处理点击，整行交互区若覆盖它，
                                // 后注册的整行 interact 会盖在按钮上层吃掉点击（egui 后注册者在最上），下拉永远弹不开
                                let row_cells_rect = col0_rect
                                    .union(col1_rect)
                                    .union(col2_rect)
                                    .union(col3_rect)
                                    .union(col4_rect)
                                    .union(col5_rect);

                                // 整行交互区右缘止于操作列左侧，把「更多」按钮让出来
                                let full_row_max_x = col5_rect.max.x;

                                let full_row_rect = egui::Rect::from_min_max(
                                    row_cells_rect.min,
                                    egui::pos2(full_row_max_x, row_cells_rect.max.y),
                                );

                                // 整行交互句柄：捕获全行左键与任意位置右键菜单
                                let row_id = ui.id().with("source_row_click").with(&s.id);
                                let row_resp = ui.interact(full_row_rect, row_id, egui::Sense::click());

                                if row_resp.clicked() {
                                    if let Some(pos) = ui.input(|i| i.pointer.interact_pos()) {
                                        if col0_rect.contains(pos) {
                                            action_open_nodes = Some((s.id.clone(), s.name.clone()));
                                        } else if col1_rect.contains(pos) || col2_rect.contains(pos) {
                                            action_edit = Some(s.clone());
                                        } else if col3_rect.contains(pos) {
                                            if fetch_operation_allowed && !source_active && !s.is_imported() {
                                                action_fetch = Some(s.id.clone());
                                            }
                                        } else if col4_rect.contains(pos) {
                                            action_speedtest = Some((s.id.clone(), s.name.clone()));
                                        }
                                    }
                                }

                                row_resp.context_menu(|ui| {
                                    ui.set_min_width(160.0);
                                    if let Some(a) = self.source_row_menu(
                                        ui,
                                        s,
                                        source_active,
                                        retry,
                                        fetch_operation_allowed,
                                        has_proxy,
                                    ) {
                                        row_menu_action = Some(a);
                                    }
                                });

                                // 本帧该行弹出的菜单动作（操作列「更多」下拉 / 右键菜单）映射到外层动作
                                match row_menu_action {
                                    Some(SourceRowMenuAction::Fetch(id)) => {
                                        action_fetch = Some(id)
                                    }
                                    Some(SourceRowMenuAction::ProxyFetch(id)) => {
                                        action_proxy_fetch = Some(id)
                                    }
                                    Some(SourceRowMenuAction::Edit(v)) => {
                                        action_edit = Some(*v)
                                    }
                                    Some(SourceRowMenuAction::ToggleEnabled(v)) => {
                                        action_toggle_enabled = Some(v)
                                    }
                                    Some(SourceRowMenuAction::TogglePush(v)) => {
                                        action_toggle_push = Some(v)
                                    }
                                    Some(SourceRowMenuAction::Speedtest(v)) => {
                                        action_speedtest = Some(v)
                                    }
                                    Some(SourceRowMenuAction::OpenNodes(v)) => {
                                        action_open_nodes = Some(v)
                                    }
                                    Some(SourceRowMenuAction::CopyUrl(u)) => action_copy_url = Some(u),
                                    Some(SourceRowMenuAction::Delete(id)) => action_delete = Some(id),
                                    Some(SourceRowMenuAction::ClearUngrouped) => {
                                        action_clear_ungrouped = true
                                    }
                                    None => {}
                                }

                                ui.end_row();
                            }
                        });

                    if let Some(id) = action_fetch {
                        self.fetch_one(id);
                    }
                    if let Some(id) = action_proxy_fetch {
                        self.fetch_one_via_proxy(id);
                    }
                    if let Some(s) = action_edit {
                        self.open_edit_form(&s);
                    }
                    if let Some((id, enabled)) = action_toggle_enabled {
                        self.toggle_source_enabled(id, enabled);
                    }
                    if let Some((id, push_disabled)) = action_toggle_push {
                        self.toggle_source_push(id, push_disabled);
                    }
                    if let Some((id, name)) = action_speedtest {
                        self.speedtest_source(&id, &name);
                    }
                    if let Some((id, name)) = action_open_nodes {
                        self.open_source_nodes_modal(&id, &name);
                    }
                    if let Some(url) = action_copy_url {
                        ui.ctx().copy_text(url);
                        self.status = "已复制订阅链接到剪贴板".into();
                    }
                    if let Some(id) = action_delete {
                        self.delete_source(id);
                    }
                    if action_clear_ungrouped {
                        self.clear_ungrouped_nodes();
                    }
                });
        });
    }

    /// 订阅源行操作菜单（右键菜单与操作列「更多」下拉共用同一套条目）。
    /// 返回 `Some` 表示用户点了某项；调用方把它映射回各自的 action 变量。
    fn source_row_menu(
        &self,
        ui: &mut Ui,
        s: &crate::models::Source,
        source_active: bool,
        retry: bool,
        fetch_operation_allowed: bool,
        has_proxy: bool,
    ) -> Option<SourceRowMenuAction> {
        let is_imported = s.is_imported();
        if is_imported {
            ui.add_enabled(false, egui::Button::new("🔄 本地源无需拉取"))
                .on_hover_text("本地导入自建节点池无需网络拉取");
        } else {
            let fetch_label = match (source_active, retry) {
                (true, true) => "🔄 重试中...",
                (true, false) => "🔄 拉取中...",
                (false, true) => "🔄 重试拉取",
                (false, false) => "🔄 立即拉取",
            };
            if ui
                .add_enabled(
                    fetch_operation_allowed && !source_active,
                    egui::Button::new(fetch_label),
                )
                .clicked()
            {
                ui.close();
                return Some(SourceRowMenuAction::Fetch(s.id.clone()));
            }
            if ui
                .add_enabled(
                    fetch_operation_allowed && !source_active && has_proxy,
                    egui::Button::new(self.tr("代理拉取")),
                )
                .on_hover_text("通过当前运行中的本地代理拉取此订阅源")
                .clicked()
            {
                ui.close();
                return Some(SourceRowMenuAction::ProxyFetch(s.id.clone()));
            }
        }
        ui.separator();
        if ui.button(self.tr("编辑")).clicked() {
            ui.close();
            return Some(SourceRowMenuAction::Edit(Box::new(s.clone())));
        }
        if ui
            .button(if s.enabled {
                self.tr("禁用")
            } else {
                self.tr("启用")
            })
            .on_hover_text(if s.enabled {
                "禁用后不会参与批量拉取"
            } else {
                "启用后可参与批量拉取"
            })
            .clicked()
        {
            ui.close();
            return Some(SourceRowMenuAction::ToggleEnabled((
                s.id.clone(),
                !s.enabled,
            )));
        }
        if ui
            .button(if s.push_disabled {
                self.tr("恢复推送")
            } else {
                self.tr("不推送")
            })
            .on_hover_text(if s.push_disabled {
                "恢复后该源的节点会参与“推送可用节点”"
            } else {
                "标记后该源的节点不参与“推送可用节点”（仍照常拉取和测速）"
            })
            .clicked()
        {
            ui.close();
            return Some(SourceRowMenuAction::TogglePush((
                s.id.clone(),
                !s.push_disabled,
            )));
        }
        ui.separator();
        if ui
            .add_enabled(
                !self.busy && !self.speedtest_busy,
                egui::Button::new("⚡ 测速此源全部节点"),
            )
            .clicked()
        {
            ui.close();
            return Some(SourceRowMenuAction::Speedtest((
                s.id.clone(),
                s.name.clone(),
            )));
        }
        if ui.button("📋 查看节点列表").clicked() {
            ui.close();
            return Some(SourceRowMenuAction::OpenNodes((
                s.id.clone(),
                s.name.clone(),
            )));
        }
        if !is_imported && ui.button("📄 复制订阅链接").clicked() {
            ui.close();
            return Some(SourceRowMenuAction::CopyUrl(s.url_template.clone()));
        }
        ui.separator();
        if s.id == crate::db::UNGROUPED_SOURCE_ID {
            if ui
                .button(RichText::new("🗑️ 清空导入节点").color(theme::danger()))
                .clicked()
            {
                ui.close();
                return Some(SourceRowMenuAction::ClearUngrouped);
            }
        } else if ui
            .button(RichText::new("🗑️ 删除订阅源").color(theme::danger()))
            .clicked()
        {
            ui.close();
            return Some(SourceRowMenuAction::Delete(s.id.clone()));
        }
        None
    }

    pub(crate) fn ui_fetch_results(&self, ui: &mut Ui) {
        use crate::tasks::{SourceTaskSnapshot, TaskKind, TaskPhase};
        use std::collections::HashMap;

        struct UnifiedFetchRow {
            source_name: String,
            status_label: String,
            status_ok: Option<bool>,
            node_count: usize,
            timing: String,
            resolved_url: String,
            detail: String,
        }

        fn phase_label(phase: TaskPhase) -> &'static str {
            match phase {
                TaskPhase::Queued => "排队中",
                TaskPhase::Downloading => "下载中",
                TaskPhase::Parsing => "解析中",
                TaskPhase::Writing => "写入中",
                TaskPhase::TcpPrefilter | TaskPhase::GoogleVerify => "测速中",
                TaskPhase::Updating => "更新中",
                TaskPhase::Completed => "成功",
                TaskPhase::Failed => "失败",
            }
        }

        fn format_task_timing(task: &SourceTaskSnapshot) -> String {
            let dl = task.download_ms.or_else(|| {
                matches!(task.phase, TaskPhase::Downloading).then_some(task.elapsed_ms)
            });
            let mut parts = Vec::new();
            if dl.is_some() {
                parts.push(format!("下载 {}", format_duration_ms(dl)));
            }
            if task.parse_ms.is_some() {
                parts.push(format!("解析 {}", format_duration_ms(task.parse_ms)));
            }
            if task.write_ms.is_some() {
                parts.push(format!("写入 {}", format_duration_ms(task.write_ms)));
            }
            if parts.is_empty() {
                format_duration_ms(Some(task.elapsed_ms))
            } else {
                parts.join(" · ")
            }
        }

        let fetch_task = self
            .tasks
            .snapshots(20)
            .into_iter()
            .find(|task| task.kind == TaskKind::Fetch);

        let task_sources_by_id: HashMap<&str, &SourceTaskSnapshot> = fetch_task
            .as_ref()
            .map(|task| {
                task.sources
                    .iter()
                    .map(|src| (src.source_id.as_str(), src))
                    .collect()
            })
            .unwrap_or_default();
        let results_by_id: HashMap<&str, &crate::models::FetchResult> = self
            .fetch_results
            .iter()
            .map(|res| (res.source_id.as_str(), res))
            .collect();

        let mut rows: Vec<UnifiedFetchRow> = Vec::new();
        let active_task = fetch_task
            .as_ref()
            .is_some_and(|task| task.finished_at.is_none());

        if active_task || self.fetch_results.is_empty() {
            if let Some(task) = fetch_task.as_ref() {
                for src in &task.sources {
                    let result = results_by_id.get(src.source_id.as_str()).copied();
                    let status_ok = match src.phase {
                        TaskPhase::Completed => Some(true),
                        TaskPhase::Failed => Some(false),
                        _ => None,
                    };
                    rows.push(UnifiedFetchRow {
                        source_name: src.source_name.clone(),
                        status_label: phase_label(src.phase).to_string(),
                        status_ok,
                        node_count: result.map(|r| r.node_count).unwrap_or(src.node_count),
                        timing: format_task_timing(src),
                        resolved_url: result
                            .map(|r| r.resolved_url.clone())
                            .filter(|u| !u.is_empty())
                            .unwrap_or_else(|| "-".to_string()),
                        detail: src
                            .error
                            .clone()
                            .or_else(|| src.message.clone())
                            .or_else(|| result.map(|r| r.message.clone()))
                            .unwrap_or_else(|| "-".to_string()),
                    });
                }
            }
        } else {
            for result in &self.fetch_results {
                let task_src = task_sources_by_id.get(result.source_id.as_str()).copied();
                rows.push(UnifiedFetchRow {
                    source_name: result.source_name.clone(),
                    status_label: if result.success {
                        "成功".to_string()
                    } else {
                        "失败".to_string()
                    },
                    status_ok: Some(result.success),
                    node_count: result.node_count,
                    timing: task_src
                        .map(format_task_timing)
                        .unwrap_or_else(|| "-".to_string()),
                    resolved_url: if result.resolved_url.is_empty() {
                        "-".to_string()
                    } else {
                        result.resolved_url.clone()
                    },
                    detail: if result.message.is_empty() {
                        task_src
                            .and_then(|s| s.error.clone().or_else(|| s.message.clone()))
                            .unwrap_or_else(|| "-".to_string())
                    } else {
                        result.message.clone()
                    },
                });
            }
        }

        card_frame().show(ui, |ui| {
            if let Some(task) = fetch_task.as_ref() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "本次拉取：进度 {}/{} · 成功 {} · 失败 {} · 耗时 {}",
                            task.completed_sources,
                            task.total_sources,
                            task.successful_sources,
                            task.failed_sources,
                            format_duration_ms(Some(task.elapsed_ms))
                        ))
                        .size(theme::TEXT_CAPTION)
                        .strong()
                        .color(theme::text_secondary()),
                    );
                });
                ui.add_space(6.0);
            }

            if rows.is_empty() {
                ui.label(
                    RichText::new(
                        "暂无拉取结果（添加订阅并点击「拉取全部」后将在此显示拉取与解析明细）",
                    )
                    .color(theme::muted()),
                );
                return;
            }

            egui::ScrollArea::both()
                .id_salt("sources_fetch_results_scroll")
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    egui::Grid::new("fetch_results_grid")
                        .striped(true)
                        .num_columns(6)
                        .show(ui, |ui| {
                            for title in ["订阅", "状态", "节点数", "耗时明细", "最终 URL", "详情"]
                            {
                                header_cell(ui, title);
                            }
                            ui.end_row();
                            for row in &rows {
                                ui.label(RichText::new(&row.source_name).strong());
                                let status_color = match row.status_ok {
                                    Some(true) => theme::success(),
                                    Some(false) => theme::danger(),
                                    None => theme::accent_strong(),
                                };
                                ui.label(
                                    RichText::new(&row.status_label)
                                        .strong()
                                        .color(status_color),
                                );
                                ui.label(row.node_count.to_string());
                                ui.label(
                                    RichText::new(&row.timing)
                                        .size(theme::TEXT_CAPTION)
                                        .color(theme::text_secondary()),
                                );
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&row.resolved_url)
                                            .small()
                                            .color(theme::accent()),
                                    )
                                    .wrap(),
                                );
                                ui.label(&row.detail);
                                ui.end_row();
                            }
                        });
                });
        });
    }

    pub(crate) fn ui_source_form(&mut self, ctx: &egui::Context) {
        if !self.show_source_form {
            return;
        }
        let is_ungrouped = self.editing_id.as_deref() == Some(crate::db::UNGROUPED_SOURCE_ID);
        let mut open = true;
        let window_title = if is_ungrouped {
            "编辑导入节点 / 本地节点池"
        } else if self.editing_id.is_some() {
            "编辑订阅源"
        } else {
            "新增订阅源"
        };
        egui::Window::new(window_title)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .collapsible(false)
            .resizable(true)
            .default_width(520.0)
            .open(&mut open)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("名称（必填）");
                    let name_field = ui.add(
                        egui::TextEdit::singleline(&mut self.form_name)
                            .desired_width(f32::INFINITY),
                    );
                    crate::gui::widgets::note_text_field(ui, &name_field);
                });
                if is_ungrouped {
                    ui.horizontal(|ui| {
                        ui.label("类型");
                        ui.label(RichText::new("本地自建节点池").color(theme::accent_strong()));
                    });
                    ui.label(
                        RichText::new("保存剪贴板或手动导入的本地节点。")
                            .small()
                            .color(theme::muted()),
                    );
                } else {
                    ui.horizontal(|ui| {
                        ui.label("订阅链接或本地文件路径");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui
                                .add(icons::button_with_icon(
                                    Icon::Folder,
                                    "选择本地文件",
                                    theme::accent(),
                                ))
                                .on_hover_text("选择本地 YAML / 节点文件")
                                .clicked()
                            {
                                self.pick_local_file_for_source();
                            }
                        });
                    });
                    let url_field = ui.add(
                        egui::TextEdit::multiline(&mut self.form_url)
                            .desired_width(f32::INFINITY)
                            .desired_rows(3),
                    );
                    crate::gui::widgets::note_text_field(ui, &url_field);
                    ui.label(
                        RichText::new(
                            "支持 https:// 订阅链接（可用 {Ymd} 等日期占位符）或本地文件路径。",
                        )
                        .small()
                        .color(theme::muted()),
                    );
                    if let Some(channel) = crate::collector::telegram::channel_name(&self.form_url)
                    {
                        ui.label(
                            RichText::new(format!(
                                "Telegram 频道 · @{channel}（需经代理拉取公开预览）"
                            ))
                            .small()
                            .color(theme::accent_strong()),
                        );
                    } else if crate::collector::local_file_path(self.form_url.trim()).is_some() {
                        ui.label(
                            RichText::new("本地文件源（自动识别格式，离线可用）")
                                .small()
                                .color(theme::accent_strong()),
                        );
                    }
                }
                ui.checkbox(&mut self.form_enabled, "启用");
                ui.horizontal(|ui| {
                    ui.label("备注");
                    let remark_field = ui.add(
                        egui::TextEdit::singleline(&mut self.form_remark)
                            .desired_width(f32::INFINITY),
                    );
                    crate::gui::widgets::note_text_field(ui, &remark_field);
                });
                if !is_ungrouped {
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("User-Agent").strong());
                        let current_ua = self.form_user_agent.trim();
                        let display_title = match current_ua {
                            "" | "clash.meta" => "clash.meta（默认）",
                            "clash-verge/v1.7.7" => "clash-verge/v1.7.7",
                            "ClashforWindows/0.20.39" => "ClashforWindows/0.20.39",
                            "sing-box/1.9.0" => "sing-box/1.9.0",
                            "v2rayN/6.42" => "v2rayN/6.42",
                            "vproxy/1.0" => "vproxy/1.0",
                            _ => "自定义 UA",
                        };
                        egui::ComboBox::from_id_salt("source_ua_presets")
                            .selected_text(display_title)
                            .show_ui(ui, |ui| {
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "clash.meta"
                                            || self.form_user_agent.is_empty(),
                                        "clash.meta（默认）",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "clash.meta".to_string();
                                }
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "clash-verge/v1.7.7",
                                        "clash-verge/v1.7.7",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "clash-verge/v1.7.7".to_string();
                                }
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "ClashforWindows/0.20.39",
                                        "ClashforWindows/0.20.39",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "ClashforWindows/0.20.39".to_string();
                                }
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "sing-box/1.9.0",
                                        "sing-box/1.9.0",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "sing-box/1.9.0".to_string();
                                }
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "v2rayN/6.42",
                                        "v2rayN/6.42",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "v2rayN/6.42".to_string();
                                }
                                if ui
                                    .selectable_label(
                                        self.form_user_agent == "vproxy/1.0",
                                        "vproxy/1.0",
                                    )
                                    .clicked()
                                {
                                    self.form_user_agent = "vproxy/1.0".to_string();
                                }
                            });
                    });
                    let ua_field = ui.add(
                        egui::TextEdit::singleline(&mut self.form_user_agent)
                            .hint_text("默认 clash.meta，留空或输入自定义 UA")
                            .desired_width(f32::INFINITY),
                    );
                    crate::gui::widgets::note_text_field(ui, &ua_field);
                }
                ui.add_space(4.0);
                // 校验错误就摆在按钮上方：以前只写主窗口底栏，弹窗开着时看不见。
                if let Some(error) = &self.source_form_error {
                    ui.label(RichText::new(error.as_str()).small().color(theme::danger()));
                }
                ui.horizontal(|ui| {
                    if ui.add(primary_btn("保存")).clicked() {
                        self.save_source_form();
                    }
                    if ui.button("取消").clicked() {
                        self.show_source_form = false;
                        self.source_form_error = None;
                    }
                });
            });
        if !open {
            self.show_source_form = false;
            self.source_form_error = None;
        }
    }

    pub(crate) fn ui_homogeneity_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_homogeneity_dialog {
            return;
        }
        let Some(reports) = self.homogeneity_reports.clone() else {
            return;
        };

        let mut open = self.show_homogeneity_dialog;
        let mut action: Option<(Vec<String>, bool)> = None;
        let mut close_dialog = false;
        let mut select_redundant = false;
        let mut select_all = false;
        let mut select_none = false;

        egui::Window::new(RichText::new("订阅源同质化分析与反向剔除").strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(680.0)
            .default_height(480.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                ui.add_space(4.0);
                let redundant_count = reports.iter().filter(|r| r.is_redundant).count();

                Frame::NONE
                    .fill(if redundant_count > 0 { theme::warning_bg() } else { theme::accent_bg() })
                    .stroke(Stroke::new(1.0_f32, if redundant_count > 0 { theme::warning() } else { theme::accent() }))
                    .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                    .inner_margin(Margin::same(theme::PAD_COMPACT_X))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            let icon = if redundant_count > 0 { Icon::Alert } else { Icon::Shield };
                            let color = if redundant_count > 0 { theme::warning() } else { theme::accent() };
                            icon_label(ui, icon, 18.0, color);
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "共检测 {} 个订阅源，发现 {} 个高同质化/冗余源",
                                        reports.len(),
                                        redundant_count
                                    ))
                                    .strong()
                                    .color(theme::text_primary()),
                                );
                                ui.label(
                                    RichText::new(
                                        "独有可用节点为 0（重合率 > 85%）或全失效源，勾选后可批量禁用或删除。"
                                    )
                                    .small()
                                    .color(theme::muted()),
                                );
                            });
                        });
                    });

                ui.add_space(8.0);
                egui::ScrollArea::vertical()
                    .id_salt("sources_homogeneity_scroll")
                    .max_height(320.0)
                    .show(ui, |ui| {
                        egui::Grid::new("homogeneity_grid")
                            .striped(true)
                            .num_columns(7)
                            .min_col_width(70.0)
                            .show(ui, |ui| {
                                header_cell(ui, "剔除");
                                header_cell(ui, "订阅源名称");
                                header_cell(ui, "节点总数");
                                header_cell(ui, "可用节点");
                                header_cell(ui, "重合率");
                                header_cell(ui, "独有可用");
                                header_cell(ui, "判定建议");
                                ui.end_row();

                                for r in &reports {
                                    // 核心保留的源也允许手动勾选剔除，判定只是建议。
                                    let mut selected =
                                        self.homogeneity_selected.contains(&r.source_id);
                                    if ui
                                        .checkbox(&mut selected, "")
                                        .on_hover_text("勾选后，底部“批量禁用/批量删除”只会作用于勾选的源")
                                        .changed()
                                    {
                                        if selected {
                                            self.homogeneity_selected.insert(r.source_id.clone());
                                        } else {
                                            self.homogeneity_selected.remove(&r.source_id);
                                        }
                                    }
                                    ui.label(RichText::new(&r.source_name).strong());
                                    ui.label(r.total_nodes.to_string());
                                    ui.label(
                                        RichText::new(r.alive_nodes.to_string())
                                            .color(if r.alive_nodes > 0 { theme::accent_strong() } else { theme::muted() }),
                                    );
                                    ui.label(
                                        RichText::new(format!("{:.1}%", r.overlap_rate_pct))
                                            .color(if r.overlap_rate_pct >= 90.0 { theme::warning() } else { theme::muted() }),
                                    );
                                    ui.label(
                                        RichText::new(r.unique_alive_nodes.to_string())
                                            .strong()
                                            .color(if r.unique_alive_nodes > 0 { theme::accent_strong() } else { theme::muted() }),
                                    );

                                    let verdict_color = match r.verdict() {
                                        crate::models::HomogeneityVerdict::Redundant => {
                                            theme::warning()
                                        }
                                        crate::models::HomogeneityVerdict::Core => theme::accent_strong(),
                                    };
                                    status_badge(ui, r.verdict_label(), verdict_color);
                                    ui.end_row();
                                }
                            });
                    });

                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                let selected_ids: Vec<String> = reports
                    .iter()
                    .filter(|r| self.homogeneity_selected.contains(&r.source_id))
                    .map(|r| r.source_id.clone())
                    .collect();
                ui.horizontal(|ui| {
                    if ui
                        .button("仅勾选冗余源")
                        .on_hover_text("按判定结果重新勾选：只选中“建议剔除”的源")
                        .clicked()
                    {
                        select_redundant = true;
                    }
                    if ui.button("全选").clicked() {
                        select_all = true;
                    }
                    if ui.button("清空勾选").clicked() {
                        select_none = true;
                    }
                    ui.label(
                        RichText::new(format!("已勾选 {} 个", selected_ids.len()))
                            .strong()
                            .color(if selected_ids.is_empty() {
                                theme::muted()
                            } else {
                                theme::accent()
                            }),
                    );
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui
                        .add_enabled(
                            !self.homogeneity_busy && !selected_ids.is_empty(),
                            icons::primary_icon_btn(
                                Icon::Lightning,
                                &format!("批量禁用勾选的源 ({})", selected_ids.len()),
                            ),
                        )
                        .on_hover_text("禁用所选订阅源，保留源地址但停止拉取")
                        .clicked()
                    {
                        action = Some((selected_ids.clone(), false));
                    }

                    if ui
                        .add_enabled(
                            !self.homogeneity_busy && !selected_ids.is_empty(),
                            icons::danger_icon_btn(
                                Icon::Trash,
                                &format!("批量彻底删除 ({})", selected_ids.len()),
                            ),
                        )
                        .on_hover_text("从数据库彻底删除勾选的源及其节点数据，不可撤销")
                        .clicked()
                    {
                        action = Some((selected_ids.clone(), true));
                    }

                    if ui.button("关闭").clicked() {
                        close_dialog = true;
                    }
                });
            });

        if !open || close_dialog {
            self.show_homogeneity_dialog = false;
        }
        if select_redundant {
            self.homogeneity_selected = reports
                .iter()
                .filter(|r| r.is_redundant)
                .map(|r| r.source_id.clone())
                .collect();
        }
        if select_all {
            self.homogeneity_selected = reports
                .iter()
                .map(|r| r.source_id.clone())
                .collect::<std::collections::HashSet<_>>();
        }
        if select_none {
            self.homogeneity_selected.clear();
        }
        if let Some((ids, delete_records)) = action {
            self.prune_homogenized_sources(ids, delete_records);
        }
    }

    pub(crate) fn ui_clear_sources_confirm(&mut self, ctx: &egui::Context) {
        if !self.show_clear_sources_confirm {
            return;
        }

        let modal = egui::Modal::new(egui::Id::new("clear_sources_confirm")).show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading("清空全部订阅源");
            ui.add_space(6.0);
            ui.label(
                RichText::new("确定要清空全部订阅源及关联节点吗？\n此操作将删除所有订阅源和对应节点数据库分片，不可恢复。")
                    .color(theme::warning()),
            );
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if ui.button("取消").clicked() {
                    Some(false)
                } else if ui
                    .add(icons::danger_icon_btn(Icon::Trash, "确认清空全部"))
                    .clicked()
                {
                    Some(true)
                } else {
                    None
                }
            })
            .inner
        });

        match modal.inner {
            Some(true) => {
                self.show_clear_sources_confirm = false;
                self.clear_all_sources();
            }
            Some(false) => self.show_clear_sources_confirm = false,
            None if modal.should_close() => self.show_clear_sources_confirm = false,
            None => {}
        }
    }

    #[allow(dead_code)]
    pub(crate) fn ui_gist_config_modal(&mut self, ctx: &egui::Context) {
        if !self.show_gist_config_modal {
            return;
        }

        let modal = egui::Modal::new(egui::Id::new("gist_config_modal")).show(ctx, |ui| {
            ui.set_width(440.0);
            ui.heading("Gist 节点发现与协议配置");
            ui.add_space(4.0);
            ui.label(
                RichText::new("选择扫描 GitHub Gist 节点时匹配的协议，以及爬取深度页数。")
                    .small()
                    .color(theme::muted()),
            );
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            ui.label(RichText::new("扫描协议类型：").strong());
            ui.add_space(4.0);

            let queries = crate::collector::GIST_DISCOVERY_QUERIES;
            let labels = [
                "VLESS 协议 (vless://)",
                "VMess 协议 (vmess://)",
                "Shadowsocks 协议 (ss://)",
                "Trojan 协议 (trojan://)",
                "Hysteria2 协议 (hy2://)",
                "Socks5 协议 (socks5://)",
                "Clash 代理配置 (clash/proxies)",
            ];

            for (idx, (query, label)) in queries.iter().zip(labels.iter()).enumerate() {
                if idx < self.gist_query_flags.len() {
                    ui.checkbox(&mut self.gist_query_flags[idx], *label)
                        .on_hover_text(format!("搜索词：{}", query));
                }
            }

            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if ui.small_button("全选").clicked() {
                    self.gist_query_flags.fill(true);
                }
                if ui.small_button("清空勾选").clicked() {
                    self.gist_query_flags.fill(false);
                }
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("最多扫描页数：").strong());
                ui.add(
                    egui::DragValue::new(&mut self.gist_pages)
                        .range(1..=300)
                        .suffix(" 页"),
                )
                .on_hover_text("搜索结果每页 10 条，按最近更新排序，每个勾选的查询词各扫这么多页");
                ui.label(
                    RichText::new("（建议 5~20 页）")
                        .small()
                        .color(theme::muted()),
                );
            });

            ui.add_space(8.0);
            ui.separator();
            ui.add_space(8.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("历史记录重置：").strong());
                if ui
                    .add_enabled(!self.busy, egui::Button::new("重置 Gist 历史"))
                    .on_hover_text(
                        "清空已扫描过的 Gist 记录黑名单，允许重新发现和拉取曾经删除过的 Gist 节点",
                    )
                    .clicked()
                {
                    self.reset_seen_gists();
                }
            });

            ui.add_space(14.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.add(primary_btn("完成")).clicked() {
                    Some(true)
                } else {
                    None
                }
            })
            .inner
        });

        match modal.inner {
            Some(true) => {
                self.save_gist_config();
                self.show_gist_config_modal = false;
            }
            _ if modal.should_close() => {
                self.save_gist_config();
                self.show_gist_config_modal = false;
            }
            _ => {}
        }
    }

    /// Ctrl+V 识别结果的弹框（任何页面按 Ctrl+V 都可能弹出来）。
    /// 内容和按钮都在 `paste::dialog_body` 里 —— 那边有离屏渲染和文案断言，这里只管状态。
    pub(crate) fn ui_paste_dialog(&mut self, ctx: &egui::Context) {
        let Some(outcome) = self.paste_outcome.clone() else {
            return;
        };
        use crate::gui::paste::DialogAction;
        match crate::gui::paste::dialog_body(ctx, &outcome) {
            Some(DialogAction::Close) => self.paste_outcome = None,
            Some(DialogAction::ImportNodes) => {
                self.paste_outcome = None;
                self.import_from_clipboard();
            }
            Some(DialogAction::ImportClashConfig) => {
                self.paste_outcome = None;
                self.import_clash_from_clipboard();
            }
            Some(DialogAction::ImportRules) => {
                self.paste_outcome = None;
                self.import_rules_from_clipboard();
            }
            None => {}
        }
    }

    pub(crate) fn ui_source_nodes_modal(&mut self, ctx: &egui::Context) {
        if !self.source_modal_open {
            return;
        }
        let Some(source_id) = self.source_modal_source_id.clone() else {
            return;
        };
        let source_name = self.source_modal_source_name.clone();

        let mut open = true;
        let mut reload = false;
        let mut test_source = false;

        egui::Window::new(RichText::new(format!("订阅源节点 · {}", source_name)).strong())
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(840.0)
            .default_height(580.0)
            .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
            .show(ctx, |ui| {
                // 顶部工具栏：统计、测速、刷新、筛选与搜索
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!("共 {} 个节点", self.source_modal_total))
                            .strong()
                            .color(theme::text_primary()),
                    );

                    ui.separator();

                    if ui
                        .add_enabled(!self.busy, egui::Button::new("⚡ 测速此源全部节点"))
                        .clicked()
                    {
                        test_source = true;
                    }
                    if ui.button("🔄 刷新").clicked() {
                        reload = true;
                    }

                    ui.separator();

                    let is_alive = self.source_modal_only_alive;
                    let (color_alive, stroke_alive) = if is_alive {
                        (theme::accent_bg(), Stroke::new(1.0_f32, theme::accent()))
                    } else {
                        (
                            theme::sidebar(),
                            Stroke::new(1.0_f32, theme::border_subtle()),
                        )
                    };
                    if ui
                        .add(
                            egui::Button::new(RichText::new("● 仅看可用").small().strong())
                                .fill(color_alive)
                                .stroke(stroke_alive)
                                .corner_radius(CornerRadius::same(10)),
                        )
                        .on_hover_text("仅展示通过真实握手验证的节点")
                        .clicked()
                    {
                        self.source_modal_only_alive = !self.source_modal_only_alive;
                        self.source_modal_page = 1;
                        reload = true;
                    }

                    // 搜索框
                    ui.label(RichText::new("搜索:").small().color(theme::muted()));
                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.source_modal_keyword)
                            .hint_text("按名称/服务器搜索")
                            .desired_width(theme::INPUT_W_SM),
                    );
                    if search_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.source_modal_page = 1;
                        reload = true;
                    }
                    if ui.button("🔍").clicked() {
                        self.source_modal_page = 1;
                        reload = true;
                    }
                });

                ui.separator();

                // 分页控制栏
                let pages = NodesViewModel::total_pages(
                    self.source_modal_total,
                    self.source_modal_page_size,
                );
                ui.horizontal(|ui| {
                    ui.label(format!(
                        "第 {} / {} 页 · 共 {} 条",
                        self.source_modal_page, pages, self.source_modal_total
                    ));
                    if ui
                        .add_enabled(self.source_modal_page > 1, egui::Button::new("上一页"))
                        .clicked()
                    {
                        self.source_modal_page -= 1;
                        reload = true;
                    }
                    if ui
                        .add_enabled(self.source_modal_page < pages, egui::Button::new("下一页"))
                        .clicked()
                    {
                        self.source_modal_page += 1;
                        reload = true;
                    }
                });

                ui.add_space(4.0);

                // 卡片网格展示
                if self.source_modal_nodes.is_empty() {
                    card_frame().show(ui, |ui| {
                        ui.vertical_centered(|ui| {
                            ui.add_space(30.0);
                            if self.source_modal_loading {
                                ui.label(
                                    RichText::new("正在加载节点...").color(theme::text_secondary()),
                                );
                            } else {
                                ui.label(
                                    RichText::new("该订阅源下暂无节点，可点击「拉取」更新。")
                                        .color(theme::text_secondary()),
                                );
                            }
                            ui.add_space(30.0);
                        });
                    });
                } else {
                    let modal_src = self.source_modal_source_name.as_str();
                    let action = crate::gui::views::nodes::render_node_cards_grid(
                        ui,
                        &self.source_modal_nodes,
                        self.selected_proxy_node_id.as_deref(),
                        self.focused_node_id.as_deref(),
                        self.switching_node_id.as_deref(),
                        self.busy,
                        |_| Some(modal_src),
                    );
                    if let Some(action) = action {
                        let is_delete = matches!(action, NodeCardAction::Delete(_));
                        self.handle_node_card_action(action);
                        if is_delete {
                            reload = true;
                        }
                    }
                }
            });

        if !open {
            self.source_modal_open = false;
        }
        if test_source {
            self.speedtest_source(&source_id, &source_name);
        }
        if reload {
            self.reload_source_modal_nodes();
        }
    }
}

/// 订阅源水平柱状图（带微凹槽轨道底色、圆角与顶部微反光，质感柱形图）
fn render_bar_chart(
    ui: &mut Ui,
    ratio: f32,
    width: f32,
    height: f32,
    color: egui::Color32,
    tooltip: impl Into<String>,
) {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter_at(rect);

    let track_bg = if theme::is_light() {
        Color32::from_rgb(228, 231, 236)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 20)
    };
    let border_col = if theme::is_light() {
        Color32::from_rgb(212, 215, 222)
    } else {
        Color32::from_rgba_unmultiplied(255, 255, 255, 35)
    };
    painter.rect_filled(rect, CornerRadius::same(3), track_bg);
    painter.rect_stroke(
        rect,
        CornerRadius::same(3),
        Stroke::new(0.6_f32, border_col),
        egui::StrokeKind::Inside,
    );

    let clamped = ratio.clamp(0.0, 1.0);
    if clamped > 0.0 {
        let fill_w = (rect.width() * clamped).max(3.0);
        let fill_rect =
            egui::Rect::from_min_max(rect.min, egui::pos2(rect.min.x + fill_w, rect.max.y));
        painter.rect_filled(fill_rect, CornerRadius::same(3), color);
        if fill_w >= 4.0 && height >= 6.0 {
            let highlight_rect = egui::Rect::from_min_max(
                fill_rect.min,
                egui::pos2(fill_rect.max.x, fill_rect.min.y + 1.2),
            );
            painter.rect_filled(
                highlight_rect,
                CornerRadius::same(2),
                Color32::from_rgba_unmultiplied(255, 255, 255, 50),
            );
        }
    }
    response.on_hover_text(tooltip.into());
}

/// 订阅列表这一行该不该显示。**状态判据全部复用表格里已经在用的那几个**：
/// 「拉取失败」= 状态列那行文字（`source_status_failed`，也就是行尾"重试"按钮用的同一判据），
pub(crate) fn render_source_status_chip(
    ui: &mut Ui,
    selected: bool,
    label: &str,
    accent_color: Color32,
    accent_bg: Color32,
) -> egui::Response {
    let padding = Vec2::new(10.0, 6.0);
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        egui::FontId::proportional(13.0),
        if selected {
            accent_color
        } else {
            theme::text_secondary()
        },
    );
    let desired_size = Vec2::new(padding.x * 2.0 + galley.size().x, theme::CONTROL_H);
    let (rect, resp) = ui.allocate_exact_size(desired_size, egui::Sense::click());
    if ui.is_rect_visible(rect) {
        let (bg_fill, border_stroke, text_color) = if selected {
            (accent_bg, Stroke::new(1.0_f32, accent_color), accent_color)
        } else if resp.hovered() {
            (
                theme::panel_hover(),
                Stroke::new(1.0_f32, theme::border()),
                theme::text_primary(),
            )
        } else {
            (
                theme::panel(),
                Stroke::new(1.0_f32, theme::border_subtle()),
                theme::text_secondary(),
            )
        };

        ui.painter().rect(
            rect,
            CornerRadius::same(6),
            bg_fill,
            border_stroke,
            StrokeKind::Inside,
        );

        let text_pos = Pos2::new(
            rect.center().x - galley.size().x / 2.0,
            (rect.center().y - galley.size().y / 2.0 - 0.5).round(),
        );
        ui.painter().galley(text_pos, galley, text_color);
    }
    resp
}

/// 「无节点」= 健康列的「无节点」（`last_node_count == 0`）。没有第三种状态。
fn source_passes_filter(
    source: &crate::models::Source,
    name_filter: &str,
    status: SourceStatusFilter,
) -> bool {
    let needle = name_filter.trim().to_lowercase();
    if !needle.is_empty() && !source.name.to_lowercase().contains(&needle) {
        return false;
    }
    match status {
        SourceStatusFilter::All => true,
        SourceStatusFilter::Enabled => source.enabled,
        SourceStatusFilter::Disabled => !source.enabled,
        SourceStatusFilter::Failed => source
            .last_status
            .as_deref()
            .is_some_and(source_status_failed),
        SourceStatusFilter::NoNodes => source.last_node_count == 0,
    }
}

#[cfg(test)]
mod source_filter_tests {
    use super::source_passes_filter;
    use crate::gui::types::SourceStatusFilter;
    use crate::models::Source;

    fn source(name: &str, enabled: bool, status: Option<&str>, nodes: i64) -> Source {
        let mut source = Source::scratch("s1", name, "https://example.invalid/sub");
        source.enabled = enabled;
        source.last_status = status.map(str::to_string);
        source.last_node_count = nodes;
        source
    }

    #[test]
    fn test_name_filter_is_a_case_insensitive_substring() {
        let s = source("Solara 订阅", true, Some("ok"), 12);
        assert!(source_passes_filter(&s, "solara", SourceStatusFilter::All));
        assert!(source_passes_filter(
            &s,
            "  订阅  ",
            SourceStatusFilter::All
        ));
        assert!(!source_passes_filter(&s, "v2ray", SourceStatusFilter::All));
        // 名称留空 = 名称这一维不过滤（状态那一维照旧要过，两维是"与"）
        assert!(source_passes_filter(&s, "   ", SourceStatusFilter::All));
        assert!(!source_passes_filter(&s, "", SourceStatusFilter::Failed));
    }

    #[test]
    fn test_status_filter_reuses_the_columns_own_predicates() {
        let ok = source("活", true, Some("ok"), 12);
        let failed = source("死", true, Some("error: timeout"), 0);
        let off = source("停用且没节点", false, None, 0);

        assert!(source_passes_filter(&ok, "", SourceStatusFilter::Enabled));
        assert!(!source_passes_filter(&ok, "", SourceStatusFilter::Disabled));
        assert!(!source_passes_filter(&ok, "", SourceStatusFilter::Failed));
        // "ok" / "not modified" 都不算失败 —— 判据就是行尾那颗"重试"按钮的判据
        assert!(!source_passes_filter(
            &source("x", true, Some("Not Modified"), 3),
            "",
            SourceStatusFilter::Failed
        ));
        assert!(source_passes_filter(
            &failed,
            "",
            SourceStatusFilter::Failed
        ));
        assert!(source_passes_filter(
            &failed,
            "",
            SourceStatusFilter::NoNodes
        ));
        assert!(source_passes_filter(&off, "", SourceStatusFilter::Disabled));
        assert!(source_passes_filter(&off, "", SourceStatusFilter::NoNodes));
        assert!(!source_passes_filter(&off, "", SourceStatusFilter::Failed));

        // 反向判据：全部 = 一条不漏
        for s in [&ok, &failed, &off] {
            assert!(source_passes_filter(s, "", SourceStatusFilter::All));
        }
    }

    #[test]
    fn test_name_and_status_are_anded() {
        let a = source("AI 订阅", true, Some("ok"), 4);
        let b = source("AI 备用", false, Some("boom"), 0);
        assert!(source_passes_filter(
            &b,
            "ai 备用",
            SourceStatusFilter::Failed
        ));
        assert!(!source_passes_filter(&b, "ai", SourceStatusFilter::Enabled));
        assert!(!source_passes_filter(&a, "ai", SourceStatusFilter::NoNodes));
    }

    /// 这一行是"一行摆平"的（`ui.horizontal`，不换行），所以量一下它在**最小窗口宽度**下
    /// 会不会顶出内容区。图标用一枚等宽标签近似。
    #[test]
    fn test_the_filter_row_fits_the_min_window_width() {
        use eframe::egui::{CentralPanel, Context, Margin, Panel, RawInput, Rect, Vec2};

        let ctx = Context::default();
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                eframe::egui::Pos2::ZERO,
                Vec2::new(960.0, 600.0),
            )),
            ..Default::default()
        };
        let mut panel = Rect::NOTHING;
        let mut row_right = 0.0_f32;
        let _ = crate::gui::run_test_ui(&ctx, input, |ui| {
            Panel::left("sidebar").exact_size(220.0).show(ui, |ui| {
                let _ = ui.label("导航");
            });
            CentralPanel::default()
                .frame(eframe::egui::Frame::NONE.inner_margin(Margin::symmetric(18, 14)))
                .show(ui, |ui| {
                    panel = ui.max_rect();
                    let _ = ui.horizontal(|ui| {
                        let _ = ui.label("🔍");
                        let mut name = String::new();
                        let _ = ui.add(
                            eframe::egui::TextEdit::singleline(&mut name)
                                .desired_width(180.0)
                                .hint_text("按名称过滤"),
                        );
                        for label in ["全部", "启用", "停用", "拉取失败", "无节点"] {
                            let _ = ui.selectable_label(false, label);
                        }
                        let _ = ui.button("🔄 刷新");
                        row_right = ui.min_rect().right();
                    });
                });
        });
        assert!(panel.width() > 600.0, "探针窗口没铺开：{panel:?}");
        assert!(
            row_right <= panel.right(),
            "过滤行右边界 {row_right:.0} 顶出了内容区（右边界 {}）",
            panel.right()
        );
    }

    #[test]
    fn test_source_traffic_calculation_and_ratios() {
        let total: i64 = 500 * 1024 * 1024 * 1024; // 500 GB
        let upload: i64 = 20 * 1024 * 1024 * 1024; // 20 GB
        let download: i64 = 80 * 1024 * 1024 * 1024; // 80 GB
        let used = upload + download; // 100 GB
        let remaining = total.saturating_sub(used); // 400 GB

        let rem_ratio = (remaining as f32 / total as f32).clamp(0.0, 1.0);
        let used_ratio = (used as f32 / total as f32).clamp(0.0, 1.0);

        assert!((rem_ratio - 0.8).abs() < 1e-4);
        assert!((used_ratio - 0.2).abs() < 1e-4);
        assert_eq!(remaining, 400 * 1024 * 1024 * 1024);
    }

    #[test]
    fn test_all_sources_toolbar_buttons_share_unified_27px_height() {
        use crate::gui::icons::{self, Icon};
        use crate::gui::theme;
        use crate::gui::views::sources::render_source_status_chip;
        use eframe::egui::{self, Vec2};

        let ctx = egui::Context::default();
        theme::apply(&ctx, "theme-champagne", false);

        const H: f32 = 27.0;
        let mut filter_name = String::new();

        let _ = crate::gui::run_test_ui(&ctx, egui::RawInput::default(), |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    // 1. 基准按钮：反向剔除同质化源
                    let r_benchmark = ui.add(icons::button_with_icon(
                        Icon::Lightning,
                        "反向剔除同质化源",
                        theme::text_primary(),
                    ));

                    // 2. 第 1 行按钮
                    let r_new = ui.add(icons::primary_icon_btn(Icon::Plus, "新建"));
                    let r_fetch = ui.add(icons::button_with_icon(Icon::Sync, "拉取全部", theme::text_primary()));
                    let r_proxy_fetch = ui.add(icons::button_with_icon(Icon::Shield, "代理拉取全部", theme::text_primary()));
                    let r_import = ui.add(icons::button_with_icon(Icon::Clipboard, "导入订阅", theme::text_primary()));
                    let r_export = ui.add(icons::button_with_icon(Icon::Export, "导出订阅", theme::text_primary()));
                    let r_clear = ui.add(icons::danger_icon_btn(Icon::Trash, "清空全部"));

                    // 3. 第 2 行按钮
                    let r_openrung = ui.add(icons::button_with_icon(Icon::Globe, "接入 OpenRung 节点", theme::text_primary()));
                    let r_warp = ui.add(icons::button_with_icon(Icon::Lightning, "原生注册 WARP 节点", theme::text_primary()));
                    let r_gist = ui.add(icons::button_with_icon(Icon::Search, "Gist 发现", theme::text_primary()));
                    let r_gist_cfg = ui.add(icons::button_with_icon(Icon::Gear, "Gist 配置", theme::text_primary()));

                    // 4. 第 3 行控件与状态筛选胶囊
                    let r_search = ui.add(
                        egui::TextEdit::singleline(&mut filter_name)
                            .desired_width(180.0)
                            .min_size(Vec2::new(0.0, H))
                            .vertical_align(egui::Align::Center)
                            .hint_text("按名称过滤"),
                    );
                    let r_chip_all = render_source_status_chip(ui, true, "全部", theme::accent_strong(), theme::accent_bg());
                    let r_chip_enabled = render_source_status_chip(ui, false, "启用", theme::success(), theme::success_bg());
                    let r_chip_disabled = render_source_status_chip(ui, false, "停用", theme::muted(), theme::panel_hover());
                    let r_chip_failed = render_source_status_chip(ui, false, "拉取失败", theme::danger(), theme::danger_bg());
                    let r_chip_empty = render_source_status_chip(ui, false, "无节点", theme::warning(), theme::warning_bg());
                    let r_refresh = ui.add(icons::button_with_icon(Icon::Sync, "刷新", theme::text_primary()));

                    let base_top = r_benchmark.rect.min.y;
                    let base_bot = r_benchmark.rect.max.y;

                    let widgets = [
                        ("benchmark", r_benchmark.rect),
                        ("new", r_new.rect),
                        ("fetch", r_fetch.rect),
                        ("proxy_fetch", r_proxy_fetch.rect),
                        ("import", r_import.rect),
                        ("export", r_export.rect),
                        ("clear", r_clear.rect),
                        ("openrung", r_openrung.rect),
                        ("warp", r_warp.rect),
                        ("gist", r_gist.rect),
                        ("gist_cfg", r_gist_cfg.rect),
                        ("search", r_search.rect),
                        ("chip_all", r_chip_all.rect),
                        ("chip_enabled", r_chip_enabled.rect),
                        ("chip_disabled", r_chip_disabled.rect),
                        ("chip_failed", r_chip_failed.rect),
                        ("chip_empty", r_chip_empty.rect),
                        ("refresh", r_refresh.rect),
                    ];

                    for (name, rect) in widgets {
                        assert!(
                            (rect.height() - H).abs() < 0.1,
                            "{name} height expected {H}, got {} (rect={rect:?})",
                            rect.height()
                        );
                        assert!(
                            (rect.min.y - base_top).abs() < 0.1 && (rect.max.y - base_bot).abs() < 0.1,
                            "{name} vertical edges ({}, {}) misaligned with benchmark ({base_top}, {base_bot})",
                            rect.min.y,
                            rect.max.y
                        );
                    }
                });
            });
        });
    }

    #[test]
    fn fetch_results_renders_single_unified_table_not_two_lists() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let task_id = app.tasks.start(
            crate::tasks::TaskKind::Fetch,
            vec![("s1".to_string(), "主订阅".to_string())],
        );
        app.tasks
            .timings(&task_id, "s1", Some(120), Some(15), Some(8), None, None);
        app.tasks.nodes(&task_id, "s1", 12);
        app.tasks.complete(&task_id, "s1", "ok");
        app.fetch_results.push(crate::models::FetchResult {
            source_id: "s1".to_string(),
            source_name: "主订阅".to_string(),
            resolved_url: "https://example.com/sub".to_string(),
            success: true,
            message: "已解析 12 条节点".to_string(),
            node_count: 12,
            extracted_rules: Vec::new(),
        });

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 600.0),
            )),
            ..Default::default()
        };
        let out = crate::gui::run_test_ui(&ctx, input, |ui| {
            app.ui_fetch_results(ui);
        });

        let mut texts = Vec::new();
        fn collect(shape: &egui::epaint::ClippedShape, out: &mut Vec<String>) {
            match &shape.shape {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(items) => {
                    for item in items {
                        if let egui::Shape::Text(t) = item {
                            out.push(t.galley.text().to_string());
                        }
                    }
                }
                _ => {}
            }
        }
        for s in &out.shapes {
            collect(s, &mut texts);
        }

        // 只应有一份列表：表头“订阅”和订阅名“主订阅”各出现 1 次
        assert_eq!(texts.iter().filter(|t| t.as_str() == "订阅").count(), 1);
        assert_eq!(texts.iter().filter(|t| t.as_str() == "主订阅").count(), 1);
        assert!(texts.iter().any(|t| t.contains("本次拉取")));
        assert!(texts.iter().any(|t| t == "https://example.com/sub"));
    }
}
