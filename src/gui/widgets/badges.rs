use crate::gui::icons::{icon_label, Icon};
use crate::gui::theme;
use eframe::egui::{self, Color32, CornerRadius, Frame, Margin, RichText, Sense, Stroke, Ui, Vec2};

/// 状态徽章。返回整块的 `Response`，让调用方还能挂 hover —— 徽章自己要说清
/// "为什么是这个状态"，不该让人去翻状态栏。
pub fn status_badge(ui: &mut Ui, text: &str, color: Color32) -> egui::Response {
    Frame::NONE
        .fill(color.gamma_multiply(0.12))
        .stroke(Stroke::new(1.0_f32, color.gamma_multiply(0.40)))
        .corner_radius(CornerRadius::same(theme::RADIUS_BTN))
        .inner_margin(Margin::symmetric(
            theme::PAD_SUBCARD_X,
            theme::PAD_COMPACT_Y,
        ))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::hover());
                ui.painter()
                    .circle_filled(rect.center(), 4.0, color.gamma_multiply(0.35));
                ui.painter().circle_filled(rect.center(), 2.5, color);
                ui.label(
                    RichText::new(text)
                        .strong()
                        .color(color)
                        .size(theme::TEXT_BODY),
                );
            });
        })
        .response
}

/// 协议小胶囊：统一中性微晶质感（方案 A 去彩虹化）
pub fn protocol_pill(ui: &mut Ui, protocol: &str) {
    let fg = protocol_color(protocol);
    Frame::NONE
        .fill(theme::surface_subtle())
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(theme::PAD_PILL_X, theme::PAD_PILL_Y))
        .show(ui, |ui| {
            ui.label(
                RichText::new(protocol)
                    .strong()
                    .size(theme::TEXT_MICRO)
                    .color(fg),
            );
        });
}

/// 订阅源小微标：展示节点所属的订阅源
pub fn subscription_pill(ui: &mut Ui, source_name: &str, max_text_width: f32) {
    let text = source_name.trim();
    if text.is_empty() {
        return;
    }
    Frame::NONE
        .fill(theme::panel_hover())
        .stroke(Stroke::new(1.0_f32, theme::border_subtle()))
        .corner_radius(CornerRadius::same(theme::RADIUS_PILL))
        .inner_margin(Margin::symmetric(theme::PAD_PILL_X, theme::PAD_PILL_Y))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(3.0, 0.0);
                icon_label(ui, Icon::Subscription, 9.0, theme::icon_muted());
                let font_id = egui::FontId::proportional(theme::TEXT_MICRO);
                let text_w = ui
                    .painter()
                    .layout_no_wrap(text.to_string(), font_id.clone(), theme::text_secondary())
                    .size()
                    .x;
                let alloc_w = text_w.clamp(14.0, max_text_width);
                let shown_text = crate::gui::widgets::ellipsize(ui, text, alloc_w, font_id);
                ui.add_sized(
                    [alloc_w, 15.0],
                    egui::Label::new(
                        RichText::new(shown_text)
                            .size(theme::TEXT_MICRO)
                            .color(theme::text_secondary()),
                    ),
                );
            });
        });
}

/// 协议色彩标识：收口到统一主题中性色，避免列表区出现彩虹色过载
pub fn protocol_color(_protocol: &str) -> Color32 {
    theme::text_secondary()
}

#[allow(dead_code)]
pub fn stat_chip(ui: &mut Ui, label: &str, value: &str, color: Color32) {
    // 不能用 `Frame::show`：它在 `horizontal_wrapped` 里**不参与换行判定**，芯片一多整行
    // 就冲出右边界，还会把父 ui 的 `max_rect` 一起撑大（离屏量到 1535 > 面板 1312），
    // 于是下面每一行"钉右"的表头都跟着画到屏幕外。自己量尺寸再 `allocate_at_least`
    // 才会正常换行 —— 分配走 wrapped layout 的 same_row_or_next_row。
    const PAD_X: f32 = 13.0;
    const PAD_Y: f32 = 8.0;
    const GAP: f32 = 6.0;
    let label_galley = egui::WidgetText::from(RichText::new(label).small().color(theme::muted()))
        .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
    let value_galley = egui::WidgetText::from(
        RichText::new(value)
            .strong()
            .color(color)
            .size(theme::TEXT_SUBHEAD),
    )
    .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
    let size = egui::vec2(
        label_galley.size().x + GAP + value_galley.size().x + PAD_X * 2.0,
        label_galley.size().y.max(value_galley.size().y) + PAD_Y * 2.0,
    );
    let label_galley = std::sync::Arc::new(label_galley);
    let value_galley = std::sync::Arc::new(value_galley);
    let (rect, _response) = ui.allocate_at_least(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            CornerRadius::same(theme::RADIUS_BTN),
            theme::accent_bg(),
        );
        let center_y = rect.center().y;
        let mut x = rect.left() + PAD_X;
        for galley in [label_galley.as_ref(), value_galley.as_ref()] {
            let top = center_y - galley.size().y / 2.0;
            painter.galley(egui::pos2(x, top), galley.clone(), theme::text_secondary());
            x += galley.size().x + GAP;
        }
    }
}

/// 单个词的小胶囊（版本号、许可、状态）。和 [`stat_chip`] 同一套"自己量再画"的写法，
/// 不用 `Frame::show`：后者在 `horizontal_wrapped` 里不参与换行判定，会把父 `max_rect`
/// 撑大（`stat_chip` 那条注释记着实测数字）。
pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32) {
    const PAD_X: f32 = 10.0;
    const PAD_Y: f32 = 5.0;
    let galley = egui::WidgetText::from(
        RichText::new(text)
            .strong()
            .size(theme::TEXT_CAPTION)
            .color(fg),
    )
    .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
    let size = galley.size() + Vec2::new(PAD_X * 2.0, PAD_Y * 2.0);
    let (rect, _response) = ui.allocate_at_least(size, Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(theme::RADIUS_BTN), bg);
        painter.galley(rect.center() - galley.size() / 2.0, galley, fg);
    }
}

/// 协议首字母/双字母缩写图标 + 数量胶囊徽标
pub fn protocol_stat_chip(
    ui: &mut Ui,
    protocol: &str,
    count: i64,
    is_active: bool,
) -> egui::Response {
    let lower = protocol.to_lowercase();
    let code: &str = match lower.as_str() {
        "all" | "全部" => "All",
        "vless" => "VL",
        "vmess" => "VM",
        "trojan" => "TR",
        "shadowsocks" | "ss" => "SS",
        "shadowsocksr" | "ssr" => "SR",
        "hysteria" | "hysteria2" | "hy2" => "HY",
        "wireguard" | "wg" => "WG",
        "masque" => "MQ",
        "tuic" => "TU",
        "snell" => "SN",
        "http" | "https" => "HT",
        "socks5" | "socks" => "S5",
        _ => {
            if protocol.len() >= 2 {
                &protocol[..2]
            } else if !protocol.is_empty() {
                protocol
            } else {
                "P"
            }
        }
    };

    // 统一采用主题中性层与选中强调层（避免协议色相过多）
    let (badge_bg, badge_fg) = if is_active {
        (theme::accent(), theme::on_primary())
    } else if code == "All" {
        (theme::panel_hover(), theme::text_primary())
    } else {
        (theme::surface_subtle(), theme::text_secondary())
    };

    const PAD_X: f32 = 7.0;
    const GAP: f32 = 6.0;
    let badge_w = if code.len() >= 3 { 25.0 } else { 21.0 };
    const BADGE_H: f32 = 16.0;

    let count_str = format!("{count}");
    let count_galley = egui::WidgetText::from(
        RichText::new(&count_str)
            .strong()
            .color(if is_active {
                theme::accent_strong()
            } else {
                theme::text_primary()
            })
            .size(theme::TEXT_CAPTION),
    )
    .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);

    let total_w = PAD_X * 2.0 + badge_w + GAP + count_galley.size().x;
    let total_h = theme::CONTROL_H;
    let size = egui::vec2(total_w, total_h);

    let (rect, response) = ui.allocate_at_least(size, Sense::click());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        let (bg, stroke) = if is_active {
            (theme::accent_bg(), Stroke::new(1.2_f32, theme::accent()))
        } else if response.hovered() {
            (
                theme::panel_hover(),
                Stroke::new(1.0_f32, theme::accent().gamma_multiply(0.5)),
            )
        } else {
            (theme::page_bg(), Stroke::new(1.0_f32, theme::border()))
        };

        painter.rect(
            rect,
            CornerRadius::same(theme::RADIUS_BTN),
            bg,
            stroke,
            egui::StrokeKind::Inside,
        );

        // 绘制双字母/All缩写徽标
        let badge_rect = egui::Rect::from_center_size(
            egui::pos2(rect.left() + PAD_X + badge_w / 2.0, rect.center().y),
            egui::vec2(badge_w, BADGE_H),
        );
        painter.rect_filled(badge_rect, CornerRadius::same(4), badge_bg);
        painter.rect_stroke(
            badge_rect,
            CornerRadius::same(4),
            Stroke::new(0.8_f32, badge_fg.gamma_multiply(0.4)),
            egui::StrokeKind::Inside,
        );

        let initial_galley = egui::WidgetText::from(
            RichText::new(code)
                .strong()
                .color(badge_fg)
                .size(theme::TEXT_MICRO),
        )
        .into_galley(ui, None, f32::INFINITY, egui::TextStyle::Body);
        let init_pos = egui::pos2(
            badge_rect.center().x - initial_galley.size().x / 2.0,
            badge_rect.center().y - initial_galley.size().y / 2.0,
        );
        painter.galley(init_pos, initial_galley, badge_fg);

        // 绘制数量文字
        let count_pos = egui::pos2(
            badge_rect.right() + GAP,
            rect.center().y - count_galley.size().y / 2.0,
        );
        painter.galley(count_pos, count_galley, theme::text_primary());
    }

    let tooltip = if protocol == "all" || protocol == "All" || protocol == "全部" {
        format!("全部节点：{} 个节点（点击展示全部）", count)
    } else {
        format!(
            "{} ({}) 协议：{} 个节点（点击快速筛选）",
            protocol.to_uppercase(),
            code,
            count
        )
    };
    response.on_hover_text(tooltip)
}

/// 卡片表头左边那个圆角方块图标底（40×40）。同 [`pill`]：直接画，不套 `Frame`。
pub fn icon_tile(ui: &mut Ui, icon: Icon, fg: Color32, bg: Color32) {
    const TILE: f32 = 40.0;
    const RADIUS: u8 = 13;
    let (rect, _response) = ui.allocate_exact_size(Vec2::splat(TILE), Sense::hover());
    if ui.is_rect_visible(rect) {
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(RADIUS), bg);
        crate::gui::icons::draw_icon(painter, rect.shrink(9.5), icon, fg);
    }
}

pub fn country_flag_and_name(code: &str) -> (&'static str, &'static str) {
    match code.to_ascii_uppercase().as_str() {
        "HK" => ("🇭🇰", "香港"),
        "JP" => ("🇯🇵", "日本"),
        "US" => ("🇺🇸", "美国"),
        "SG" => ("🇸🇬", "新加坡"),
        "TW" => ("🇨🇳", "台湾"),
        "KR" => ("🇰🇷", "韩国"),
        "GB" | "UK" => ("🇬🇧", "英国"),
        "DE" => ("🇩🇪", "德国"),
        "FR" => ("🇫🇷", "法国"),
        "CA" => ("🇨🇦", "加拿大"),
        "AU" => ("🇦🇺", "澳大利亚"),
        "RU" => ("🇷🇺", "俄罗斯"),
        "IN" => ("🇮🇳", "印度"),
        "NL" => ("🇳🇱", "荷兰"),
        "MY" => ("🇲🇾", "马来西亚"),
        "TH" => ("🇹🇭", "泰国"),
        "PH" => ("🇵🇭", "菲律宾"),
        "VN" => ("🇻🇳", "越南"),
        "TR" => ("🇹🇷", "土耳其"),
        _ => ("🌐", "其它"),
    }
}

/// 国家/地区两字母代码与统一中性色（方案 A 去彩虹化）
pub fn country_code_and_color(code: &str) -> (&'static str, Color32) {
    let abbr = match code.to_ascii_uppercase().as_str() {
        "HK" => "HK",
        "JP" => "JP",
        "US" => "US",
        "SG" => "SG",
        "TW" => "TW",
        "KR" => "KR",
        "GB" | "UK" => "UK",
        "DE" => "DE",
        "FR" => "FR",
        "CA" => "CA",
        "AU" => "AU",
        "CN" => "CN",
        "RU" => "RU",
        "IN" => "IN",
        "NL" => "NL",
        "MY" => "MY",
        "TH" => "TH",
        "PH" => "PH",
        "VN" => "VN",
        "TR" => "TR",
        _ => "GL",
    };
    (abbr, theme::text_secondary())
}

/// 方案 B：极简双色无框字母国旗标识 (Pure Typography Country Code)
pub fn render_country_code_badge(ui: &mut Ui, code: &str) -> egui::Response {
    let (code_str, color) = country_code_and_color(code);
    ui.add(egui::Label::new(
        RichText::new(code_str)
            .strong()
            .size(theme::TEXT_CAPTION)
            .color(color),
    ))
}
