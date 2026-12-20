use crate::gui::icons::{icon_label, Icon};
use crate::gui::theme;
use crate::gui::widgets::panel_frame;
use crate::gui::VpnApp;
use crate::proxy::ProxyMode;
use eframe::egui::{self, CornerRadius, RichText, Stroke, Ui};

impl VpnApp {
    pub(crate) fn ui_proxy_security(&mut self, ui: &mut Ui) {
        let mut changed = false;

        // 顶部总览卡片
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Shield, 18.0, theme::accent());
                ui.label(
                    RichText::new("抗追踪与身份安全防护中心")
                        .strong()
                        .size(theme::TEXT_SECTION),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new("⚡ 一键开启最佳防护")
                                    .strong()
                                    .size(theme::TEXT_CAPTION)
                                    .color(theme::accent_strong()),
                            )
                            .fill(theme::accent_bg())
                            .stroke(Stroke::new(1.0_f32, theme::accent().gamma_multiply(0.40)))
                            .corner_radius(CornerRadius::same(theme::RADIUS_BTN)),
                        )
                        .on_hover_text("一键启用 Chrome 指纹伪装、WebRTC 防泄漏与隐私追踪广告过滤")
                        .clicked()
                    {
                        self.proxy_config.client_fingerprint = Some("chrome".to_string());
                        self.proxy_config.block_webrtc = true;
                        self.proxy_config.block_trackers = true;
                        changed = true;
                        self.status = "已一键开启最佳安全隐私防护".to_string();
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("TLS 指纹伪装、防 IP/DNS 泄露与追踪拦截。")
                    .small()
                    .color(theme::text_secondary()),
            );
        });

        ui.add_space(8.0);

        // -------------------------------------------------------------
        // 卡片 1：全局 uTLS 浏览器指纹伪装
        // -------------------------------------------------------------
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Globe, 16.0, theme::accent());
                ui.label(
                    RichText::new("全局 uTLS 浏览器指纹伪装")
                        .strong()
                        .size(theme::TEXT_SUBHEAD),
                );
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new("模拟主流浏览器的 TLS 指纹特征，未配置 fp 的节点也会自动注入。")
                    .small()
                    .color(theme::text_secondary()),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new("模拟浏览器预设:").strong());

                let current_fp_label = match self.proxy_config.client_fingerprint.as_deref() {
                    Some("chrome") => "Chrome",
                    Some("safari") => "Safari",
                    Some("firefox") => "Firefox",
                    Some("edge") => "Microsoft Edge",
                    Some("ios") => "iOS WebKit",
                    Some("randomized") => "Randomized（每次随机）",
                    Some(other) => other,
                    None => "关闭指纹伪装",
                };

                egui::ComboBox::from_id_salt("security_utls_fingerprint")
                    .selected_text(current_fp_label)
                    .width(220.0)
                    .show_ui(ui, |ui| {
                        let options = [
                            (Some("chrome".to_string()), "Chrome"),
                            (Some("safari".to_string()), "Safari"),
                            (Some("firefox".to_string()), "Firefox"),
                            (Some("edge".to_string()), "Microsoft Edge"),
                            (Some("ios".to_string()), "iOS WebKit"),
                            (Some("randomized".to_string()), "Randomized（每次随机）"),
                            (None, "关闭指纹伪装"),
                        ];
                        for (val, label) in options {
                            let is_selected = self.proxy_config.client_fingerprint == val;
                            if ui.selectable_label(is_selected, label).clicked() {
                                self.proxy_config.client_fingerprint = val;
                                changed = true;
                            }
                        }
                    });
            });
        });

        ui.add_space(8.0);

        // -------------------------------------------------------------
        // 卡片 2：WebRTC 真实 IP 泄漏防御 (Anti-WebRTC Leak)
        // -------------------------------------------------------------
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Shield, 16.0, theme::warning());
                ui.label(
                    RichText::new("WebRTC 真实 IP 防泄露")
                        .strong()
                        .size(theme::TEXT_SUBHEAD),
                );
                help_tooltip(
                    ui,
                    "在内核层拦截 STUN/TURN 探测流量与端口；搭配 TUN 模式可实现彻底防护。",
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (btn_text, btn_fill, btn_color) = if self.proxy_config.block_webrtc {
                        ("● 已启用防御", theme::accent_bg(), theme::accent_strong())
                    } else {
                        ("○ 未启用", theme::panel_hover(), theme::muted())
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(btn_text)
                                    .size(theme::TEXT_CAPTION)
                                    .color(btn_color),
                            )
                            .fill(btn_fill),
                        )
                        .on_hover_text("点击切换 WebRTC 真实 IP 防泄漏开关")
                        .clicked()
                    {
                        self.proxy_config.block_webrtc = !self.proxy_config.block_webrtc;
                        changed = true;
                    }
                });
            });
        });

        ui.add_space(8.0);

        // -------------------------------------------------------------
        // 卡片 3：DNS 防泄露
        // -------------------------------------------------------------
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Globe, 16.0, theme::accent());
                ui.label(
                    RichText::new("DNS 真实泄露防御")
                        .strong()
                        .size(theme::TEXT_SUBHEAD),
                );
                help_tooltip(
                    ui,
                    "国内与海外 DNS 分流解析；推荐配合 TUN 模式劫持全系统 DNS。",
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (mode_badge, mode_color) = if self.proxy_config.mode == ProxyMode::Tun {
                        ("● TUN 全局接管保护中", theme::accent())
                    } else {
                        ("⚠️ 系统代理模式（存在旁路风险）", theme::warning())
                    };
                    ui.label(RichText::new(mode_badge).small().color(mode_color));
                });
            });
        });

        ui.add_space(8.0);

        // -------------------------------------------------------------
        // 卡片 4：隐私与行为追踪广告过滤
        // -------------------------------------------------------------
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Alert, 16.0, theme::accent());
                ui.label(
                    RichText::new("隐私与追踪广告过滤")
                        .strong()
                        .size(theme::TEXT_SUBHEAD),
                );
                help_tooltip(
                    ui,
                    "加载广告与隐私追踪过滤规则库（ads / privacy / reject）。",
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (btn_text, btn_fill, btn_color) = if self.proxy_config.block_trackers {
                        ("● 已启用拦截", theme::accent_bg(), theme::accent_strong())
                    } else {
                        ("○ 未启用", theme::panel_hover(), theme::muted())
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(btn_text)
                                    .size(theme::TEXT_CAPTION)
                                    .color(btn_color),
                            )
                            .fill(btn_fill),
                        )
                        .on_hover_text("点击切换行为追踪与广告拦截开关")
                        .clicked()
                    {
                        self.proxy_config.block_trackers = !self.proxy_config.block_trackers;
                        changed = true;
                    }
                });
            });
        });

        ui.add_space(8.0);

        // -------------------------------------------------------------
        // 卡片 5：UDP 端口跳跃
        // -------------------------------------------------------------
        panel_frame().show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icon_label(ui, Icon::Lightning, 16.0, theme::accent());
                ui.label(
                    RichText::new("UDP 端口跳跃")
                        .strong()
                        .size(theme::TEXT_SUBHEAD),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (btn_text, btn_fill, btn_color) = if self.proxy_config.udp_port_hopping {
                        ("● 已启用", theme::accent_bg(), theme::accent_strong())
                    } else {
                        ("○ 未启用", theme::panel_hover(), theme::muted())
                    };
                    if ui
                        .add(
                            egui::Button::new(
                                RichText::new(btn_text)
                                    .size(theme::TEXT_CAPTION)
                                    .color(btn_color),
                            )
                            .fill(btn_fill),
                        )
                        .on_hover_text("点击切换 UDP 端口跳跃开关（须服务端支持对应端口段转发）")
                        .clicked()
                    {
                        if !self.proxy_config.udp_port_hopping {
                            if self.proxy_config.hop_ports.trim().is_empty() {
                                self.proxy_config.hop_ports = "20000-40000".to_string();
                            }
                            if let Ok(norm) =
                                crate::proxy::format_mihomo_hop_ports(&self.proxy_config.hop_ports)
                            {
                                self.proxy_config.hop_ports = norm;
                                self.proxy_config.udp_port_hopping = true;
                                changed = true;
                            } else {
                                self.status = "端口跳跃范围格式无效，请先修正为如 20000-40000".into();
                            }
                        } else {
                            self.proxy_config.udp_port_hopping = false;
                            changed = true;
                        }
                    }
                });
            });
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "仅适用于已在服务端配置 UDP 多端口转发（DNAT）的 Hysteria / Hysteria2 节点；若节点自带 mport 参数，无需开启此项。",
                )
                .small()
                .color(theme::text_secondary()),
            );
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "⚠ 警告：普通单端口节点（及 TUIC）开启后，流量会发往未监听的随机端口导致直接断网。",
                )
                .small()
                .color(theme::warning()),
            );
            ui.add_space(8.0);

            let hop_validation =
                crate::proxy::format_mihomo_hop_ports(&self.proxy_config.hop_ports);
            ui.horizontal(|ui| {
                ui.label(RichText::new("端口跳跃范围:").strong());
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.proxy_config.hop_ports)
                        .desired_width(theme::INPUT_W_SM)
                        .hint_text("如 20000-40000"),
                );
                if edit.lost_focus() {
                    match &hop_validation {
                        Ok(norm) => {
                            self.proxy_config.hop_ports = norm.clone();
                            changed = true;
                        }
                        Err(_) if !self.proxy_config.udp_port_hopping => {
                            changed = true;
                        }
                        Err(err) => {
                            self.status = format!("端口跳跃范围无效：{err}");
                        }
                    }
                }
                ui.label(
                    RichText::new("（仅服务端已放行并转发该端口段时填写，格式如 20000-40000）")
                        .small()
                        .color(theme::muted()),
                );
            });
            if let Err(err) = hop_validation {
                ui.add_space(4.0);
                ui.label(RichText::new(format!("格式错误：{err}")).small().color(theme::danger()));
            }
        });

        if changed {
            self.save_proxy_config();
        }
    }
}

fn help_tooltip(ui: &mut Ui, text: &str) {
    ui.add(
        egui::Button::new(
            RichText::new("?")
                .strong()
                .size(theme::TEXT_MICRO)
                .color(theme::muted()),
        )
        .min_size(egui::vec2(18.0, 18.0))
        .corner_radius(CornerRadius::same(9))
        .fill(theme::panel_hover())
        .stroke(Stroke::new(1.0, theme::border_subtle())),
    )
    .on_hover_text(text);
}
