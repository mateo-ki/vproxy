pub mod charts;
pub mod connections;
pub mod groups;
pub mod modals;
pub mod network;
pub mod nodes;
pub mod port_mappings;
pub mod rules;
pub mod security;
pub mod traffic;

#[cfg(test)]
mod tests;

#[allow(unused_imports)]
pub use groups::node_matches_group;
#[allow(unused_imports)]
pub(crate) use groups::{override_group_names, visible_group_names};
#[allow(unused_imports)]
pub use modals::ui_rule_import_help_window;
#[allow(unused_imports)]
pub use network::clean_kernel_version;
#[allow(unused_imports)]
pub(crate) use rules::{RULES_ACTIONS_WIDTH, RULES_TABS_MIN_WIDTH};

use crate::gui::theme;
use crate::gui::widgets::{danger_btn, primary_btn};
use crate::gui::VpnApp;
use crate::proxy::ProxyState;
use eframe::egui::{self, RichText, Stroke, Ui};

pub use crate::proxy::CLASH_VERGE_RECOMMENDED_OVERRIDE;

fn status_btn(text: &str) -> egui::Button<'_> {
    egui::Button::new(RichText::new(text).strong())
        .fill(theme::panel())
        .stroke(Stroke::new(1.0_f32, theme::border()))
}

impl VpnApp {
    pub(crate) fn ui_proxy(&mut self, ui: &mut Ui) {
        ui.add_space(4.0);
        self.ui_proxy_charts(ui);
    }

    pub(crate) fn ui_proxy_control_buttons(&mut self, ui: &mut Ui) {
        let running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        let transitioning = matches!(
            self.proxy_status.state,
            ProxyState::Starting | ProxyState::Stopping
        );
        if running {
            if ui
                .add_enabled(!self.proxy_busy, danger_btn(self.tr("关闭内核")))
                .clicked()
            {
                self.stop_proxy();
            }
        } else {
            let has_executable_node = self.selected_proxy_node_id.is_some()
                || self.focused_node_id.is_some()
                || !self.nodes.is_empty()
                || !self.proxy_nodes.is_empty();
            let can_start = !self.proxy_busy && !transitioning && has_executable_node;
            let start = ui.add_enabled(can_start, primary_btn(self.tr("启动内核")));
            let start = if !has_executable_node {
                start.on_hover_text("节点列表为空，请先在订阅源拉取节点")
            } else if self.proxy_busy {
                start.on_hover_text(format!(
                    "上一个代理操作还没回信，按钮先灰着：{}",
                    self.status
                ))
            } else if transitioning {
                start.on_hover_text(format!(
                    "状态还停在「{}」，等它跑完或者失败才能按",
                    self.proxy_status.message
                ))
            } else if self.selected_proxy_node_id.is_none()
                && self.focused_node_id.is_none()
                && self.proxy_config.url_test
            {
                start.on_hover_text("点击以当前策略组自动选优启动")
            } else {
                start
            };
            if start.clicked() {
                self.start_proxy();
            }
        }

        // 系统代理 / TUN 切换按钮已移除（2026-10-24：仪表盘底部控制栏已有同样功能）。

        // 测速全部：走的就是订阅源页/节点页那条 `speedtest_all_sources`，不另开一条通道。
        // 并发用系统设置里那个数（默认 128），批量作业自带 TCP 预筛。
        if self.speedtest_busy {
            if ui
                .add(danger_btn("停止测速"))
                .on_hover_text("正在批量测速中，点击立即停止并清理测速任务")
                .clicked()
            {
                self.cancel_speedtest();
            }
        } else {
            let testing = self.busy;
            if ui
                .add_enabled(!testing, status_btn("测速全部"))
                .on_hover_text(if testing {
                    "已经有任务在跑，等它结束再测速"
                } else {
                    "对所有订阅节点跑一轮批量测速：先 TCP 预筛，再逐个真实握手测延迟"
                })
                .clicked()
            {
                self.speedtest_all_sources();
            }
        }

        // 出站模式上拉选择器（位于「测速全部」左侧，仅显示当前选中模式）
        {
            use crate::proxy::RoutingMode;
            let current_mode = if self.proxy_status.local_proxy_active() {
                self.proxy_status.routing_mode
            } else {
                self.proxy_config.routing_mode
            };
            let mode_label = |mode: RoutingMode| -> &'static str {
                match mode {
                    RoutingMode::Global | RoutingMode::Chain => "全局代理",
                    RoutingMode::Direct => "全部直连",
                    _ => "规则代理",
                }
            };
            let mode_is_active = |target: RoutingMode| -> bool {
                match target {
                    RoutingMode::Global => {
                        matches!(current_mode, RoutingMode::Global | RoutingMode::Chain)
                    }
                    RoutingMode::Direct => matches!(current_mode, RoutingMode::Direct),
                    _ => !matches!(
                        current_mode,
                        RoutingMode::Global | RoutingMode::Chain | RoutingMode::Direct
                    ),
                }
            };
            let mode_hint = match current_mode {
                RoutingMode::Rule => "按智能分流规则自动路由",
                RoutingMode::ChinaDirect => "当前规则策略：中国大陆直连",
                RoutingMode::GfwList => "当前规则策略：GFW 列表代理",
                RoutingMode::Subscription => "当前规则策略：订阅规则",
                RoutingMode::Global | RoutingMode::Chain => "所有流量均经代理节点转发",
                RoutingMode::Direct => "所有流量直连，不经过代理节点",
            };

            let btn_text = format!("{} ▲", mode_label(current_mode));
            let mode_btn = ui
                .add_enabled(!self.proxy_busy, status_btn(&btn_text))
                .on_hover_text(format!(
                    "出站模式：{}\n{}\n点击向上切换出站模式",
                    mode_label(current_mode),
                    mode_hint
                ));
            let mode_popup_id = ui.make_persistent_id("status_bar_routing_mode_popup");
            egui::Popup::menu(&mode_btn)
                .id(mode_popup_id)
                .align(egui::RectAlign::TOP_START)
                .gap(6.0)
                .width(104.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                .show(|ui| {
                    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
                    for (mode, label, desc) in [
                        (RoutingMode::Rule, "规则代理", "按分流规则智能路由"),
                        (RoutingMode::Global, "全局代理", "全部流量走代理"),
                        (RoutingMode::Direct, "全部直连", "全部流量直连"),
                    ] {
                        let selected = mode_is_active(mode);
                        let item_text = if selected {
                            egui::RichText::new(label).strong()
                        } else {
                            egui::RichText::new(label)
                        };
                        let resp = ui.selectable_label(selected, item_text).on_hover_text(desc);
                        if resp.clicked() && !selected && !self.proxy_busy {
                            self.hot_switch_routing_mode(mode);
                        }
                    }
                });
        }
    }
}
