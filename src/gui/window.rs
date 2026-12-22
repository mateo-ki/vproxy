use super::{theme, BgMsg, VpnApp};
use eframe::egui::{self, Color32, CornerRadius, Frame, Sense, Stroke, Ui, Vec2};

impl VpnApp {
    /// 自绘标题栏。`with_decorations(false)` 之后系统那条没了，所以拖动、双击最大化、
    /// 最小化/最大化/关闭三个按钮都得在这儿自己实现。
    ///
    /// 三个按钮用 painter 画、`interact` 命中，不用 `Button`，也不放 `Label`：
    /// `Frame` 的外接矩形是按内容 `min_rect` 反推的，而面板只画到 `exact_height` 就裁掉。
    /// `Button` 想要"文字 + button_padding"那么高，`ui.put` 会把格子顶到 34 之外 ——
    /// 顶出去的部分不画但照样占位，表现成标题栏下面一条没人画的黑色带子。
    pub(crate) fn ui_title_bar(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        const BAR_H: f32 = TITLE_BAR_H;
        #[cfg(not(target_os = "macos"))]
        const BTN_W: f32 = TITLE_BAR_BTN_W;

        #[cfg(not(target_os = "macos"))]
        #[derive(Clone, Copy)]
        enum Glyph {
            Minimize,
            Maximize,
            Restore,
            Close,
        }

        #[cfg(not(target_os = "macos"))]
        fn title_button(
            ui: &Ui,
            rect: egui::Rect,
            key: &'static str,
            glyph: Glyph,
            tip: &str,
        ) -> bool {
            let hovered = ui
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|point| rect.contains(point));
            let painter = ui.painter().clone();
            let ink = theme::text_secondary();
            let pill = rect.shrink(4.0);
            if hovered {
                painter.rect(
                    pill,
                    CornerRadius::same(7),
                    theme::panel_hover(),
                    Stroke::NONE,
                    egui::StrokeKind::Inside,
                );
            }
            let stroke = Stroke::new(1.2_f32, ink);
            let c = pill.center();
            match glyph {
                Glyph::Minimize => {
                    painter
                        .line_segment([c + Vec2::new(-5.5, 0.0), c + Vec2::new(5.5, 0.0)], stroke);
                }
                Glyph::Maximize => {
                    painter.rect(
                        egui::Rect::from_center_size(c, Vec2::splat(10.5)),
                        CornerRadius::same(2),
                        Color32::TRANSPARENT,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
                Glyph::Restore => {
                    painter.rect(
                        egui::Rect::from_min_max(
                            c + Vec2::new(-6.0, -2.5),
                            c + Vec2::new(3.5, 6.5),
                        ),
                        CornerRadius::same(2),
                        Color32::TRANSPARENT,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                    painter.line_segment(
                        [c + Vec2::new(-3.0, -6.5), c + Vec2::new(6.5, -6.5)],
                        stroke,
                    );
                    painter
                        .line_segment([c + Vec2::new(6.5, -6.5), c + Vec2::new(6.5, -2.0)], stroke);
                }
                Glyph::Close => {
                    painter
                        .line_segment([c + Vec2::new(-5.0, -5.0), c + Vec2::new(5.0, 5.0)], stroke);
                    painter
                        .line_segment([c + Vec2::new(-5.0, 5.0), c + Vec2::new(5.0, -5.0)], stroke);
                }
            }
            ui.interact(rect, ui.id().with(("titlebar-button", key)), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip)
                .clicked()
        }

        let is_simple = self.is_simple_mode();
        let maximized = ctx.input(|i| i.viewport().maximized).unwrap_or(false);
        let mut action_minimize = false;
        let mut action_toggle_max = false;
        let mut action_close = false;
        let mut action_toggle_mode = false;

        fn title_mode_pill(
            ui: &Ui,
            right_x: f32,
            bar: egui::Rect,
            is_simple: bool,
        ) -> (egui::Rect, bool) {
            let label = if is_simple {
                "高级模式 ↗"
            } else {
                "简洁模式"
            };
            let tip = if is_simple {
                "切换到完整高级模式（恢复侧边栏与全部功能）"
            } else {
                "切换到迷你简洁小窗（仅保留开关与节点切换）"
            };
            let font = egui::FontId::proportional(11.5);
            let ink = if is_simple {
                theme::accent_strong()
            } else {
                theme::text_secondary()
            };
            let galley = ui
                .painter()
                .layout_no_wrap(label.to_string(), font.clone(), ink);
            let pill_w = (galley.size().x + 18.0).max(66.0);
            let pill_h = 22.0;
            let cy = bar.center().y;
            let pill_min_x = (right_x - pill_w).max(bar.min.x + 62.0);
            let pill_max_x = right_x.max(pill_min_x + 48.0);
            let pill_rect = egui::Rect::from_min_max(
                egui::pos2(pill_min_x, cy - pill_h * 0.5),
                egui::pos2(pill_max_x, cy + pill_h * 0.5),
            );
            let hovered = ui
                .input(|i| i.pointer.hover_pos())
                .is_some_and(|p| pill_rect.contains(p));
            let fill = if hovered {
                theme::panel_hover()
            } else if is_simple {
                theme::accent_bg()
            } else {
                theme::panel()
            };
            let stroke_color = if hovered || is_simple {
                theme::accent()
            } else {
                theme::border()
            };
            let painter = ui.painter();
            painter.rect(
                pill_rect,
                CornerRadius::same(11),
                fill,
                Stroke::new(1.0, stroke_color),
                egui::StrokeKind::Inside,
            );
            painter.text(
                pill_rect.center(),
                egui::Align2::CENTER_CENTER,
                label,
                font,
                if hovered { theme::text_primary() } else { ink },
            );
            let clicked = ui
                .interact(
                    pill_rect,
                    ui.id().with("titlebar_mode_toggle"),
                    Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand)
                .on_hover_text(tip)
                .clicked();
            (pill_rect, clicked)
        }

        egui::Panel::top("custom_title_bar")
            .exact_size(BAR_H)
            .frame(Frame::NONE.fill(theme::sidebar()))
            .show(ui, |ui| {
                // 一次性把整格占住，之后全用 painter/interact：这样 Frame 反推出来的
                // 高度恒等于 BAR_H，画到的和分给下面面板的永远是同一条边。
                let bar = ui.max_rect();
                ui.allocate_rect(bar, Sense::hover());
                #[cfg(target_os = "macos")]
                {
                    // macOS 经典原生左侧红黄绿胶囊交通灯（Traffic Lights）
                    let lights_hovered = ui.input(|i| i.pointer.hover_pos()).is_some_and(|pos| {
                        pos.x >= bar.min.x
                            && pos.x <= bar.min.x + 72.0
                            && pos.y >= bar.min.y
                            && pos.y <= bar.max.y
                    });
                    let painter = ui.painter();
                    let cy = bar.center().y;
                    let radius = 5.75;

                    // 1. 红色：关闭
                    let red_c = egui::pos2(bar.min.x + 18.0, cy);
                    let red_rect = egui::Rect::from_center_size(red_c, egui::vec2(14.0, 14.0));
                    painter.circle_filled(red_c, radius, Color32::from_rgb(0xFF, 0x5F, 0x56));
                    painter.circle_stroke(
                        red_c,
                        radius,
                        egui::Stroke::new(0.5, Color32::from_rgb(0xE0, 0x44, 0x3E)),
                    );
                    if lights_hovered {
                        let stroke =
                            egui::Stroke::new(1.2, Color32::from_rgba_premultiplied(70, 0, 0, 180));
                        painter.line_segment(
                            [red_c + egui::vec2(-2.5, -2.5), red_c + egui::vec2(2.5, 2.5)],
                            stroke,
                        );
                        painter.line_segment(
                            [red_c + egui::vec2(-2.5, 2.5), red_c + egui::vec2(2.5, -2.5)],
                            stroke,
                        );
                    }
                    if ui
                        .interact(red_rect, ui.id().with("mac_close"), Sense::click())
                        .on_hover_text("关闭（按设置隐藏到后台或退出）")
                        .clicked()
                    {
                        action_close = true;
                    }

                    // 2. 黄色：最小化
                    let yellow_c = egui::pos2(bar.min.x + 36.0, cy);
                    let yellow_rect =
                        egui::Rect::from_center_size(yellow_c, egui::vec2(14.0, 14.0));
                    painter.circle_filled(yellow_c, radius, Color32::from_rgb(0xFF, 0xBD, 0x2E));
                    painter.circle_stroke(
                        yellow_c,
                        radius,
                        egui::Stroke::new(0.5, Color32::from_rgb(0xDE, 0xA1, 0x23)),
                    );
                    if lights_hovered {
                        let stroke = egui::Stroke::new(
                            1.2,
                            Color32::from_rgba_premultiplied(120, 70, 0, 180),
                        );
                        painter.line_segment(
                            [
                                yellow_c + egui::vec2(-2.8, 0.0),
                                yellow_c + egui::vec2(2.8, 0.0),
                            ],
                            stroke,
                        );
                    }
                    if ui
                        .interact(yellow_rect, ui.id().with("mac_min"), Sense::click())
                        .on_hover_text("最小化到 Dock")
                        .clicked()
                    {
                        action_minimize = true;
                    }

                    // 3. 绿色：最大化/还原
                    let green_c = egui::pos2(bar.min.x + 54.0, cy);
                    let green_rect = egui::Rect::from_center_size(green_c, egui::vec2(14.0, 14.0));
                    painter.circle_filled(green_c, radius, Color32::from_rgb(0x27, 0xC9, 0x3F));
                    painter.circle_stroke(
                        green_c,
                        radius,
                        egui::Stroke::new(0.5, Color32::from_rgb(0x1A, 0xAB, 0x29)),
                    );
                    if lights_hovered {
                        let stroke = egui::Stroke::new(
                            1.0,
                            Color32::from_rgba_premultiplied(0, 80, 20, 180),
                        );
                        painter.line_segment(
                            [
                                green_c + egui::vec2(-2.5, 2.5),
                                green_c + egui::vec2(2.5, -2.5),
                            ],
                            stroke,
                        );
                        painter.line_segment(
                            [
                                green_c + egui::vec2(1.0, -2.5),
                                green_c + egui::vec2(2.5, -2.5),
                            ],
                            stroke,
                        );
                        painter.line_segment(
                            [
                                green_c + egui::vec2(2.5, -1.0),
                                green_c + egui::vec2(2.5, -2.5),
                            ],
                            stroke,
                        );
                        painter.line_segment(
                            [
                                green_c + egui::vec2(-1.0, 2.5),
                                green_c + egui::vec2(-2.5, 2.5),
                            ],
                            stroke,
                        );
                        painter.line_segment(
                            [
                                green_c + egui::vec2(-2.5, 1.0),
                                green_c + egui::vec2(-2.5, 2.5),
                            ],
                            stroke,
                        );
                    }
                    if !is_simple {
                        if ui
                            .interact(green_rect, ui.id().with("mac_max"), Sense::click())
                            .on_hover_text(if maximized {
                                "向下还原"
                            } else {
                                "最大化"
                            })
                            .clicked()
                        {
                            action_toggle_max = true;
                        }
                    }

                    // macOS 经典居中标题
                    painter.text(
                        bar.center(),
                        egui::Align2::CENTER_CENTER,
                        "VProxy",
                        egui::FontId::proportional(13.0),
                        theme::text_primary(),
                    );

                    // 右侧模式切换胶囊 + 标题栏拖拽区域（避开左侧红黄绿灯和右侧胶囊）
                    let (mode_rect, mode_clicked) =
                        title_mode_pill(ui, bar.max.x - 10.0, bar, is_simple);
                    if mode_clicked {
                        action_toggle_mode = true;
                    }

                    // 整条标题栏（除红黄绿与模式胶囊区域）均可拖拽
                    let drag_right = (mode_rect.min.x - 4.0).max(bar.min.x + 72.0);
                    let drag_rect = egui::Rect::from_min_max(
                        egui::pos2(bar.min.x + 72.0, bar.min.y),
                        egui::pos2(drag_right, bar.max.y),
                    );
                    let drag = ui.interact(drag_rect, ui.id().with("titlebar_drag"), Sense::drag());
                    if drag.drag_started() {
                        let now = std::time::Instant::now();
                        let current_pos = ui
                            .input(|i| i.pointer.interact_pos())
                            .unwrap_or(drag_rect.center());
                        let is_double_click =
                            if let Some((last_time, last_pos)) = self.last_titlebar_click {
                                now.duration_since(last_time).as_millis() < 400
                                    && current_pos.distance(last_pos) < 10.0
                            } else {
                                false
                            };

                        if is_double_click && !is_simple {
                            self.last_titlebar_click = None;
                            action_toggle_max = true;
                        } else {
                            self.last_titlebar_click = Some((now, current_pos));
                            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                    }
                }

                #[cfg(not(target_os = "macos"))]
                {
                    let btn_count = if is_simple { 2.0 } else { 3.0 };
                    let buttons_left = bar.max.x - btn_count * BTN_W;
                    let (mode_rect, mode_clicked) =
                        title_mode_pill(ui, buttons_left - 8.0, bar, is_simple);
                    if mode_clicked {
                        action_toggle_mode = true;
                    }

                    ui.painter().text(
                        egui::pos2(bar.min.x + 14.0, bar.center().y),
                        egui::Align2::LEFT_CENTER,
                        "VProxy",
                        egui::FontId::proportional(12.5),
                        theme::text_secondary(),
                    );

                    // 除了右边三个按钮和模式胶囊，整条都能拖动窗口；高级模式下双击切换最大化。
                    let drag_right = (mode_rect.min.x - 4.0).max(bar.min.x);
                    let drag_rect =
                        egui::Rect::from_min_max(bar.min, egui::pos2(drag_right, bar.max.y));
                    let drag = ui.interact(drag_rect, ui.id().with("titlebar_drag"), Sense::drag());
                    if drag.drag_started() {
                        let now = std::time::Instant::now();
                        let current_pos = ui
                            .input(|i| i.pointer.interact_pos())
                            .unwrap_or(drag_rect.center());
                        let is_double_click =
                            if let Some((last_time, last_pos)) = self.last_titlebar_click {
                                now.duration_since(last_time).as_millis() < 400
                                    && current_pos.distance(last_pos) < 10.0
                            } else {
                                false
                            };

                        if is_double_click && !is_simple {
                            self.last_titlebar_click = None;
                            action_toggle_max = true;
                        } else {
                            self.last_titlebar_click = Some((now, current_pos));
                            ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                        }
                    }

                    let cell = |index: usize| {
                        egui::Rect::from_min_max(
                            egui::pos2(bar.max.x - (index as f32 + 1.0) * BTN_W, bar.min.y),
                            egui::pos2(bar.max.x - index as f32 * BTN_W, bar.max.y),
                        )
                    };
                    if title_button(
                        ui,
                        cell(0),
                        "close",
                        Glyph::Close,
                        "关闭（按设置在托盘里继续常驻）",
                    ) {
                        action_close = true;
                    }
                    if !is_simple
                        && title_button(
                            ui,
                            cell(1),
                            "maximize",
                            if maximized {
                                Glyph::Restore
                            } else {
                                Glyph::Maximize
                            },
                            if maximized {
                                "向下还原"
                            } else {
                                "最大化"
                            },
                        )
                    {
                        action_toggle_max = true;
                    }
                    let min_slot = if is_simple { 1 } else { 2 };
                    if title_button(
                        ui,
                        cell(min_slot),
                        "minimize",
                        Glyph::Minimize,
                        "最小化（按设置收进系统托盘）",
                    ) {
                        action_minimize = true;
                    }
                }
            });

        if action_minimize {
            if self.settings.close_to_tray && self.tray.supported() && self.park_to_tray() {
                crate::startup_log("Title-bar minimize -> 最小化收进托盘（从任务栏隐藏）");
            } else {
                crate::startup_log("Title-bar minimize -> 最小化窗口");
                self.was_minimized = true;
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                let db = self.db.clone();
                self.rt.spawn(async move {
                    db.trim_cached_pools().await;
                });
                crate::platform::trim_working_set();
            }
        }
        if action_toggle_max {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!maximized));
        }
        if action_close {
            self.request_window_close(&ctx);
        }
        if action_toggle_mode {
            self.toggle_simple_mode();
        }
    }

    /// 标题栏的 ✕ 必须和系统关闭按钮走同一套分支，否则"关闭收进托盘"这个设置形同虚设。
    /// 每 5 秒核对一次系统代理归属（v2rayN 等工具启动时可能篡改系统代理），只在"代理在跑、
    /// 而且**是我们开的那份系统代理**"时查 —— 读的是 `system_proxy_enabled`（归属），
    /// 不是 `local_proxy_ready`（本地 mixed 端口已就绪）。
    /// 查询要起 `reg.exe`，所以丢给 `spawn_blocking`，绝不在 UI 线程上等。
    pub(crate) fn maybe_check_proxy_drift(&mut self) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(5);
        if !self.proxy_status.system_proxy_enabled {
            self.drift_checked_at = None;
            return;
        }
        if self.drift_busy {
            return;
        }
        if let Some(at) = self.drift_checked_at {
            if at.elapsed() < EVERY {
                return;
            }
        }
        self.drift_checked_at = Some(std::time::Instant::now());
        self.drift_busy = true;
        let expected = format!("127.0.0.1:{}", self.proxy_status.mixed_port);
        let control = crate::system_proxy::platform_system_proxy();
        let tx = self.tx.clone();
        self.rt.spawn(async move {
            let drift = tokio::task::spawn_blocking(move || {
                control
                    .capture()
                    .map(|snapshot| crate::system_proxy::classify_drift(&snapshot, &expected))
                    .unwrap_or(crate::system_proxy::Drift::InSync)
            })
            .await
            .unwrap_or(crate::system_proxy::Drift::InSync);
            let _ = tx.send(BgMsg::ProxyDrift(drift));
        });
    }

    /// 收进托盘 = 把窗口**停放到屏幕外**（不再 `Visible(false)`，理由见 `platform::window_park`：
    /// 隐藏的窗口收不到 WM_PAINT，一帧都不跑，eframe 会把泵永久留在 Poll，实测烧满一个核）。
    /// 只能在 UI 线程调用。
    pub(crate) fn park_to_tray(&mut self) -> bool {
        if self.parked {
            return true;
        }
        match crate::platform::park_main_window() {
            Some(spot) => {
                self.park_spot = Some(spot);
                self.parked = true;
                self.parked_at = Some(std::time::Instant::now());
            }
            None => {
                // 停不出去就不能装作"收进托盘了"：窗口还在用户眼前，状态必须说实话。
                crate::startup_log("[托盘] 停放失败（找不到主窗口），窗口保持原位");
                return false;
            }
        }
        // 释放节点列表/视图缓存、节点库缓存与工作集，托盘常驻期间不保留全量节点副本；
        // 选中节点快照（selected_proxy_node_snapshot）保持不变，不影响开关代理或唤醒恢复。
        self.release_transient_gui_caches();
        let db = self.db.clone();
        self.rt.spawn(async move {
            db.trim_cached_pools().await;
        });
        crate::platform::trim_working_set();
        true
    }

    pub(crate) fn release_transient_gui_caches(&mut self) {
        self.nodes.clear();
        self.nodes.shrink_to_fit();
        self.source_modal_nodes.clear();
        self.source_modal_nodes.shrink_to_fit();
        self.proxy_nodes.clear();
        self.proxy_nodes.shrink_to_fit();
        self.group_drawer_nodes.clear();
        self.group_drawer_nodes.shrink_to_fit();
        self.group_drawer_nodes_key = None;
        self.group_drawer_nodes_loading = false;
        self.group_drawer_nodes_req_id = self.group_drawer_nodes_req_id.wrapping_add(1);
        self.proxy_view = None;
        self.proxy_nodes_rev = self.proxy_nodes_rev.wrapping_add(1);
    }

    /// 从托盘叫回来：把窗口放回停放前记下位置和大小，并夺回焦点。
    pub(crate) fn unpark_from_tray(&mut self, ctx: &egui::Context) {
        if let Some(spot) = self.park_spot.take() {
            crate::platform::unpark_main_window(spot);
        } else {
            crate::platform::restore_and_repaint_main_window();
        }
        self.parked = false;
        self.parked_at = None;
        self.was_minimized = false;
        self.restore_cooldown_frames = 12;
        if self.nodes.is_empty() && self.node_total > 0 {
            self.reload_nodes();
        }
        if self.proxy_nodes.is_empty() {
            self.reload_proxy_nodes();
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn request_window_close(&mut self, ctx: &egui::Context) {
        self.request_window_close_with_hide(
            ctx,
            crate::platform::macos_window::hide_application_to_background,
        );
    }

    #[cfg(target_os = "macos")]
    fn request_window_close_with_hide(
        &mut self,
        ctx: &egui::Context,
        hide_application: impl FnOnce() -> bool,
    ) {
        if self.settings.close_to_tray && !self.force_quit {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if hide_application() {
                crate::startup_log(
                    "Window close requested -> hiding application in background, proxy stays active",
                );
            } else {
                // Never tear down a running proxy if AppKit is unavailable.
                crate::startup_log(
                    "Window close requested -> native hide unavailable, minimizing instead",
                );
                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
            }
            return;
        }
        self.quit_main_window(ctx);
    }

    #[cfg(not(target_os = "macos"))]
    pub(crate) fn request_window_close(&mut self, ctx: &egui::Context) {
        if self.settings.close_to_tray && !self.force_quit && self.tray.supported() {
            crate::startup_log("Window close requested -> 收进托盘（停放到屏幕外）");
            if self.park_to_tray() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                return;
            }
            crate::startup_log("[托盘] 停放失败，降级为退出程序");
        }
        self.quit_main_window(ctx);
    }

    fn quit_main_window(&mut self, ctx: &egui::Context) {
        crate::startup_log("Window close requested -> quitting application");
        self.force_quit = true;
        self.tray.shutdown();
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// 无边框窗口的缩放手：把 `resize_handle_rects` 算出的那几块铺成一层覆盖区。
    /// 中间不拦截鼠标，照常给内容用。
    pub(crate) fn ui_resize_handles(&self, ctx: &egui::Context) {
        let screen = ctx.viewport_rect();
        let min = screen.min;
        let handles = resize_handle_rects(screen);
        egui::Area::new(egui::Id::new("vproxy-resize-handles"))
            .fixed_pos(min)
            .order(egui::Order::Foreground)
            .show(ctx, |ui| {
                for (index, (rect, direction, cursor)) in handles.into_iter().enumerate() {
                    let local = egui::Rect::from_min_max(
                        rect.min - min.to_vec2(),
                        rect.max - min.to_vec2(),
                    );
                    let response =
                        ui.interact(local, ui.id().with(("resize-handle", index)), Sense::drag());
                    if response.drag_started() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
                    }
                    response.on_hover_cursor(cursor);
                }
            });
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_window_close_tests {
    use super::*;

    #[test]
    fn logic_only_native_close_preserves_background_runtime() {
        let mut outcomes = Vec::new();
        for (minimized, occluded) in [(true, false), (false, true)] {
            let mut app =
                crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
            app.settings.close_to_tray = true;
            app.force_quit = false;
            app.frame_count = 6;
            let manager = app.proxy_manager.clone();
            let status_before = app.rt.block_on(manager.status());
            let ctx = egui::Context::default();
            let mut input = egui::RawInput::default();
            let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
            viewport.minimized = Some(minimized);
            viewport.occluded = Some(occluded);
            viewport.events.push(egui::ViewportEvent::Close);
            assert_eq!(viewport.visible(), Some(false));
            assert!(viewport.close_requested());
            let mut frame = eframe::Frame::_new_kittest();
            let output = ctx.run_logic(&input, |ctx| {
                eframe::App::logic(&mut app, ctx, &mut frame);
            });
            let commands = output.viewport_commands.get(&egui::ViewportId::ROOT);
            let canceled = commands
                .is_some_and(|commands| commands.contains(&egui::ViewportCommand::CancelClose));
            assert_eq!(app.rt.block_on(manager.status()), status_before);
            outcomes.push((minimized, occluded, canceled));
        }
        assert!(
            outcomes.iter().all(|(_, _, canceled)| *canceled),
            "native close must preserve background mode even when eframe skips ui: {outcomes:?}"
        );
    }

    #[test]
    fn logic_only_native_close_respects_exit_and_startup_settings() {
        for (minimized, occluded) in [(true, false), (false, true)] {
            for (background_enabled, explicit_quit, frame_count, expected_cancel) in [
                (false, false, 6, false),
                (true, true, 6, false),
                (true, false, 0, true),
                (true, true, 0, false),
            ] {
                let mut app =
                    crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
                app.settings.close_to_tray = background_enabled;
                app.force_quit = explicit_quit;
                app.frame_count = frame_count;
                let manager = app.proxy_manager.clone();
                let status_before = app.rt.block_on(manager.status());
                let ctx = egui::Context::default();
                let mut input = egui::RawInput::default();
                let viewport = input.viewports.get_mut(&egui::ViewportId::ROOT).unwrap();
                viewport.minimized = Some(minimized);
                viewport.occluded = Some(occluded);
                viewport.events.push(egui::ViewportEvent::Close);
                let mut frame = eframe::Frame::_new_kittest();
                let output = ctx.run_logic(&input, |ctx| {
                    eframe::App::logic(&mut app, ctx, &mut frame);
                });
                let commands = output
                    .viewport_commands
                    .get(&egui::ViewportId::ROOT)
                    .unwrap();
                assert_eq!(
                    commands.contains(&egui::ViewportCommand::CancelClose),
                    expected_cancel,
                    "background={background_enabled}, explicit_quit={explicit_quit}, frame_count={frame_count}"
                );
                assert_eq!(
                    commands.contains(&egui::ViewportCommand::Close),
                    !expected_cancel
                );
                assert_eq!(app.rt.block_on(manager.status()), status_before);
            }
        }
    }

    #[test]
    fn window_close_preserves_background_runtime_and_respects_explicit_quit() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        for (background_enabled, explicit_quit, hide_succeeds, expect_background) in [
            (true, false, true, true),
            (true, false, false, true),
            (true, true, true, false),
            (false, false, true, false),
        ] {
            app.settings.close_to_tray = background_enabled;
            app.force_quit = explicit_quit;
            let manager = app.proxy_manager.clone();
            let status_before = app.rt.block_on(manager.status());
            let ctx = egui::Context::default();
            let mut native_hide_called = false;
            let output = crate::gui::run_test_ui(&ctx, egui::RawInput::default(), |ui| {
                app.request_window_close_with_hide(ui.ctx(), || {
                    native_hide_called = true;
                    hide_succeeds
                });
            });
            let commands = &output
                .viewport_output
                .get(&egui::ViewportId::ROOT)
                .expect("root viewport exists")
                .commands;
            assert_eq!(
                commands.contains(&egui::ViewportCommand::CancelClose),
                expect_background
            );
            assert!(!commands.contains(&egui::ViewportCommand::Visible(false)));
            assert_eq!(
                commands.contains(&egui::ViewportCommand::Minimized(true)),
                expect_background && !hide_succeeds
            );
            assert_eq!(
                commands.contains(&egui::ViewportCommand::Close),
                !expect_background
            );
            assert_eq!(app.force_quit, !expect_background);
            assert_eq!(native_hide_called, expect_background);
            assert_eq!(app.rt.block_on(manager.status()), status_before);
        }
    }
}

/// 自绘标题栏的高度，和右上角三个按钮各自的宽度。`ui_title_bar` 按它画，
/// `resize_handle_rects` 也要按同一个数把按钮那一块从缩手感区里挖出去 ——
/// 两边各写一份迟早会飘，所以收在这儿。
pub const SIMPLE_WINDOW_SIZE: (f32, f32) = (392.0, 560.0);
pub const SIMPLE_MIN_WINDOW_SIZE: (f32, f32) = (340.0, 440.0);
pub const ADVANCED_WINDOW_SIZE: (f32, f32) = (1280.0, 800.0);
pub const ADVANCED_MIN_WINDOW_SIZE: (f32, f32) = (820.0, 520.0);

pub(crate) const TITLE_BAR_H: f32 = 34.0;
pub(crate) const TITLE_BAR_BTN_W: f32 = 46.0;

/// 无边框窗口外圈该铺哪几块缩手感区。
/// 注意必须避开标题栏控制按钮：
/// - macOS 按钮在左上角 (0..72px)，绝不能有 NorthWest 角手，顶边必须在 80px 之后开始；
/// - Windows / Linux 按钮在右上角，绝不能有 NorthEast 角手，顶边在按钮区之前停下。
pub(crate) fn resize_handle_rects(
    screen: egui::Rect,
) -> Vec<(egui::Rect, egui::ResizeDirection, egui::CursorIcon)> {
    use egui::{CursorIcon as Cursor, ResizeDirection as Dir};
    const EDGE: f32 = 6.0;
    let (min, max) = (screen.min, screen.max);
    let corner = EDGE * 5.0;
    let side_top = min.y + TITLE_BAR_H;

    #[cfg(target_os = "macos")]
    {
        // macOS 红黄绿交通灯在左上角 (0..72px)：
        // 1. 去掉 NorthWest 角手（避免 30x30 遮罩盖死关闭与最小化按钮）；
        // 2. North 顶边条从 80px 后开始；
        // 3. 右上角 NorthEast 保留正常缩放。
        let mac_lights_stop = min.x + 80.0;
        vec![
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x, side_top),
                    egui::pos2(min.x + EDGE, max.y - corner),
                ),
                Dir::West,
                Cursor::ResizeHorizontal,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(max.x - EDGE, side_top),
                    egui::pos2(max.x, max.y - corner),
                ),
                Dir::East,
                Cursor::ResizeHorizontal,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(mac_lights_stop, min.y),
                    egui::pos2(max.x - corner, min.y + EDGE),
                ),
                Dir::North,
                Cursor::ResizeVertical,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x + corner, max.y - EDGE),
                    egui::pos2(max.x - corner, max.y),
                ),
                Dir::South,
                Cursor::ResizeVertical,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(max.x - corner, min.y),
                    egui::pos2(max.x, min.y + corner),
                ),
                Dir::NorthEast,
                Cursor::ResizeNeSw,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x, max.y - corner),
                    egui::pos2(min.x + corner, max.y),
                ),
                Dir::SouthWest,
                Cursor::ResizeNeSw,
            ),
            (
                egui::Rect::from_min_max(egui::pos2(max.x - corner, max.y - corner), max),
                Dir::SouthEast,
                Cursor::ResizeNwSe,
            ),
        ]
    }

    #[cfg(not(target_os = "macos"))]
    {
        // Windows / Linux 最小化/最大化/关闭按钮在右上角：
        // 顶边条在按钮区之前停下，无 NorthEast 角。
        let north_stop = max.x - TITLE_BAR_BTN_W * 3.0 - 8.0;
        vec![
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x, side_top),
                    egui::pos2(min.x + EDGE, max.y - corner),
                ),
                Dir::West,
                Cursor::ResizeHorizontal,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(max.x - EDGE, side_top),
                    egui::pos2(max.x, max.y - corner),
                ),
                Dir::East,
                Cursor::ResizeHorizontal,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x + corner, min.y),
                    egui::pos2(north_stop, min.y + EDGE),
                ),
                Dir::North,
                Cursor::ResizeVertical,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x + corner, max.y - EDGE),
                    egui::pos2(max.x - corner, max.y),
                ),
                Dir::South,
                Cursor::ResizeVertical,
            ),
            (
                egui::Rect::from_min_max(min, egui::pos2(min.x + corner, min.y + corner)),
                Dir::NorthWest,
                Cursor::ResizeNwSe,
            ),
            (
                egui::Rect::from_min_max(
                    egui::pos2(min.x, max.y - corner),
                    egui::pos2(min.x + corner, max.y),
                ),
                Dir::SouthWest,
                Cursor::ResizeNeSw,
            ),
            (
                egui::Rect::from_min_max(egui::pos2(max.x - corner, max.y - corner), max),
                Dir::SouthEast,
                Cursor::ResizeNwSe,
            ),
        ]
    }
}

#[cfg(test)]
mod tray_cache_release_tests {
    #[test]
    fn release_transient_gui_caches_clears_lists_but_preserves_selected_snapshot() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let node = crate::models::NodeSummary {
            id: "node-1".into(),
            source_id: Some("src-1".into()),
            protocol: "vless".into(),
            name: "Selected-US".into(),
            server: "1.2.3.4".into(),
            port: 443,
            country: Some("US".into()),
            latency_ms: Some(120),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: chrono::Utc::now(),
        };
        app.nodes.push(node.clone());
        app.source_modal_nodes.push(node.clone());
        app.proxy_nodes.push(node.clone());
        app.group_drawer_nodes.push(node.clone());
        app.group_drawer_nodes_key = Some((Some("src-1".into()), "US".into()));
        app.selected_proxy_node_id = Some("node-1".into());
        app.selected_proxy_node_name = Some("Selected-US".into());
        app.selected_proxy_node_snapshot = Some(node);

        let rev_before = app.proxy_nodes_rev;
        app.release_transient_gui_caches();

        assert!(app.nodes.is_empty());
        assert!(app.source_modal_nodes.is_empty());
        assert!(app.proxy_nodes.is_empty());
        assert!(app.group_drawer_nodes.is_empty());
        assert!(app.group_drawer_nodes_key.is_none());
        assert!(app.proxy_view.is_none());
        assert_ne!(app.proxy_nodes_rev, rev_before);
        assert_eq!(app.selected_proxy_node_id.as_deref(), Some("node-1"));
        assert_eq!(app.selected_proxy_node_name.as_deref(), Some("Selected-US"));
        assert!(app.selected_proxy_node_snapshot.is_some());
    }
}
