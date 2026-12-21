use super::groups::{node_matches_group, visible_group_names};
use crate::gui::icons::{draw_icon, Icon};
use crate::gui::theme;
use crate::gui::types::DashboardDrawer;
use crate::gui::view_models::nodes_vm::NodeCardAction;
use crate::gui::widgets::{format_bytes, format_speed};
use crate::gui::VpnApp;
use crate::kernel::KernelPreference;
use crate::proxy::{ProxyMode, ProxyState, URL_TEST_GROUP};
use eframe::egui::{
    self, Color32, CornerRadius, Frame, Margin, Rect, RichText, Sense, Stroke, Ui, Vec2,
};
use std::collections::VecDeque;

// ---------------------------------------------------------------------------
// 仪表盘（原汇总图表）Apple 雅致风格：
// 对齐 Apple 雅致风格设计规范：
// 1. 卡片统一 14px 圆角、微投影、细描边、墨黑大字、Apple 蓝与状态红黄绿语义色；
// 2. 移除旧版阶梯频谱图与环形图，专注现代仪表盘大屏；
// 3. 页面底部完整集成：终端代理、端口代理、局域网代理、系统代理、TUN 模式；
// 4. 具备多档响应式自适应断点（宽屏 >= 1060px、中屏 750-1060px、小屏 < 750px）自适应收缩复原。
// ---------------------------------------------------------------------------

// 统一转接 `theme::*` 语义色令牌，彻底告别页面局部硬编码配色
#[inline]
fn apple_stroke() -> Color32 {
    theme::border()
}

#[inline]
fn apple_stroke2() -> Color32 {
    theme::border_subtle()
}

#[inline]
fn apple_sub_bg() -> Color32 {
    theme::surface_subtle()
}

#[inline]
fn apple_blue() -> Color32 {
    theme::accent()
}

#[inline]
fn apple_green_dot() -> Color32 {
    theme::success()
}

#[inline]
fn apple_amber_dot() -> Color32 {
    theme::warning()
}

/// 延迟着色：优 / 良 / 差（与状态卡质量分档一致）。
#[allow(dead_code)]
fn ok_fg_green() -> Color32 {
    theme::success()
}

#[allow(dead_code)]
fn ok_fg_amber() -> Color32 {
    theme::warning()
}

#[allow(dead_code)]
fn ok_fg_red() -> Color32 {
    theme::danger()
}

/// 卡片外框：Apple 设计稿 v4 —— 圆角 14px 白卡 + 细边框 + 微阴影。
/// 在指定矩形上画一张卡（外框尺寸完全由 rect 决定，内容溢出也不影响外框）。
fn dash_card_at(ui: &mut Ui, rect: Rect) {
    let painter = ui.painter().clone();
    let cr = CornerRadius::same(14);
    painter.rect_filled(rect, cr, theme::panel());
    let stroke = theme::card_stroke();
    painter.rect_stroke(rect, cr, stroke, egui::StrokeKind::Inside);
}

/// 速率卡片右上角的统计图表小按钮：迷你柱状图，点击呼出流量统计抽屉
fn dash_stats_icon_button(ui: &mut Ui) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        ui.painter()
            .circle_filled(rect.center(), 11.0, theme::panel_hover());
    }
    let color = if resp.hovered() {
        theme::accent()
    } else {
        theme::muted()
    };
    crate::gui::icons::draw_icon(ui.painter(), rect, crate::gui::icons::Icon::Stats, color);
    resp.on_hover_text("查看流量统计（节点 / 域名 / 软件进程）")
}

/// 状态小圆点。
fn dash_dot(ui: &mut Ui, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
    ui.painter().circle_filled(rect.center(), 4.0, color);
    resp
}

/// Apple 胶囊药丸徽标。
fn dash_pill(ui: &mut Ui, text: &str, bg_color: Color32, text_color: Color32) -> egui::Response {
    let inner = Frame::NONE
        .fill(bg_color)
        .corner_radius(CornerRadius::same(99))
        .inner_margin(Margin::symmetric(9, 3))
        .show(ui, |ui| {
            ui.label(
                RichText::new(text)
                    .size(theme::TEXT_MICRO)
                    .strong()
                    .color(text_color),
            );
        });
    // 胶囊整体可点击：交互 id 以左上角位置为种子——
    // 位置天然唯一且跨帧稳定，不会产生 egui"first/second use of widget id"重复告警
    let rect = inner.response.rect;
    let id = egui::Id::new(("dash_pill", rect.left() as i32, rect.top() as i32));
    ui.interact(rect, id, Sense::click())
}

/// 文本按最大宽度截断成单行（超出加省略号），绝不折行
fn svc_truncate(painter: &egui::Painter, text: &str, font: egui::FontId, max_w: f32) -> String {
    if painter
        .layout_no_wrap(text.to_string(), font.clone(), Color32::WHITE)
        .rect
        .width()
        <= max_w
    {
        return text.to_string();
    }
    let mut s: String = text.to_string();
    while s.chars().count() > 1 {
        s.pop();
        let candidate = format!("{s}…");
        if painter
            .layout_no_wrap(candidate.clone(), font.clone(), Color32::WHITE)
            .rect
            .width()
            <= max_w
        {
            return candidate;
        }
    }
    s
}

/// .svc 独立圆角小卡片容器（用于服务状态与策略组）。
// 纯 UI 绘制辅助：尺寸/配色/文案/选中态都随绘制点变化，抽结构体反而让每个卡片调用点变成一行字面量堆砌。
#[allow(clippy::too_many_arguments)]
fn dash_svc_card(
    ui: &mut Ui,
    w: f32,
    h: f32,
    dot_color: Color32,
    icon: Option<Icon>,
    name: &str,
    status_text: &str,
    status_color: Color32,
    selected: bool,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
    let is_hovered = resp.hovered();
    let is_down = resp.is_pointer_button_down_on();
    let fill = if selected {
        theme::accent_bg()
    } else if is_down {
        theme::blend(theme::accent_bg(), theme::accent(), 0.14)
    } else if is_hovered {
        theme::panel_hover()
    } else {
        apple_sub_bg()
    };
    let stroke = if is_down {
        Stroke::new(1.0_f32, theme::accent())
    } else {
        Stroke::NONE
    };

    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(11), fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(
            rect,
            CornerRadius::same(11),
            stroke,
            egui::StrokeKind::Inside,
        );
    }

    let inner_rect = rect.shrink2(Vec2::new(6.0, 1.5));
    let dot_center = egui::pos2(inner_rect.left() + 3.0, inner_rect.center().y);
    painter.circle_filled(dot_center, 2.5, dot_color);

    let name_font = egui::FontId::proportional(theme::TEXT_CAPTION);
    let status_font = egui::FontId::proportional(theme::TEXT_MICRO);
    // 可选图标（检测项标识）：画在状态点右侧、名称左侧
    let name_x = if let Some(icon) = icon {
        let icon_rect = Rect::from_min_size(
            egui::pos2(inner_rect.left() + 11.0, inner_rect.center().y - 5.0),
            Vec2::splat(10.0),
        );
        draw_icon(painter, icon_rect, icon, theme::muted());
        inner_rect.left() + 25.0
    } else {
        inner_rect.left() + 10.0
    };

    // 先量右侧状态文本；名字可用空间不足 40px 时干脆不画状态，把空间全让给名字
    let status_galley =
        painter.layout_no_wrap(status_text.to_string(), status_font.clone(), status_color);
    let status_w = status_galley.rect.width();
    let name_max_with_status = inner_rect.right() - 6.0 - name_x - status_w - 6.0;
    let show_status = name_max_with_status >= 40.0;

    let name_max = if show_status {
        name_max_with_status
    } else {
        inner_rect.right() - 6.0 - name_x
    };
    // 名称强制单行 + 省略号，永不折行重叠
    let name_text = svc_truncate(painter, name, name_font.clone(), name_max);
    let is_truncated = name_text != name || !show_status;
    let name_color = if selected {
        apple_blue()
    } else {
        theme::text_primary()
    };
    let name_galley = painter.layout_no_wrap(name_text, name_font, name_color);
    painter.galley(
        egui::pos2(
            name_x,
            inner_rect.center().y - name_galley.rect.height() / 2.0,
        ),
        name_galley,
        name_color,
    );

    if show_status {
        painter.galley(
            egui::pos2(
                inner_rect.right() - 6.0 - status_w,
                inner_rect.center().y - status_galley.rect.height() / 2.0,
            ),
            status_galley,
            status_color,
        );
    }

    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if is_truncated {
        resp.on_hover_text(format!("{name} · {status_text}"))
    } else {
        resp
    }
}

/// iOS 风格开关（40x22），暗黑模式下关闭态用柔灰滑块，避免纯白刺眼。
fn dash_switch(ui: &mut Ui, on: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(40.0, 22.0), Sense::click());
    let bg = if on {
        theme::accent()
    } else if theme::is_light() {
        theme::grid_line()
    } else {
        theme::surface_elevated()
    };
    let knob_r = 8.0_f32;
    let knob_x = if on {
        rect.right() - 3.0 - knob_r
    } else {
        rect.left() + 3.0 + knob_r
    };
    let knob_col = if on || theme::is_light() {
        Color32::WHITE
    } else {
        theme::muted()
    };
    let center = egui::pos2(knob_x, rect.center().y);
    ui.painter().rect_filled(rect, CornerRadius::same(11), bg);
    ui.painter().circle_filled(center, knob_r, knob_col);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// 紧凑型 iOS 风格开关（38x16，加长轨道，高度紧凑），与系统代理开关同款外观。
fn dash_switch_compact(ui: &mut Ui, on: bool, enabled: bool) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(38.0, 16.0), sense);
    let bg = if !enabled {
        theme::surface_subtle()
    } else if on {
        theme::accent()
    } else if theme::is_light() {
        theme::grid_line()
    } else {
        theme::surface_elevated()
    };
    let knob_r = 5.8_f32;
    let knob_x = if on && enabled {
        rect.right() - 2.2 - knob_r
    } else {
        rect.left() + 2.2 + knob_r
    };
    let knob_col = if !enabled {
        theme::muted().gamma_multiply(0.55)
    } else if on || theme::is_light() {
        Color32::WHITE
    } else {
        theme::muted()
    };
    let center = egui::pos2(knob_x, rect.center().y);
    ui.painter().rect_filled(rect, CornerRadius::same(8), bg);
    ui.painter().circle_filled(center, knob_r, knob_col);
    if enabled {
        resp.on_hover_cursor(egui::CursorIcon::PointingHand)
    } else {
        resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
    }
}

/// 底部单项代理控制卡片容器
// 纯 UI 绘制辅助：同上，参数打包收益低，保持调用点直读。
#[allow(clippy::too_many_arguments)]
fn dash_bottom_proxy_item(
    ui: &mut Ui,
    w: f32,
    h: f32,
    icon: Icon,
    icon_color: Color32,
    title: &str,
    sub: &str,
    hover_tip: &str,
    icon_tooltip: Option<&str>,
    right_reserve: f32,
    widget: impl FnOnce(&mut Ui),
) -> Option<egui::Response> {
    let mut drawer_trigger_resp: Option<egui::Response> = None;
    let can_open_drawer = icon_tooltip.is_some();
    // 画框式精确外框：外框宽严格 = w + 28（内容不再撑宽卡片）
    let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
    dash_card_at(ui, outer);
    // 画框不推进 cursor：显式把光标拨到卡右侧，行内下一元素从这继续
    ui.advance_cursor_after_rect(outer);
    let band = outer.shrink2(Vec2::new(14.0, 10.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(band), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(band));
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            // 内部横向间距清零（宽度预算按 icon + gap + 文字 + 右侧控件精确计算，
            // 默认 10px 间距会让每张卡实际渲染比预算宽 30px，把整行顶出屏幕）
            ui.spacing_mut().item_spacing.x = 0.0;
            // 所有底栏代理卡片统一显示圆角图标（极窄窗口自动隐藏，保障文字与开关不重叠）
            let show_icon = w >= 110.0;
            let icon_size = if w >= 148.0 { 32.0 } else { 26.0 };
            let icon_gap = if w >= 148.0 { 8.0 } else { 6.0 };
            let icon_pad = if w >= 148.0 { 8.0 } else { 6.5 };
            let combined_tip = match icon_tooltip {
                Some(tip) => format!("{hover_tip}\n{tip}"),
                None => hover_tip.to_string(),
            };
            if show_icon {
                let sense = if can_open_drawer {
                    Sense::click()
                } else {
                    Sense::hover()
                };
                let (icon_rect, icon_resp) = ui.allocate_exact_size(Vec2::splat(icon_size), sense);
                let is_hovered = can_open_drawer && icon_resp.hovered();
                let is_active_col = icon_color != theme::muted();
                let icon_bg = if !is_active_col {
                    theme::surface_subtle()
                } else if is_hovered {
                    theme::blend(theme::accent_bg(), icon_color, 0.14)
                } else {
                    theme::accent_bg()
                };
                ui.painter()
                    .rect_filled(icon_rect, CornerRadius::same(8), icon_bg);
                draw_icon(ui.painter(), icon_rect.shrink(icon_pad), icon, icon_color);
                if can_open_drawer {
                    let icon_resp = icon_resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(combined_tip.clone());
                    if is_hovered {
                        ui.painter().rect_stroke(
                            icon_rect,
                            CornerRadius::same(8),
                            Stroke::new(1.2_f32, icon_color),
                            egui::StrokeKind::Inside,
                        );
                    }
                    drawer_trigger_resp = Some(icon_resp);
                } else {
                    icon_resp.on_hover_text(hover_tip);
                }
                ui.add_space(icon_gap);
            }

            // 文字列（宽度严格扣减右侧控件预留与间隙，并加裁剪框防重叠）
            let painter = ui.painter().clone();
            let text_w = if show_icon {
                (w - icon_size - icon_gap - right_reserve).max(0.0)
            } else {
                (w - right_reserve).max(0.0)
            };
            let text_sense = if !show_icon && can_open_drawer {
                Sense::click()
            } else {
                Sense::hover()
            };
            let (text_rect, text_resp) = ui.allocate_exact_size(Vec2::new(text_w, h), text_sense);
            let title_size = if !show_icon {
                10.5
            } else if text_w < 64.0 {
                11.5
            } else {
                12.5
            };
            let title_font = egui::FontId::proportional(title_size);
            let sub_font = egui::FontId::proportional(10.5);
            let title_text = svc_truncate(&painter, title, title_font.clone(), text_w);
            let sub_text = svc_truncate(&painter, sub, sub_font.clone(), text_w);
            let is_truncated = title_text != title || sub_text != sub;
            let title_galley =
                painter.layout_no_wrap(title_text, title_font, theme::text_primary());
            let sub_galley = painter.layout_no_wrap(sub_text, sub_font, theme::muted());
            let line_gap = 2.0_f32;
            let block_h = title_galley.rect.height() + line_gap + sub_galley.rect.height();
            let block_top = text_rect.center().y - block_h / 2.0;
            let text_painter = painter.with_clip_rect(ui.clip_rect().intersect(text_rect));
            // 单次清晰绘制标题，彻底杜绝双次偏移叠加与右侧开关遮挡
            text_painter.galley(
                egui::pos2(text_rect.left(), block_top),
                title_galley,
                theme::text_primary(),
            );
            text_painter.galley(
                egui::pos2(text_rect.left(), block_top + 16.0 + line_gap),
                sub_galley,
                theme::muted(),
            );
            let base_text_tip = if !show_icon && can_open_drawer {
                combined_tip
            } else {
                hover_tip.to_string()
            };
            let tip_text = if is_truncated {
                format!("{title} · {sub}\n{base_text_tip}")
            } else {
                base_text_tip
            };
            let text_resp = if !show_icon && can_open_drawer {
                text_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
            } else {
                text_resp
            };
            let text_resp = text_resp.on_hover_text(tip_text);
            if !show_icon && can_open_drawer {
                drawer_trigger_resp = Some(text_resp);
            }

            // 右侧操作小部件（开关或状态圆点，统一留 6px 右边距）
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(6.0);
                widget(ui);
            });
        });
    });

    drawer_trigger_resp
}

fn mirrored_sample_y(rect: Rect, v: f32, is_top: bool, denom: f32) -> f32 {
    let mid_y = rect.center().y;
    let max_h = (rect.height() * 0.5 - 5.0).max(2.0);
    let norm = (v.max(0.0) / denom.max(1e-6)).sqrt().clamp(0.0, 1.0);
    let dy = (norm * max_h).clamp(1.2, max_h);
    if is_top {
        (mid_y - 1.0 - dy).clamp(rect.top() + 2.0, mid_y - 1.0)
    } else {
        (mid_y + 1.0 + dy).clamp(mid_y + 1.0, rect.bottom() - 2.0)
    }
}

/// 为上下镜像波形计算单调保形平滑点列：
/// 使用平方根比例压缩让小流量同样有辨识度，并以 `smoothstep`（3t² - 2t³）插值保证
/// 曲线严格落在相邻采样点纵坐标区间内，彻底杜绝 Catmull-Rom 在尖峰回落处下冲越界。
fn mirrored_wave_points(
    rect: Rect,
    vals: &[f32],
    is_top: bool,
    common_max: f32,
) -> Vec<egui::Pos2> {
    let n = vals.len();
    if n < 2 || rect.width() <= 0.0 || rect.height() <= 0.0 {
        return Vec::new();
    }
    let step_x = rect.width() / (n - 1) as f32;

    let anchors: Vec<egui::Pos2> = vals
        .iter()
        .enumerate()
        .map(|(i, &v)| {
            egui::pos2(
                rect.left() + i as f32 * step_x,
                mirrored_sample_y(rect, v, is_top, common_max),
            )
        })
        .collect();

    const SUBDIV: usize = 8;
    let mut smooth = Vec::with_capacity((n - 1) * SUBDIV + 1);
    for i in 0..anchors.len() - 1 {
        let p0 = anchors[i];
        let p1 = anchors[i + 1];
        for s in 0..SUBDIV {
            let t = s as f32 / SUBDIV as f32;
            let blend = t * t * (3.0 - 2.0 * t);
            smooth.push(egui::pos2(
                p0.x + (p1.x - p0.x) * t,
                p0.y + (p1.y - p0.y) * blend,
            ));
        }
    }
    smooth.push(*anchors.last().expect("n >= 2"));
    smooth
}

fn build_area_gradient_mesh(
    pts: &[egui::Pos2],
    base_y: f32,
    edge_color: Color32,
    base_color: Color32,
) -> egui::Mesh {
    let mut mesh = egui::Mesh::default();
    if pts.len() < 2 {
        return mesh;
    }
    mesh.reserve_vertices(pts.len() * 2);
    mesh.reserve_triangles((pts.len() - 1) * 2);
    for p in pts {
        mesh.colored_vertex(*p, edge_color);
        mesh.colored_vertex(egui::pos2(p.x, base_y), base_color);
    }
    for i in 0..(pts.len() as u32 - 1) {
        let top0 = i * 2;
        let bot0 = top0 + 1;
        let top1 = top0 + 2;
        let bot1 = top0 + 3;
        mesh.add_triangle(top0, bot0, top1);
        mesh.add_triangle(bot0, bot1, top1);
    }
    mesh
}

/// 实时流量上下镜像渐变面积波形图：
/// 上半区蓝色下行波 + 下半区绿色上行波，中轴零线 + 半量程虚线参考 + 悬停准星精确读数。
fn dash_dual_sparkline(
    ui: &mut Ui,
    w: f32,
    h: f32,
    down_vals: &[f32],
    up_vals: &[f32],
    down_color: Color32,
    up_color: Color32,
) {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::hover());
    let painter = ui.painter();
    let mid_y = rect.center().y;
    let max_h = (rect.height() * 0.5 - 5.0).max(2.0);
    let guide_color =
        theme::grid_line().gamma_multiply(if theme::is_light() { 0.55 } else { 0.45 });
    let axis_color = theme::grid_line();

    // 上下参考虚线（约 60% 振幅刻度）
    for gy in [mid_y - max_h * 0.6, mid_y + max_h * 0.6] {
        painter.add(egui::Shape::dashed_line(
            &[egui::pos2(rect.left(), gy), egui::pos2(rect.right(), gy)],
            Stroke::new(1.0_f32, guide_color),
            3.0,
            3.0,
        ));
    }
    // 中心 0 轴
    painter.hline(
        rect.left()..=rect.right(),
        mid_y,
        Stroke::new(1.0_f32, axis_color),
    );

    let common_max = down_vals
        .iter()
        .chain(up_vals.iter())
        .copied()
        .filter(|v| v.is_finite())
        .fold(10.0_f32, f32::max);

    let paint_half = |vals: &[f32], is_top: bool, color: Color32| {
        let pts = mirrored_wave_points(rect, vals, is_top, common_max);
        if pts.len() < 2 {
            return;
        }
        let edge_fill = color.gamma_multiply(if theme::is_light() { 0.28 } else { 0.34 });
        let base_fill = color.gamma_multiply(0.02);
        painter.add(egui::Shape::mesh(build_area_gradient_mesh(
            &pts, mid_y, edge_fill, base_fill,
        )));
        painter.add(egui::Shape::line(pts, Stroke::new(1.9_f32, color)));
    };

    paint_half(down_vals, true, down_color);
    paint_half(up_vals, false, up_color);

    // 悬停竖向准星 + 双曲线高亮锚点 + 悬浮速率读数胶囊
    if let Some(pointer) = resp.hover_pos() {
        let can_hover = (down_vals.len() >= 2 || up_vals.len() >= 2)
            && rect.contains(pointer)
            && rect.width() > 1.0;
        if can_hover {
            let ratio = ((pointer.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let sample_at = |vals: &[f32]| -> Option<(usize, f32)> {
                if vals.len() < 2 {
                    return None;
                }
                let idx = (ratio * (vals.len() - 1) as f32).round() as usize;
                let idx = idx.min(vals.len() - 1);
                let val = vals[idx];
                Some((idx, if val.is_finite() { val.max(0.0) } else { 0.0 }))
            };
            let d_sample = sample_at(down_vals);
            let u_sample = sample_at(up_vals);
            let ref_len = d_sample
                .map(|_| down_vals.len())
                .or_else(|| u_sample.map(|_| up_vals.len()))
                .unwrap_or(2);
            let ref_idx = d_sample
                .map(|(i, _)| i)
                .or_else(|| u_sample.map(|(i, _)| i))
                .unwrap_or(0);
            let hx = rect.left() + (ref_idx as f32 / (ref_len - 1) as f32) * rect.width();

            let crosshair =
                theme::muted().gamma_multiply(if theme::is_light() { 0.45 } else { 0.55 });
            painter.vline(
                hx,
                (rect.top() + 2.0)..=(rect.bottom() - 2.0),
                Stroke::new(1.0_f32, crosshair),
            );

            let d_val = d_sample.map(|(_, v)| v).unwrap_or(0.0);
            let u_val = u_sample.map(|(_, v)| v).unwrap_or(0.0);
            if let Some((di, dv)) = d_sample {
                let dx = rect.left() + (di as f32 / (down_vals.len() - 1) as f32) * rect.width();
                painter.circle_filled(
                    egui::pos2(dx, mirrored_sample_y(rect, dv, true, common_max)),
                    3.0,
                    down_color,
                );
            }
            if let Some((ui_idx, uv)) = u_sample {
                let ux = rect.left() + (ui_idx as f32 / (up_vals.len() - 1) as f32) * rect.width();
                painter.circle_filled(
                    egui::pos2(ux, mirrored_sample_y(rect, uv, false, common_max)),
                    3.0,
                    up_color,
                );
            }

            let tip_text = format!(
                "↓ {} · ↑ {}",
                format_speed((d_val.max(0.0) * 1024.0) as u64),
                format_speed((u_val.max(0.0) * 1024.0) as u64),
            );
            let galley = painter.layout_no_wrap(
                tip_text,
                egui::FontId::proportional(10.5),
                theme::text_primary(),
            );
            let pad = Vec2::new(7.0, 3.0);
            let tip_size = galley.size() + pad * 2.0;
            // 默认放在准星右侧，若靠右则翻到准星左侧，避免遮挡指针
            let tip_x = if hx + 8.0 + tip_size.x <= rect.right() {
                hx + 8.0
            } else {
                (hx - 8.0 - tip_size.x).max(rect.left() + 2.0)
            };
            let tip_rect = Rect::from_min_size(egui::pos2(tip_x, rect.top() + 2.0), tip_size);
            painter.rect_filled(tip_rect, CornerRadius::same(6), theme::overlay_bg());
            painter.rect_stroke(
                tip_rect,
                CornerRadius::same(6),
                Stroke::new(1.0_f32, apple_stroke()),
                egui::StrokeKind::Inside,
            );
            painter.galley(tip_rect.min + pad, galley, theme::text_primary());
        }
    }
}

/// 探测本机局域网 IP：UDP connect 不发包，只读默认路由对应的本机地址。
pub(crate) fn detect_lan_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("8.8.8.8:80")?;
            s.local_addr()
        })
        .map(|addr| addr.ip().to_string())
        .unwrap_or_default()
}

fn history_series(history: &VecDeque<(f32, f32)>, want_up: bool, take: usize) -> Vec<f32> {
    let skip = history.len().saturating_sub(take);
    history
        .iter()
        .skip(skip)
        .map(|&(down_kb, up_kb)| if want_up { up_kb } else { down_kb })
        .collect()
}

pub(crate) use crate::gui::view_models::ip_risk_vm::EgressRiskView;
#[allow(unused_imports)]
pub(crate) use crate::gui::view_models::ip_risk_vm::{display_risk, front_risk_belongs_to};

/// 节点出口 IP 的归属，画在汇总卡片第一张的那颗徽章上。
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NodeIpKind {
    PublicProxy,
    Datacenter,
    Residential,
    Checking,
    Failed,
    Unknown,
}

impl NodeIpKind {
    #[allow(dead_code)]
    pub(crate) fn label(self) -> &'static str {
        match self {
            // 用户要的是一句话答案：屏幕上只有住宅/机房两档，公开代理算"不是住宅"⇒ 机房，
            // 真判据留在 hover 那行里（node_ip_kind 仍分得出 PublicProxy）。
            NodeIpKind::PublicProxy => "机房",
            NodeIpKind::Datacenter => "机房",
            NodeIpKind::Residential => "住宅",
            NodeIpKind::Checking => "检测中",
            NodeIpKind::Failed => "查失败",
            NodeIpKind::Unknown => "未检测",
        }
    }
}

/// 判定顺序是有意的：公开代理（VPN Gate 这类）比“机房”更该警告，两个标记同时为真时
/// 先报公开代理；已经查到结果就不因为“正在查别的”而退回检测中。
#[allow(dead_code)]
pub(crate) fn node_ip_kind(view: &EgressRiskView) -> NodeIpKind {
    match view.risk {
        Some(risk) if risk.public_proxy => NodeIpKind::PublicProxy,
        Some(risk) if risk.datacenter => NodeIpKind::Datacenter,
        Some(_) => NodeIpKind::Residential,
        None if view.failed => NodeIpKind::Failed,
        None if view.checking => NodeIpKind::Checking,
        None => NodeIpKind::Unknown,
    }
}

#[allow(dead_code)]
fn node_ip_kind_color(kind: NodeIpKind) -> Color32 {
    match kind {
        NodeIpKind::PublicProxy | NodeIpKind::Datacenter => theme::warning(),
        NodeIpKind::Residential => theme::success(),
        NodeIpKind::Checking => theme::text_secondary(),
        NodeIpKind::Failed => theme::danger(),
        NodeIpKind::Unknown => theme::muted(),
    }
}

impl VpnApp {
    pub(crate) fn ui_proxy_charts(&mut self, ui: &mut Ui) {
        let is_running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        let display_node_id = if is_running {
            self.proxy_status
                .node_id
                .as_ref()
                .or(self.selected_proxy_node_id.as_ref())
        } else {
            self.selected_proxy_node_id.as_ref()
        };
        let selected_node = display_node_id
            .and_then(|id| {
                self.proxy_nodes
                    .iter()
                    .chain(self.nodes.iter())
                    .find(|node| &node.id == id)
                    .or_else(|| {
                        self.selected_proxy_node_snapshot
                            .as_ref()
                            .filter(|snap| &snap.id == id)
                    })
            })
            .cloned();
        let is_starting = matches!(self.proxy_status.state, ProxyState::Starting);
        let prepared = crate::gui::prepare::is_prepared(
            self.kernel_installed_cached(),
            matches!(
                self.proxy_status.state,
                ProxyState::Running | ProxyState::Degraded | ProxyState::Starting
            ),
        );

        egui::ScrollArea::vertical()
            .id_salt("proxy_dashboard_scroll")
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
            .show(ui, |ui| {
                // 预留稳定滚动条通道与右侧安全边距（8px），锁定固定宽幅，避免滚动条跳变引起反复重排
                let avail_w = (ui.available_width() - 8.0).max(300.0).floor();
                // 超宽窗口封顶：仪表盘内容最宽 1180px 并水平居中。
                let total_w = avail_w.min(1180.0).floor();
                let center_offset = (((avail_w - total_w) / 2.0).max(0.0)).round();

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 0.0;
                    if center_offset > 0.0 {
                        ui.add_space(center_offset);
                    }
                    ui.vertical(|ui| {
                        ui.set_min_width(total_w);
                        ui.set_max_width(total_w);
                        self.render_dashboard(
                            ui,
                            total_w,
                            &selected_node,
                            is_running,
                            is_starting,
                            prepared,
                        );
                    });
                });
            });
    }

    /// 运行时长 HH:MM:SS（未运行显示 "—"）。
    fn uptime_label(&self) -> String {
        match self.proxy_started_at {
            Some(started) => {
                let s = started.elapsed().as_secs();
                format!("{:02}:{:02}:{:02}", s / 3600, (s % 3600) / 60, s % 60)
            }
            None => "—".into(),
        }
    }

    /// 按名称在节点库（可用节点 + 全量节点）里找节点。
    pub(crate) fn resolve_node_by_name(&self, name: &str) -> Option<crate::models::NodeSummary> {
        self.proxy_nodes
            .iter()
            .chain(self.nodes.iter())
            .find(|n| n.name == name)
            .cloned()
    }

    /// 把某个节点设为"启动节点"：点击启动代理时就启动它。
    fn set_start_node(&mut self, node: &crate::models::NodeSummary) {
        self.set_and_persist_selected_node(node.id.clone(), node.name.clone());
    }

    // -----------------------------------------------------------------
    // 仪表盘唯一布局：所有窗口宽度按同一套比例自适应，不再分大屏/小屏
    // -----------------------------------------------------------------
    fn render_dashboard(
        &mut self,
        ui: &mut Ui,
        total_w: f32,
        selected_node: &Option<crate::models::NodeSummary>,
        is_running: bool,
        is_starting: bool,
        prepared: bool,
    ) {
        let total_w = total_w.max(480.0);
        let gap = 8.0_f32;
        let is_compact = true;
        let row1_h = 216.0_f32;
        let row2_h = 187.0_f32;
        let _row3_h = 154.0_f32;

        // 宽度预算先扣除每张卡自身的左右内边距（Frame 外框 = 内容 + margin）。
        let cm = 40.0_f32; // 状态卡边距 20*2
        let cm2 = 28.0_f32; // 其余卡边距 14*2
        let pool = (total_w - cm * 3.0 - gap * 2.0).max(120.0);
        let rate_w = (pool * 0.21).round();
        let status_w = pool - rate_w * 2.0;
        // 服务状态 + 分流规则与上行状态卡左右边缘垂直对齐
        let col_w = (status_w + cm - cm2 * 2.0 - gap) / 2.0;
        // 右侧区域：出站模式与性能平分（出站模式对齐上传卡、性能对齐下载卡）
        let region2 = (total_w - col_w * 2.0 - cm2 * 4.0 - gap * 3.0).max(60.0);
        let mode_w = (rate_w + cm - cm2).max(60.0);
        let perf_w = (region2 - mode_w).max(30.0);

        // ===== 绝对列网格 =====
        // 外框宽度（内容宽 + 各自边距）
        let out_status = status_w + cm;
        let out_rate = rate_w + cm;
        let out_col = col_w + cm2;
        let out_mode = mode_w + cm2;
        let _out_perf = perf_w + cm2;
        // 列 x 坐标（行首为 0）
        let x_status = 0.0_f32;
        let x_up = x_status + out_status + gap;
        let x_down = x_up + out_rate + gap;
        let x_svc = 0.0_f32;
        let x_rules = x_svc + out_col + gap;
        let x_mode = x_rules + out_col + gap; // 必须 == x_up
        let x_perf = x_mode + out_mode + gap; // 必须 == x_down
        debug_assert!(
            (x_mode - x_up).abs() < 1.0,
            "列网格漂移: mode {x_mode} vs up {x_up}"
        );
        debug_assert!(
            (x_perf - x_down).abs() < 1.0,
            "列网格漂移: perf {x_perf} vs down {x_down}"
        );

        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 8.0;

            // --- 第 1 行：状态 | 实时流量 | 流量排行（按列 x 精确放置；一次占位，行距不受内容影响） ---
            // 行高按内容实际需要放宽（状态卡含 头行+IP+标签+元信息 四段）：
            let row1_needed = row1_h + 28.0; // 外框边距20 + 内容富余8
            let row_top = ui.cursor().min;
            let row_w = ui.available_width();
            ui.allocate_ui(egui::vec2(row_w, row1_needed), |ui| {
                for (x, w, draw) in [
                    (x_status, status_w, 0usize),
                    (x_up, rate_w, 1),
                    (x_down, rate_w, 2),
                ] {
                    let origin = egui::pos2(row_top.x + x, row_top.y);
                    let card_rect = Rect::from_min_size(origin, egui::vec2(w + 40.0, row1_needed));
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(card_rect),
                        |ui| match draw {
                            0 => self.dash_status_card(
                                ui,
                                w,
                                row1_needed - 20.0,
                                selected_node,
                                is_running,
                                is_starting,
                                prepared,
                                is_compact,
                            ),
                            1 => self.dash_traffic_summary_card(ui, w, row1_needed - 20.0),
                            _ => self.dash_top_traffic_card(ui, w, row1_needed - 20.0),
                        },
                    );
                }
            });

            // --- 第 2 行：服务状态 | 分流规则 | 出站模式 | 策略组（按列 x 精确放置） ---
            let row_top = ui.cursor().min;
            let row_w = ui.available_width();
            let row_h2 = row2_h + 20.0;
            ui.allocate_ui(egui::vec2(row_w, row_h2), |ui| {
                for (x, w, kind) in [
                    (x_svc, col_w, 0usize),
                    (x_rules, col_w, 1),
                    (x_mode, mode_w, 2),
                    (x_perf, perf_w, 3),
                ] {
                    let origin = egui::pos2(row_top.x + x, row_top.y);
                    let card_rect = Rect::from_min_size(origin, egui::vec2(w + 28.0, row_h2));
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(card_rect),
                        |ui| match kind {
                            0 => self.dash_services_card(ui, w, row2_h),
                            1 => self.dash_rules_card(ui, w, row2_h),
                            2 => self.dash_chain_card(ui, w, row2_h),
                            _ => self.dash_groups_card(ui, w, row2_h),
                        },
                    );
                }
            });

            // --- 第 3 行（底部代理控制栏）：前 3 卡对齐「服务状态+分流规则」，后 2 卡对齐「链式代理+策略组」 ---
            let left_span = out_col * 2.0 + gap;
            self.render_bottom_proxy_bar(ui, total_w, gap, 3, left_span, x_mode);

            // 底部预留舒适呼吸内边距，消除滚动到底部时的边界摩擦与振荡
            ui.add_space(14.0);
        });
    }

    /// 策略组调度抽屉：右侧滑出（egui 原生窗口，精确宽度、内容自动裁剪），
    /// 四种调度方式 + 可用节点列表（带地区/名称筛选），点选即设为启动节点。
    pub(crate) fn render_group_drawer(&mut self, ctx: &egui::Context) {
        let Some(group_name) = self.group_drawer.clone() else {
            return;
        };
        let group = self
            .kernel_groups
            .iter()
            .find(|g| g.name == group_name)
            .cloned()
            .unwrap_or_else(|| crate::gui::types::KernelGroup {
                name: group_name.clone(),
                kind: String::new(),
                now: None,
                members: Vec::new(),
            });

        let ctx = ctx.clone();
        let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let screen = ctx.viewport_rect();
        if is_minimized || screen.width() < 80.0 || screen.height() < 80.0 {
            return;
        }
        // 分流策略组抽屉宽度调整为 70% 屏幕宽度
        let width = (screen.width() * 0.70).clamp(560.0, 1400.0);
        let is_selector = matches!(group.kind.to_lowercase().as_str(), "select" | "selector");
        let active_mode = self.group_scheduling.get(&group.name).cloned();
        let proxy_up = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        let manual_mode = active_mode
            .as_deref()
            .map(|m| m == "手动指定")
            .unwrap_or(true);

        let mut close = false;
        let mut pending_pick: Option<(crate::models::NodeSummary, bool)> = None;
        let title_bar_h = crate::gui::window::TITLE_BAR_H;
        let status_top_y = if self.status_bar_top_y > 100.0 {
            self.status_bar_top_y
        } else {
            screen.height() - self.status_bar_height.max(30.0)
        };
        // 确保抽屉和遮罩底边严格在状态栏上方（留 2px 绝对安全间距，彻底杜绝遮盖状态栏与底部按钮）
        let safe_max_y = status_top_y - 2.0;
        let backdrop_rect = egui::Rect::from_min_max(
            egui::pos2(0.0, title_bar_h),
            egui::pos2(screen.width(), safe_max_y),
        );

        // 遮罩：半透明 + 点击任意处关闭（仅覆盖标题栏与状态栏之间的内容区，不遮挡主窗口标题栏拖拽与状态栏控制按钮）
        egui::Area::new(egui::Id::new(("group_drawer_backdrop", group.name.clone())))
            .order(egui::Order::Middle)
            .fixed_pos(backdrop_rect.min)
            .show(&ctx, |ui| {
                ui.set_width(backdrop_rect.width());
                ui.set_height(backdrop_rect.height());
                ui.painter()
                    .rect_filled(backdrop_rect, 0.0, Color32::from_black_alpha(80));
                let resp = ui.interact(
                    backdrop_rect,
                    egui::Id::new(("group_drawer_backdrop_click", group.name.clone())),
                    Sense::click(),
                );
                if resp.clicked() {
                    close = true;
                }
            });

        let panel_fill = if theme::is_light() {
            Color32::WHITE
        } else {
            theme::panel()
        };

        // 抽屉本体：原生窗口（严格限制在标题栏与状态栏之间的内容区域内，不遮挡标题栏与状态栏）
        let drawer_rect = egui::Rect::from_min_max(
            egui::pos2(screen.width() - width, title_bar_h),
            egui::pos2(screen.width(), safe_max_y),
        );

        egui::Area::new(egui::Id::new("group_drawer_panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(drawer_rect.min)
            .show(&ctx, |ui| {
                ui.set_clip_rect(drawer_rect);

                // 拦截抽屉本体所有点击与拖拽，防止事件穿透至底层卡片
                let _ = ui.interact(
                    drawer_rect,
                    ui.id().with(("group_drawer_panel_interact", group.name.clone())),
                    Sense::click_and_drag(),
                );

                // 绘制抽屉底色与左侧描边
                ui.painter().rect_filled(drawer_rect, CornerRadius::ZERO, panel_fill);
                ui.painter().line_segment(
                    [drawer_rect.left_top(), drawer_rect.left_bottom()],
                    Stroke::new(1.0_f32, apple_stroke()),
                );

                // 抽屉头部栏（高度 56px：标题 21px + 间距 2px + 副标题 14px + 上下余量。
                // 48px 时副标题下缘顶到分割线，视觉上像被线盖住）
                let header_h = 56.0_f32;
                let header_rect = egui::Rect::from_min_max(
                    drawer_rect.min,
                    egui::pos2(drawer_rect.right(), drawer_rect.min.y + header_h),
                );

                // 关闭按钮：严格钉在抽屉最右上角（距右边框 16px，垂直居中）
                let btn_size = 28.0_f32;
                let btn_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        drawer_rect.right() - 16.0 - btn_size,
                        drawer_rect.min.y + (header_h - btn_size) * 0.5,
                    ),
                    Vec2::splat(btn_size),
                );

                // 头部剩余区域支持拖拽主窗口
                let drag_rect = egui::Rect::from_min_max(
                    drawer_rect.min,
                    egui::pos2(btn_rect.min.x - 8.0, header_rect.max.y),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    ui.id().with(("group_drawer_header_drag", group.name.clone())),
                    Sense::drag(),
                );
                if drag_resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                // 左侧标题与副标题
                let title_rect = egui::Rect::from_min_max(
                    egui::pos2(drawer_rect.left() + 18.0, drawer_rect.min.y + 7.0),
                    egui::pos2(btn_rect.min.x - 12.0, header_rect.max.y - 3.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(title_rect), |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new("调度方式")
                                .size(theme::TEXT_SECTION)
                                .strong()
                                .color(theme::text_primary()),
                        );
                        ui.label(
                            RichText::new(format!(
                                "{} · {}",
                                group.name,
                                if is_selector { "手动选择" } else { "自动调度" }
                            ))
                            .size(theme::TEXT_MICRO)
                            .color(theme::muted()),
                        );
                    });
                });

                // 右上角关闭按钮
                let btn_resp = ui.interact(
                    btn_rect,
                    ui.id().with(("group_drawer_close_btn", group.name.clone())),
                    Sense::click(),
                );
                if btn_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let bp = ui.painter().clone();
                let bg_col = if btn_resp.hovered() {
                    theme::panel_hover()
                } else {
                    apple_sub_bg()
                };
                bp.circle_filled(btn_rect.center(), 14.0, bg_col);
                let x_color = if btn_resp.hovered() {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                };
                let s = 5.0_f32;
                let c = btn_rect.center();
                for (a, b) in [
                    (egui::pos2(c.x - s, c.y - s), egui::pos2(c.x + s, c.y + s)),
                    (egui::pos2(c.x + s, c.y - s), egui::pos2(c.x - s, c.y + s)),
                ] {
                    bp.line_segment([a, b], Stroke::new(1.8_f32, x_color));
                }
                if btn_resp.hovered() {
                    bp.circle_stroke(c, 14.0, Stroke::new(1.0_f32, apple_stroke()));
                }
                if btn_resp.clicked() {
                    close = true;
                }

                // 细微满宽分割线
                let sep_y = header_rect.max.y;
                ui.painter().line_segment(
                    [egui::pos2(drawer_rect.left(), sep_y), egui::pos2(drawer_rect.right(), sep_y)],
                    Stroke::new(1.0_f32, apple_stroke()),
                );

                // 内容区
                let body_top = sep_y + 8.0;
                let body_rect = egui::Rect::from_min_max(
                    egui::pos2(drawer_rect.left(), body_top),
                    egui::pos2(drawer_rect.right(), safe_max_y - 6.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                    ui.set_clip_rect(body_rect);
                    ui.vertical(|ui| {

                    // 当前出口（内核实时值优先，其次应用当前选中节点）
                    let current_display = group
                        .now
                        .clone()
                        .or_else(|| {
                            self.selected_proxy_node_name
                                .clone()
                                .filter(|name| {
                                    if group.name == "全部" || group.name == "all" || group.name == "PROXY" {
                                        true
                                    } else if let Some(node) = self.resolve_node_by_name(name) {
                                        node_matches_group(&node, &group.name, &self.kernel_groups)
                                    } else {
                                        false
                                    }
                                })
                        })
                        .unwrap_or_else(|| "—".to_string());
                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        ui.label(
                            RichText::new(format!("当前出口 · {current_display}"))
                                .size(theme::TEXT_CAPTION)
                                .strong()
                                .color(theme::accent_strong()),
                        );
                    });
                    ui.add_space(8.0);

                    // 四种调度方式：单行胶囊分段选择器（点选即执行对应动作）
                    let modes = ["延迟选优", "故障转移", "负载均衡", "手动指定"];
                    let seg_w = (ui.available_width() - 32.0).max(200.0);
                    let mut clicked_mode: Option<&'static str> = None;

                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        Frame::NONE
                            .fill(apple_sub_bg())
                            .stroke(Stroke::new(1.0_f32, apple_stroke2()))
                            .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD))
                            .inner_margin(Margin::same(3))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    let bw = ((seg_w - 6.0 - 4.0 * 3.0) / 4.0).floor();
                                    for mode in modes {
                                        let selected = active_mode.as_deref() == Some(mode);
                                        let (fill, stroke, text_color) = if selected {
                                            (apple_blue(), Stroke::NONE, Color32::WHITE)
                                        } else {
                                            (Color32::TRANSPARENT, Stroke::NONE, theme::text_secondary())
                                        };
                                        let btn = egui::Button::new(
                                            RichText::new(mode)
                                                .size(theme::TEXT_CAPTION)
                                                .strong()
                                                .color(text_color),
                                        )
                                        .fill(fill)
                                        .stroke(stroke)
                                        .corner_radius(CornerRadius::same(theme::RADIUS_NAV))
                                        .min_size(Vec2::new(bw, 28.0));
                                        if ui.add(btn).clicked() {
                                            clicked_mode = Some(mode);
                                        }
                                    }
                                });
                            });
                    });

                    if let Some(mode) = clicked_mode {
                        self.group_scheduling
                            .insert(group.name.clone(), mode.to_string());
                        let pool: Vec<String> = if group.members.is_empty() {
                            self.proxy_nodes
                                .iter()
                                .filter(|n| node_matches_group(n, &group.name, &self.kernel_groups))
                                .map(|n| n.name.clone())
                                .collect()
                        } else {
                            let mut resolved_pool = Vec::new();
                            for m in &group.members {
                                if self.proxy_nodes.iter().any(|n| &n.name == m)
                                    || self.nodes.iter().any(|n| &n.name == m)
                                {
                                    resolved_pool.push(m.clone());
                                } else if m != "DIRECT" && m != "REJECT" && m != "PASS" && m != "GLOBAL" {
                                    for n in self.proxy_nodes.iter().chain(self.nodes.iter()) {
                                        if node_matches_group(n, m, &self.kernel_groups)
                                            && !resolved_pool.contains(&n.name)
                                        {
                                            resolved_pool.push(n.name.clone());
                                        }
                                    }
                                }
                            }
                            if resolved_pool.is_empty() {
                                group.members.clone()
                            } else {
                                resolved_pool
                            }
                        };
                        match mode {
                            "延迟选优" => {
                                let mut best: Option<(String, i64)> = None;
                                for m in &pool {
                                    if let Some(ms) = self
                                        .resolve_node_by_name(m)
                                        .as_ref()
                                        .and_then(|n| n.latency_ms)
                                    {
                                        if best
                                            .as_ref()
                                            .map(|b| ms < b.1)
                                            .unwrap_or(true)
                                        {
                                            best = Some((m.clone(), ms));
                                        }
                                    }
                                }
                                match best {
                                    Some((m, ms)) => {
                                        if let Some(node) =
                                            self.resolve_node_by_name(&m)
                                        {
                                            self.set_start_node(&node);
                                        }
                                        if proxy_up {
                                            if group.name != "全部" && group.name != "all"
                                                && self.kernel_groups.iter().any(|g| g.name == group.name) {
                                                    self.select_kernel_member(
                                                        group.name.clone(),
                                                        m.clone(),
                                                    );
                                                }
                                            self.status = format!(
                                                "延迟选优：已切换至 {m}（{ms} ms）"
                                            );
                                        } else {
                                            if group.name != "全部" && group.name != "all" {
                                                self.pending_group_pick = Some((
                                                    group.name.clone(),
                                                    m.clone(),
                                                ));
                                            }
                                            self.status = format!(
                                                "延迟选优：已选定 {m}（{ms} ms），启动内核后自动使用"
                                            );
                                        }
                                    }
                                    None => {
                                        // 候选节点都没实测过延迟：先发全量测速，
                                        // 测完后用户再点一次即可选出最优节点
                                        self.speedtest_all_sources();
                                        self.status =
                                            "候选节点暂无实测延迟，已发起全量测速；完成后请再点一次「延迟选优」".into();
                                    }
                                }
                            }
                            "负载均衡" => {
                                if !pool.is_empty() {
                                    let idx = (std::time::SystemTime::now()
                                        .duration_since(std::time::UNIX_EPOCH)
                                        .map(|d| d.subsec_nanos() as usize)
                                        .unwrap_or(0))
                                        % pool.len();
                                    let m = pool[idx].clone();
                                    if let Some(node) =
                                        self.resolve_node_by_name(&m)
                                    {
                                        self.set_start_node(&node);
                                    }
                                    if proxy_up {
                                        if group.name != "全部" && group.name != "all"
                                            && self.kernel_groups.iter().any(|g| g.name == group.name) {
                                                self.select_kernel_member(
                                                    group.name.clone(),
                                                    m.clone(),
                                                );
                                            }
                                        self.status =
                                            format!("负载均衡：已切换至 {m}");
                                    } else {
                                        if group.name != "全部" && group.name != "all" {
                                            self.pending_group_pick = Some((
                                                group.name.clone(),
                                                m.clone(),
                                            ));
                                        }
                                        self.status = format!(
                                            "负载均衡：已选定 {m}，启动内核后自动使用"
                                        );
                                    }
                                }
                            }
                            "故障转移" => {
                                self.set_auto_failover(true);
                                self.status =
                                    "故障转移已启用：出口异常时自动切换备用节点".into();
                                if proxy_up {
                                    self.failover_probe_at = None;
                                    self.check_failover();
                                }
                            }
                            _ => {
                                self.status =
                                    "手动指定：在下方成员列表中点选出口节点".into();
                            }
                        }
                    }
                    ui.add_space(8.0);

                    // 节点列表：可用节点列表内容（地区 + 名称筛选，一行两个）
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(16.0);
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let regions = [
                            ("all", "全部"),
                            ("HK", "香港"),
                            ("JP", "日本"),
                            ("US", "美国"),
                            ("SG", "新加坡"),
                            ("TW", "台湾"),
                            ("KR", "韩国"),
                            ("GB", "英国"),
                            ("DE", "德国"),
                            ("OTHER", "其它"),
                        ];
                        for (code, label) in regions {
                            let is_sel = self.group_drawer_region == code;
                            let (fill, stroke, text_color) = if is_sel {
                                (
                                    theme::accent_bg(),
                                    Stroke::new(1.0_f32, theme::accent()),
                                    theme::accent_strong(),
                                )
                            } else {
                                (
                                    theme::sidebar(),
                                    Stroke::new(1.0_f32, theme::border_subtle()),
                                    theme::muted(),
                                )
                            };
                            let btn = egui::Button::new(
                                RichText::new(label)
                                    .size(theme::TEXT_MICRO)
                                    .strong()
                                    .color(text_color),
                            )
                            .fill(fill)
                            .stroke(stroke)
                            .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD));
                            if ui.add(btn).clicked() && !is_sel {
                                self.group_drawer_region = code.to_string();
                            }
                        }
                    });
                    ui.add_space(4.0);
                    let need_drawer_query =
                        self.group_drawer_source.is_some() || self.group_drawer_region != "all";
                    if need_drawer_query {
                        let wanted_key = (
                            self.group_drawer_source.clone(),
                            self.group_drawer_region.clone(),
                        );
                        if self.group_drawer_nodes_key.as_ref() != Some(&wanted_key) {
                            self.group_drawer_nodes_key = Some(wanted_key);
                            self.reload_group_drawer_nodes();
                        }
                    } else if !self.group_drawer_nodes.is_empty()
                        || self.group_drawer_nodes_key.is_some()
                        || self.group_drawer_nodes_loading
                    {
                        self.invalidate_group_drawer_nodes();
                    }

                    let source_matches = |n: &crate::models::NodeSummary| -> bool {
                        match &self.group_drawer_source {
                            Some(sid) => n.source_id.as_deref() == Some(sid.as_str()),
                            None => true,
                        }
                    };
                    let candidate_pool: Vec<crate::models::NodeSummary> = {
                        let mut list = Vec::new();
                        let mut seen_ids = std::collections::HashSet::new();
                        let mut names = std::collections::HashSet::new();
                        if need_drawer_query {
                            // 指定了订阅源或地区时，以直查数据库的独立结果为准（不与全局 200 条混叠膨胀计数）
                            for n in &self.group_drawer_nodes {
                                if source_matches(n) && seen_ids.insert(n.id.clone()) {
                                    names.insert(n.name.clone());
                                    list.push(n.clone());
                                }
                            }
                        } else {
                            let source_iter: &[crate::models::NodeSummary] =
                                if self.proxy_nodes.is_empty() {
                                    &self.nodes
                                } else {
                                    &self.proxy_nodes
                                };
                            for n in source_iter {
                                if seen_ids.insert(n.id.clone()) {
                                    names.insert(n.name.clone());
                                    list.push(n.clone());
                                }
                            }
                            if !self.proxy_nodes.is_empty() {
                                for n in &self.nodes {
                                    if seen_ids.insert(n.id.clone())
                                        && !names.contains(&n.name)
                                        && group.members.iter().any(|m| m == &n.name)
                                    {
                                        names.insert(n.name.clone());
                                        list.push(n.clone());
                                    }
                                }
                            }
                        }
                        list
                    };

                    let mut group_nodes: Vec<crate::models::NodeSummary> = candidate_pool
                        .iter()
                        .filter(|n| node_matches_group(n, &group.name, &self.kernel_groups))
                        .filter(|n| source_matches(n))
                        .cloned()
                        .collect();

                    if group_nodes.is_empty()
                        && self.group_drawer_source.is_none()
                        && self.group_drawer_region == "all"
                        && (super::groups::is_universal_proxy_group(&group.name)
                            || group.members.is_empty())
                    {
                        group_nodes = candidate_pool.clone();
                    }

                    if !group.members.is_empty() {
                        group_nodes.sort_by_key(|n| {
                            group.members.iter().position(|m| m == &n.name).unwrap_or(usize::MAX)
                        });
                    }
                    let total_group_count = group_nodes.len();

                    let filter = self.group_drawer_filter.trim().to_lowercase();
                    let region_key = self.group_drawer_region.clone();
                    let nodes: Vec<crate::models::NodeSummary> = group_nodes
                        .into_iter()
                        .filter(|n| {
                            let country = super::groups::group_drawer_country_of(n);
                            let region_hit =
                                super::groups::group_drawer_region_hit(&country, &region_key);
                            let name_hit =
                                filter.is_empty() || n.name.to_lowercase().contains(&filter);
                            region_hit && name_hit
                        })
                        .collect();
                    let filtered_ids: Vec<String> =
                        nodes.iter().map(|n| n.id.clone()).collect();
                    let match_count = nodes.len();

                    ui.horizontal(|ui| {
                        ui.add_space(16.0);
                        // 订阅源下拉过滤（全部源 / 各订阅源）
                        let source_label = match &self.group_drawer_source {
                            Some(source_id) => self
                                .sources
                                .iter()
                                .find(|s| &s.id == source_id)
                                .map(|s| s.name.clone())
                                .unwrap_or_else(|| "未知订阅源".into()),
                            None => "全部订阅源".into(),
                        };
                        egui::ComboBox::from_id_salt(("group_drawer_source", group.name.clone()))
                            .selected_text(
                                RichText::new(source_label).size(theme::TEXT_MICRO),
                            )
                            .width(theme::INPUT_W_SM)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut self.group_drawer_source,
                                    None,
                                    "全部订阅源",
                                );
                                for source in &self.sources {
                                    ui.selectable_value(
                                        &mut self.group_drawer_source,
                                        Some(source.id.clone()),
                                        source.name.clone(),
                                    );
                                }
                            });
                        ui.add(
                            egui::TextEdit::singleline(&mut self.group_drawer_filter)
                                .hint_text("筛选节点")
                                .desired_width(theme::INPUT_W_SM),
                        );
                        let count_text = if filter.is_empty() && region_key == "all" {
                            format!("{total_group_count} 个节点")
                        } else {
                            format!("{match_count}/{total_group_count} 个节点")
                        };
                        ui.label(
                            RichText::new(count_text)
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                        // 测试当前筛选命中的节点（复用测速管线，进度与取消共用主界面）
                        let test_count = filtered_ids.len();
                        let can_test = !self.speedtest_busy && test_count > 0;
                        let test_btn = egui::Button::new(
                            RichText::new(format!("⚡ 测试({test_count})"))
                                .size(theme::TEXT_MICRO)
                                .strong()
                                .color(if can_test {
                                    theme::accent_strong()
                                } else {
                                    theme::muted()
                                }),
                        )
                        .fill(if can_test {
                            theme::accent_bg()
                        } else {
                            theme::sidebar()
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if can_test {
                                theme::accent()
                            } else {
                                theme::border_subtle()
                            },
                        ))
                        .corner_radius(CornerRadius::same(theme::RADIUS_SUBCARD));
                        if ui
                            .add_enabled(can_test, test_btn)
                            .on_hover_text(
                                "对当前筛选命中的节点发起并发测速（测完后可用节点会自动导出到 data/exports）",
                            )
                            .clicked()
                        {
                            self.speedtest_ids(
                                Some(filtered_ids),
                                &format!("正在测试筛选命中的 {test_count} 个节点..."),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    let avail_scroll_h = (ui.available_height() - 4.0).max(50.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("group_drawer_members", group.name.clone()))
                        .max_height(avail_scroll_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if nodes.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.add_space(16.0);
                                    let empty_tip = if self.group_drawer_nodes_loading {
                                        "正在加载筛选节点..."
                                    } else if total_group_count == 0 {
                                        "当前策略组暂无匹配节点，请在订阅源拉取节点或检查分流配置"
                                    } else {
                                        "没有匹配筛选条件的节点"
                                    };
                                    ui.label(
                                        RichText::new(empty_tip)
                                            .size(10.5)
                                            .color(theme::muted()),
                                    );
                                });
                                return;
                            }
                            let cols = if ui.available_width() >= 380.0 { 2 } else { 1 };
                            let switching_id = self.switching_node_id.clone();
                            let selected_id = self.selected_proxy_node_id.clone();
                            let is_busy = self.busy || self.proxy_busy;
                            let effective_group_now = if group.name == "PROXY"
                                && group.now.as_deref() == Some(URL_TEST_GROUP)
                            {
                                self.kernel_egress_name()
                            } else {
                                group.now.clone()
                            };
                            let fallback_display = (current_display != "—"
                                && current_display != URL_TEST_GROUP)
                                .then_some(current_display.as_str());
                            let active_node_id = resolve_unique_active_node_id(
                                nodes.iter(),
                                proxy_up,
                                effective_group_now.as_deref(),
                                fallback_display,
                                selected_id.as_deref(),
                            );

                            let mut clicked_node: Option<crate::models::NodeSummary> = None;
                            let mut force_manual = false;
                            let mut clicked_auto = false;
                            let mut menu_action: Option<NodeCardAction> = None;
                            let mut copied_text: Option<(String, String)> = None;

                            for (pair_idx, pair) in nodes.chunks(cols).enumerate() {
                                ui.push_id(pair_idx, |ui| {
                                    ui.columns(cols, |column_uis| {
                                    for (k, node) in pair.iter().enumerate() {
                                        let column_ui = &mut column_uis[k];
                                        let is_active =
                                            active_node_id.as_deref() == Some(node.id.as_str());
                                        // 策略组抽屉内不展示第二张「focused」高亮框，避免与当前活动出口卡片同时亮蓝框造成“选了一个节点却选中两张卡片”的错觉。
                                        let is_focused = false;
                                        let is_switching = switching_id.as_deref() == Some(&node.id);

                                        let source_name = self.source_name_for_id(node.source_id.as_deref());
                                        let mut tip = format!("{}\n{}:{}", node.name, node.server, node.port);
                                        if let Some(src) = source_name {
                                            if !src.is_empty() {
                                                tip.push_str(&format!("\n订阅源: {src}"));
                                            }
                                        }
                                        if let Some(ms) = node.latency_ms {
                                            tip.push_str(&format!("\n延迟: {ms} ms"));
                                        }
                                        if is_active {
                                            tip.push_str("\n当前活动出口（右键管理）");
                                        } else if group.name != "全部" && group.name != "all" && group.name != "PROXY" {
                                            tip.push_str(&format!(
                                                "\n双击或右键设为「{}」活动出口",
                                                group.name
                                            ));
                                        } else {
                                            tip.push_str("\n双击或右键设为活动节点");
                                        }

                                        let resp = crate::gui::widgets::node_card::compact_node_card(
                                            column_ui,
                                            node,
                                            source_name,
                                            is_active,
                                            is_focused,
                                            is_switching,
                                        )
                                        .on_hover_text(tip);

                                        let clicked = resp.clicked();
                                        let double_clicked = resp.double_clicked();
                                        let node_id = node.id.clone();
                                        let node_name = node.name.clone();
                                        let node_server = node.server.clone();
                                        let node_port = node.port;

                                        resp.context_menu(|ui| {
                                            if !is_active {
                                                let label = if group.name != "全部" && group.name != "all" && group.name != "PROXY" {
                                                    format!("🚀 设为「{}」活动出口", group.name)
                                                } else {
                                                    "🚀 设为活动节点".to_string()
                                                };
                                                if ui.button(label).clicked() {
                                                    clicked_node = Some(node.clone());
                                                    force_manual = true;
                                                    ui.close();
                                                }
                                            } else {
                                                ui.label(RichText::new("✓ 当前活动出口").small().color(theme::accent_strong()));
                                            }
                                            ui.separator();
                                            if ui.button("ℹ️ 查看详情").clicked() {
                                                menu_action = Some(NodeCardAction::ShowDetail(node_id.clone()));
                                                ui.close();
                                            }
                                            if ui
                                                .add_enabled(!is_busy, egui::Button::new("⚡ 测速节点"))
                                                .clicked()
                                            {
                                                menu_action = Some(NodeCardAction::Speedtest(node_id.clone()));
                                                ui.close();
                                            }
                                            if ui
                                                .add_enabled(!is_busy, egui::Button::new("📥 下载测速"))
                                                .clicked()
                                            {
                                                menu_action = Some(NodeCardAction::SpeedtestDownload(node_id.clone()));
                                                ui.close();
                                            }
                                            if ui.button("🛡️ IP 检测").clicked() {
                                                menu_action = Some(NodeCardAction::CheckIpRisk(node_id.clone()));
                                                ui.close();
                                            }
                                            if ui.button("🧭 路由追踪").clicked() {
                                                menu_action = Some(NodeCardAction::RouteTrace(node_id.clone()));
                                                ui.close();
                                            }
                                            ui.separator();
                                            if ui.button("📋 复制节点名称").clicked() {
                                                copied_text = Some((node_name.clone(), format!("已复制节点名称: {node_name}")));
                                                ui.close();
                                            }
                                            if ui.button("📋 复制节点地址").clicked() {
                                                let addr = format!("{node_server}:{node_port}");
                                                copied_text = Some((addr.clone(), format!("已复制节点地址: {addr}")));
                                                ui.close();
                                            }
                                            if !manual_mode && !is_active {
                                                ui.separator();
                                                if ui.button("🔒 锁定为出口（切换为手动指定）").clicked() {
                                                    clicked_node = Some(node.clone());
                                                    force_manual = true;
                                                    ui.close();
                                                }
                                            }
                                        });

                                        if menu_action.is_none() {
                                            if double_clicked {
                                                self.focused_node_id = Some(node_id.clone());
                                                clicked_node = Some(node.clone());
                                                force_manual = true;
                                            } else if clicked {
                                                self.focused_node_id = Some(node_id.clone());
                                                if !manual_mode {
                                                    clicked_auto = true;
                                                }
                                            }
                                        }
                                    }
                                });
                            });
                            ui.add_space(4.0);
                        }

                            if let Some(node) = clicked_node {
                                self.focused_node_id = Some(node.id.clone());
                                pending_pick = Some((node, force_manual));
                            } else if clicked_auto {
                                self.status = "当前为自动调度，点选「手动指定」或右键卡片直接选定出口".into();
                            }

                            if let Some(action) = menu_action {
                                self.handle_node_card_action(action);
                            }

                            if let Some((text, msg)) = copied_text {
                                ctx.copy_text(text);
                                self.status = msg;
                            }

                            if !group.members.is_empty() && !is_selector {
                                ui.add_space(6.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(16.0);
                                    ui.label(
                                        RichText::new(
                                            "该组由内核自动调度（url-test），手动切换可能被自动覆盖",
                                        )
                                        .size(9.5)
                                        .color(theme::muted()),
                                    );
                                });
                            }
                            ui.add_space(12.0);
                        });   // ScrollArea::show
                    });       // ui.vertical
                });           // allocate_new_ui
            }); // Area::show

        if close {
            self.group_drawer = None;
        }
        if let Some((node, force_manual)) = pending_pick {
            self.handle_group_drawer_node_pick(&group, &node, proxy_up, force_manual);
        }
    }

    /// 处理策略组抽屉内双击/右键选定节点的真实切换路径，避免无内核支撑时伪造“已切换”提示。
    pub(crate) fn handle_group_drawer_node_pick(
        &mut self,
        group: &crate::gui::types::KernelGroup,
        node: &crate::models::NodeSummary,
        proxy_up: bool,
        force_manual: bool,
    ) {
        self.focused_node_id = Some(node.id.clone());
        let is_universal = group.name == "全部"
            || group.name == "all"
            || super::groups::is_universal_proxy_group(&group.name);
        let can_hot_select_member = self.kernel_groups.iter().any(|g| {
            g.name == group.name
                && matches!(g.kind.to_ascii_lowercase().as_str(), "select" | "selector")
                && !g.members.is_empty()
                && g.members.iter().any(|m| m == &node.name)
        });
        let is_selector_group = matches!(
            group.kind.to_ascii_lowercase().as_str(),
            "select" | "selector"
        );

        if !proxy_up {
            if is_universal {
                if force_manual {
                    self.group_scheduling
                        .insert(group.name.clone(), "手动指定".to_string());
                    if self.proxy_config.url_test {
                        self.proxy_config.url_test = false;
                        self.save_proxy_config_quiet();
                    }
                }
                self.set_start_node(node);
                if group.name != "全部"
                    && group.name != "all"
                    && is_selector_group
                    && group.members.contains(&node.name)
                {
                    self.pending_group_pick = Some((group.name.clone(), node.name.clone()));
                }
                self.status = "已选择节点，启动内核将使用该节点".into();
            } else if is_selector_group && group.members.contains(&node.name) {
                if force_manual {
                    self.group_scheduling
                        .insert(group.name.clone(), "手动指定".to_string());
                }
                self.pending_group_pick = Some((group.name.clone(), node.name.clone()));
                self.status = format!(
                    "已预设「{}」出口为 {}，启动内核后生效",
                    group.name, node.name
                );
            } else {
                self.status = format!(
                    "「{}」当前不支持预设该节点（仅手动选择组内的已知成员可预设）",
                    group.name
                );
            }
            return;
        }

        let name_is_unique = self.is_node_name_unique(&node.name);
        if can_hot_select_member
            && (group.name != "PROXY"
                || (name_is_unique && !(force_manual && self.proxy_config.url_test)))
        {
            if force_manual {
                self.group_scheduling
                    .insert(group.name.clone(), "手动指定".to_string());
            }
            if is_universal {
                self.set_start_node(node);
            }
            if !self.select_kernel_member(group.name.clone(), node.name.clone()) {
                self.status = format!("「{}」无法切换至「{}」", group.name, node.name);
            }
        } else if is_universal {
            if force_manual {
                self.group_scheduling
                    .insert(group.name.clone(), "手动指定".to_string());
            }
            self.switch_proxy_node(node.id.clone(), node.name.clone(), "调度抽屉切换");
        } else if self.kernel_groups.iter().any(|g| {
            g.name == group.name
                && !matches!(g.kind.to_ascii_lowercase().as_str(), "select" | "selector")
        }) {
            self.status = format!(
                "「{}」为内核自动调度组，不支持直接指定成员；请前往「PROXY / 全部」切换主出口",
                group.name
            );
        } else {
            self.status = format!(
                "「{}」当前未包含节点「{}」，无法切换",
                group.name, node.name
            );
        }
    }

    /// 仪表盘多功能控制台抽屉（右侧滑出）
    /// 支持：网络设置(DNS/TUN)、运行日志、分流规则、内核管理、分流策略组、活跃连接
    pub(crate) fn render_dashboard_drawer(&mut self, ctx: &egui::Context) {
        let Some(drawer) = self.dashboard_drawer else {
            return;
        };

        let ctx = ctx.clone();
        let is_minimized = ctx.input(|i| i.viewport().minimized).unwrap_or(false);
        let screen = ctx.viewport_rect();
        if is_minimized || screen.width() < 80.0 || screen.height() < 80.0 {
            return;
        }
        // 抽屉宽度根据内容自适应：优雅贴边，宽度适中不遮挡大屏
        let width = match drawer {
            DashboardDrawer::Connections => (screen.width() * 0.72).clamp(760.0, 1400.0),
            DashboardDrawer::Traffic => (screen.width() * 0.58).clamp(620.0, 960.0),
            DashboardDrawer::Rules => (screen.width() * 0.72).clamp(680.0, 1400.0),
            DashboardDrawer::Groups => (screen.width() * 0.70).clamp(580.0, 1400.0),
            DashboardDrawer::Logs => (screen.width() * 0.50).clamp(500.0, 800.0),
            DashboardDrawer::Network => (screen.width() * 0.50).clamp(540.0, 780.0),
            DashboardDrawer::PortMappings => (screen.width() * 0.60).clamp(600.0, 1040.0),
            DashboardDrawer::Kernels => (screen.width() * 0.52).clamp(520.0, 780.0),
        }
        .min((screen.width() - 40.0).max(280.0));

        let mut close = false;

        // 监听 Escape 键快速关闭抽屉（若当前有顶层弹窗打开，优先让给弹窗处理关闭）
        if self.quick_rule_modal.is_none()
            && !self.is_rule_add_modal_open(&ctx)
            && !self.show_rule_import
            && ctx.input(|i| i.key_pressed(egui::Key::Escape))
        {
            close = true;
        }

        let title_bar_h = crate::gui::window::TITLE_BAR_H;
        let status_top_y = if self.status_bar_top_y > 100.0 {
            self.status_bar_top_y
        } else {
            screen.height() - self.status_bar_height.max(30.0)
        };
        // 抽屉和遮罩底边严格在状态栏上方（留 2px 绝对安全间距，彻底杜绝遮盖状态栏）
        let safe_max_y = status_top_y - 2.0;
        let backdrop_rect = egui::Rect::from_min_max(
            egui::pos2(0.0, title_bar_h),
            egui::pos2(screen.width(), safe_max_y),
        );

        // 半透明背景遮罩（仅覆盖标题栏与状态栏之间的内容区，不遮挡主窗口标题栏拖拽与状态栏控制按钮）
        egui::Area::new(egui::Id::new("dashboard_drawer_backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(backdrop_rect.min)
            .show(&ctx, |ui| {
                ui.set_width(backdrop_rect.width());
                ui.set_height(backdrop_rect.height());
                ui.painter()
                    .rect_filled(backdrop_rect, 0.0, Color32::from_black_alpha(85));
                let resp = ui.interact(
                    backdrop_rect,
                    egui::Id::new("dashboard_drawer_backdrop_click"),
                    Sense::click(),
                );
                if resp.clicked() {
                    close = true;
                }
            });

        let panel_fill = if theme::is_light() {
            Color32::WHITE
        } else {
            theme::panel()
        };

        let (title, subtitle) = match drawer {
            DashboardDrawer::Network => ("网络设置", "DNS 协议与 TUN 虚拟网卡配置"),
            DashboardDrawer::PortMappings => {
                ("活动节点列表", "一节点一端口独立转发 · 外部程序直连入口")
            }
            DashboardDrawer::Logs => ("运行日志", "内核进程与代理网络运行日志"),
            DashboardDrawer::Rules => ("分流规则", "规则命中统计与自定义路由策略"),
            DashboardDrawer::Kernels => ("内核管理", "代理内核版本、偏好与运行状态"),
            DashboardDrawer::Groups => ("分流策略组", "策略组节点分流与调度配置"),
            DashboardDrawer::Connections => (
                "网络连接与 DNS 审计",
                "分流流向监控 · 活动连接跟踪 · 进程带宽矩阵 · 内核实时 DNS 解析记录",
            ),
            DashboardDrawer::Traffic => (
                "流量统计排行",
                "节点 · 域名 · 软件进程三维度排行 · 实时速率 · 累计上行与下行",
            ),
        };

        // 抽屉本体：右侧原生浮层（严格在标题栏与状态栏之间的内容区，紧贴窗口最右侧，严禁右侧留白）
        let drawer_rect = egui::Rect::from_min_max(
            egui::pos2(screen.width() - width, title_bar_h),
            egui::pos2(screen.width(), safe_max_y),
        );

        egui::Area::new(egui::Id::new("dashboard_drawer_panel"))
            .order(egui::Order::Foreground)
            .fixed_pos(drawer_rect.min)
            .show(&ctx, |ui| {
                ui.set_clip_rect(drawer_rect);

                // 拦截抽屉本体所有点击与拖拽，防止事件穿透至底层卡片
                let _ = ui.interact(
                    drawer_rect,
                    ui.id()
                        .with(("drawer_panel_interact", format!("{:?}", drawer))),
                    Sense::click_and_drag(),
                );

                // 绘制抽屉底色与左侧描边
                ui.painter()
                    .rect_filled(drawer_rect, CornerRadius::ZERO, panel_fill);
                ui.painter().line_segment(
                    [drawer_rect.left_top(), drawer_rect.left_bottom()],
                    Stroke::new(1.0_f32, apple_stroke()),
                );

                // 抽屉头部栏（高度 56px：标题 21px + 间距 2px + 副标题 14px + 上下余量。
                // 48px 时副标题下缘顶到分割线，视觉上像被线盖住）
                let header_h = 56.0_f32;
                let header_rect = egui::Rect::from_min_max(
                    drawer_rect.min,
                    egui::pos2(drawer_rect.right(), drawer_rect.min.y + header_h),
                );

                // 关闭按钮：严格钉在抽屉最右上角（距右边框 16px，垂直居中）
                let btn_size = 28.0_f32;
                let btn_rect = egui::Rect::from_min_size(
                    egui::pos2(
                        drawer_rect.right() - 16.0 - btn_size,
                        drawer_rect.min.y + (header_h - btn_size) * 0.5,
                    ),
                    Vec2::splat(btn_size),
                );

                // 头部剩余区域支持拖拽主窗口
                let drag_rect = egui::Rect::from_min_max(
                    drawer_rect.min,
                    egui::pos2(btn_rect.min.x - 8.0, header_rect.max.y),
                );
                let drag_resp = ui.interact(
                    drag_rect,
                    ui.id()
                        .with(("drawer_header_drag", format!("{:?}", drawer))),
                    Sense::drag(),
                );
                if drag_resp.drag_started() {
                    ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }

                // 左侧标题与副标题（距左边框 18px）
                let title_rect = egui::Rect::from_min_max(
                    egui::pos2(drawer_rect.left() + 18.0, drawer_rect.min.y + 7.0),
                    egui::pos2(btn_rect.min.x - 12.0, header_rect.max.y - 3.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(title_rect), |ui| {
                    ui.vertical(|ui| {
                        // 标题与副标题收紧行距：48→56 后本就放得下，再收 1px 求稳
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new(title)
                                .size(theme::TEXT_SECTION)
                                .strong()
                                .color(theme::text_primary()),
                        );
                        ui.label(
                            RichText::new(subtitle)
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                    });
                });

                // 右上角关闭按钮绘制与交互
                let btn_resp = ui.interact(
                    btn_rect,
                    ui.id().with(("drawer_close_btn", format!("{:?}", drawer))),
                    Sense::click(),
                );
                if btn_resp.hovered() {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                let bp = ui.painter().clone();
                let bg_col = if btn_resp.hovered() {
                    theme::panel_hover()
                } else {
                    apple_sub_bg()
                };
                bp.circle_filled(btn_rect.center(), 14.0, bg_col);
                let x_color = if btn_resp.hovered() {
                    theme::text_primary()
                } else {
                    theme::text_secondary()
                };
                let s = 5.0_f32;
                let c = btn_rect.center();
                for (a, b) in [
                    (egui::pos2(c.x - s, c.y - s), egui::pos2(c.x + s, c.y + s)),
                    (egui::pos2(c.x + s, c.y - s), egui::pos2(c.x - s, c.y + s)),
                ] {
                    bp.line_segment([a, b], Stroke::new(1.8_f32, x_color));
                }
                if btn_resp.hovered() {
                    bp.circle_stroke(c, 14.0, Stroke::new(1.0_f32, apple_stroke()));
                }
                if btn_resp.clicked() {
                    close = true;
                }

                // 细微满宽分割线
                let sep_y = header_rect.max.y;
                ui.painter().line_segment(
                    [
                        egui::pos2(drawer_rect.left(), sep_y),
                        egui::pos2(drawer_rect.right(), sep_y),
                    ],
                    Stroke::new(1.0_f32, apple_stroke()),
                );

                // 内容区严格铺满剩余内容区域（两侧留 16px 舒适边距，上下留白匀称）
                let body_top = sep_y + 8.0;
                let body_rect = egui::Rect::from_min_max(
                    egui::pos2(drawer_rect.left() + 16.0, body_top),
                    egui::pos2(drawer_rect.right() - 16.0, safe_max_y - 6.0),
                );
                ui.scope_builder(egui::UiBuilder::new().max_rect(body_rect), |ui| {
                    ui.set_clip_rect(body_rect);
                    ui.set_width(body_rect.width());
                    ui.set_height(body_rect.height());
                    match drawer {
                        DashboardDrawer::Network => self.ui_proxy_network(ui),
                        DashboardDrawer::PortMappings => self.ui_proxy_port_mappings(ui),
                        DashboardDrawer::Logs => self.ui_proxy_logs(ui),
                        DashboardDrawer::Rules => self.ui_proxy_rules(ui),
                        DashboardDrawer::Kernels => self.ui_proxy_kernels(ui),
                        DashboardDrawer::Groups => self.ui_proxy_groups(ui),
                        DashboardDrawer::Connections => self.ui_proxy_connections(ui),
                        DashboardDrawer::Traffic => self.ui_proxy_node_traffic(ui),
                    }
                });
            });

        if close {
            self.dashboard_drawer = None;
        }
    }

    /// 状态大卡：出口 IP / 节点大字 + 国旗标识 + 标签药丸 + 三列元信息 + 86px 拟物大圆启停按钮。
    // 纯 UI 绘制辅助：状态标志组合来自多个运行时字段，打包会掩盖调用处的真实来源。
    #[allow(clippy::too_many_arguments)]
    fn dash_status_card(
        &mut self,
        ui: &mut Ui,
        w: f32,
        h: f32,
        selected_node: &Option<crate::models::NodeSummary>,
        is_running: bool,
        is_starting: bool,
        prepared: bool,
        is_compact: bool,
    ) {
        // 外框矩形精确绘制（与速率卡同构，外框高严格 = h + 边距，不受内容影响）
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 40.0, h + 20.0));
        dash_card_at(ui, outer);
        // 画框不推进 cursor：显式把光标拨到卡右侧，行内下一元素从这继续
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(20.0, 10.0));
        // 在收缩 clip_rect 到 inner 之前拿到外卡区域的 painter，避免大按钮外圈光晕在 inner.right() 被一刀切半
        let card_bg_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(outer));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                // 行距归零：区块间距全部由下面的 add_space 显式控制（否则 egui 默认
                // 行距会叠在估算之外，把最后一行顶出卡片被裁掉）。
                ui.spacing_mut().item_spacing.y = 0.0;
                // 上下只各留一小条边距，剩余空间摊给区块间距让内容撑满卡片：
                // 原先按内容估高垂直居中，大卡上下各空 ~35px，内容挤在正中间。
                ui.add_space(6.0);

                // 顶部状态行
                let (state_text, state_color, dot_color) = if self.proxy_status.state == ProxyState::Degraded {
                    ("降级运行", theme::warning(), apple_amber_dot())
                } else if is_running {
                    ("已连接", theme::text_primary(), apple_green_dot())
                } else if is_starting {
                    ("启动中", theme::warning(), apple_amber_dot())
                } else if prepared {
                    ("准备中", theme::accent(), apple_blue())
                } else {
                    ("已停止", theme::muted(), theme::muted())
                };

                ui.horizontal(|ui| {
                    let dot_r = 3.0_f32;
                    let (d_rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                    ui.painter().circle_filled(d_rect.center(), dot_r, dot_color);
                    let status_lbl_resp = ui.add(
                        egui::Label::new(
                            RichText::new(state_text)
                                .size(theme::TEXT_BODY)
                                .strong()
                                .color(state_color),
                        )
                        .sense(Sense::click()),
                    )
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("点击查看运行日志（右侧滑出抽屉）");
                    if status_lbl_resp.clicked() {
                        self.open_logs_drawer();
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 卡片右上角活跃连接入口：点击滑出网络连接与 DNS 审计抽屉
                        let (conn_rect, conn_resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                        let conn_color = if conn_resp.hovered() { theme::accent() } else { theme::text_secondary() };
                        draw_icon(ui.painter(), conn_rect.shrink(1.0), Icon::Plug, conn_color);
                        let conn_count = self.active_connections.len();
                        let conn_tip = if conn_count == 0 {
                            "活跃连接：网络连接与 DNS 审计（当前暂无活跃连接）".to_string()
                        } else {
                            format!("活跃连接：{conn_count} 条实时连接与 DNS 审计（点击滑出抽屉）")
                        };
                        let conn_resp = conn_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(conn_tip);
                        if conn_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Connections);
                        }

                        // 卡片右上角内核管理入口：点击滑出内核管理抽屉
                        ui.add_space(8.0);
                        let (kx_rect, kx_resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                        let kx_color = if kx_resp.hovered() { theme::accent() } else { theme::text_secondary() };
                        draw_icon(ui.painter(), kx_rect.shrink(1.0), Icon::Cpu, kx_color);
                        let kx_pref = self.proxy_config.kernel_preference;
                        let kx_pref_label = match kx_pref {
                            KernelPreference::Auto => "自动选择",
                            KernelPreference::Mihomo => "Mihomo",
                            KernelPreference::SingBox => "Sing-box",
                            KernelPreference::Xray => "Xray",
                            KernelPreference::Meow => "Meow",
                            KernelPreference::VpCore => "VP-Core",
                        };
                        let kx_tooltip = if is_running {
                            if let Some(active) = self.proxy_status.kernel {
                                if kx_pref != KernelPreference::Auto && kx_pref.kernel() != Some(active) {
                                    let fallback_reason = if kx_pref == KernelPreference::Meow {
                                        if cfg!(windows) && self.proxy_config.mode.has_tun() {
                                            "Windows TUN 模式（Meow 存在虚拟网卡环路缺陷）"
                                        } else {
                                            "Meow 尚未安装、暂不支持当前传输特性（如 ECH/gRPC/XHTTP）或启动校验失败"
                                        }
                                    } else {
                                        "当前节点协议或模式限制（如 TUN / 不兼容传输层）"
                                    };
                                    format!(
                                        "内核管理（点击打开）\n内核偏好: {kx_pref_label}\n实际运行: {}\n回退原因: {fallback_reason}",
                                        active.display_name()
                                    )
                                } else {
                                    format!("内核管理（点击打开）\n当前内核: {}", active.display_name())
                                }
                            } else {
                                format!("内核管理：版本、偏好与运行状态（当前偏好: {kx_pref_label}）")
                            }
                        } else {
                            format!("内核管理：版本、偏好与运行状态（当前偏好: {kx_pref_label}）")
                        };
                        let kx_resp = kx_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(kx_tooltip);
                        if kx_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Kernels);
                        }

                        // 卡片右上角网络设置入口：点击滑出网络设置抽屉（DNS/TUN）
                        ui.add_space(8.0);
                        let (net_rect, net_resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                        let net_color = if net_resp.hovered() { theme::accent() } else { theme::text_secondary() };
                        draw_icon(ui.painter(), net_rect.shrink(1.0), Icon::Globe, net_color);
                        let net_resp = net_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("网络设置：DNS 协议与 TUN 虚拟网卡配置");
                        if net_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Network);
                        }

                        // 卡片右上角测速入口：点击弹出测速面板
                        ui.add_space(8.0);
                        let (st_rect, st_resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                        let st_color = if st_resp.hovered() { theme::accent() } else { theme::text_secondary() };
                        draw_icon(ui.painter(), st_rect.shrink(1.0), Icon::Lightning, st_color);
                        let st_resp = st_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("节点测速：测速弹框与测速设置");
                        if st_resp.clicked() {
                            self.show_speedtest_dialog = true;
                        }

                        // 卡片右上角路由链路入口（位于测速图标左侧）：点击打开当前选中节点的路由链路追踪
                        ui.add_space(8.0);
                        let (rt_rect, rt_resp) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::click());
                        let rt_color = if rt_resp.hovered() { theme::accent() } else { theme::text_secondary() };
                        draw_icon(ui.painter(), rt_rect.shrink(1.0), Icon::Radar, rt_color);
                        let trace_target_node = selected_node
                            .as_ref()
                            .map(|n| (n.id.clone(), n.name.clone()))
                            .or_else(|| {
                                self.proxy_status
                                    .node_id
                                    .clone()
                                    .or_else(|| self.selected_proxy_node_id.clone())
                                    .map(|id| {
                                        (
                                            id,
                                            self.selected_proxy_node_name.clone().unwrap_or_default(),
                                        )
                                    })
                            });
                        let rt_tip = match &trace_target_node {
                            Some((_, name)) if !name.trim().is_empty() => {
                                format!("路由链路：追踪「{name}」的分流规则与 DNS 解析路径")
                            }
                            _ => "路由链路：查看当前分流规则与 DNS 解析路径".to_string(),
                        };
                        if rt_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(rt_tip)
                            .clicked()
                        {
                            let id = trace_target_node.map(|(id, _)| id).unwrap_or_default();
                            self.open_route_trace_dialog(&id);
                        }
                    });
                });

                ui.add_space(6.0);

                // 主体两栏：左侧原节点 IP 画像与信息，右侧启停大按钮
                let btn_diameter = if is_compact { 50.0_f32 } else { 58.0_f32 };
                let left_w = (w - btn_diameter - 36.0).max(180.0);
                let (node_ip, node_dc, node_org, node_country, node_checking, node_failed) = {
                    let view = self.node_risk_view(selected_node.as_ref().map(|n| n.id.as_str()));
                    (
                        view.risk.map(|r| r.ip.clone()),
                        view.risk.map(|r| r.datacenter),
                        view.risk.map(|r| r.org.clone()),
                        view.risk.map(|r| r.country.clone()),
                        view.checking,
                        view.failed,
                    )
                };

                // 主行可用高度在进入 horizontal 前量好：horizontal 里的子 vertical 只拿得到
                // 内容自身的高度（available_height 会是 0），必须显式 allocate 才有得可分。
                let avail_h = ui.available_height();
                let flag_h = if is_compact { 34.0 } else { 36.0 };
                let pills_h = 28.0_f32;
                let meta_h = if is_compact { 44.0 } else { 46.0 };
                let content_slack = (avail_h - flag_h - pills_h - meta_h).max(0.0);
                // 空余高度的 40% 给两处区块间距（上限 48px），其余对半当上下留白：
                // 内容撑满卡片，上下只剩对称的一小条。
                let slack_gap = (content_slack * 0.4).clamp(6.0, 48.0);
                let pad_rest = ((content_slack - slack_gap * 2.0) * 0.5).clamp(0.0, 14.0);

                ui.horizontal(|ui| {
                    ui.allocate_ui(egui::vec2(left_w, avail_h), |ui| {
                    ui.vertical(|ui| {
                        ui.set_min_width(left_w);
                        ui.set_max_width(left_w);
                        ui.add_space(pad_rest);

                        // 国旗方块 + 大字 IP / 节点名
                        ui.horizontal(|ui| {
                            let flag_size = if is_compact { 28.0 } else { 30.0 };
                            let (flag_rect, _) = ui.allocate_exact_size(Vec2::splat(flag_size), Sense::hover());
                            let painter = ui.painter();
                            painter.rect_filled(flag_rect, CornerRadius::same(9), apple_sub_bg());
                            painter.rect_stroke(flag_rect, CornerRadius::same(9), Stroke::new(1.0_f32, apple_stroke()), egui::StrokeKind::Inside);

                            let country_code = selected_node
                                .as_ref()
                                .and_then(|n| n.country.clone())
                                .filter(|country| !country.trim().is_empty())
                                .or_else(|| node_country.filter(|country| !country.trim().is_empty()))
                                .unwrap_or_else(|| "—".into());
                            let galley = painter.layout_no_wrap(
                                country_code,
                                egui::FontId::proportional(if is_compact { 12.0 } else { 14.0 }),
                                theme::text_primary(),
                            );
                            let pos = egui::pos2(
                                flag_rect.center().x - galley.rect.width() / 2.0,
                                flag_rect.center().y - galley.rect.height() / 2.0,
                            );
                            painter.galley(pos, galley, theme::text_primary());

                            // 区域国旗方块与 IP / 节点名称之间留出间距
                            ui.add_space(8.0);

                            // 国家标签右侧展示当前节点名称（限定宽度与单行省略，悬停展示完整节点名与服务器信息），未选节点显示未连接
                            let raw_title = dash_status_card_title(
                                selected_node.as_ref(),
                                self.selected_proxy_node_name.as_deref(),
                                node_ip.as_deref(),
                            );
                            let title_size = if is_compact {
                                theme::TEXT_PAGE_TITLE
                            } else {
                                theme::TEXT_HERO
                            };
                            let max_title_w = (ui.available_width() - 4.0).clamp(60.0, 280.0);
                            let shown_title = crate::gui::widgets::ellipsize(
                                ui,
                                &raw_title,
                                max_title_w,
                                egui::FontId::proportional(title_size),
                            );
                            let title_label = ui.add(
                                egui::Label::new(
                                    RichText::new(&shown_title)
                                        .strong()
                                        .size(title_size)
                                        .color(theme::text_primary()),
                                )
                                .truncate(),
                            );
                            if let Some(node) = selected_node {
                                let mut tip = format!(
                                    "节点: {}\n节点服务器: {}:{}",
                                    node.name, node.server, node.port
                                );
                                if let Some(ip) = node_ip.as_deref().filter(|ip| *ip != node.server) {
                                    tip.push_str(&format!("\n解析 IP: {ip}"));
                                }
                                title_label.on_hover_text(tip);
                            } else if shown_title != raw_title {
                                title_label.on_hover_text(raw_title);
                            }
                        });

                        // 两处区块间距吃掉大半空余，让 国旗行 / 药丸行 / 元信息行 撑满整张卡
                        ui.add_space(slack_gap);

                        // 标签药丸行：IP 类型 / 质量（按实测延迟分档）/ IP 协议版本
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 9.0;
                            let tag_dc = if let Some(dc) = node_dc {
                                if dc { "机房" } else { "住宅" }
                            } else if node_failed {
                                "查失败"
                            } else if node_checking {
                                "检测中"
                            } else {
                                "未检测"
                            };
                            let dc_resp = dash_pill(ui, tag_dc, apple_sub_bg(), theme::text_secondary());
                            // 点击 IP 类型标签（机房/住宅）：打开 IP 检测弹框
                            if dc_resp.clicked() {
                                self.check_ip_risk();
                            }
                            dc_resp.on_hover_text("点击检测 IP 归属与风控");

                            let latency = selected_node.as_ref().and_then(|n| n.latency_ms);
                            let (tag_q, q_bg, q_fg) = match latency {
                                Some(ms) if ms <= 300 => ("质度优", theme::success_bg(), theme::success()),
                                Some(ms) if ms <= 800 => ("质度良", apple_sub_bg(), theme::text_secondary()),
                                Some(_) => ("质度差", apple_sub_bg(), theme::danger().gamma_multiply(0.85)),
                                None => ("未测速", apple_sub_bg(), theme::muted()),
                            };
                            let q_resp = dash_pill(ui, tag_q, q_bg, q_fg);
                            // 点击质量标签：只测当前节点延迟（不弹 IP 检测）
                            if q_resp.clicked() {
                                if let Some(id) = self.selected_proxy_node_id.clone() {
                                    self.speedtest_one(id);
                                    self.status = "正在测速当前节点…".into();
                                } else {
                                    self.status = "请先选择代理节点".into();
                                }
                            }
                            q_resp.on_hover_text("点击测速当前节点延迟");

                            let ip_text = node_ip
                                .clone()
                                .or_else(|| selected_node.as_ref().map(|n| n.server.clone()))
                                .unwrap_or_default();
                            let tag_v = if ip_text.contains(':') {
                                "IPv6"
                            } else if ip_text.is_empty() {
                                "—"
                            } else {
                                "IPv4"
                            };
                            dash_pill(ui, tag_v, apple_sub_bg(), theme::text_secondary());
                        });

                        ui.add_space(slack_gap);

                        // 三列元信息 [运行时长] [组织] [协议]
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = if is_compact { 16.0 } else { 22.0 };

                            // 1. 运行时长
                            let uptime_str = self.uptime_label();
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("运行时长")
                                        .size(theme::TEXT_MICRO)
                                        .color(theme::muted()),
                                );
                                ui.label(
                                    RichText::new(uptime_str)
                                        .size(theme::TEXT_BODY)
                                        .strong()
                                        .color(theme::text_primary()),
                                );
                            });

                            // 2. 组织
                            let org_str = node_org.as_deref()
                                .map(str::trim)
                                .filter(|org| !org.is_empty())
                                .unwrap_or("未知");
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("组织")
                                        .size(theme::TEXT_MICRO)
                                        .color(theme::muted()),
                                );
                                ui.add_sized(
                                    [if is_compact { 62.0 } else { 80.0 }, 16.0],
                                    egui::Label::new(
                                        RichText::new(org_str)
                                            .size(theme::TEXT_BODY)
                                            .strong()
                                            .color(theme::text_primary()),
                                    )
                                    .truncate(),
                                );
                            });

                            // 3. 协议
                            let proto_str = selected_node.as_ref()
                                .map(|node| node.protocol.trim())
                                .filter(|protocol| !protocol.is_empty())
                                .map(str::to_uppercase)
                                .unwrap_or_else(|| "—".into());
                            ui.vertical(|ui| {
                                ui.label(
                                    RichText::new("协议")
                                        .size(theme::TEXT_MICRO)
                                        .color(theme::muted()),
                                );
                                ui.label(
                                    RichText::new(proto_str)
                                        .size(theme::TEXT_BODY)
                                        .strong()
                                        .color(theme::text_primary()),
                                );
                            });
                        });
                    });
                    });

                    // ---- 右侧：86px 拟物启停大按钮 ----
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add_space(6.0);
                        let can_start = !self.proxy_busy
                            && !is_starting
                            && (self.selected_proxy_node_id.is_some()
                                || self.focused_node_id.is_some()
                                || !self.nodes.is_empty()
                                || !self.proxy_nodes.is_empty());

                        let (rect, resp) = ui.allocate_exact_size(Vec2::splat(btn_diameter), Sense::click());
                        let center = rect.center();
                        let radius = btn_diameter / 2.0;
                        let painter = ui.painter();

                        // 启停大按钮统一走单一主强调色（避免大红圆形撕裂冷蓝主题）；外卡空间画双层柔光晕，不被 inner 裁半
                        let btn_color = if is_running && resp.hovered() {
                            theme::danger()
                        } else {
                            theme::accent()
                        };

                        let aura_alpha = if theme::is_light() { 0.045 } else { 0.065 };
                        card_bg_painter.circle_filled(
                            center,
                            radius * 2.05,
                            theme::accent().gamma_multiply(aura_alpha * 0.6),
                        );
                        card_bg_painter.circle_filled(
                            center,
                            radius * 1.5,
                            theme::accent().gamma_multiply(aura_alpha),
                        );
                        if resp.hovered() {
                            card_bg_painter.circle_filled(center, radius + 4.0, btn_color.gamma_multiply(0.22));
                        }
                        painter.circle_filled(center, radius, btn_color);

                        if is_running {
                            let sq_size = (btn_diameter * 0.28).max(14.0);
                            painter.rect_filled(
                                Rect::from_center_size(center, Vec2::splat(sq_size)),
                                CornerRadius::same(3),
                                Color32::WHITE,
                            );
                        } else {
                            let tri_h = (btn_diameter * 0.32).max(16.0);
                            let tri_w = tri_h * 0.9;
                            let p1 = egui::pos2(center.x - tri_w * 0.4, center.y - tri_h * 0.5);
                            let p2 = egui::pos2(center.x - tri_w * 0.4, center.y + tri_h * 0.5);
                            let p3 = egui::pos2(center.x + tri_w * 0.6, center.y);
                            painter.add(egui::Shape::convex_polygon(
                                vec![p1, p2, p3],
                                Color32::WHITE,
                                Stroke::NONE,
                            ));
                        }

                        let tooltip = if is_running {
                            "关闭内核"
                        } else if can_start {
                            "启动内核"
                        } else {
                            "节点列表为空，请先在订阅源拉取节点"
                        };
                        if resp.clicked() {
                            if is_running {
                                self.stop_proxy();
                            } else if can_start {
                                self.start_proxy();
                            } else {
                                self.status = tooltip.to_string();
                            }
                        }
                        resp.on_hover_text(tooltip);
                    });
                });
            });
        });
    }

    /// 实时流量合并卡：将下载与上传速率、峰值、累计总量与上下镜像渐变面积波形合为一张卡。
    fn dash_traffic_summary_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let down_series = history_series(&self.traffic_history, false, 60);
        let up_series = history_series(&self.traffic_history, true, 60);
        let peak_str = |series: &[f32]| -> String {
            let peak_kb = series.iter().copied().fold(0.0_f32, f32::max);
            let peak_bytes = (peak_kb * 1024.0) as u64;
            if peak_bytes > 0 {
                format!("峰值 {}", format_speed(peak_bytes))
            } else {
                "峰值 —".to_string()
            }
        };
        let down_peak = peak_str(&down_series);
        let up_peak = peak_str(&up_series);

        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 40.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);

        let inner = outer.shrink2(Vec2::new(20.0, 10.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.vertical(|ui| {
                // 顶部标题栏：标题居左，统计抽屉按钮钉在右上角
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("实时流量")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let stats_resp = dash_stats_icon_button(ui);
                        if stats_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Traffic);
                            self.traffic_stat_tab = crate::gui::types::TrafficStatTab::Node;
                            self.node_traffic_sort = crate::gui::types::NodeTrafficSort::Download;
                        }
                    });
                });
                ui.add_space(10.0);

                let render_dir_col = |ui: &mut Ui,
                                      col_rect: Rect,
                                      label: &str,
                                      color: Color32,
                                      rate: u64,
                                      total: u64,
                                      peak: &str| {
                    ui.scope_builder(egui::UiBuilder::new().max_rect(col_rect), |ui| {
                        ui.set_clip_rect(ui.clip_rect().intersect(col_rect));
                        ui.vertical(|ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                dash_dot(ui, color);
                                ui.label(
                                    RichText::new(label)
                                        .size(theme::TEXT_CAPTION)
                                        .color(theme::text_secondary()),
                                );
                            });
                            ui.add_space(5.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format_speed(rate))
                                        .strong()
                                        .size(theme::TEXT_PAGE_TITLE)
                                        .color(theme::text_primary()),
                                )
                                .truncate(),
                            );
                            ui.add_space(5.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("累计 {}", format_bytes(total)))
                                        .size(theme::TEXT_MICRO)
                                        .color(theme::muted()),
                                )
                                .truncate(),
                            );
                            ui.add_space(2.0);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(peak)
                                        .size(theme::TEXT_MICRO)
                                        .color(theme::muted()),
                                )
                                .truncate(),
                            );
                        });
                    });
                };

                let total_w = ui.available_width();
                let col_gap = 14.0_f32;
                let col_w = ((total_w - col_gap) * 0.5).max(50.0);
                let col_h = 74.0_f32;
                let cols_top = ui.cursor().min;
                let cols_outer = Rect::from_min_size(cols_top, Vec2::new(total_w, col_h));
                ui.advance_cursor_after_rect(cols_outer);
                let left_rect = Rect::from_min_size(cols_top, Vec2::new(col_w, col_h));
                let right_rect = Rect::from_min_size(
                    egui::pos2(cols_top.x + col_w + col_gap, cols_top.y),
                    Vec2::new(col_w, col_h),
                );
                render_dir_col(
                    ui,
                    left_rect,
                    "下载",
                    theme::accent(),
                    self.traffic_down_rate,
                    self.traffic_down_total,
                    &down_peak,
                );
                render_dir_col(
                    ui,
                    right_rect,
                    "上传",
                    theme::text_secondary(),
                    self.traffic_up_rate,
                    self.traffic_up_total,
                    &up_peak,
                );
                let sep_x = cols_top.x + col_w + col_gap * 0.5;
                ui.painter().vline(
                    sep_x,
                    (cols_top.y + 2.0)..=(cols_top.y + col_h - 4.0),
                    Stroke::new(1.0_f32, apple_stroke2()),
                );

                ui.add_space(10.0);
                let spark_h = (ui.available_height() - 2.0).max(28.0);
                let spark_w = ui.available_width();
                dash_dual_sparkline(
                    ui,
                    spark_w,
                    spark_h,
                    &down_series,
                    &up_series,
                    theme::accent(),
                    theme::text_secondary().gamma_multiply(0.75),
                );
            });
        });
    }

    /// 实时流量 Top 排行卡片：直接展示当前最耗流量的域名或软件进程，点击任意条目打开完整统计抽屉。
    fn dash_top_traffic_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 40.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);

        let inner = outer.shrink2(Vec2::new(20.0, 10.0));
        let (rows, active_conns, total_entries) = collect_top_traffic_rows(
            &self.domain_traffic_records,
            &self.process_traffic_records,
            self.dash_top_by_process,
            4,
        );
        let max_total = rows.iter().map(|r| r.total_bytes).max().unwrap_or(1).max(1);

        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.spacing_mut().item_spacing.y = 0.0;
            ui.vertical(|ui| {
                // 顶部标题栏：标题居左，域名/进程切换胶囊 + 右上角完整统计图标
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("流量排行")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let stats_resp = dash_stats_icon_button(ui);
                        if stats_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Traffic);
                            self.traffic_stat_tab = if self.dash_top_by_process {
                                crate::gui::types::TrafficStatTab::Process
                            } else {
                                crate::gui::types::TrafficStatTab::Domain
                            };
                        }
                        if dash_mini_filter_pill(ui, "进程", self.dash_top_by_process).clicked() {
                            self.dash_top_by_process = true;
                        }
                        if dash_mini_filter_pill(ui, "域名", !self.dash_top_by_process).clicked()
                        {
                            self.dash_top_by_process = false;
                        }
                    });
                });
                ui.add_space(8.0);

                let footer_h = 16.0_f32;
                let list_h = (ui.available_height() - footer_h - 4.0).max(40.0);
                if rows.is_empty() {
                    ui.allocate_ui(Vec2::new(ui.available_width(), list_h), |ui| {
                        ui.centered_and_justified(|ui| {
                            ui.label(
                                RichText::new(if self.dash_top_by_process {
                                    "暂无进程流量记录\n启动代理后显示进程 Top 排行"
                                } else {
                                    "暂无域名流量记录\n启动代理后显示域名 Top 排行"
                                })
                                .size(theme::TEXT_CAPTION)
                                .color(theme::muted()),
                            );
                        });
                    });
                } else {
                    let row_gap = 5.0_f32;
                    let row_h = ((list_h - row_gap * 3.0) / 4.0).clamp(28.0, 38.0);
                    let mut open_drawer = false;
                    for (idx, row) in rows.iter().enumerate() {
                        if idx > 0 {
                            ui.add_space(row_gap);
                        }
                        let (rect, resp) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), row_h),
                            Sense::click(),
                        );
                        let hovered = resp.hovered();
                        if hovered {
                            ui.painter().rect_filled(
                                rect.expand2(Vec2::new(4.0, 1.0)),
                                CornerRadius::same(7),
                                theme::panel_hover(),
                            );
                        }

                        let dot_color = if row.rate > 0 {
                            theme::accent()
                        } else if row.active_conns > 0 {
                            theme::accent().gamma_multiply(0.65)
                        } else {
                            theme::muted().gamma_multiply(0.45)
                        };
                        let painter = ui.painter();
                        let top_y = rect.top() + 8.0;
                        painter.circle_filled(egui::pos2(rect.left() + 4.0, top_y), 3.0, dot_color);

                        let val_text = if row.rate > 0 {
                            format!(
                                "{} · {}",
                                format_speed(row.rate),
                                format_bytes(row.total_bytes)
                            )
                        } else {
                            format_bytes(row.total_bytes)
                        };
                        let val_color = if row.rate > 0 {
                            theme::accent_strong()
                        } else {
                            theme::text_secondary()
                        };
                        let val_font = egui::FontId::proportional(theme::TEXT_MICRO);
                        let val_galley = painter.layout_no_wrap(val_text, val_font, val_color);
                        let val_w = val_galley.rect.width();

                        let name_x = rect.left() + 12.0;
                        let name_max_w = (rect.right() - name_x - val_w - 8.0).max(24.0);
                        let name_font = egui::FontId::proportional(theme::TEXT_CAPTION);
                        let name_txt =
                            svc_truncate(painter, &row.label, name_font.clone(), name_max_w);
                        let name_galley =
                            painter.layout_no_wrap(name_txt, name_font, theme::text_primary());
                        painter.galley(
                            egui::pos2(name_x, top_y - name_galley.rect.height() / 2.0),
                            name_galley,
                            theme::text_primary(),
                        );
                        painter.galley(
                            egui::pos2(
                                rect.right() - val_w,
                                top_y - val_galley.rect.height() / 2.0,
                            ),
                            val_galley,
                            val_color,
                        );

                        // 底部占比细进度条
                        let bar_rect = Rect::from_min_size(
                            egui::pos2(rect.left(), rect.bottom() - 7.0),
                            Vec2::new(rect.width(), 4.0),
                        );
                        painter.rect_filled(bar_rect, CornerRadius::same(2), apple_sub_bg());
                        let ratio = (row.total_bytes as f32 / max_total as f32).clamp(0.06, 1.0);
                        let fill_color = if row.rate > 0 || row.active_conns > 0 {
                            theme::accent()
                        } else {
                            theme::accent().gamma_multiply(0.45)
                        };
                        let fill_rect = Rect::from_min_size(
                            bar_rect.min,
                            Vec2::new((bar_rect.width() * ratio).max(4.0), bar_rect.height()),
                        );
                        painter.rect_filled(fill_rect, CornerRadius::same(2), fill_color);

                        let tip = format!(
                            "{}\n实时速率: {}\n累计流量: {} (↓ {} · ↑ {})\n活跃连接: {}",
                            row.label,
                            if row.rate > 0 {
                                format_speed(row.rate)
                            } else {
                                "0 B/s".into()
                            },
                            format_bytes(row.total_bytes),
                            format_bytes(row.download_bytes),
                            format_bytes(row.upload_bytes),
                            row.active_conns,
                        );
                        if resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text(tip)
                            .clicked()
                        {
                            open_drawer = true;
                        }
                    }
                    if open_drawer {
                        self.dashboard_drawer = Some(DashboardDrawer::Traffic);
                        self.traffic_stat_tab = if self.dash_top_by_process {
                            crate::gui::types::TrafficStatTab::Process
                        } else {
                            crate::gui::types::TrafficStatTab::Domain
                        };
                    }
                }

                ui.add_space(4.0);
                let kind_name = if self.dash_top_by_process {
                    "进程"
                } else {
                    "域名"
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "{active_conns} 活跃 · 共 {total_entries} {kind_name}"
                        ))
                        .size(theme::TEXT_MICRO)
                        .color(theme::muted()),
                    )
                    .truncate(),
                );
            });
        });
    }

    /// 仪表盘底部核心代理控制底栏：前 3 卡合占「服务状态+分流规则」总宽，后 2 卡合占「链式代理+策略组」总宽。
    fn render_bottom_proxy_bar(
        &mut self,
        ui: &mut Ui,
        total_w: f32,
        gap: f32,
        cols: usize,
        left_span: f32,
        right_start: f32,
    ) {
        let card_h = 44.0_f32;
        let terminal_on = self.proxy_config.terminal_proxy;
        let lan_on = self.proxy_config.allow_lan;
        let mode = self.proxy_config.mode;
        let _editable = self.proxy_status.config_editable() && !self.proxy_busy;
        let sys_on = mode.has_system();
        let tun_on = mode.has_tun();
        let sys_supported = crate::system_proxy::system_proxy_supported_on_this_platform();
        let running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );

        // 五个控制项定义
        #[derive(Clone, Copy)]
        enum ProxyItemKind {
            Terminal,
            Port,
            Lan,
            System,
            Tun,
        }

        let items: [(ProxyItemKind, Icon, Color32, &str, String); 5] = [
            (
                ProxyItemKind::Terminal,
                Icon::Terminal,
                if terminal_on {
                    theme::accent()
                } else {
                    theme::muted()
                },
                "终端代理",
                if terminal_on {
                    "环境变量已配置".into()
                } else {
                    "未配置环境".into()
                },
            ),
            (
                ProxyItemKind::Port,
                Icon::Globe,
                if running {
                    theme::accent()
                } else {
                    theme::muted()
                },
                "端口代理",
                "混合端口".into(),
            ),
            (
                ProxyItemKind::Lan,
                Icon::Radar,
                if lan_on {
                    theme::accent()
                } else {
                    theme::muted()
                },
                "局域网代理",
                if lan_on && !self.lan_ip.is_empty() {
                    format!("{} 监听", self.lan_ip)
                } else if lan_on {
                    "0.0.0.0 监听".into()
                } else {
                    "仅本机 127.0.0.1".into()
                },
            ),
            (
                ProxyItemKind::System,
                Icon::Shield,
                if sys_on {
                    theme::accent()
                } else {
                    theme::muted()
                },
                if sys_supported {
                    "系统代理"
                } else {
                    "本地端口"
                },
                "127.0.0.1".into(),
            ),
            (
                ProxyItemKind::Tun,
                Icon::Rocket,
                if tun_on {
                    theme::accent()
                } else {
                    theme::muted()
                },
                "TUN 模式",
                "虚拟网卡接管".into(),
            ),
        ];

        // 单卡渲染
        let mut render_item = |ui: &mut Ui, idx: usize, item_w: f32| {
            let (kind, icon, icon_col, title, sub) = &items[idx];
            let (icon, icon_col) = (*icon, *icon_col);
            match kind {
                ProxyItemKind::Terminal => {
                    dash_bottom_proxy_item(
                        ui,
                        item_w,
                        card_h,
                        icon,
                        icon_col,
                        title,
                        sub,
                        "为命令行终端设置代理环境变量（并同步 Git 代理），让 git、curl、pip 等命令也能走代理。",
                        None,
                        52.0,
                        |ui| {
                            let resp = dash_switch(ui, terminal_on);
                            if resp.clicked() {
                                let new_state = !terminal_on;
                                self.proxy_config.terminal_proxy = new_state;
                                self.save_proxy_config_quiet();
                                let port = self.proxy_status.mixed_port;
                                if running {
                                    if new_state {
                                        self.status = match crate::system_proxy::terminal::enable(port) {
                                            Ok(_) => format!(
                                                "终端代理已即时开启 (端口 {port})，已自动同步 Git 代理"
                                            ),
                                            Err(err) => format!("终端代理启用失败: {err}"),
                                        };
                                    } else {
                                        self.status = match crate::system_proxy::terminal::disable()
                                        {
                                            Ok(_) => "终端代理已即时关闭，已还原 Git 代理".into(),
                                            Err(err) => format!("终端代理关闭失败: {err}"),
                                        };
                                    }
                                }
                            }
                        },
                    );
                }
                ProxyItemKind::Port => {
                    let port_sub = format!("{} · {}", sub, self.proxy_status.mixed_port);
                    let card_resp = dash_bottom_proxy_item(
                        ui,
                        item_w,
                        card_h,
                        icon,
                        icon_col,
                        title,
                        &port_sub,
                        "提供本地混合代理端口（HTTP/SOCKS5），也可在图标入口配置多端口独立转发。",
                        Some("点击打开多端口映射配置，将指定本地端口固定转发到特定节点"),
                        24.0,
                        |ui| {
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                            ui.painter().circle_filled(
                                rect.center(),
                                3.0,
                                if running {
                                    theme::accent().gamma_multiply(0.85)
                                } else {
                                    theme::muted()
                                },
                            );
                        },
                    );
                    if card_resp.is_some_and(|r| r.clicked()) {
                        self.dashboard_drawer = Some(DashboardDrawer::PortMappings);
                    }
                }
                ProxyItemKind::Lan => {
                    dash_bottom_proxy_item(
                        ui,
                        item_w,
                        card_h,
                        icon,
                        icon_col,
                        title,
                        sub,
                        "开启后，同一 Wi-Fi / 局域网下的手机、平板、电视等设备可借这台电脑走代理；公共网络请勿开启。",
                        None,
                        52.0,
                        |ui| {
                            let resp = dash_switch(ui, lan_on);
                            if resp.clicked() {
                                self.proxy_config.allow_lan = !lan_on;
                                self.save_proxy_config();
                            }
                        },
                    );
                }
                ProxyItemKind::System => {
                    let sys_sub = format!("{}:{}", sub, self.proxy_status.mixed_port);
                    let sys_tip = if sys_supported {
                        "开启后，浏览器等支持系统代理的软件会自动走代理；不支持系统代理的软件不受影响。"
                    } else {
                        "当前环境不支持全局系统代理自动配置，可改用本地混合端口或开启 TUN 模式。"
                    };
                    let card_resp = dash_bottom_proxy_item(
                        ui,
                        item_w,
                        card_h,
                        icon,
                        icon_col,
                        title,
                        &sys_sub,
                        sys_tip,
                        Some("点击打开网络设置抽屉（DNS 协议与 TUN 虚拟网卡配置）"),
                        52.0,
                        |ui| {
                            let resp = dash_switch(ui, sys_on);
                            if resp.clicked() && !self.proxy_busy {
                                if sys_on {
                                    // 关系统代理：若 tun 开着则切到 Tun，否则切到 None（纯端口模式）
                                    self.proxy_config.mode = if tun_on {
                                        ProxyMode::Tun
                                    } else {
                                        ProxyMode::None
                                    };
                                    self.status = "正在关闭系统代理...".into();
                                } else {
                                    // 开系统代理：若同时开 TUN 则为 Both，否则为 System
                                    self.proxy_config.mode = if tun_on {
                                        ProxyMode::Both
                                    } else {
                                        ProxyMode::System
                                    };
                                    self.status = "正在启用系统代理...".into();
                                }
                                self.save_proxy_config();
                                // 模式变化的应用由 save_proxy_config 登记 pending、在
                                // ProxyConfigSaved 回调里执行（此处同步 apply 会撞上刚置位的
                                // proxy_busy 死守卫，TUN 开关曾因此只落库不生效）
                            }
                        },
                    );
                    if let Some(resp) = card_resp {
                        if resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Network);
                        }
                    }
                }
                ProxyItemKind::Tun => {
                    let card_resp = dash_bottom_proxy_item(
                        ui,
                        item_w,
                        card_h,
                        icon,
                        icon_col,
                        title,
                        sub,
                        "虚拟一张网卡接管全电脑流量，游戏和不支持系统代理的软件也能走代理；需要管理员权限。",
                        Some("点击打开网络设置抽屉（DNS 协议与 TUN 虚拟网卡配置）"),
                        52.0,
                        |ui| {
                            let resp = dash_switch(ui, tun_on);
                            if resp.clicked() && !self.proxy_busy {
                                if tun_on {
                                    // 关 TUN：若 sys 开着则切到 System，否则切到 None（纯端口模式）
                                    self.proxy_config.mode = if sys_on {
                                        ProxyMode::System
                                    } else {
                                        ProxyMode::None
                                    };
                                    self.status = "TUN 模式已关闭".into();
                                } else {
                                    // 开 TUN：若同时开系统代理则为 Both，否则为 Tun
                                    self.proxy_config.mode = if sys_on {
                                        ProxyMode::Both
                                    } else {
                                        ProxyMode::Tun
                                    };
                                    self.status = "TUN 模式已启用".into();
                                }
                                self.save_proxy_config();
                                // 模式变化的应用由 save_proxy_config 登记 pending、在
                                // ProxyConfigSaved 回调里执行（同上，同步 apply 会撞死守卫）
                            }
                        },
                    );
                    if let Some(resp) = card_resp {
                        if resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Network);
                        }
                    }
                }
            }
        };

        let cm3 = 28.0_f32;
        let inner_gap = gap.max(8.0);
        let right_span = (total_w - right_start).max(60.0);
        let w_left = ((left_span - cm3 * 3.0 - inner_gap * 2.0) / 3.0).max(30.0);
        let w_right = ((right_span - cm3 * 2.0 - inner_gap) / 2.0).max(30.0);

        if cols == 1 {
            for idx in 0..5 {
                render_item(ui, idx, total_w - 28.0);
            }
        } else {
            // 绝对坐标对齐第 2 行列网格：
            // [终端代理 | 端口代理 | 局域网代理] == [服务状态 | 分流规则]
            // [系统代理 | TUN 模式] == [链式代理 | 策略组]
            let bar_top = ui.cursor().min;
            let bar_h = card_h + 20.0;
            let step_left = w_left + cm3 + inner_gap;
            let step_right = w_right + cm3 + inner_gap;
            ui.allocate_ui(egui::vec2(total_w, bar_h), |ui| {
                for idx in 0..5 {
                    let (x, item_w) = if idx < 3 {
                        (step_left * idx as f32, w_left)
                    } else {
                        (right_start + step_right * (idx - 3) as f32, w_right)
                    };
                    let origin = egui::pos2(bar_top.x + x, bar_top.y);
                    let item_rect = Rect::from_min_size(origin, egui::vec2(item_w + cm3, bar_h));
                    ui.scope_builder(egui::UiBuilder::new().max_rect(item_rect), |ui| {
                        render_item(ui, idx, item_w);
                    });
                }
            });
        }
    }

    /// 服务状态：经当前代理实测 Google/ChatGPT/GitHub/YouTube 是否能连通。
    fn dash_services_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 6.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                // 顶部标题行 + 一键重测按钮
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("服务状态")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let is_running = self.service_checks_running;
                        let refresh_label = if is_running { "检测中…" } else { "重测 🔄" };
                        let btn = ui.add_enabled(
                            !is_running,
                            egui::Button::new(
                                RichText::new(refresh_label)
                                    .size(theme::TEXT_MICRO)
                                    .color(if is_running { theme::accent() } else { theme::muted() }),
                            )
                            .frame(false),
                        );
                        if btn
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("点击立即重新检测各站点连通性与实测延迟")
                            .clicked()
                        {
                            self.check_services_now();
                            self.status = "正在重新检测 Google / ChatGPT / GitHub / YouTube 连通性...".into();
                        }
                    });
                });
                ui.add_space(if h > 120.0 { 6.0 } else { 2.0 });

                let ok_dot = theme::success();
                let mid_dot = theme::warning().gamma_multiply(0.8);
                let bad_dot = theme::danger().gamma_multiply(0.8);

                // 按最近一轮实测结果渲染：文字统一克制中性色，只靠 2.5px 状态小点表达通断与快慢
                let lookup = |name: &str| -> (String, Color32, Color32) {
                    let result = self
                        .service_checks
                        .as_ref()
                        .and_then(|rs| rs.iter().find(|r| r.name == name));
                    match result {
                        Some(r) => match r.latency_ms {
                            Some(ms) if ms <= 800 => (format!("{ms} ms"), ok_dot, theme::text_secondary()),
                            Some(ms) if ms <= 2000 => (format!("{ms} ms"), mid_dot, theme::text_secondary()),
                            Some(ms) => (format!("{ms} ms"), bad_dot, theme::muted()),
                            None => ("超时".into(), bad_dot, theme::muted()),
                        },
                        None => ("检测中…".into(), theme::muted(), theme::muted()),
                    }
                };

                let item_w = ui.available_width();
                let item_h = if h > 150.0 { 26.0 } else if h > 120.0 { 22.0 } else { 16.5_f32 };
                let row_gap = if h > 150.0 { 8.0 } else if h > 120.0 { 6.5 } else { 3.5_f32 };
                let total_content_h = 20.0 + item_h * 4.0 + row_gap * 3.0;
                let v_pad = ((inner.height() - total_content_h) * 0.5).max(2.0).floor();
                if v_pad > 0.0 {
                    ui.add_space(v_pad);
                }
                for (name, url, (status_str, dot_col, text_col)) in [
                    ("Google", "https://www.google.com", lookup("Google")),
                    ("ChatGPT", "https://chatgpt.com", lookup("ChatGPT")),
                    ("GitHub", "https://github.com", lookup("GitHub")),
                    ("YouTube", "https://www.youtube.com", lookup("YouTube")),
                ] {
                    let is_active = self
                        .last_opened_service
                        .as_ref()
                        .map(|(n, t)| *n == name && t.elapsed() < std::time::Duration::from_millis(1500))
                        .unwrap_or(false);
                    if is_active {
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
                    }

                    let mut resp = dash_svc_card(
                        ui,
                        item_w,
                        item_h,
                        dot_col,
                        Some(Icon::Globe),
                        name,
                        &status_str,
                        text_col,
                        is_active,
                    );
                    resp = resp
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(format!(
                            "🌐 点击在系统默认浏览器中打开: {name}\n🔗 目标网址: {url}\n⏱ 当前延迟: {status_str}\n🔄 右键点击可单独重新检测"
                        ));
                    // 点击服务项 = 在系统默认浏览器新标签页打开对应网站（极速直连拉起，0 延迟 0 阻塞）
                    if resp.clicked() {
                        self.last_opened_service = Some((name, std::time::Instant::now()));
                        if let Err(e) = crate::platform::open_url_in_browser(url) {
                            tracing::warn!(error = %e, url = %url, "调用系统默认浏览器打开 URL 失败");
                        }
                        self.status = format!("已在系统浏览器中极速打开: {name} ({url})");
                        ui.ctx().request_repaint();
                    }
                    // 右键点击服务项 = 立即触发单项快速重新检测
                    if resp.secondary_clicked() {
                        self.check_single_service(name);
                        self.status = format!("正在快速检测 {name} 连通性与实测延迟...");
                        ui.ctx().request_repaint();
                    }
                    ui.add_space(row_gap);
                }
            });
        });
    }

    /// 分流规则：按真实连接遥测展示命中次数最多的前 4 条规则。
    fn dash_rules_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        // rule_tally 按 (规则可读名, 派发目标) 计数 —— 聚合出每条规则的总命中并排序。
        // 归一化后的规则徽标（GEOSITE(cn) 等）不再携带 DIRECT/REJECT 字样，
        // 直连/拦截分类必须看派发目标而不是规则名。
        let mut hits: Vec<(&String, &String, i64)> = self
            .rule_tally
            .iter()
            .map(|((rule, target), count)| (rule, target, *count))
            .collect();
        hits.sort_by_key(|h| std::cmp::Reverse(h.2));

        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 6.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("分流规则")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (gear_rect, gear_resp) =
                            ui.allocate_exact_size(Vec2::splat(15.0), Sense::click());
                        draw_icon(
                            ui.painter(),
                            gear_rect.shrink(1.0),
                            Icon::Gear,
                            theme::text_secondary(),
                        );
                        let gear_resp = gear_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("点击配置分流规则（右侧滑出抽屉）");
                        if gear_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Rules);
                        }
                        if gear_resp.hovered() {
                            ui.painter().rect_filled(
                                gear_rect,
                                CornerRadius::same(3),
                                apple_sub_bg(),
                            );
                            draw_icon(
                                ui.painter(),
                                gear_rect.shrink(1.0),
                                Icon::Gear,
                                theme::accent(),
                            );
                        }
                    });
                });
                ui.add_space(if h > 120.0 { 8.0 } else { 4.0 });

                if hits.is_empty() {
                    let rem_h = (inner.height() - 24.0).max(40.0);
                    let v_pad = ((rem_h - 32.0) * 0.5).max(0.0);
                    ui.add_space(v_pad);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("暂无命中记录")
                                .size(theme::TEXT_CAPTION)
                                .color(theme::text_secondary()),
                        );
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new("产生分流后将在此实时显示规则命中")
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                    });
                } else {
                    let reject_bg = theme::danger_bg();
                    let reject_fg = theme::danger();
                    let direct_bg = theme::surface_subtle();
                    let direct_fg = theme::text_secondary();
                    let proxy_bg = theme::accent_bg();
                    let proxy_fg = theme::accent_strong();

                    // 最多展示前 3/4 条规则，配合舒适行距，确保永远不溢出卡片下边缘
                    for (idx, (rule, target, count)) in
                        hits.iter().take(if h > 120.0 { 4 } else { 3 }).enumerate()
                    {
                        let is_direct =
                            target.eq_ignore_ascii_case("DIRECT") || rule.contains("DIRECT");
                        let is_reject =
                            target.eq_ignore_ascii_case("REJECT") || rule.contains("REJECT");
                        let (tag, tag_bg, tag_fg) = if is_reject {
                            ("拦截", reject_bg, reject_fg)
                        } else if is_direct {
                            ("直连", direct_bg, direct_fg)
                        } else {
                            ("代理", proxy_bg, proxy_fg)
                        };
                        ui.horizontal(|ui| {
                            let right_w = 68.0;
                            let rule_w = (ui.available_width() - right_w).max(30.0);
                            ui.add_sized(
                                [rule_w, 18.0],
                                egui::Label::new(
                                    RichText::new(*rule)
                                        .size(theme::TEXT_MICRO)
                                        .strong()
                                        .color(theme::text_primary()),
                                )
                                .truncate(),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(
                                        RichText::new(Self::format_hits(*count))
                                            .size(theme::TEXT_MICRO)
                                            .color(theme::muted()),
                                    );
                                    ui.add_space(3.0);
                                    dash_pill(ui, tag, tag_bg, tag_fg);
                                },
                            );
                        });
                        if idx < 2 && hits.len() > idx + 1 {
                            ui.add_space(2.0);
                            let (sep_rect, _) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 1.0),
                                Sense::hover(),
                            );
                            ui.painter()
                                .rect_filled(sep_rect, CornerRadius::ZERO, apple_stroke2());
                            ui.add_space(2.0);
                        }
                    }
                }
            });
        });
    }

    /// 命中数缩写：1234 → 1.2k，123456 → 12.3w。
    fn format_hits(count: i64) -> String {
        if count >= 10_000 {
            format!("{:.1}w", count as f64 / 10_000.0)
        } else if count >= 1_000 {
            format!("{:.1}k", count as f64 / 1_000.0)
        } else {
            format!("{count}")
        }
    }

    /// 链式代理（独立卡片）：启停开关（右上角） + 前置代理 ➔ 后置代理
    fn dash_chain_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let is_busy = self.proxy_busy;
        let supports_chain = self.supports_chain_proxy();
        let active_kernel = self.active_or_preferred_kernel();
        let kernel_name = active_kernel.display_name();
        let chain_on = self.proxy_config.chain_proxy_enabled && supports_chain;

        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 6.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;

                // 顶栏：左侧标题，右上角放置开启/关闭按钮（始终保持在卡片顶部，与其他卡片标题等高平齐）
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("链式代理")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(if supports_chain { theme::text_secondary() } else { theme::muted() }),
                    );
                    if !supports_chain {
                        ui.add_space(3.0);
                        ui.label(
                            RichText::new("内核不支持")
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        )
                        .on_hover_text(format!(
                            "当前内核（{kernel_name}）不支持链式代理\n请将内核切换为 Mihomo / VP-Core / Meow 后使用"
                        ));
                    } else if chain_on {
                        ui.add_space(3.0);
                        let is_chain_ready = self.proxy_config.chain_entry_node_name.is_some()
                            && self.proxy_config.chain_exit_node_name.is_some()
                            && self.proxy_config.chain_entry_node_name != self.proxy_config.chain_exit_node_name;
                        if is_chain_ready {
                            ui.label(
                                RichText::new("生效中")
                                    .size(theme::TEXT_MICRO)
                                    .color(apple_blue()),
                            )
                            .on_hover_text("前置中继 ➔ 后置出口双跳节点已就绪，链式加密转发中");
                        } else {
                            ui.label(
                                RichText::new("待选节点")
                                    .size(theme::TEXT_MICRO)
                                    .color(theme::warning()),
                            )
                            .on_hover_text("链式代理需选定两个不同的前置与后置节点；当前已安全自动降级为常规代理，选齐后自动恢复链式转发");
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // 链式代理开启和关闭显示系统代理同款开关（高度小一点：28x16）
                        let switch_enabled = supports_chain && !is_busy;
                        let resp = dash_switch_compact(ui, chain_on, switch_enabled);
                        let tooltip = if !supports_chain {
                            format!("当前内核（{kernel_name}）暂不支持链式代理\n请将内核切换为 Mihomo / VP-Core / Meow 后开启")
                        } else if chain_on {
                            "链式代理开关（已启用）：保留当前分流规则，需代理流量经前置→后置双跳（点击关闭）".to_string()
                        } else {
                            "点击开启链式代理：保留当前分流规则，将代理出站升级为前置→后置双跳".to_string()
                        };
                        if resp
                            .on_hover_text(tooltip)
                            .clicked()
                            && switch_enabled
                        {
                            self.proxy_config.chain_proxy_enabled = !self.proxy_config.chain_proxy_enabled;
                            self.save_proxy_config();
                        }
                    });
                });

                ui.add_space(26.0);

                // 下栏：两行展示（前置: 节点 [清理] / 后置: 节点 [清理]）
                let can_interact = supports_chain && !is_busy;
                let entry_display = self
                    .proxy_config
                    .chain_entry_node_name
                    .clone()
                    .unwrap_or_else(|| "选前置节点".to_string());
                let has_entry = self.proxy_config.chain_entry_node_name.is_some()
                    || self.proxy_config.chain_entry_node_id.is_some();
                let clean_entry = crate::gui::widgets::clean_node_display_name(&entry_display);

                let exit_display = self
                    .proxy_config
                    .chain_exit_node_name
                    .clone()
                    .unwrap_or_else(|| "选后置节点".to_string());
                let has_exit = self.proxy_config.chain_exit_node_name.is_some()
                    || self.proxy_config.chain_exit_node_id.is_some();
                let clean_exit = crate::gui::widgets::clean_node_display_name(&exit_display);

                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 3.0;
                    ui.spacing_mut().button_padding = Vec2::new(5.0, 1.0);

                    // 第一行：前置: 节点 [清理图标]
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let mut lbl_resp = ui.add(
                            egui::Label::new(
                                RichText::new("前置:")
                                    .size(theme::TEXT_MICRO)
                                    .strong()
                                    .color(if !supports_chain {
                                        theme::muted().gamma_multiply(0.6)
                                    } else if chain_on {
                                        apple_blue()
                                    } else {
                                        theme::text_secondary()
                                    }),
                            )
                            .sense(if can_interact { Sense::click() } else { Sense::hover() }),
                        );
                        if can_interact {
                            lbl_resp = lbl_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("点击选择前置中继节点");
                        } else if !supports_chain {
                            lbl_resp = lbl_resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }

                        let clear_btn_w = 24.0;
                        let btn_w = (ui.available_width() - clear_btn_w - ui.spacing().item_spacing.x).max(20.0);
                        let entry_btn = egui::Button::new(
                            RichText::new(clean_entry)
                                .size(theme::TEXT_MICRO)
                                .color(if !supports_chain {
                                    theme::muted().gamma_multiply(0.6)
                                } else if chain_on {
                                    theme::text_primary()
                                } else {
                                    theme::text_secondary()
                                }),
                        )
                        .fill(if !supports_chain {
                            apple_sub_bg().gamma_multiply(0.5)
                        } else if chain_on {
                            theme::accent_bg()
                        } else {
                            apple_sub_bg()
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if !supports_chain {
                                apple_stroke2().gamma_multiply(0.5)
                            } else if chain_on {
                                apple_blue().gamma_multiply(0.4)
                            } else {
                                apple_stroke2()
                            },
                        ))
                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                        .truncate()
                        .min_size(Vec2::new(btn_w, 26.0));

                        let mut resp = ui.add_sized([btn_w, 26.0], entry_btn);
                        if can_interact {
                            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("前置代理（中继节点）: {entry_display}\n点击选择前置代理节点"));
                        } else if !supports_chain {
                            resp = resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }

                        if (resp.clicked() || lbl_resp.clicked()) && can_interact {
                            self.node_picker_target = Some(crate::gui::types::NodePickerTarget::ChainEntry);
                            self.node_picker_open = true;
                        }

                        // 清理图标按钮（一键清空选中的前置节点）
                        let (clr_rect, clr_resp) = ui.allocate_exact_size(
                            Vec2::new(clear_btn_w, 26.0),
                            if can_interact { Sense::click() } else { Sense::hover() },
                        );
                        let clr_hovered = can_interact && clr_resp.hovered();
                        let clr_bg = if clr_hovered {
                            theme::danger_bg()
                        } else {
                            apple_sub_bg()
                        };
                        let clr_border = if clr_hovered {
                            theme::danger().gamma_multiply(0.4)
                        } else {
                            apple_stroke2()
                        };
                        ui.painter().rect_filled(clr_rect, CornerRadius::same(5), clr_bg);
                        ui.painter().rect_stroke(
                            clr_rect,
                            CornerRadius::same(5),
                            Stroke::new(1.0_f32, clr_border),
                            egui::StrokeKind::Inside,
                        );
                        let icon_col = if !supports_chain {
                            theme::muted().gamma_multiply(0.25)
                        } else if clr_hovered {
                            theme::danger()
                        } else if has_entry {
                            theme::text_secondary()
                        } else {
                            theme::muted().gamma_multiply(0.4)
                        };
                        draw_icon(ui.painter(), clr_rect.shrink(3.5), Icon::Trash, icon_col);

                        if can_interact {
                            if clr_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("清除选中的前置节点")
                                .clicked()
                            {
                                self.proxy_config.chain_entry_node_id = None;
                                self.proxy_config.chain_entry_node_name = None;
                                self.save_proxy_config_quiet();
                            }
                        } else if !supports_chain {
                            clr_resp
                                .on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }
                    });

                    ui.add_space(18.0);

                    // 第二行：后置: 节点 [清理图标]
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let mut lbl_resp = ui.add(
                            egui::Label::new(
                                RichText::new("后置:")
                                    .size(theme::TEXT_MICRO)
                                    .strong()
                                    .color(if !supports_chain {
                                        theme::muted().gamma_multiply(0.6)
                                    } else if chain_on {
                                        apple_blue()
                                    } else {
                                        theme::text_secondary()
                                    }),
                            )
                            .sense(if can_interact { Sense::click() } else { Sense::hover() }),
                        );
                        if can_interact {
                            lbl_resp = lbl_resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("点击选择后置落地节点");
                        } else if !supports_chain {
                            lbl_resp = lbl_resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }

                        let clear_btn_w = 24.0;
                        let btn_w = (ui.available_width() - clear_btn_w - ui.spacing().item_spacing.x).max(20.0);
                        let exit_btn = egui::Button::new(
                            RichText::new(clean_exit)
                                .size(theme::TEXT_MICRO)
                                .color(if !supports_chain {
                                    theme::muted().gamma_multiply(0.6)
                                } else if chain_on {
                                    theme::text_primary()
                                } else {
                                    theme::text_secondary()
                                }),
                        )
                        .fill(if !supports_chain {
                            apple_sub_bg().gamma_multiply(0.5)
                        } else if chain_on {
                            theme::accent_bg()
                        } else {
                            apple_sub_bg()
                        })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if !supports_chain {
                                apple_stroke2().gamma_multiply(0.5)
                            } else if chain_on {
                                apple_blue().gamma_multiply(0.4)
                            } else {
                                apple_stroke2()
                            },
                        ))
                        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
                        .truncate()
                        .min_size(Vec2::new(btn_w, 26.0));

                        let mut resp = ui.add_sized([btn_w, 26.0], exit_btn);
                        if can_interact {
                            resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text(format!("后置代理（落地出口）: {exit_display}\n点击选择后置落地节点"));
                        } else if !supports_chain {
                            resp = resp.on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }

                        if (resp.clicked() || lbl_resp.clicked()) && can_interact {
                            self.node_picker_target = Some(crate::gui::types::NodePickerTarget::ChainExit);
                            self.node_picker_open = true;
                        }

                        // 清理图标按钮（一键清空选中的后置节点）
                        let (clr_rect, clr_resp) = ui.allocate_exact_size(
                            Vec2::new(clear_btn_w, 26.0),
                            if can_interact { Sense::click() } else { Sense::hover() },
                        );
                        let clr_hovered = can_interact && clr_resp.hovered();
                        let clr_bg = if clr_hovered {
                            theme::danger_bg()
                        } else {
                            apple_sub_bg()
                        };
                        let clr_border = if clr_hovered {
                            theme::danger().gamma_multiply(0.4)
                        } else {
                            apple_stroke2()
                        };
                        ui.painter().rect_filled(clr_rect, CornerRadius::same(5), clr_bg);
                        ui.painter().rect_stroke(
                            clr_rect,
                            CornerRadius::same(5),
                            Stroke::new(1.0_f32, clr_border),
                            egui::StrokeKind::Inside,
                        );
                        let icon_col = if !supports_chain {
                            theme::muted().gamma_multiply(0.25)
                        } else if clr_hovered {
                            theme::danger()
                        } else if has_exit {
                            theme::text_secondary()
                        } else {
                            theme::muted().gamma_multiply(0.4)
                        };
                        draw_icon(ui.painter(), clr_rect.shrink(3.5), Icon::Trash, icon_col);

                        if can_interact {
                            if clr_resp
                                .on_hover_cursor(egui::CursorIcon::PointingHand)
                                .on_hover_text("清除选中的后置节点")
                                .clicked()
                            {
                                self.proxy_config.chain_exit_node_id = None;
                                self.proxy_config.chain_exit_node_name = None;
                                self.save_proxy_config_quiet();
                            }
                        } else if !supports_chain {
                            clr_resp
                                .on_hover_cursor(egui::CursorIcon::NotAllowed)
                                .on_hover_text(format!("当前内核（{kernel_name}）不支持链式代理"));
                        }
                    });
                });
            });
        });
    }

    /// 策略组：2x2 网格，显示每个组当前节点的真实实测延迟。
    fn dash_groups_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let sub_groups = self.active_subscription_groups_yaml();
        let visible_names = visible_group_names(
            self.proxy_config.smart_routing,
            self.proxy_config.override_yaml.as_deref(),
            sub_groups.as_deref(),
            &self.kernel_groups,
        );
        if !visible_names
            .iter()
            .any(|name| name == &self.proxy_selected_group)
        {
            self.proxy_selected_group = "全部".to_string();
        }

        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 6.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("策略组")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (gear_rect, gear_resp) = ui.allocate_exact_size(Vec2::splat(15.0), Sense::click());
                        draw_icon(ui.painter(), gear_rect.shrink(1.0), Icon::Gear, theme::text_secondary());
                        let gear_resp = gear_resp
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("点击配置策略组（右侧滑出抽屉）");
                        if gear_resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Groups);
                        }
                        if gear_resp.hovered() {
                            ui.painter().rect_filled(gear_rect, CornerRadius::same(3), apple_sub_bg());
                            draw_icon(ui.painter(), gear_rect.shrink(1.0), Icon::Gear, theme::accent());
                        }
                    });
                });
                let ok_dot = theme::success();
                let warn_dot = theme::warning().gamma_multiply(0.8);
                let bad_dot = theme::danger().gamma_multiply(0.8);

                // 策略组单列逐行滚动区域：超出卡片高度自动裁剪并支持上下滚动
                ui.add_space(4.0);
                let scroll_max_h = (inner.height() - 24.0).max(30.0);

                egui::ScrollArea::vertical()
                    .id_salt("dash_groups_scroll")
                    .auto_shrink([false, false])
                    .max_height(scroll_max_h)
                    .show(ui, |ui| {
                        let item_w = ui.available_width();
                        let item_h = if h > 150.0 { 26.0_f32 } else { 22.0_f32 };
                        let row_gap = 5.0_f32;
                        let mut rendered = 0usize;

                        for (idx, name) in visible_names.iter().enumerate() {
                            if idx > 0 {
                                ui.add_space(row_gap);
                            }
                            // 组的当前节点（kernel_groups.now）→ 节点库里的实测延迟
                            let latency = self
                                .kernel_groups
                                .iter()
                                .find(|g| &g.name == name)
                                .and_then(|g| g.now.clone())
                                .and_then(|now| {
                                    self.proxy_nodes
                                        .iter()
                                        .chain(self.nodes.iter())
                                        .find(|n| n.name == now)
                                        .and_then(|n| n.latency_ms)
                                });
                            let (status_str, dot_col, text_col) = match latency {
                                Some(ms) if ms <= 300 => (format!("{ms} ms"), ok_dot, theme::text_secondary()),
                                Some(ms) if ms <= 800 => (format!("{ms} ms"), warn_dot, theme::text_secondary()),
                                Some(ms) => (format!("{ms} ms"), bad_dot, theme::muted()),
                                None => ("—".into(), theme::muted(), theme::muted()),
                            };

                            let is_sel = &self.proxy_selected_group == name;
                            let resp = dash_svc_card(
                                ui,
                                item_w,
                                item_h,
                                dot_col,
                                None,
                                name,
                                &status_str,
                                text_col,
                                is_sel,
                            )
                            .on_hover_text(format!("策略组：{name}\n当前节点延迟：{status_str}\n点击配置调度方式（滑出抽屉）"));

                            if resp.clicked() {
                                self.proxy_selected_group = (*name).clone();
                                self.group_drawer = Some((*name).clone());
                                self.group_drawer_region = "all".to_string();
                                self.group_drawer_filter.clear();
                            }
                            rendered += 1;
                        }

                        if rendered == 0 {
                            ui.label(
                                RichText::new("暂无策略组，启动内核或导入订阅后显示")
                                    .size(theme::TEXT_MICRO)
                                    .color(theme::muted()),
                            );
                        }
                    });
            });
        });
    }

    #[allow(dead_code)]
    fn dash_connections_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 8.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("活动连接")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let resp = ui
                            .link(
                                RichText::new("详情 >")
                                    .size(theme::TEXT_MICRO)
                                    .color(theme::muted()),
                            )
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("点击滑出活跃连接详细管理面板");
                        if resp.clicked() {
                            self.dashboard_drawer = Some(DashboardDrawer::Connections);
                        }
                    });
                });
                ui.add_space(4.0);

                if self.active_connections.is_empty() {
                    ui.add_space(14.0);
                    ui.vertical_centered(|ui| {
                        ui.label(
                            RichText::new("暂无活跃连接")
                                .size(theme::TEXT_CAPTION)
                                .color(theme::text_secondary()),
                        );
                        ui.add_space(2.0);
                        ui.label(
                            RichText::new("代理产生网络请求后将在此处实时显示连接列表")
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                    });
                } else {
                    let scroll_h = (h - 26.0).max(36.0);
                    egui::ScrollArea::vertical()
                        .id_salt("dash_active_conns_scroll")
                        .max_height(scroll_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for c in self.active_connections.iter().take(20) {
                                let row_bg = apple_sub_bg();
                                Frame::NONE
                                    .fill(row_bg)
                                    .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
                                    .inner_margin(Margin::symmetric(8, 4))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;

                                            // 协议标签
                                            let is_udp = c.network.eq_ignore_ascii_case("UDP");
                                            let proto_bg = if is_udp {
                                                theme::surface_subtle()
                                            } else {
                                                theme::accent_bg()
                                            };
                                            let proto_fg = if is_udp {
                                                theme::text_secondary()
                                            } else {
                                                theme::accent_strong()
                                            };
                                            Frame::NONE
                                                .fill(proto_bg)
                                                .corner_radius(CornerRadius::same(
                                                    theme::RADIUS_PILL,
                                                ))
                                                .inner_margin(Margin::symmetric(4, 1))
                                                .show(ui, |ui| {
                                                    ui.label(
                                                        RichText::new(&c.network)
                                                            .size(theme::TEXT_MICRO)
                                                            .strong()
                                                            .color(proto_fg),
                                                    );
                                                });

                                            // 进程 / 主机
                                            let title = if !c.process.is_empty() {
                                                &c.process
                                            } else if !c.host.is_empty() {
                                                &c.host
                                            } else {
                                                &c.destination
                                            };
                                            let shown_title = crate::gui::widgets::ellipsize(
                                                ui,
                                                title,
                                                ui.available_width().max(40.0),
                                                egui::FontId::proportional(theme::TEXT_MICRO),
                                            );
                                            let resp = ui
                                                .add(egui::Label::new(
                                                    RichText::new(shown_title)
                                                        .size(theme::TEXT_MICRO)
                                                        .strong()
                                                        .color(theme::text_primary()),
                                                ))
                                                .on_hover_text(format!(
                                                "主机: {}\n目标: {}\n进程: {}\n规则: {}\n出口: {}",
                                                c.host, c.destination, c.process, c.rule, c.target
                                            ));
                                            if resp.clicked() {
                                                self.dashboard_drawer =
                                                    Some(DashboardDrawer::Connections);
                                            }

                                            // 目标出口策略 / 节点
                                            if !c.target.is_empty() {
                                                Frame::NONE
                                                    .fill(apple_sub_bg())
                                                    .corner_radius(CornerRadius::same(
                                                        theme::RADIUS_PILL,
                                                    ))
                                                    .inner_margin(Margin::symmetric(4, 1))
                                                    .show(ui, |ui| {
                                                        ui.add(
                                                            egui::Label::new(
                                                                RichText::new(&c.target)
                                                                    .size(theme::TEXT_MICRO)
                                                                    .color(theme::muted()),
                                                            )
                                                            .truncate(),
                                                        );
                                                    });
                                            }

                                            // 流量统计（右对齐）
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let total_bytes = c.upload + c.download;
                                                    ui.label(
                                                        RichText::new(format_bytes(total_bytes))
                                                            .size(theme::TEXT_MICRO)
                                                            .color(theme::muted()),
                                                    );
                                                },
                                            );
                                        });
                                    });
                            }
                        });
                }
            });
        });
    }

    #[allow(dead_code)]
    fn dash_software_perf_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 8.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("软件性能")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let pid = std::process::id();
                        ui.label(
                            RichText::new(format!("PID: {pid}"))
                                .size(theme::TEXT_MICRO)
                                .color(theme::muted()),
                        );
                    });
                });

                ui.add_space(8.0);

                let col_w = ((w - 8.0) / 3.0).max(36.0);
                let cpu = self.perf_stats.cpu_percent;
                let mem = self.perf_stats.mem_mb;
                let disk = self.perf_stats.disk_mbps;

                let cpu_ratio = (cpu / 100.0).clamp(0.0, 1.0);
                let mem_ratio = (mem / 256.0).clamp(0.0, 1.0);
                let disk_ratio = (disk / 5.0).clamp(0.0, 1.0);

                let cpu_col = if cpu > 80.0 {
                    theme::danger()
                } else if cpu > 40.0 {
                    theme::warning()
                } else {
                    theme::accent()
                };
                let mem_col = theme::text_secondary();
                let disk_col = theme::muted();

                let cpu_center = format!("{:.0}%", cpu);
                let mem_center = format!("{:.0}M", mem);
                let disk_center = if disk < 0.05 {
                    "0M".to_string()
                } else if disk < 10.0 {
                    format!("{:.1}M", disk)
                } else {
                    format!("{:.0}M", disk)
                };

                let cpu_sub = format!("{:.1}%", cpu);
                let mem_sub = format!("{:.1} MB", mem);
                let disk_sub = if disk < 0.01 {
                    "0 MB/s".to_string()
                } else if disk < 10.0 {
                    format!("{:.2} MB/s", disk)
                } else {
                    format!("{:.1} MB/s", disk)
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    render_ring_gauge(ui, col_w, cpu_ratio, &cpu_center, "CPU", &cpu_sub, cpu_col);
                    render_ring_gauge(ui, col_w, mem_ratio, &mem_center, "内存", &mem_sub, mem_col);
                    render_ring_gauge(
                        ui,
                        col_w,
                        disk_ratio,
                        &disk_center,
                        "磁盘",
                        &disk_sub,
                        disk_col,
                    );
                });
            });
        });
    }

    #[allow(dead_code)]
    fn dash_kernel_perf_card(&mut self, ui: &mut Ui, w: f32, h: f32) {
        let is_running = matches!(
            self.proxy_status.state,
            ProxyState::Running | ProxyState::Degraded
        );
        let outer = Rect::from_min_size(ui.cursor().min, Vec2::new(w + 28.0, h + 20.0));
        dash_card_at(ui, outer);
        ui.advance_cursor_after_rect(outer);
        let inner = outer.shrink2(Vec2::new(14.0, 8.0));
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(inner));
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("内核性能")
                            .size(theme::TEXT_BODY)
                            .strong()
                            .color(theme::text_secondary()),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let k_name = if let Some(active) = self.proxy_status.kernel {
                            active.display_name().to_string()
                        } else {
                            match self.proxy_config.kernel_preference {
                                KernelPreference::Auto => "自动",
                                KernelPreference::Mihomo => "Mihomo",
                                KernelPreference::SingBox => "Sing-box",
                                KernelPreference::Xray => "Xray",
                                KernelPreference::Meow => "Meow",
                                KernelPreference::VpCore => "VP-Core",
                            }
                            .to_string()
                        };
                        let pid_text = if let Some(pid) = self.proxy_status.kernel_pid {
                            format!("{k_name} PID: {pid}")
                        } else if is_running {
                            format!("{k_name} 运行中")
                        } else {
                            "未启动".to_string()
                        };
                        ui.label(RichText::new(pid_text).size(10.0).color(if is_running {
                            theme::accent()
                        } else {
                            theme::muted()
                        }));
                    });
                });

                ui.add_space(8.0);

                let col_w = ((w - 8.0) / 3.0).max(36.0);
                let cpu = if is_running {
                    self.kernel_perf_stats.cpu_percent
                } else {
                    0.0
                };
                let mem = if is_running {
                    self.kernel_perf_stats.mem_mb
                } else {
                    0.0
                };
                let disk = if is_running {
                    self.kernel_perf_stats.disk_mbps
                } else {
                    0.0
                };

                let cpu_ratio = if is_running {
                    (cpu / 100.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let mem_ratio = if is_running {
                    (mem / 256.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let disk_ratio = if is_running {
                    (disk / 5.0).clamp(0.0, 1.0)
                } else {
                    0.0
                };

                let cpu_col = if cpu > 80.0 {
                    theme::danger()
                } else if cpu > 40.0 {
                    theme::warning()
                } else {
                    theme::accent()
                };
                let mem_col = theme::text_secondary();
                let disk_col = theme::muted();

                let cpu_center = format!("{:.0}%", cpu);
                let mem_center = format!("{:.0}M", mem);
                let disk_center = if disk < 0.05 {
                    "0M".to_string()
                } else if disk < 10.0 {
                    format!("{:.1}M", disk)
                } else {
                    format!("{:.0}M", disk)
                };

                let cpu_sub = format!("{:.1}%", cpu);
                let mem_sub = format!("{:.1} MB", mem);
                let disk_sub = if disk < 0.01 {
                    "0 MB/s".to_string()
                } else if disk < 10.0 {
                    format!("{:.2} MB/s", disk)
                } else {
                    format!("{:.1} MB/s", disk)
                };

                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    render_ring_gauge(ui, col_w, cpu_ratio, &cpu_center, "CPU", &cpu_sub, cpu_col);
                    render_ring_gauge(ui, col_w, mem_ratio, &mem_center, "内存", &mem_sub, mem_col);
                    render_ring_gauge(
                        ui,
                        col_w,
                        disk_ratio,
                        &disk_center,
                        "磁盘",
                        &disk_sub,
                        disk_col,
                    );
                });
            });
        });
    }
}

/// 方案 1：极简微型环形仪表盘 (Apple Watch / Activity 风格 Ring Gauge)
/// 单个指标独立环形进度条，中心为关键读数，底部为指标标签与细粒度数值
#[allow(dead_code)]
fn render_ring_gauge(
    ui: &mut Ui,
    col_w: f32,
    ratio: f32,
    center_text: &str,
    label: &str,
    sub_text: &str,
    color: Color32,
) {
    let gauge_h = 68.0_f32;
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(col_w, gauge_h), Sense::hover());
    let painter = ui.painter_at(rect);

    let is_hovered = resp.hovered();

    // 环形几何参数：半径 14.5px，外半径 16.0px，线条粗细 3.0px
    let ring_radius = 14.5_f32;
    let stroke_width = 3.0_f32;
    let center = egui::pos2(rect.center().x, rect.min.y + ring_radius + 3.0);

    // 1. 底轨 (Track)：克制弱化背景环
    let track_color = color.gamma_multiply(if theme::is_light() { 0.14 } else { 0.18 });
    painter.circle_stroke(center, ring_radius, Stroke::new(stroke_width, track_color));

    // 2. 高亮进度弧 (Progress Arc)
    let clamped_ratio = ratio.clamp(0.0, 1.0);
    if clamped_ratio > 0.005 {
        let start_angle = -std::f32::consts::FRAC_PI_2; // 从 12 点钟方向顺时针
        let sweep = clamped_ratio * (std::f32::consts::PI * 2.0);
        let steps = ((clamped_ratio * 36.0).ceil() as usize).max(4);

        let arc_points: Vec<egui::Pos2> = (0..=steps)
            .map(|i| {
                let t = i as f32 / steps as f32;
                let angle = start_angle + t * sweep;
                egui::pos2(
                    center.x + ring_radius * angle.cos(),
                    center.y + ring_radius * angle.sin(),
                )
            })
            .collect();

        // 弧线本体
        painter.add(egui::Shape::line(
            arc_points,
            Stroke::new(stroke_width, color),
        ));

        // 起点与终点圆润端帽 (Round Caps)
        let start_p = egui::pos2(
            center.x + ring_radius * start_angle.cos(),
            center.y + ring_radius * start_angle.sin(),
        );
        let end_angle = start_angle + sweep;
        let end_p = egui::pos2(
            center.x + ring_radius * end_angle.cos(),
            center.y + ring_radius * end_angle.sin(),
        );
        painter.circle_filled(start_p, stroke_width * 0.5, color);
        painter.circle_filled(end_p, stroke_width * 0.5, color);
    }

    // 3. 环心核心数值 (如 12% / 48M / 0M)
    let center_color = if is_hovered {
        color
    } else {
        theme::text_primary()
    };
    painter.text(
        center,
        egui::Align2::CENTER_CENTER,
        center_text,
        egui::FontId::proportional(9.5),
        center_color,
    );

    // 4. 下方指标标题（如 CPU / 内存 / 磁盘）—— 严格以 CENTER_TOP 定位，与圆环底端保持清晰间距
    let label_top = center.y + ring_radius + 6.5;
    painter.text(
        egui::pos2(rect.center().x, label_top),
        egui::Align2::CENTER_TOP,
        label,
        egui::FontId::proportional(10.0),
        theme::text_secondary(),
    );

    // 5. 下方次级精确数值（如 48.2 MB / 0.12 MB/s / 2.3%）—— 严格以 CENTER_TOP 定位，与标题分层
    let sub_top = label_top + 13.5;
    painter.text(
        egui::pos2(rect.center().x, sub_top),
        egui::Align2::CENTER_TOP,
        sub_text,
        egui::FontId::proportional(8.5),
        theme::muted(),
    );

    resp.on_hover_ui(|ui| {
        ui.label(RichText::new(format!("{}: {}", label, sub_text)).strong());
        ui.label(
            RichText::new(format!("负载/使用率: {:.1}%", clamped_ratio * 100.0))
                .small()
                .color(theme::muted()),
        );
    });
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct TopTrafficRow {
    label: String,
    rate: u64,
    total_bytes: u64,
    upload_bytes: u64,
    download_bytes: u64,
    active_conns: usize,
}

fn dash_status_card_title(
    selected_node: Option<&crate::models::NodeSummary>,
    selected_name: Option<&str>,
    node_ip: Option<&str>,
) -> String {
    if let Some(node) = selected_node {
        let cleaned = crate::gui::widgets::sanitize_node_name(&node.name);
        if !cleaned.trim().is_empty() {
            return cleaned;
        }
        if !node.server.trim().is_empty() {
            return node.server.clone();
        }
    }
    if let Some(name) = selected_name.map(str::trim).filter(|s| !s.is_empty()) {
        return crate::gui::widgets::sanitize_node_name(name);
    }
    if let Some(ip) = node_ip.map(str::trim).filter(|s| !s.is_empty()) {
        return ip.to_string();
    }
    "未连接".to_string()
}

fn dash_mini_filter_pill(ui: &mut Ui, label: &str, selected: bool) -> egui::Response {
    let fill = if selected {
        theme::accent_bg()
    } else {
        apple_sub_bg()
    };
    let fg = if selected {
        theme::accent()
    } else {
        theme::muted()
    };
    let stroke = if selected {
        theme::accent().gamma_multiply(0.45)
    } else {
        apple_stroke2()
    };
    let inner = Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
        .inner_margin(Margin::symmetric(theme::PAD_PILL_X, theme::PAD_PILL_Y))
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(theme::TEXT_MICRO).color(fg));
        });
    let rect = inner.response.rect;
    let id = egui::Id::new(("dash_top_toggle", label, rect.left() as i32));
    ui.interact(rect, id, Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand)
}

fn collect_top_traffic_rows(
    domain_records: &std::collections::HashMap<String, crate::gui::types::DomainTrafficRecord>,
    process_records: &std::collections::HashMap<String, crate::gui::types::ProcessTrafficRecord>,
    by_process: bool,
    limit: usize,
) -> (Vec<TopTrafficRow>, usize, usize) {
    let mut rows: Vec<TopTrafficRow> = if by_process {
        process_records
            .values()
            .filter(|r| r.total_bytes() > 0 || r.active_conns > 0)
            .map(|r| TopTrafficRow {
                label: r.process.clone(),
                rate: r.upload_rate.saturating_add(r.download_rate),
                total_bytes: r.total_bytes(),
                upload_bytes: r.upload_bytes,
                download_bytes: r.download_bytes,
                active_conns: r.active_conns,
            })
            .collect()
    } else {
        domain_records
            .values()
            .filter(|r| r.total_bytes() > 0 || r.active_conns > 0)
            .map(|r| TopTrafficRow {
                label: r.domain.clone(),
                rate: r.upload_rate.saturating_add(r.download_rate),
                total_bytes: r.total_bytes(),
                upload_bytes: r.upload_bytes,
                download_bytes: r.download_bytes,
                active_conns: r.active_conns,
            })
            .collect()
    };
    let active_conns: usize = rows.iter().map(|r| r.active_conns).sum();
    let total_entries = rows.len();
    rows.sort_by(|a, b| {
        b.total_bytes
            .cmp(&a.total_bytes)
            .then_with(|| b.rate.cmp(&a.rate))
            .then_with(|| a.label.cmp(&b.label))
    });
    rows.truncate(limit);
    (rows, active_conns, total_entries)
}

pub(crate) fn resolve_unique_active_node_id<'a>(
    mut nodes: impl Iterator<Item = &'a crate::models::NodeSummary> + Clone,
    running: bool,
    group_now: Option<&str>,
    fallback_name: Option<&str>,
    selected_id: Option<&str>,
) -> Option<String> {
    if !running {
        return selected_id.map(str::to_string);
    }
    if let Some(target_name) = group_now {
        if let Some(sel) = selected_id {
            if nodes.clone().any(|n| n.id == sel && n.name == target_name) {
                return Some(sel.to_string());
            }
        }
        if let Some(first) = nodes.clone().find(|n| n.name == target_name) {
            return Some(first.id.clone());
        }
        return None;
    }
    if let Some(sel) = selected_id {
        if nodes.clone().any(|n| n.id == sel) {
            return Some(sel.to_string());
        }
    }
    if let Some(name) = fallback_name {
        if let Some(first) = nodes.find(|n| n.name == name) {
            return Some(first.id.clone());
        }
    }
    selected_id.map(str::to_string)
}

#[cfg(test)]
mod top_traffic_card_tests {
    use super::*;

    #[test]
    fn collect_top_traffic_rows_orders_by_total_bytes_desc_and_truncates() {
        let mut domains = std::collections::HashMap::new();
        domains.insert(
            "idle-huge.com".into(),
            crate::gui::types::DomainTrafficRecord {
                domain: "idle-huge.com".into(),
                download_bytes: 5_000_000,
                ..Default::default()
            },
        );
        domains.insert(
            "active-fast.com".into(),
            crate::gui::types::DomainTrafficRecord {
                domain: "active-fast.com".into(),
                download_bytes: 20_000,
                download_rate: 8_000,
                active_conns: 2,
                ..Default::default()
            },
        );
        domains.insert(
            "idle-small.com".into(),
            crate::gui::types::DomainTrafficRecord {
                domain: "idle-small.com".into(),
                download_bytes: 1_000,
                ..Default::default()
            },
        );
        let procs = std::collections::HashMap::new();

        let (rows, active_conns, total_entries) =
            collect_top_traffic_rows(&domains, &procs, false, 2);
        assert_eq!(active_conns, 2);
        assert_eq!(total_entries, 3);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].label, "idle-huge.com");
        assert_eq!(rows[1].label, "active-fast.com");
    }

    #[test]
    fn dash_traffic_summary_card_aligns_download_and_upload_tops() {
        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(600.0, 300.0),
            )),
            ..Default::default()
        };
        let mut down_y = None;
        let mut up_y = None;
        let _ = crate::gui::run_test_ui(&ctx, input, |ui| {
            let layer = ui.layer_id();
            let total_w = 240.0_f32;
            let col_gap = 14.0_f32;
            let col_w = (total_w - col_gap) * 0.5;
            let col_h = 74.0_f32;
            let cols_top = ui.cursor().min;
            let cols_outer = Rect::from_min_size(cols_top, Vec2::new(total_w, col_h));
            ui.advance_cursor_after_rect(cols_outer);
            for (idx, title) in ["下载", "上传"].into_iter().enumerate() {
                let x = cols_top.x + if idx == 0 { 0.0 } else { col_w + col_gap };
                let col_rect =
                    Rect::from_min_size(egui::pos2(x, cols_top.y), Vec2::new(col_w, col_h));
                ui.scope_builder(egui::UiBuilder::new().max_rect(col_rect), |ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 0.0;
                        ui.label(RichText::new(title).size(11.5));
                    });
                });
            }
            ui.ctx().graphics(|g| {
                if let Some(list) = g.get(layer) {
                    for shape in list.all_entries() {
                        if let egui::Shape::Text(t) = &shape.shape {
                            let s = t.galley.text();
                            if s == "下载" {
                                down_y = Some(t.pos.y);
                            } else if s == "上传" {
                                up_y = Some(t.pos.y);
                            }
                        }
                    }
                }
            });
        });
        assert!(down_y.is_some() && up_y.is_some());
        assert!(
            (down_y.unwrap() - up_y.unwrap()).abs() < 0.01,
            "下载与上传起始 y 必须严格水平对齐: down={down_y:?}, up={up_y:?}"
        );
    }

    #[test]
    fn mirrored_wave_points_never_overshoot_axis_on_sharp_spikes() {
        let rect = Rect::from_min_size(egui::pos2(0.0, 0.0), Vec2::new(240.0, 80.0));
        let mid_y = rect.center().y;
        let spike = vec![0.0, 0.0, 5000.0, 0.0, 0.0];

        let top_pts = super::mirrored_wave_points(rect, &spike, true, 5000.0);
        assert!(!top_pts.is_empty());
        assert!(top_pts
            .iter()
            .all(|p| p.y >= rect.top() && p.y <= mid_y - 1.0 + 0.01));

        let bot_pts = super::mirrored_wave_points(rect, &spike, false, 5000.0);
        assert!(!bot_pts.is_empty());
        assert!(bot_pts
            .iter()
            .all(|p| p.y >= mid_y + 1.0 - 0.01 && p.y <= rect.bottom()));

        let mesh = super::build_area_gradient_mesh(
            &top_pts,
            mid_y,
            theme::info().gamma_multiply(0.35),
            theme::info().gamma_multiply(0.02),
        );
        assert_eq!(mesh.vertices.len(), top_pts.len() * 2);
        assert_eq!(mesh.indices.len(), (top_pts.len() - 1) * 6);
    }

    #[test]
    fn dash_status_card_title_prefers_node_name_over_server_and_caps_width() {
        let node = crate::models::NodeSummary {
            id: "n1".into(),
            source_id: None,
            protocol: "vless".into(),
            name: "VIP | 香港-高速专线-超长节点名称用于验证截断宽度是否生效-01".into(),
            server: "31.58.87.64".into(),
            port: 443,
            country: Some("HK".into()),
            latency_ms: Some(42),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: chrono::Utc::now(),
        };
        let title = super::dash_status_card_title(Some(&node), None, Some("1.2.3.4"));
        assert!(!title.contains("31.58.87.64"));
        assert!(title.starts_with("香港-高速专线"));

        assert_eq!(
            super::dash_status_card_title(None, Some("自动优选 | 日本-02"), Some("1.2.3.4")),
            "日本-02"
        );
        assert_eq!(super::dash_status_card_title(None, None, None), "未连接");

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::Vec2::new(600.0, 200.0),
            )),
            ..Default::default()
        };
        let mut drawn_width = f32::INFINITY;
        let _ = crate::gui::run_test_ui(&ctx, input, |ui| {
            let max_w = 200.0;
            let shown = crate::gui::widgets::ellipsize(
                ui,
                &title,
                max_w,
                egui::FontId::proportional(theme::TEXT_HERO),
            );
            assert!(shown.ends_with('…'));
            let resp = ui.add(
                egui::Label::new(
                    RichText::new(shown)
                        .strong()
                        .size(theme::TEXT_HERO)
                        .color(theme::text_primary()),
                )
                .truncate(),
            );
            drawn_width = resp.rect.width();
        });
        assert!(
            drawn_width <= 202.0,
            "截断后的节点名宽度不应超过限定宽度: {drawn_width}"
        );
    }

    #[test]
    fn unique_active_node_id_highlights_only_one_card_even_with_duplicate_names() {
        let now = chrono::Utc::now();
        let make = |id: &str, name: &str| crate::models::NodeSummary {
            id: id.into(),
            source_id: None,
            protocol: "vless".into(),
            name: name.into(),
            server: "1.1.1.1".into(),
            port: 443,
            country: Some("HK".into()),
            latency_ms: Some(120),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: now,
        };
        let nodes = [
            make("id_1", "香港-01"),
            make("id_2", "香港-01"),
            make("id_3", "日本-02"),
        ];

        // 1. 内核返回 group.now="香港-01" 且全局选中 id_2 时，只高亮 id_2（绝不把 id_1 和 id_2 全高亮）
        let picked = super::resolve_unique_active_node_id(
            nodes.iter(),
            true,
            Some("香港-01"),
            None,
            Some("id_2"),
        );
        assert_eq!(picked.as_deref(), Some("id_2"));

        // 2. group.now=None（如“全部”组）时，即使 display_name 匹配到其它同名卡片，仍优先精确锁定 selected_id
        let picked_all = super::resolve_unique_active_node_id(
            nodes.iter(),
            true,
            None,
            Some("香港-01"),
            Some("id_3"),
        );
        assert_eq!(picked_all.as_deref(), Some("id_3"));

        // 3. 仅有名称命中且未选中该 ID 时，也只高亮首个匹配项
        let picked_first = super::resolve_unique_active_node_id(
            nodes.iter(),
            true,
            Some("香港-01"),
            None,
            Some("id_3"),
        );
        assert_eq!(picked_first.as_deref(), Some("id_1"));
    }

    #[test]
    fn drawer_pick_on_proxy_non_member_switches_node_instead_of_faking_status() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let now = chrono::Utc::now();
        let make = |id: &str, name: &str| crate::models::NodeSummary {
            id: id.into(),
            source_id: None,
            protocol: "vless".into(),
            name: name.into(),
            server: "1.1.1.1".into(),
            port: 443,
            country: Some("US".into()),
            latency_ms: Some(80),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: now,
        };
        let us = make("us-1", "US-01");
        let jp = make("jp-2", "JP-02");
        app.nodes = vec![us.clone(), jp.clone()];
        app.proxy_nodes = vec![us, jp.clone()];
        app.selected_proxy_node_id = Some("us-1".into());
        app.selected_proxy_node_name = Some("US-01".into());
        app.proxy_status.state = crate::proxy::ProxyState::Running;
        app.proxy_status.node_id = Some("us-1".into());
        let proxy_group = crate::gui::types::KernelGroup {
            name: "PROXY".into(),
            kind: "Selector".into(),
            now: Some("US-01".into()),
            members: vec!["US-01".into()],
        };
        app.kernel_groups = vec![proxy_group.clone()];

        app.handle_group_drawer_node_pick(&proxy_group, &jp, true, true);

        assert_eq!(app.selected_proxy_node_id.as_deref(), Some("jp-2"));
        assert_eq!(app.switching_node_id.as_deref(), Some("jp-2"));
        assert!(
            !app.status.starts_with("已切换"),
            "异步切换未完成前不应提前显示已切换: {}",
            app.status
        );
    }

    #[test]
    fn drawer_pick_on_auto_group_does_not_fake_switch_or_overwrite_selected_node() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let now = chrono::Utc::now();
        let make = |id: &str, name: &str| crate::models::NodeSummary {
            id: id.into(),
            source_id: None,
            protocol: "vless".into(),
            name: name.into(),
            server: "1.1.1.1".into(),
            port: 443,
            country: Some("HK".into()),
            latency_ms: Some(80),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: now,
        };
        let hk2 = make("hk-2", "HK-02");
        app.selected_proxy_node_id = Some("hk-1".into());
        app.selected_proxy_node_name = Some("HK-01".into());
        app.proxy_status.state = crate::proxy::ProxyState::Running;
        let auto_hk = crate::gui::types::KernelGroup {
            name: "香港节点".into(),
            kind: "URLTest".into(),
            now: Some("HK-01".into()),
            members: vec!["HK-01".into(), "HK-02".into()],
        };
        app.kernel_groups = vec![auto_hk.clone()];

        app.handle_group_drawer_node_pick(&auto_hk, &hk2, true, true);

        assert_eq!(app.selected_proxy_node_id.as_deref(), Some("hk-1"));
        assert!(app.switching_node_id.is_none());
        assert!(!app.kernel_member_switching);
        assert!(
            app.status.contains("自动调度组") && !app.status.starts_with("已切换"),
            "非通用自动调度组应诚实提示不可手动指定: {}",
            app.status
        );
    }

    #[test]
    fn group_drawer_shows_source_us_nodes_even_when_proxy_nodes_only_has_other_sources() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let now = chrono::Utc::now();
        let make =
            |id: &str, source_id: &str, name: &str, country: &str| crate::models::NodeSummary {
                id: id.into(),
                source_id: Some(source_id.into()),
                protocol: "vless".into(),
                name: name.into(),
                server: "1.1.1.1".into(),
                port: 443,
                country: Some(country.into()),
                latency_ms: Some(90),
                latency_ok: Some(true),
                download_kbps: None,
                latency_kernel: None,
                latency_test_kind: None,
                latency_tested_at: None,
                updated_at: now,
            };
        app.sources = vec![
            crate::models::Source::scratch("src-other", "other-sub", ""),
            crate::models::Source::scratch("src-loukas", "loukas.ccwu.cc", ""),
        ];
        // 全局前 200 延迟池只有其它订阅源的 HK 节点，不含 loukas.ccwu.cc 的美国节点
        app.proxy_nodes = vec![make("hk-other", "src-other", "HK-Other-01", "HK")];
        let us_loukas = make("us-loukas", "src-loukas", "Loukas-US-LAX-01", "US");
        app.group_drawer = Some("PROXY".into());
        app.group_drawer_region = "US".into();
        app.group_drawer_source = Some("src-loukas".into());
        app.group_drawer_nodes_key = Some((Some("src-loukas".into()), "US".into()));
        app.group_drawer_nodes = vec![us_loukas];
        app.group_scheduling
            .insert("PROXY".into(), "手动指定".into());

        let ctx = egui::Context::default();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1280.0, 900.0),
            )),
            ..Default::default()
        };
        let mut drawn_text = String::new();
        fn collect_shape_text(shape: &egui::Shape, out: &mut String) {
            match shape {
                egui::Shape::Text(text) => {
                    out.push_str(text.galley.text());
                    out.push('\n');
                }
                egui::Shape::Vec(list) => {
                    for s in list {
                        collect_shape_text(s, out);
                    }
                }
                _ => {}
            }
        }
        // egui Area 在首帧布局后次帧完整绘制，跑两帧后读取 FullOutput.shapes
        for _ in 0..2 {
            let out = crate::gui::run_test_ui(&ctx, input.clone(), |ui| {
                app.render_group_drawer(ui.ctx());
            });
            drawn_text.clear();
            for clipped in &out.shapes {
                collect_shape_text(&clipped.shape, &mut drawn_text);
            }
        }

        assert!(
            drawn_text.contains("Loukas-US-LAX-01"),
            "指定订阅源+美国筛选时应显示直查到的美国节点: {drawn_text}"
        );
        assert!(
            !drawn_text.contains("HK-Other-01"),
            "不应回退混入其它订阅源节点: {drawn_text}"
        );
    }

    #[test]
    fn group_drawer_nodes_ignores_stale_req_id_and_narrow_bottom_item_remains_clickable() {
        let mut app = crate::gui::views::nodes::empty_pool_modal_tests::app_with_an_empty_library();
        let (tx, rx) = std::sync::mpsc::channel();
        app.tx = tx;
        app.rx = rx;
        app.last_service_check = std::time::Instant::now();
        app.last_lan_ip_check = std::time::Instant::now();
        app.group_drawer_nodes_req_id = 5;
        app.group_drawer_nodes_loading = true;

        let stale_node = crate::models::NodeSummary {
            id: "stale-id".into(),
            source_id: Some("src-1".into()),
            protocol: "vless".into(),
            name: "Stale-Node".into(),
            server: "1.1.1.1".into(),
            port: 443,
            country: Some("US".into()),
            latency_ms: Some(100),
            latency_ok: Some(true),
            download_kbps: None,
            latency_kernel: None,
            latency_test_kind: None,
            latency_tested_at: None,
            updated_at: chrono::Utc::now(),
        };
        app.tx
            .send(crate::gui::types::BgMsg::GroupDrawerNodes {
                req_id: 4,
                result: Ok(vec![stale_node]),
            })
            .unwrap();
        let ctx = egui::Context::default();
        app.poll_bg(&ctx);
        assert!(app.group_drawer_nodes.is_empty());
        assert!(app.group_drawer_nodes_loading);

        // 验证窄卡片（w < 110.0 隐藏图标时）文字区仍返回可点击句柄，抽屉入口不丢失
        let mut has_trigger = false;
        let _ = crate::gui::run_test_ui(&ctx, egui::RawInput::default(), |ui| {
            let resp = super::dash_bottom_proxy_item(
                ui,
                92.0,
                46.0,
                crate::gui::icons::Icon::Globe,
                theme::accent(),
                "端口代理",
                "混合端口 · 9980",
                "白话说明",
                Some("点击打开"),
                24.0,
                |_ui| {},
            );
            has_trigger = resp.is_some();
        });
        assert!(has_trigger, "极窄窗口隐藏图标时仍应保留抽屉点击入口");
    }
}
