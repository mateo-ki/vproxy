use crate::gui::icons::{icon_btn_square, icon_label, Icon};
use crate::gui::theme;
use crate::gui::types::Tab;
use crate::gui::widgets::{
    ellipsize, latency_text, note_text_field, primary_btn, protocol_pill,
    render_country_code_badge, sanitize_node_name,
};
use crate::gui::VpnApp;
use crate::models::NodeSummary;
use crate::proxy::ProxyState;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, Vec2};
use std::collections::HashSet;

impl VpnApp {
    /// 简洁模式主界面（方案 2）：只保留「开启/关闭代理」与「内嵌快速切换节点列表」。
    pub(crate) fn ui_simple_mode(&mut self, ui: &mut Ui) {
        let running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        let starting = matches!(self.proxy_status.state, ProxyState::Starting);
        let stopping = matches!(self.proxy_status.state, ProxyState::Stopping);
        let transitioning = starting || stopping;

        let active_node_id = if running {
            self.proxy_status
                .node_id
                .clone()
                .or_else(|| self.selected_proxy_node_id.clone())
        } else {
            self.selected_proxy_node_id.clone()
        };

        let selected_node: Option<NodeSummary> = active_node_id
            .as_deref()
            .and_then(|id| {
                self.proxy_nodes
                    .iter()
                    .chain(self.nodes.iter())
                    .find(|n| n.id == id)
                    .or_else(|| {
                        self.selected_proxy_node_snapshot
                            .as_ref()
                            .filter(|snap| snap.id == id)
                    })
            })
            .cloned();

        // 1. 顶部主控卡：连接状态 + 当前节点 + 超大开启/关闭按钮
        Frame::NONE
            .fill(theme::panel())
            .stroke(theme::card_stroke())
            .shadow(theme::card_shadow())
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(
                theme::PAD_TOOLBAR_X,
                theme::PAD_SUBCARD_Y + 2,
            ))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());

                let (state_text, state_color) = if self.proxy_status.state == ProxyState::Degraded {
                    ("降级运行", theme::warning())
                } else if running {
                    ("已连接", theme::success())
                } else if starting {
                    ("启动中…", theme::warning())
                } else if stopping {
                    ("关闭中…", theme::warning())
                } else {
                    ("未连接", theme::muted())
                };

                ui.horizontal(|ui| {
                    let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter()
                        .circle_filled(dot_rect.center(), 3.5, state_color);
                    ui.label(
                        RichText::new(state_text)
                            .strong()
                            .size(theme::TEXT_CAPTION)
                            .color(state_color),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if let Some(node) = selected_node.as_ref() {
                            if let Some(ms) = node.latency_ms {
                                let lat_col = if ms <= 300 {
                                    theme::success()
                                } else if ms <= 800 {
                                    theme::warning()
                                } else {
                                    theme::danger()
                                };
                                ui.label(
                                    RichText::new(format!("{ms} ms"))
                                        .strong()
                                        .size(theme::TEXT_CAPTION)
                                        .color(lat_col),
                                );
                            }
                            protocol_pill(ui, &node.protocol.to_ascii_uppercase());
                        }
                    });
                });

                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    let country = selected_node
                        .as_ref()
                        .and_then(|n| n.country.as_deref())
                        .unwrap_or("");
                    render_country_code_badge(ui, country);
                    ui.add_space(4.0);

                    let raw_name = selected_node
                        .as_ref()
                        .map(|n| sanitize_node_name(&n.name))
                        .or_else(|| {
                            self.selected_proxy_node_name
                                .as_deref()
                                .map(sanitize_node_name)
                        })
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or_else(|| "未选择节点".to_string());

                    let max_w = (ui.available_width() - 4.0).max(80.0);
                    let shown_name = ellipsize(
                        ui,
                        &raw_name,
                        max_w,
                        egui::FontId::proportional(theme::TEXT_SECTION),
                    );
                    let lbl = ui.add(
                        egui::Label::new(
                            RichText::new(&shown_name)
                                .strong()
                                .size(theme::TEXT_SECTION)
                                .color(theme::text_primary()),
                        )
                        .truncate(),
                    );
                    if let Some(node) = selected_node.as_ref() {
                        lbl.on_hover_text(format!("{}\n{}:{}", node.name, node.server, node.port));
                    } else if shown_name != raw_name {
                        lbl.on_hover_text(raw_name);
                    }
                });

                ui.add_space(10.0);

                let row_w = ui.available_width();
                let gap = 8.0_f32;
                let btn_h = 38.0_f32;
                let speed_w = (row_w * 0.34).clamp(76.0, 104.0);
                let main_w = (row_w - speed_w - gap).max(90.0);
                let has_any_node = selected_node.is_some()
                    || !self.nodes.is_empty()
                    || !self.proxy_nodes.is_empty();

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;

                    if self.speedtest_busy {
                        let cancelling = self.speedtester.is_cancelled();
                        let cancel_btn = egui::Button::new(
                            RichText::new(if cancelling {
                                "正在停止…"
                            } else {
                                "停止测速"
                            })
                            .strong()
                            .size(theme::TEXT_BODY)
                            .color(theme::danger()),
                        )
                        .fill(theme::danger_bg())
                        .stroke(Stroke::new(1.0, theme::danger_stroke()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                        .min_size(Vec2::new(speed_w, btn_h));
                        if ui
                            .add_enabled(!cancelling, cancel_btn)
                            .on_hover_text("正在批量测速中，点击立即停止")
                            .clicked()
                        {
                            self.cancel_speedtest();
                        }
                    } else {
                        let can_speedtest = !self.busy && has_any_node;
                        let speed_btn = egui::Button::new(
                            RichText::new("测速全部")
                                .strong()
                                .size(theme::TEXT_BODY)
                                .color(theme::text_primary()),
                        )
                        .fill(theme::sidebar())
                        .stroke(Stroke::new(1.0, theme::border()))
                        .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                        .min_size(Vec2::new(speed_w, btn_h));
                        let speed_resp = ui.add_enabled(can_speedtest, speed_btn).on_hover_text(
                            if !has_any_node {
                                "暂无可用节点"
                            } else if self.busy {
                                "已有任务正在运行，请稍候"
                            } else {
                                "对全部节点进行 TCP 预筛 + 真实代理延迟测速"
                            },
                        );
                        if speed_resp.clicked() {
                            self.speedtest_all_sources();
                        }
                    }

                    if running || stopping {
                        let stop_btn = egui::Button::new(
                            RichText::new(if stopping {
                                "正在关闭…"
                            } else {
                                "关闭代理"
                            })
                            .strong()
                            .size(theme::TEXT_BODY)
                            .color(Color32::WHITE),
                        )
                        .fill(theme::danger())
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                        .min_size(Vec2::new(main_w, btn_h));
                        if ui
                            .add_enabled(!self.proxy_busy && !transitioning, stop_btn)
                            .clicked()
                        {
                            self.stop_proxy();
                        }
                    } else {
                        let label = if starting {
                            "正在开启…"
                        } else {
                            "开启代理"
                        };
                        let start_btn = egui::Button::new(
                            RichText::new(label)
                                .strong()
                                .size(theme::TEXT_BODY)
                                .color(theme::on_primary()),
                        )
                        .fill(theme::primary_btn())
                        .stroke(Stroke::NONE)
                        .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                        .min_size(Vec2::new(main_w, btn_h));
                        let resp = ui.add_enabled(
                            !self.proxy_busy && !transitioning && has_any_node,
                            start_btn,
                        );
                        let resp = if !has_any_node {
                            resp.on_hover_text("暂无可用节点，请先切换到高级模式导入订阅")
                        } else {
                            resp
                        };
                        if resp.clicked() {
                            self.start_proxy();
                        }
                    }
                });
            });

        if self.kernel_busy {
            ui.add_space(6.0);
            Frame::NONE
                .fill(theme::accent_bg())
                .stroke(Stroke::new(1.0, theme::accent()))
                .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                .inner_margin(Margin::symmetric(theme::PAD_TOOLBAR_X, 6))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let msg = self
                        .kernel_progress
                        .as_ref()
                        .map(|p| {
                            if p.total > 0 {
                                let pct = ((p.downloaded as f64 / p.total as f64) * 100.0)
                                    .clamp(0.0, 100.0);
                                format!("正在下载 {}… {:.0}%", p.kind.display_name(), pct)
                            } else {
                                format!("正在准备 {}…", p.kind.display_name())
                            }
                        })
                        .unwrap_or_else(|| "正在下载内核，请稍候…".into());
                    ui.horizontal(|ui| {
                        ui.add(egui::Spinner::new().size(13.0));
                        ui.add(
                            egui::Label::new(
                                RichText::new(msg)
                                    .size(theme::TEXT_CAPTION)
                                    .color(theme::accent_strong()),
                            )
                            .truncate(),
                        );
                    });
                });
        }

        ui.add_space(theme::GAP_ROW);

        // 2. 内嵌快速节点切换列表（吃满剩余高度）
        let mut switch_target: Option<(String, String)> = None;
        let mut open_sources = false;

        Frame::NONE
            .fill(theme::panel())
            .stroke(theme::card_stroke())
            .shadow(theme::card_shadow())
            .corner_radius(CornerRadius::same(theme::RADIUS_CARD))
            .inner_margin(Margin::symmetric(
                theme::PAD_TOOLBAR_X,
                theme::PAD_SUBCARD_Y,
            ))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(ui.available_height());

                let query = self.simple_node_search.trim().to_lowercase();
                let mut visible_nodes: Vec<NodeSummary> = Vec::new();
                let mut seen = HashSet::new();
                for node in self.proxy_nodes.iter().chain(self.nodes.iter()) {
                    if !seen.insert(node.id.clone()) {
                        continue;
                    }
                    if !query.is_empty() {
                        let matched = node.name.to_lowercase().contains(&query)
                            || node.protocol.to_lowercase().contains(&query)
                            || node.server.to_lowercase().contains(&query)
                            || node
                                .country
                                .as_deref()
                                .unwrap_or("")
                                .to_lowercase()
                                .contains(&query);
                        if !matched {
                            continue;
                        }
                    }
                    visible_nodes.push(node.clone());
                }

                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("切换节点")
                            .strong()
                            .size(theme::TEXT_SUBHEAD)
                            .color(theme::text_primary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let hint = if seen.is_empty() {
                            "暂无节点".to_string()
                        } else {
                            format!("{} 个 · 点击即切换", visible_nodes.len())
                        };
                        ui.label(
                            RichText::new(hint)
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                    });
                });

                ui.add_space(6.0);

                ui.horizontal(|ui| {
                    icon_label(ui, Icon::Search, 13.0, theme::muted());
                    let clear_w = if self.simple_node_search.is_empty() {
                        0.0
                    } else {
                        26.0
                    };
                    let search_w = (ui.available_width() - clear_w).max(100.0);
                    let search_resp = ui.add(
                        egui::TextEdit::singleline(&mut self.simple_node_search)
                            .desired_width(search_w)
                            .min_size(Vec2::new(0.0, theme::CONTROL_H))
                            .vertical_align(egui::Align::Center)
                            .hint_text("搜索节点、地区或协议…"),
                    );
                    note_text_field(ui, &search_resp);
                    if !self.simple_node_search.is_empty()
                        && ui
                            .add(icon_btn_square(Icon::Close, 11.0))
                            .on_hover_text("清空搜索")
                            .clicked()
                    {
                        self.simple_node_search.clear();
                    }
                });

                ui.add_space(6.0);

                if visible_nodes.is_empty() {
                    ui.add_space(24.0);
                    ui.vertical_centered(|ui| {
                        if seen.is_empty() {
                            ui.label(
                                RichText::new("节点池还是空的")
                                    .size(theme::TEXT_BODY)
                                    .color(theme::text_secondary()),
                            );
                            ui.add_space(6.0);
                            if ui.add(primary_btn("去高级模式导入订阅")).clicked() {
                                open_sources = true;
                            }
                        } else {
                            ui.label(
                                RichText::new("没有匹配的节点")
                                    .size(theme::TEXT_CAPTION)
                                    .color(theme::muted()),
                            );
                        }
                    });
                } else {
                    egui::ScrollArea::vertical()
                        .id_salt("simple_mode_nodes_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 5.0;
                            for node in &visible_nodes {
                                let is_selected =
                                    active_node_id.as_deref() == Some(node.id.as_str());
                                let (fill, stroke) = if is_selected {
                                    (theme::accent_bg(), Stroke::new(1.2, theme::accent()))
                                } else {
                                    (theme::sidebar(), Stroke::new(1.0, theme::border_subtle()))
                                };
                                let resp = Frame::NONE
                                    .fill(fill)
                                    .stroke(stroke)
                                    .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
                                    .inner_margin(Margin::symmetric(10, 7))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.horizontal(|ui| {
                                            render_country_code_badge(
                                                ui,
                                                node.country.as_deref().unwrap_or(""),
                                            );
                                            ui.add_space(2.0);

                                            let spacing = ui.spacing().item_spacing.x;
                                            let proto_label = node.protocol.to_ascii_uppercase();
                                            let proto_text_w = ui
                                                .painter()
                                                .layout_no_wrap(
                                                    proto_label.clone(),
                                                    egui::FontId::proportional(theme::TEXT_MICRO),
                                                    Color32::WHITE,
                                                )
                                                .size()
                                                .x;
                                            let proto_w = proto_text_w
                                                + (theme::PAD_PILL_X as f32) * 2.0
                                                + 4.0;
                                            let lat_rich = latency_text(node);
                                            let lat_w = egui::WidgetText::from(lat_rich.clone())
                                                .into_galley(
                                                    ui,
                                                    Some(egui::TextWrapMode::Extend),
                                                    f32::INFINITY,
                                                    egui::TextStyle::Body,
                                                )
                                                .size()
                                                .x;
                                            let check_w = if is_selected { 16.0 } else { 0.0 };
                                            let right_reserve =
                                                lat_w + proto_w + check_w + spacing * 3.0 + 10.0;

                                            let clean_name = sanitize_node_name(&node.name);
                                            let name_w =
                                                (ui.available_width() - right_reserve).max(40.0);
                                            let shown = ellipsize(
                                                ui,
                                                &clean_name,
                                                name_w,
                                                egui::FontId::proportional(theme::TEXT_BODY),
                                            );
                                            let name_col = if is_selected {
                                                theme::accent_strong()
                                            } else {
                                                theme::text_primary()
                                            };
                                            let mut text = RichText::new(&shown)
                                                .size(theme::TEXT_BODY)
                                                .color(name_col);
                                            if is_selected {
                                                text = text.strong();
                                            }
                                            ui.allocate_ui_with_layout(
                                                Vec2::new(name_w, 20.0),
                                                egui::Layout::left_to_right(egui::Align::Center),
                                                |ui| {
                                                    ui.set_max_width(name_w);
                                                    ui.add(
                                                        egui::Label::new(text)
                                                            .selectable(false)
                                                            .truncate(),
                                                    );
                                                },
                                            );

                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if is_selected {
                                                        ui.label(
                                                            RichText::new("✓")
                                                                .strong()
                                                                .size(theme::TEXT_CAPTION)
                                                                .color(theme::accent_strong()),
                                                        );
                                                    }
                                                    ui.label(lat_rich);
                                                    protocol_pill(ui, &proto_label);
                                                },
                                            );
                                        });
                                    })
                                    .response
                                    .interact(Sense::click())
                                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                                    .on_hover_text(format!(
                                        "{}\n{}:{}\n点击切换为此节点",
                                        node.name, node.server, node.port
                                    ));
                                if resp.clicked() {
                                    switch_target = Some((node.id.clone(), node.name.clone()));
                                }
                            }
                        });
                }
            });

        if open_sources {
            self.set_simple_mode(false, Some(Tab::Sources));
        } else if let Some((id, name)) = switch_target {
            self.switch_proxy_node(id, name, "简洁模式");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gui::window::{
        ADVANCED_MIN_WINDOW_SIZE, ADVANCED_WINDOW_SIZE, SIMPLE_MIN_WINDOW_SIZE, SIMPLE_WINDOW_SIZE,
    };

    #[test]
    fn simple_mode_renders_and_syncs_viewport_bounds() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.settings_seeded = true;
        app.applied_simple_mode = Some(false);
        assert!(!app.is_simple_mode());

        // 切入简洁模式 -> 应缩小最小尺寸和窗口尺寸到迷你小窗规格
        app.set_simple_mode(true, None);
        assert!(app.is_simple_mode());

        let ctx = egui::Context::default();
        let mut input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(SIMPLE_WINDOW_SIZE.0, SIMPLE_WINDOW_SIZE.1),
            )),
            ..Default::default()
        };
        if let Some(vp) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            vp.inner_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(ADVANCED_WINDOW_SIZE.0, ADVANCED_WINDOW_SIZE.1),
            ));
        }
        let mut frame = eframe::Frame::_new_kittest();
        let out_enter = crate::gui::run_test_ui(&ctx, input, |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
        });
        let enter_cmds = &out_enter
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("root viewport")
            .commands;
        assert!(
            enter_cmds.contains(&egui::ViewportCommand::MinInnerSize(egui::vec2(
                SIMPLE_MIN_WINDOW_SIZE.0,
                SIMPLE_MIN_WINDOW_SIZE.1,
            )))
        );
        assert!(
            enter_cmds.contains(&egui::ViewportCommand::InnerSize(egui::vec2(
                SIMPLE_WINDOW_SIZE.0,
                SIMPLE_WINDOW_SIZE.1,
            )))
        );

        // 切回高级模式 -> 应恢复之前的高级模式窗口尺寸与最小尺寸限制
        app.set_simple_mode(false, None);
        assert!(!app.is_simple_mode());

        let out_exit = crate::gui::run_test_ui(&ctx, egui::RawInput::default(), |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
        });
        let exit_cmds = &out_exit
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .expect("root viewport")
            .commands;
        assert!(
            exit_cmds.contains(&egui::ViewportCommand::MinInnerSize(egui::vec2(
                ADVANCED_MIN_WINDOW_SIZE.0,
                ADVANCED_MIN_WINDOW_SIZE.1,
            )))
        );
        assert!(
            exit_cmds.contains(&egui::ViewportCommand::InnerSize(egui::vec2(
                ADVANCED_WINDOW_SIZE.0,
                ADVANCED_WINDOW_SIZE.1,
            )))
        );
    }

    #[test]
    fn simple_mode_truncates_node_name_before_protocol_pill_and_renders_speedtest_all() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.settings_seeded = true;
        app.applied_simple_mode = Some(true);
        app.settings.dashboard_ui_mode = crate::models::DASHBOARD_MODE_SIMPLE.to_string();
        app.nodes.push(NodeSummary {
            id: "n1".to_string(),
            source_id: None,
            protocol: "hysteria2".to_string(),
            name: "🇺🇸US_115|1.2MB/s|TK-US|YT-SuperLongName".to_string(),
            server: "1.2.3.4".to_string(),
            port: 443,
            country: Some("US".to_string()),
            latency_ms: Some(157),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: Some(crate::models::GOOGLE_PROXY_TEST_KIND.to_string()),
            latency_tested_at: None,
            updated_at: chrono::Utc::now(),
        });
        app.selected_proxy_node_id = Some("n1".to_string());

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(SIMPLE_WINDOW_SIZE.0, SIMPLE_WINDOW_SIZE.1),
            )),
            ..Default::default()
        };
        let mut frame = eframe::Frame::_new_kittest();
        let out = crate::gui::run_test_ui(&ctx, input, |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
        });

        let mut text_boxes: Vec<(String, egui::Rect)> = Vec::new();
        fn collect_texts(shape: &egui::epaint::ClippedShape, out: &mut Vec<(String, egui::Rect)>) {
            match &shape.shape {
                egui::Shape::Text(text_shape) => {
                    out.push((
                        text_shape.galley.text().to_string(),
                        text_shape.visual_bounding_rect(),
                    ));
                }
                egui::Shape::Vec(items) => {
                    for item in items {
                        if let egui::Shape::Text(text_shape) = item {
                            out.push((
                                text_shape.galley.text().to_string(),
                                text_shape.visual_bounding_rect(),
                            ));
                        }
                    }
                }
                _ => {}
            }
        }
        for s in &out.shapes {
            collect_texts(s, &mut text_boxes);
        }

        assert!(
            text_boxes.iter().any(|(t, _)| t == "测速全部"),
            "简洁模式顶部应渲染「测速全部」按钮"
        );
        assert!(
            text_boxes.iter().any(|(t, _)| t == "开启代理"),
            "简洁模式顶部应渲染「开启代理」按钮"
        );

        // 在下半区节点列表（y > 240）里，节点名称右边界不得越过同行的 HYSTERIA2 协议胶囊左边界
        let list_proto = text_boxes
            .iter()
            .find(|(t, r)| t == "HYSTERIA2" && r.min.y > 240.0)
            .expect("列表行中应有 HYSTERIA2 协议徽标");
        let list_name = text_boxes
            .iter()
            .find(|(t, r)| t.contains("US_115") && r.min.y > 240.0)
            .expect("列表行中应有截断后的节点名");
        assert!(
            list_name.1.max.x < list_proto.1.min.x,
            "节点名称右边界 ({}) 不得覆盖或接触协议徽标左边界 ({})",
            list_name.1.max.x,
            list_proto.1.min.x
        );
    }
}
