use crate::gui::icons::{icon_label, Icon};
use crate::gui::theme;
use crate::gui::widgets::{
    card_frame, danger_btn, dns_mode_label, format_bytes, primary_btn, tun_stack_label,
};
use crate::gui::VpnApp;
use crate::kernel::{KernelKind, KernelPreference};
use crate::proxy::{DnsEnhancedMode, ProxyMode, TunStack};
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, Vec2};
use std::sync::atomic::Ordering;

impl VpnApp {
    pub(crate) fn ui_proxy_network(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());
        let editable = !self.proxy_busy && self.proxy_status.config_editable();
        let mut save_clicked = false;

        egui::ScrollArea::vertical()
            .id_salt("proxy_network_dns_tun_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add_enabled_ui(editable, |ui| {
                        ui.horizontal(|ui| {
                            icon_label(ui, Icon::Plug, 14.0, theme::accent());
                            ui.label(
                                RichText::new("接管模式架构")
                                    .strong()
                                    .size(theme::TEXT_SUBHEAD)
                                    .color(theme::text_primary()),
                            );
                        });
                        ui.add_space(6.0);

                        // 三种接管方式合成一枚单行胶囊分段选择器（与出站模式胶囊同构）：
                        // 选中项填充强调色，点选即改 mode，统一走底部「保存网络配置」持久化。
                        let seg_w = ui.available_width();
                        Frame::NONE
                            .fill(theme::sidebar())
                            .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
                            .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                            .inner_margin(Margin::same(3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let bw = ((seg_w - 18.0) / 3.0).floor();
                                    let is_sys = self.proxy_config.mode == ProxyMode::System;
                                    let is_tun = self.proxy_config.mode == ProxyMode::Tun;
                                    let is_none = self.proxy_config.mode == ProxyMode::None;
                                    for (name, target_mode, active) in [
                                        ("系统代理", ProxyMode::System, is_sys),
                                        ("TUN 模式", ProxyMode::Tun, is_tun),
                                        ("纯端口模式", ProxyMode::None, is_none),
                                    ] {
                                        let (fill, text_color) = if active {
                                            (theme::accent(), Color32::WHITE)
                                        } else {
                                            (Color32::TRANSPARENT, theme::text_secondary())
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(format!(
                                                "{} {name}",
                                                if active { "●" } else { "○" }
                                            ))
                                            .size(theme::TEXT_CAPTION)
                                            .strong()
                                            .color(text_color),
                                        )
                                        .fill(fill)
                                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                                        .min_size(Vec2::new(bw, theme::CONTROL_H - 1.0));
                                        if ui.add(btn).clicked() && !active {
                                            self.proxy_config.mode = target_mode;
                                        }
                                    }
                                });
                            });
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(match self.proxy_config.mode {
                                ProxyMode::System => "系统代理：接管系统 HTTP / SOCKS5 流量，适合浏览器与常用桌面应用",
                                ProxyMode::Tun => "TUN 模式：创建虚拟网卡接管全系统 IP 流量（含 UDP / ICMP）",
                                ProxyMode::Both => "同时启用系统代理与 TUN 模式",
                                ProxyMode::None => "纯端口模式：仅监听本地 Mixed 端口",
                            })
                            .small()
                            .color(theme::text_secondary()),
                        );

                        #[cfg(target_os = "macos")]
                        {
                            if let Ok(exe) = std::env::current_exe() {
                                if let Some(issue) = crate::platform::classify_macos_app_location(&exe) {
                                    ui.label(
                                        RichText::new(format!("⚠️ {issue}"))
                                            .small()
                                            .color(Color32::from_rgb(234, 179, 8)),
                                    );
                                }
                            }
                            if self.proxy_config.mode.has_tun() {
                                ui.label(
                                    RichText::new(
                                        "ℹ️ macOS TUN 后台服务由 Mihomo 托管，首次开启会弹一次系统管理员授权，之后启停与切换节点免密。",
                                    )
                                    .small()
                                    .color(theme::muted()),
                                );
                            } else if self.proxy_config.mode.has_system() {
                                ui.label(
                                    RichText::new(
                                        "💡 「系统代理」仅接管支持 HTTP/HTTPS/SOCKS5 的桌面应用；若需接管终端、CLI 工具或全部设备流量，建议开启上方「TUN 模式」或下方的「终端代理」。",
                                    )
                                    .small()
                                    .color(theme::muted()),
                                );
                            }
                        }

                        #[cfg(target_os = "linux")]
                        {
                            if self.proxy_config.mode.has_system() {
                                let has_gsettings =
                                    crate::system_proxy::system_proxy_supported_on_this_platform();
                                if has_gsettings {
                                    ui.label(RichText::new("✓ GNOME gsettings 环境就绪").small().color(theme::accent_strong()));
                                } else {
                                    ui.label(RichText::new("ℹ️ 非 GNOME 环境 (无 gsettings 全局代理)").small().color(Color32::from_rgb(234, 179, 8)));
                                }
                            }
                            if self.proxy_config.mode.has_tun() {
                                let kernel_path = crate::kernel::managed_kernel_path(self.active_or_preferred_kernel());
                                if crate::platform::kernel_has_tun_capability(&kernel_path) {
                                    ui.label(RichText::new("✓ Linux CAP_NET_ADMIN 权限就绪").small().color(theme::accent_strong()));
                                } else {
                                    let cmd = crate::platform::tun_capability_command(&kernel_path);
                                    ui.label(RichText::new(format!("⚠️ 缺少 CAP_NET_ADMIN，TUN 可能起不来。授权命令：{cmd}")).small().color(Color32::from_rgb(234, 179, 8)));
                                }
                            }
                        }

                        #[cfg(target_os = "linux")]
                        if self.proxy_config.mode == ProxyMode::System && !crate::system_proxy::system_proxy_supported_on_this_platform() {
                            ui.add_space(8.0);
                            self.render_linux_proxy_env_guide(ui);
                        }

                        ui.add_space(10.0);
                        ui.separator();
                        ui.add_space(8.0);

                        ui.horizontal_wrapped(|ui| {
                            ui.label("运行内核");
                            let prev_pref = self.proxy_config.kernel_preference;
                            let selected_run_text = self.kernel_preference_option_label(
                                self.proxy_config.kernel_preference,
                                match self.proxy_config.kernel_preference {
                                    KernelPreference::Auto => "自动选择",
                                    KernelPreference::Mihomo => "Mihomo",
                                    KernelPreference::SingBox => "Sing-box",
                                    KernelPreference::Xray => "Xray",
                                    KernelPreference::Meow => "Meow",
                                    KernelPreference::VpCore => "VP-Core",
                                },
                            );
                            egui::ComboBox::from_id_salt("proxy_kernel_preference")
                                .selected_text(selected_run_text)
                                .show_ui(ui, |ui| {
                                    for (pref, base) in [
                                        (KernelPreference::Auto, "自动选择"),
                                        (KernelPreference::Mihomo, "Mihomo"),
                                        (KernelPreference::SingBox, "Sing-box"),
                                        (KernelPreference::Xray, "Xray"),
                                        (KernelPreference::Meow, "Meow"),
                                        (KernelPreference::VpCore, "VP-Core"),
                                    ] {
                                        let label = self.kernel_preference_option_label(pref, base);
                                        let missing = pref
                                            .kernel()
                                            .is_some_and(|k| !self.is_kernel_available(k));
                                        let resp = ui.selectable_value(
                                            &mut self.proxy_config.kernel_preference,
                                            pref,
                                            label,
                                        );
                                        if missing {
                                            resp.on_hover_text("尚未下载，选择后将自动下载该内核");
                                        }
                                    }
                                });
                            if self.proxy_config.kernel_preference != prev_pref {
                                if !self.supports_chain_proxy() {
                                    if self.proxy_config.chain_proxy_enabled {
                                        self.proxy_config.chain_proxy_enabled = false;
                                    }
                                    if self.proxy_config.routing_mode == crate::proxy::RoutingMode::Chain {
                                        self.proxy_config.routing_mode = crate::proxy::RoutingMode::Rule;
                                    }
                                }
                                self.save_proxy_config_quiet();
                                self.maybe_auto_download_selected_kernel(
                                    self.proxy_config.kernel_preference,
                                );
                            }

                            ui.add_space(10.0);
                            ui.label("测速内核");
                            let prev_sp_pref = self.proxy_config.speedtest_kernel_preference;
                            let selected_sp_text = self.kernel_preference_option_label(
                                self.proxy_config.speedtest_kernel_preference,
                                match self.proxy_config.speedtest_kernel_preference {
                                    KernelPreference::Auto => "自动分配",
                                    KernelPreference::VpCore => "VP-Core",
                                    KernelPreference::Mihomo => "Mihomo",
                                    KernelPreference::SingBox => "Sing-box",
                                    KernelPreference::Xray => "Xray",
                                    KernelPreference::Meow => "Meow",
                                },
                            );
                            egui::ComboBox::from_id_salt("proxy_speedtest_kernel_preference")
                                .selected_text(selected_sp_text)
                                .show_ui(ui, |ui| {
                                    for (pref, base) in [
                                        (KernelPreference::Auto, "自动分配"),
                                        (KernelPreference::VpCore, "VP-Core（极速纯 Rust）"),
                                        (KernelPreference::Mihomo, "Mihomo"),
                                        (KernelPreference::SingBox, "Sing-box"),
                                        (KernelPreference::Xray, "Xray"),
                                        (KernelPreference::Meow, "Meow"),
                                    ] {
                                        let label = self.kernel_preference_option_label(pref, base);
                                        let missing = pref
                                            .kernel()
                                            .is_some_and(|k| !self.is_kernel_available(k));
                                        let resp = ui.selectable_value(
                                            &mut self.proxy_config.speedtest_kernel_preference,
                                            pref,
                                            label,
                                        );
                                        if missing {
                                            resp.on_hover_text("尚未下载，选择后将自动下载该内核");
                                        }
                                    }
                                });
                            if self.proxy_config.speedtest_kernel_preference != prev_sp_pref {
                                self.save_proxy_config_quiet();
                                self.maybe_auto_download_selected_kernel(
                                    self.proxy_config.speedtest_kernel_preference,
                                );
                            }
                        });
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.label("Mixed 端口");
                            ui.add(
                                egui::DragValue::new(&mut self.proxy_config.mixed_port).range(1..=u16::MAX),
                            );
                            ui.label("控制端口");
                            ui.add(
                                egui::DragValue::new(&mut self.proxy_config.controller_port)
                                    .range(1..=u16::MAX),
                            );
                            ui.checkbox(&mut self.proxy_config.allow_lan, "允许局域网");
                            let term_tip = if cfg!(target_os = "macos") {
                                "向 ~/.zshrc 等 shell 配置及 launchctl 写入代理变量，并同步 Git 全局代理；\n\
                                 关闭时仅移除 VProxy 写入的区块，保留你原有的环境变量。新开终端生效。"
                            } else {
                                "把变量写进 HKCU\\Environment 并自动配置 Git 全局代理，停止时清除；\n\
                                 只清我们自己写的值，你原有的代理变量不会被碰。新开终端立即生效。"
                            };
                            let term_cb = ui.checkbox(
                                &mut self.proxy_config.terminal_proxy,
                                "终端代理（写入环境变量并自动同步 Git 全局代理）",
                            ).on_hover_text(term_tip);
                            if term_cb.changed() {
                                let new_state = self.proxy_config.terminal_proxy;
                                self.save_proxy_config_quiet();
                                let port = self.proxy_status.mixed_port;
                                if self.proxy_status.local_proxy_active() {
                                    if new_state {
                                        self.status = match crate::system_proxy::terminal::enable(port) {
                                            Ok(_) => format!("终端代理已即时开启 (端口 {port})，已同步 Git 代理"),
                                            Err(err) => format!("终端代理启用失败: {err}"),
                                        };
                                    } else {
                                        self.status = match crate::system_proxy::terminal::disable() {
                                            Ok(_) => "终端代理已即时关闭，已还原 Git 代理".into(),
                                            Err(err) => format!("终端代理关闭失败: {err}"),
                                        };
                                    }
                                }
                            }
                        });

                        if self.proxy_config.mode.has_tun() {
                            ui.add_space(14.0);
                            ui.strong("TUN 参数");
                            ui.horizontal_wrapped(|ui| {
                                ui.label("协议栈");
                                egui::ComboBox::from_id_salt("tun_stack")
                                    .selected_text(tun_stack_label(self.proxy_config.tun.stack))
                                    .show_ui(ui, |ui| {
                                        ui.selectable_value(
                                            &mut self.proxy_config.tun.stack,
                                            TunStack::Mixed,
                                            "Mixed",
                                        );
                                        ui.selectable_value(
                                            &mut self.proxy_config.tun.stack,
                                            TunStack::System,
                                            "System",
                                        );
                                        ui.selectable_value(
                                            &mut self.proxy_config.tun.stack,
                                            TunStack::Gvisor,
                                            "gVisor",
                                        );
                                    });
                                ui.checkbox(&mut self.proxy_config.tun.auto_route, "自动路由");
                                ui.checkbox(
                                    &mut self.proxy_config.tun.auto_detect_interface,
                                    "自动检测网卡",
                                );
                                ui.checkbox(
                                    &mut self.proxy_config.tun.strict_dns_guard,
                                    "严格 DNS Guard",
                                )
                                .on_hover_text(
                                    "开启后在管理员 TUN 启动时快照并把物理网卡 DNS 临时重指到 TUN 对端网关 (198.18.0.2 / fdfe:dcba:9876::2)，验证可用后再放行，退出或异常恢复时按快照还原，防止多宿主与 Win11 DoH 泄露。",
                                );
                            });
                        }

                        ui.add_space(14.0);
                        ui.strong("DNS");
                        ui.horizontal_wrapped(|ui| {
                            ui.checkbox(&mut self.proxy_config.dns.enabled, "启用");
                            let cb_ipv6 = ui.checkbox(&mut self.proxy_config.dns.ipv6, "IPv6")
                                .on_hover_text("开启 IPv6 双栈支持：内核将解析 AAAA 记录，接管 IPv6 流量，并在 TUN 模式下下发 IPv6 路由与 Fake-IP (fc00::/18) 虚拟池");
                            if self.proxy_config.dns.ipv6 {
                                ui.label(
                                    RichText::new("双栈接管")
                                        .small()
                                        .strong()
                                        .color(theme::accent_strong()),
                                );
                            }
                            let _ = cb_ipv6;
                            egui::ComboBox::from_id_salt("dns_enhanced_mode")
                                .selected_text(dns_mode_label(self.proxy_config.dns.enhanced_mode))
                                .show_ui(ui, |ui| {
                                    ui.selectable_value(
                                        &mut self.proxy_config.dns.enhanced_mode,
                                        DnsEnhancedMode::FakeIp,
                                        "Fake-IP",
                                    );
                                    ui.selectable_value(
                                        &mut self.proxy_config.dns.enhanced_mode,
                                        DnsEnhancedMode::RedirHost,
                                        "Redir-Host",
                                    );
                                });
                        });
                        if self.proxy_config.dns.nameservers.is_empty() {
                            self.proxy_config
                                .dns
                                .nameservers
                                .push(crate::proxy::DEFAULT_DNS_PRIMARY.into());
                        }
                        for (index, nameserver) in self.proxy_config.dns.nameservers.iter_mut().enumerate()
                        {
                            let hint = if index == 0 {
                                crate::proxy::DEFAULT_DNS_PRIMARY
                            } else {
                                crate::proxy::DEFAULT_DNS_SECONDARY
                            };
                            ui.horizontal(|ui| {
                                ui.label(format!("DNS {}", index + 1));
                                let edit_w = (ui.available_width() - 32.0).clamp(160.0, 420.0);
                                let ns_field = ui.add_sized(
                                    [edit_w, 24.0],
                                    egui::TextEdit::singleline(nameserver).hint_text(hint),
                                );
                                crate::gui::widgets::note_text_field(ui, &ns_field);
                            });
                        }
                        ui.add_space(14.0);
                        ui.horizontal(|ui| {
                            ui.strong("排除列表 / 绕过地址 (Bypass)");
                            if ui
                                .button(RichText::new("恢复默认内网排除").small())
                                .on_hover_text("重置为 localhost, 127.0.0.1, ::1, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, 169.254.0.0/16, *.local")
                                .clicked()
                            {
                                self.bypass_list_text = crate::proxy::format_bypass_entries(
                                    &crate::proxy::default_bypass_list(),
                                );
                            }
                        });
                        ui.label(
                            RichText::new(
                                "支持网段与域名（如 192.168.0.0/16, 10.0.0.0/8, *.local），逗号或换行分隔；将同步应用到系统代理绕过、TUN 路由排除（route-exclude-address）与内核直连规则。",
                            )
                            .small()
                            .color(theme::muted()),
                        );
                        ui.add_space(4.0);
                        let bypass_w = ui.available_width().clamp(240.0, 560.0);
                        let bypass_field = ui.add_sized(
                            [bypass_w, 58.0],
                            egui::TextEdit::multiline(&mut self.bypass_list_text)
                                .font(egui::TextStyle::Monospace)
                                .desired_rows(2)
                                .hint_text("localhost, 127.0.0.1, ::1, 10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16, *.local"),
                        );
                        crate::gui::widgets::note_text_field(ui, &bypass_field);
                        ui.add_space(12.0);
                        save_clicked = ui.add(primary_btn("保存网络配置")).clicked();
                    });
                    if !editable {
                        ui.label(RichText::new("关闭内核后可修改运行配置").color(theme::muted()));
                    }
                });
                ui.add_space(16.0);
            });

        if save_clicked {
            self.save_proxy_config();
        }
    }

    pub(crate) fn ui_proxy_kernels(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());

        egui::ScrollArea::vertical()
            .id_salt("proxy_kernels_scroll")
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("存储目录 data/kernels · 来源为官方 GitHub Release")
                            .small()
                            .color(theme::muted()),
                    );
                    if ui
                        .add_enabled(
                            !self.kernel_busy,
                            egui::Button::new("检查更新")
                                .min_size(Vec2::new(0.0, theme::CONTROL_H))
                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN)),
                        )
                        .clicked()
                    {
                        self.reload_kernels();
                        self.status = "正在检查官方内核版本...".into();
                    }
                    if let Some(kp) = &self.kernel_progress {
                        ui.label(
                            RichText::new(format!(
                                "正在更新 {} ({})",
                                kp.kind.display_name(),
                                kp.stage.label()
                            ))
                            .small()
                            .color(theme::accent_strong()),
                        );
                    }
                    if self.kernel_busy && ui.add(danger_btn("取消下载")).clicked() {
                        self.kernel_cancel.store(true, Ordering::Relaxed);
                        self.status = "正在取消内核下载...".into();
                    }
                });

                ui.add_space(8.0);
                let mut update_kind = None;
                let mut history_kind = None;

                // 响应式网格：抽屉内宽度受限，排 2 列或单列，绝不能单行排 6 个把卡片挤爆
                let cols = if ui.available_width() >= 520.0 { 2 } else { 1 };
                if cols > 1 {
                    for chunk in self.kernels.chunks(cols) {
                        ui.columns(cols, |column_uis| {
                            for (i, kernel) in chunk.iter().enumerate() {
                                let ui = &mut column_uis[i];
                                let col_max_w = ui.available_width();
                                ui.set_max_width(col_max_w);
                                self.render_kernel_card(
                                    ui,
                                    kernel,
                                    &mut update_kind,
                                    &mut history_kind,
                                );
                            }
                        });
                        ui.add_space(6.0);
                    }
                } else {
                    for kernel in &self.kernels {
                        self.render_kernel_card(ui, kernel, &mut update_kind, &mut history_kind);
                        ui.add_space(6.0);
                    }
                }

                ui.add_space(12.0);
                if let Some(kind) = update_kind {
                    self.open_kernel_download(kind);
                }
                if let Some(kind) = history_kind {
                    self.open_kernel_history_dialog(kind);
                }
            });
    }

    pub(crate) fn render_kernel_card(
        &self,
        ui: &mut Ui,
        kernel: &crate::kernel::KernelInfo,
        update_kind: &mut Option<KernelKind>,
        history_kind: &mut Option<KernelKind>,
    ) {
        let version = kernel.version.as_deref().unwrap_or("未检测到");
        let release = self
            .kernel_releases
            .iter()
            .find(|release| release.kind == kernel.kind);
        let latest = release
            .and_then(|release| release.latest_version.as_deref())
            .unwrap_or("检查中");
        let path = kernel
            .path
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| "-".into());

        let is_running = self.proxy_status.kernel == Some(kernel.kind);
        let is_preferred = self.proxy_config.kernel_preference == KernelPreference::Auto
            && kernel.kind == KernelKind::VpCore
            || match self.proxy_config.kernel_preference {
                KernelPreference::Mihomo => kernel.kind == KernelKind::Mihomo,
                KernelPreference::SingBox => kernel.kind == KernelKind::SingBox,
                KernelPreference::Xray => kernel.kind == KernelKind::Xray,
                KernelPreference::Meow => kernel.kind == KernelKind::Meow,
                KernelPreference::VpCore => kernel.kind == KernelKind::VpCore,
                _ => false,
            };

        // 各内核品牌视觉配色（沉稳高雅的莫兰迪/科技质感色系）
        let brand_color = match kernel.kind {
            // 科技天蓝
            KernelKind::Mihomo => Color32::from_rgb(56, 189, 248),
            // 极光紫罗兰
            KernelKind::SingBox => Color32::from_rgb(167, 139, 250),
            // 翡翠薄荷绿
            KernelKind::Xray => Color32::from_rgb(52, 211, 153),
            // 暖阳琥珀金
            KernelKind::Meow => Color32::from_rgb(251, 191, 36),
            // 量子极速靛蓝
            KernelKind::VpCore => Color32::from_rgb(129, 140, 248),
        };

        // 柔和微底色：暗色模式仅融入 5% 品牌色（浅色模式 4%），保持底色沉稳深邃，确保卡片内文字极度清晰易读
        let tint_factor = if theme::is_light() { 0.04 } else { 0.05 };
        let card_bg = blend_tint(theme::panel(), brand_color, tint_factor);

        let card_stroke = if is_running {
            Stroke::new(1.5_f32, brand_color)
        } else if is_preferred {
            Stroke::new(1.0_f32, brand_color.gamma_multiply(0.55))
        } else {
            Stroke::new(1.0_f32, brand_color.gamma_multiply(0.25))
        };

        Frame::NONE
            .fill(card_bg)
            .stroke(card_stroke)
            .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
            .inner_margin(Margin::symmetric(
                theme::PAD_SUBCARD_X,
                theme::PAD_SUBCARD_Y,
            ))
            .show(ui, |ui| {
                ui.set_max_width(ui.available_width());

                // 1. 卡片头部：图标 + 标题 + 运行/就绪徽标（紧随名称右侧） + 右侧 GitHub 仓库入口
                ui.horizontal(|ui| {
                    let chip_icon = match kernel.kind {
                        KernelKind::Mihomo => Icon::Cpu,
                        KernelKind::SingBox => Icon::Lightning,
                        KernelKind::Xray => Icon::Radar,
                        KernelKind::Meow => Icon::Lightning,
                        KernelKind::VpCore => Icon::Rocket,
                    };
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                    ui.painter().rect_filled(
                        icon_rect,
                        CornerRadius::same(5),
                        brand_color.gamma_multiply(0.15),
                    );
                    let inner_icon_rect =
                        egui::Rect::from_center_size(icon_rect.center(), Vec2::splat(12.5));
                    crate::gui::icons::draw_icon(
                        ui.painter(),
                        inner_icon_rect,
                        chip_icon,
                        brand_color,
                    );
                    ui.add_space(2.0);

                    ui.add(
                        egui::Label::new(
                            RichText::new(kernel.kind.display_name())
                                .strong()
                                .size(theme::TEXT_SUBHEAD)
                                .color(theme::text_primary()),
                        )
                        .truncate(),
                    );

                    if is_running {
                        let (beacon, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                        ui.painter()
                            .circle_filled(beacon.center(), 3.5, brand_color);
                        ui.label(RichText::new("运行中").small().strong().color(brand_color));
                    } else if kernel.available {
                        ui.label(RichText::new("● 就绪").small().color(theme::success()));
                    } else {
                        ui.label(RichText::new("○ 未安装").small().color(theme::muted()));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // GitHub 仓库图标（点击跳转官方 GitHub 仓库）
                        let repo = kernel.kind.github_repository();
                        let repo_url = format!("https://github.com/{repo}");
                        let (gh_rect, gh_resp) =
                            ui.allocate_exact_size(Vec2::splat(18.0), Sense::click());
                        if ui.is_rect_visible(gh_rect) {
                            let fg = if gh_resp.hovered() {
                                ui.painter().rect_filled(
                                    gh_rect,
                                    CornerRadius::same(4),
                                    theme::panel_hover(),
                                );
                                brand_color
                            } else {
                                theme::text_secondary()
                            };
                            let icon_rect =
                                egui::Rect::from_center_size(gh_rect.center(), Vec2::splat(13.5));
                            crate::gui::icons::draw_icon(ui.painter(), icon_rect, Icon::Github, fg);
                        }
                        if gh_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(format!("打开官方 GitHub 仓库 ({repo})"))
                            .clicked()
                        {
                            let _ = crate::platform::open_url_in_browser(&repo_url);
                            ui.ctx().open_url(egui::OpenUrl::new_tab(&repo_url));
                        }
                    });
                });

                ui.add_space(3.0);

                // 2. 特性胶囊标签
                let features = match kernel.kind {
                    KernelKind::Mihomo => "智能分流 · TUN · Fake-IP · 规则集",
                    KernelKind::SingBox => "ShadowTLS · VLESS · Hysteria2",
                    KernelKind::Xray => "XTLS · VLESS · Trojan · Splithttp",
                    KernelKind::Meow => "Rust 版 Mihomo · 高性能 · Clash API",
                    KernelKind::VpCore => {
                        "全协议 Rust 极速内核 · 4MB 纯静态 · 原生 TUN/Wintun · 毫秒级极速测速"
                    }
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(features)
                            .small()
                            .color(theme::text_secondary()),
                    )
                    .truncate(),
                );

                ui.add_space(4.0);
                ui.separator();
                ui.add_space(4.0);

                // 3. 版本度量（当前与最新同行并排：最新放在当前右边）
                let clean_ver = clean_kernel_version(version);
                let small_mono = egui::FontId::monospace(11.0);
                let is_from_cache = release.is_some_and(|r| r.from_cache);
                let (lat_text, lat_color) = if release.is_some_and(|r| r.update_available) {
                    let tag = if is_from_cache {
                        format!("{latest} (可更新·缓存)")
                    } else {
                        format!("{latest} (可更新)")
                    };
                    (tag, theme::warning())
                } else if is_from_cache {
                    (format!("{latest} (缓存)"), theme::text_secondary())
                } else {
                    (format!("{latest} (最新)"), theme::text_secondary())
                };
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.label(RichText::new("当前:").small().color(theme::muted()));
                    let shown_ver =
                        crate::gui::widgets::ellipsize(ui, clean_ver, 78.0, small_mono.clone());
                    let ver_resp = ui.add(egui::Label::new(
                        RichText::new(shown_ver)
                            .strong()
                            .small()
                            .monospace()
                            .color(theme::text_primary()),
                    ));
                    if version != "-" && !version.is_empty() {
                        ver_resp.on_hover_text(format!("完整版本：\n{version}"));
                    }

                    ui.add_space(6.0);
                    ui.label(RichText::new("最新:").small().color(theme::muted()));
                    let shown_lat = crate::gui::widgets::ellipsize(
                        ui,
                        &lat_text,
                        108.0,
                        egui::TextStyle::Small.resolve(ui.style()),
                    );
                    let lat_resp = ui.add(egui::Label::new(
                        RichText::new(shown_lat).small().strong().color(lat_color),
                    ));
                    if latest != "-" && !latest.is_empty() {
                        let hint = if is_from_cache {
                            format!("官方远端版本：{latest}（网络受限，取自本地历史缓存）")
                        } else {
                            format!("官方远端版本：{latest}")
                        };
                        lat_resp.on_hover_text(hint);
                    }
                });

                ui.add_space(4.0);

                // 4. 路径信息 + 下载/更新按钮（下载放在 exe 右边）
                let is_this_kernel_busy = self.kernel_busy
                    && self.kernel_progress.as_ref().map(|p| p.kind) == Some(kernel.kind);
                let kernel_in_use = self.proxy_status.kernel_in_use(kernel.kind);
                let can_update =
                    release.is_some_and(|release| release.update_available) && !self.kernel_busy;

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 5.0;
                    icon_label(ui, Icon::Package, 11.0, theme::muted());
                    let display_path = if path == "-" || path.is_empty() {
                        "-".to_string()
                    } else {
                        std::path::Path::new(&path)
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| path.clone())
                    };
                    let shown_path =
                        crate::gui::widgets::ellipsize(ui, &display_path, 84.0, small_mono.clone());
                    let path_resp = ui.add(egui::Label::new(
                        RichText::new(shown_path)
                            .small()
                            .monospace()
                            .color(theme::text_secondary()),
                    ));
                    if path != "-" && !path.is_empty() {
                        path_resp.on_hover_text(format!("文件路径：\n{path}"));
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if is_this_kernel_busy {
                            if let Some(p) = &self.kernel_progress {
                                let text =
                                    if p.stage == crate::kernel::KernelUpdateStage::Downloading {
                                        if p.total > 0 {
                                            let pct = (p.downloaded as f64 / p.total as f64 * 100.0)
                                                .clamp(0.0, 100.0)
                                                as u32;
                                            format!(
                                                "{pct}% · {}/s",
                                                format_bytes(p.bytes_per_second as u64)
                                            )
                                        } else {
                                            format!("{}/s", format_bytes(p.bytes_per_second as u64))
                                        }
                                    } else {
                                        p.stage.label().to_string()
                                    };
                                let frac = p.fraction().clamp(0.0, 1.0);
                                let line_w = 116.0_f32;
                                ui.vertical(|ui| {
                                    ui.set_width(line_w);
                                    ui.spacing_mut().item_spacing.y = 4.0;
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Min),
                                        |ui| {
                                            ui.label(
                                                RichText::new(&text).small().color(brand_color),
                                            );
                                        },
                                    );
                                    let (track_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(line_w, 3.0),
                                        Sense::hover(),
                                    );
                                    if ui.is_rect_visible(track_rect) {
                                        let radius = CornerRadius::same(2);
                                        ui.painter().rect_filled(
                                            track_rect,
                                            radius,
                                            theme::border_subtle(),
                                        );
                                        if p.total > 0 {
                                            let fill_w = (track_rect.width() * frac)
                                                .max(if frac > 0.0 { 3.0 } else { 0.0 });
                                            if fill_w > 0.0 {
                                                let fill_rect = egui::Rect::from_min_size(
                                                    track_rect.min,
                                                    Vec2::new(fill_w, track_rect.height()),
                                                );
                                                ui.painter().rect_filled(
                                                    fill_rect,
                                                    radius,
                                                    brand_color,
                                                );
                                            }
                                        } else {
                                            // 未知总字节或准备/校验阶段：平滑滑块表示细线进行中
                                            let t = (ui.input(|i| i.time) * 1.15) % 1.0;
                                            let seg_w = track_rect.width() * 0.35;
                                            let travel = track_rect.width() + seg_w;
                                            let raw_x =
                                                track_rect.min.x - seg_w + travel * t as f32;
                                            let x0 = raw_x.max(track_rect.min.x);
                                            let x1 = (raw_x + seg_w).min(track_rect.max.x);
                                            if x1 > x0 {
                                                let fill_rect = egui::Rect::from_min_max(
                                                    egui::pos2(x0, track_rect.min.y),
                                                    egui::pos2(x1, track_rect.max.y),
                                                );
                                                ui.painter().rect_filled(
                                                    fill_rect,
                                                    radius,
                                                    brand_color,
                                                );
                                            }
                                            ui.ctx().request_repaint();
                                        }
                                    }
                                })
                                .response
                                .on_hover_text(&p.message);
                            }
                        } else {
                            // 运行中也允许更新与切换历史版本：Windows 运行中的 exe 可改名（vpcore.exe →
                            // .backup 后新文件落回原路径），完成后自动重启代理换新内核。
                            ui.spacing_mut().interact_size.y = 27.0;
                            ui.spacing_mut().button_padding = Vec2::new(7.0, 5.0);
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let btn_label = if !kernel.available {
                                "📥 下载内核"
                            } else if can_update {
                                "⚡ 立即更新"
                            } else {
                                "✅ 已是最新"
                            };
                            let btn = egui::Button::new(RichText::new(btn_label).small().strong())
                                .min_size(Vec2::new(0.0, theme::CONTROL_H))
                                .fill(if can_update || !kernel.available {
                                    theme::accent_bg()
                                } else {
                                    theme::sidebar()
                                })
                                .stroke(Stroke::new(
                                    1.0_f32,
                                    if can_update || !kernel.available {
                                        theme::accent()
                                    } else {
                                        theme::border_subtle()
                                    },
                                ))
                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN));

                            let btn_enabled =
                                !self.kernel_busy && (can_update || !kernel.available);
                            let mut resp = ui.add_enabled(btn_enabled, btn);
                            if can_update && kernel_in_use {
                                resp = resp.on_hover_text(
                                    "内核运行中：更新完成后将自动重启代理以启用新内核",
                                );
                            }
                            if resp.clicked() {
                                *update_kind = Some(kernel.kind);
                            }

                            let history_btn = egui::Button::new(RichText::new("历史版本").small())
                                .min_size(Vec2::new(0.0, theme::CONTROL_H))
                                .fill(theme::sidebar())
                                .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
                                .corner_radius(CornerRadius::same(theme::RADIUS_BTN));
                            if ui
                                .add_enabled(!self.kernel_busy, history_btn)
                                .on_hover_text("查看官方历史发布版本并下载替换当前内核")
                                .clicked()
                            {
                                *history_kind = Some(kernel.kind);
                            }
                        }
                    });
                });
            });
    }

    #[allow(dead_code)]
    pub(crate) fn render_linux_proxy_env_guide(&mut self, ui: &mut Ui) {
        let port = self.proxy_config.mixed_port;
        let export_cmd = format!(
            "export http_proxy=\"http://127.0.0.1:{port}\"\nexport https_proxy=\"http://127.0.0.1:{port}\"\nexport all_proxy=\"socks5://127.0.0.1:{port}\"\nexport no_proxy=\"localhost,127.0.0.1,::1\""
        );
        let unset_cmd = "unset http_proxy https_proxy all_proxy no_proxy".to_string();

        Frame::NONE
            .fill(theme::sidebar())
            .stroke(Stroke::new(1.0_f32, Color32::from_rgb(234, 179, 8).linear_multiply(0.6)))
            .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
            .inner_margin(Margin::symmetric(
                theme::PAD_TOOLBAR_X,
                theme::PAD_TOOLBAR_Y,
            ))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    icon_label(ui, Icon::Lightbulb, 15.0, Color32::from_rgb(234, 179, 8));
                    ui.label(
                        RichText::new("Linux 平铺/非 GNOME 桌面环境代理指引")
                            .strong()
                            .color(theme::text_primary()),
                    );
                });
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "检测到当前环境缺少 gsettings 工具（如 niri / Sway / Hyprland / KDE 等），无法自动写入全局代理。\n内核已在 127.0.0.1:{port} 侦听混合代理（HTTP / SOCKS5）。您可以通过以下方式接入："
                    ))
                    .small()
                    .color(theme::text_secondary()),
                );
                ui.add_space(6.0);

                ui.horizontal_wrapped(|ui| {
                    let btn_export = ui.button(
                        RichText::new("📋 复制终端代理环境变量 (export ...)")
                            .small()
                            .strong()
                            .color(theme::accent_strong()),
                    );
                    if btn_export
                        .on_hover_text(format!("点击复制到剪贴板并在终端执行：\n{export_cmd}\n\n也可写入 ~/.bashrc 或 ~/.zshrc 永久生效"))
                        .clicked()
                    {
                        ui.ctx().copy_text(export_cmd.clone());
                        self.status = format!("已复制终端代理命令 (端口 {port})");
                    }

                    ui.add_space(6.0);
                    let btn_unset = ui.button(
                        RichText::new("📋 复制取消代理命令 (unset ...)")
                            .small()
                            .color(theme::muted()),
                    );
                    if btn_unset
                        .on_hover_text("点击复制：\nunset http_proxy https_proxy all_proxy no_proxy")
                        .clicked()
                    {
                        ui.ctx().copy_text(unset_cmd.clone());
                        self.status = "已复制取消代理环境变量命令".into();
                    }
                });

                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    icon_label(ui, Icon::Info, 12.0, theme::muted());
                    ui.label(
                        RichText::new(format!(
                            "浏览器应用可在设置或 SwitchyOmega 插件中配置 SOCKS5 代理：127.0.0.1:{port}；若需要系统全局零配置透明代理，请直接选用上方的「TUN 虚拟网卡」模式。"
                        ))
                        .small()
                        .color(theme::muted()),
                    );
                });
            });
    }

    pub(crate) fn ui_proxy_logs(&mut self, ui: &mut Ui) {
        ui.set_width(ui.available_width());
        let kernel_name = self
            .proxy_status
            .kernel
            .map(KernelKind::display_name)
            .unwrap_or("代理内核");
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(format!("{kernel_name} · 应用与内核实时日志"))
                    .small()
                    .color(theme::muted()),
            );
            ui.label(
                RichText::new("● 实时同步 (1s)")
                    .small()
                    .color(theme::accent_strong()),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("刷新日志").clicked() {
                    self.reload_proxy_logs();
                }
                if ui.button("打开日志目录").clicked() {
                    // data/logs 存放应用自身 tracing 双层日志（见 main.rs 日志初始化）；
                    // 内核运行日志在 data/run/<会话>/ 下，开到上一级都能翻到。
                    let dir = crate::data_root().join("logs");
                    let _ = std::fs::create_dir_all(&dir);
                    #[cfg(windows)]
                    {
                        let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                    }
                    #[cfg(target_os = "macos")]
                    {
                        let _ = std::process::Command::new("open").arg(&dir).spawn();
                    }
                    #[cfg(all(unix, not(target_os = "macos")))]
                    {
                        let _ = std::process::Command::new("xdg-open").arg(&dir).spawn();
                    }
                }
                if !self.proxy_log.is_empty() {
                    if ui.button("清空显示").clicked() {
                        self.proxy_log.clear();
                    }
                    if ui.button("复制全部").clicked() {
                        ui.ctx().copy_text(self.proxy_log.clone());
                        self.status = "日志内容已复制到剪贴板".into();
                    }
                }
            });
        });
        card_frame().show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("proxy_logs_scroll")
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if self.proxy_log.is_empty() {
                        let is_running = self.proxy_status.kernel_serving();
                        if is_running {
                            ui.label(
                                RichText::new("暂无输出（内核运行中，正在等待新日志...）")
                                    .color(theme::muted()),
                            );
                        } else if let Some(err) = &self.proxy_status.last_error {
                            ui.label(
                                RichText::new(format!("代理内核未运行（最近异常：{err}）"))
                                    .color(theme::danger()),
                            );
                            ui.label(
                                RichText::new(
                                    "请检查节点连通性或内核配置，启动内核后将在此显示内核输出日志。",
                                )
                                .color(theme::muted())
                                .small(),
                            );
                        } else {
                            ui.label(
                                RichText::new(
                                    "代理内核未运行。点击上方「启动内核」后，此处将实时展示内核输出日志。",
                                )
                                .color(theme::muted()),
                            );
                        }
                    } else {
                        ui.monospace(&self.proxy_log);
                    }
                });
        });
    }
}

fn blend_tint(base: Color32, tint: Color32, factor: f32) -> Color32 {
    let f = factor.clamp(0.0, 1.0);
    let inv = 1.0 - f;
    Color32::from_rgb(
        (base.r() as f32 * inv + tint.r() as f32 * f).round() as u8,
        (base.g() as f32 * inv + tint.g() as f32 * f).round() as u8,
        (base.b() as f32 * inv + tint.b() as f32 * f).round() as u8,
    )
}

pub use crate::kernel::clean_kernel_version;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel::{KernelInfo, KernelUpdateProgress, KernelUpdateStage};

    #[test]
    fn missing_kernel_option_has_badge_and_status_bar_shows_downloading() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        app.kernels = vec![
            KernelInfo {
                kind: KernelKind::Mihomo,
                path: Some("mihomo.exe".into()),
                version: Some("v1.19.35".into()),
                available: true,
                message: String::new(),
            },
            KernelInfo {
                kind: KernelKind::SingBox,
                path: None,
                version: None,
                available: false,
                message: String::new(),
            },
        ];

        assert_eq!(
            app.kernel_preference_option_label(KernelPreference::Mihomo, "Mihomo"),
            "Mihomo"
        );
        assert_eq!(
            app.kernel_preference_option_label(KernelPreference::SingBox, "Sing-box"),
            "Sing-box · 未下载 ↓"
        );

        app.kernel_busy = true;
        app.kernel_progress = Some(KernelUpdateProgress {
            kind: KernelKind::SingBox,
            stage: KernelUpdateStage::Downloading,
            downloaded: 50,
            total: 100,
            bytes_per_second: 1024.0,
            message: String::new(),
        });
        assert_eq!(
            app.kernel_preference_option_label(KernelPreference::SingBox, "Sing-box"),
            "Sing-box · 下载中…"
        );

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 800.0),
            )),
            ..Default::default()
        };
        let mut frame = eframe::Frame::_new_kittest();
        let out = crate::gui::run_test_ui(&ctx, input, |ui| {
            eframe::App::ui(&mut app, ui, &mut frame);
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
        assert!(
            texts.iter().any(|t| t == "内核下载中 · Sing-box 50%"),
            "状态栏应显示「内核下载中 · Sing-box 50%」，实际={texts:?}"
        );
    }
}
