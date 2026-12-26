use egui::{Color32, CornerRadius, Pos2, Rect, Stroke, Vec2};

use crate::theme::{HudPalette, RgbColor};

pub(super) fn c32(c: RgbColor, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, alpha)
}

/// Crisp vector Prism diamond emblem painted with `egui::Painter` (replaces raw `◆`).
pub(super) fn paint_prism_mark(ui: &mut egui::Ui, size: f32, accent: Color32, highlight: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let c = rect.center();
    let r = size * 0.44;
    let pts = vec![
        Pos2::new(c.x, c.y - r),
        Pos2::new(c.x + r, c.y),
        Pos2::new(c.x, c.y + r),
        Pos2::new(c.x - r, c.y),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(pts, accent, Stroke::NONE));
    let inner_r = r * 0.44;
    let inner = vec![
        Pos2::new(c.x, c.y - inner_r),
        Pos2::new(c.x + inner_r, c.y),
        Pos2::new(c.x, c.y + inner_r),
        Pos2::new(c.x - inner_r, c.y),
    ];
    ui.painter()
        .add(egui::Shape::convex_polygon(inner, highlight, Stroke::NONE));
}

/// Anti-aliased vector status dot with optional subtle outer halo (replaces raw `●` / `○`).
pub(super) fn paint_status_dot(ui: &mut egui::Ui, color: Color32, hollow: bool) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    let p = ui.painter();
    if hollow {
        p.circle_stroke(rect.center(), 3.6, Stroke::new(1.4_f32, color));
    } else {
        let halo = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), color.a() / 4);
        p.circle_filled(rect.center(), 5.0, halo);
        p.circle_filled(rect.center(), 3.4, color);
    }
}

/// Crisp vector folder icon for Dual-Pane File Browser (replaces `[D]`).
pub(super) fn paint_folder_icon(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 12.0), egui::Sense::hover());
    let p = ui.painter();
    let tab = Rect::from_min_max(
        Pos2::new(rect.left() + 0.5, rect.top() + 1.0),
        Pos2::new(rect.left() + 6.2, rect.top() + 3.6),
    );
    let body = Rect::from_min_max(
        Pos2::new(rect.left() + 0.5, rect.top() + 3.0),
        Pos2::new(rect.right() - 0.5, rect.bottom() - 0.8),
    );
    let fill = Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 52);
    p.rect_filled(tab, CornerRadius::same(2), fill);
    p.rect_filled(body, CornerRadius::same(2), fill);
    p.rect_stroke(
        body,
        CornerRadius::same(2),
        Stroke::new(1.2_f32, color),
        egui::StrokeKind::Inside,
    );
}

/// Crisp vector document icon for Dual-Pane File Browser.
pub(super) fn paint_file_icon(ui: &mut egui::Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 12.0), egui::Sense::hover());
    let p = ui.painter();
    let page = Rect::from_min_max(
        Pos2::new(rect.left() + 2.5, rect.top() + 0.5),
        Pos2::new(rect.right() - 2.5, rect.bottom() - 0.5),
    );
    p.rect_stroke(
        page,
        CornerRadius::same(2),
        Stroke::new(1.15_f32, color),
        egui::StrokeKind::Inside,
    );
    let line_stroke = Stroke::new(
        1.0_f32,
        Color32::from_rgba_unmultiplied(color.r(), color.g(), color.b(), 170),
    );
    p.line_segment(
        [
            Pos2::new(page.left() + 2.2, page.top() + 4.5),
            Pos2::new(page.right() - 2.2, page.top() + 4.5),
        ],
        line_stroke,
    );
    p.line_segment(
        [
            Pos2::new(page.left() + 2.2, page.top() + 7.5),
            Pos2::new(page.right() - 3.4, page.top() + 7.5),
        ],
        line_stroke,
    );
}

/// Crisp vector disclosure chevron (replaces `▼` / `▶`).
pub(super) fn paint_chevron(ui: &mut egui::Ui, expanded: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let stroke = Stroke::new(1.5_f32, color);
    if expanded {
        p.line_segment(
            [Pos2::new(c.x - 3.2, c.y - 1.5), Pos2::new(c.x, c.y + 2.0)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x, c.y + 2.0), Pos2::new(c.x + 3.2, c.y - 1.5)],
            stroke,
        );
    } else {
        p.line_segment(
            [Pos2::new(c.x - 1.5, c.y - 3.2), Pos2::new(c.x + 2.0, c.y)],
            stroke,
        );
        p.line_segment(
            [Pos2::new(c.x + 2.0, c.y), Pos2::new(c.x - 1.5, c.y + 3.2)],
            stroke,
        );
    }
}

/// Crisp vector OK checkmark or warning exclamation triangle (replaces `✓`, `!`, `⚠`).
pub(super) fn paint_status_glyph(ui: &mut egui::Ui, ok: bool, ok_col: Color32, warn_col: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    if ok {
        let s = Stroke::new(1.7_f32, ok_col);
        p.line_segment(
            [
                Pos2::new(c.x - 3.6, c.y + 0.2),
                Pos2::new(c.x - 1.0, c.y + 2.9),
            ],
            s,
        );
        p.line_segment(
            [
                Pos2::new(c.x - 1.0, c.y + 2.9),
                Pos2::new(c.x + 3.8, c.y - 2.6),
            ],
            s,
        );
    } else {
        let s = Stroke::new(1.4_f32, warn_col);
        let top = Pos2::new(c.x, c.y - 4.4);
        let bl = Pos2::new(c.x - 4.4, c.y + 3.8);
        let br = Pos2::new(c.x + 4.4, c.y + 3.8);
        p.line_segment([top, br], s);
        p.line_segment([br, bl], s);
        p.line_segment([bl, top], s);
        p.line_segment([Pos2::new(c.x, c.y - 1.4), Pos2::new(c.x, c.y + 1.0)], s);
        p.circle_filled(Pos2::new(c.x, c.y + 2.5), 0.85, warn_col);
    }
}

/// Crisp vector directional upload/download arrow (replaces `↑` / `↓`).
pub(super) fn paint_arrow_dir(ui: &mut egui::Ui, up: bool, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(11.0), egui::Sense::hover());
    let p = ui.painter();
    let c = rect.center();
    let s = Stroke::new(1.5_f32, color);
    p.line_segment([Pos2::new(c.x, c.y - 3.6), Pos2::new(c.x, c.y + 3.6)], s);
    if up {
        p.line_segment(
            [Pos2::new(c.x - 2.8, c.y - 0.8), Pos2::new(c.x, c.y - 3.6)],
            s,
        );
        p.line_segment(
            [Pos2::new(c.x + 2.8, c.y - 0.8), Pos2::new(c.x, c.y - 3.6)],
            s,
        );
    } else {
        p.line_segment(
            [Pos2::new(c.x - 2.8, c.y + 0.8), Pos2::new(c.x, c.y + 3.6)],
            s,
        );
        p.line_segment(
            [Pos2::new(c.x + 2.8, c.y + 0.8), Pos2::new(c.x, c.y + 3.6)],
            s,
        );
    }
}

/// Small vector X button (replaces raw `✕`).
pub(super) fn vector_close_button(
    ui: &mut egui::Ui,
    color: Color32,
    hover_color: Color32,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::click());
    let c = rect.center();
    let col = if resp.hovered() { hover_color } else { color };
    let s = Stroke::new(1.6_f32, col);
    ui.painter().line_segment(
        [
            Pos2::new(c.x - 3.5, c.y - 3.5),
            Pos2::new(c.x + 3.5, c.y + 3.5),
        ],
        s,
    );
    ui.painter().line_segment(
        [
            Pos2::new(c.x + 3.5, c.y - 3.5),
            Pos2::new(c.x - 3.5, c.y + 3.5),
        ],
        s,
    );
    resp
}

#[derive(Clone, Copy)]
pub(super) enum AndroidNavGlyph {
    Back,
    Home,
    Recents,
    Notifications,
    Power,
    Rotate,
}

pub(super) fn android_nav_vector_button(
    ui: &mut egui::Ui,
    enabled: bool,
    glyph: AndroidNavGlyph,
    suffix: Option<&str>,
    tip: &str,
    pal: HudPalette,
) -> bool {
    let icon_w = 14.0_f32;
    let extra_w = suffix.map_or(0.0, |s| (s.len() as f32) * 6.5 + 3.0);
    let size = Vec2::new(icon_w + extra_w + 12.0, 22.0);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hovered = enabled && resp.hovered();
    let fill = if !enabled {
        c32(pal.elevated_bg, 90)
    } else if resp.is_pointer_button_down_on() {
        c32(pal.accent, 90)
    } else if hovered {
        c32(pal.elevated_bg, 230)
    } else {
        c32(pal.elevated_bg, 155)
    };
    let stroke_col = if hovered {
        c32(pal.accent, 190)
    } else {
        c32(pal.hairline, 180)
    };
    let fg = if enabled {
        c32(pal.text_primary, 245)
    } else {
        c32(pal.text_muted, 150)
    };
    let painter = ui.painter();
    painter.rect(
        rect,
        CornerRadius::same(6),
        fill,
        Stroke::new(1.0_f32, stroke_col),
        egui::StrokeKind::Inside,
    );
    let cx = rect.left() + 6.0 + icon_w * 0.5;
    let cy = rect.center().y;
    let s = Stroke::new(1.4_f32, fg);
    match glyph {
        AndroidNavGlyph::Back => {
            painter.add(egui::Shape::closed_line(
                vec![
                    Pos2::new(cx - 4.0, cy),
                    Pos2::new(cx + 3.5, cy - 4.2),
                    Pos2::new(cx + 3.5, cy + 4.2),
                ],
                s,
            ));
        }
        AndroidNavGlyph::Home => {
            painter.circle_stroke(Pos2::new(cx, cy), 4.2, s);
        }
        AndroidNavGlyph::Recents => {
            painter.rect_stroke(
                egui::Rect::from_center_size(Pos2::new(cx, cy), Vec2::splat(7.8)),
                CornerRadius::same(1),
                s,
                egui::StrokeKind::Middle,
            );
        }
        AndroidNavGlyph::Notifications => {
            painter.line_segment([Pos2::new(cx, cy - 4.2), Pos2::new(cx, cy + 3.6)], s);
            painter.line_segment([Pos2::new(cx - 3.2, cy + 0.6), Pos2::new(cx, cy + 4.0)], s);
            painter.line_segment([Pos2::new(cx + 3.2, cy + 0.6), Pos2::new(cx, cy + 4.0)], s);
        }
        AndroidNavGlyph::Power => {
            painter.line_segment([Pos2::new(cx, cy - 4.5), Pos2::new(cx, cy + 0.2)], s);
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let deg = -55.0 + (i as f32) * (290.0 / 12.0);
                    let rad = deg.to_radians();
                    Pos2::new(cx + 4.0 * rad.cos(), cy + 0.5 + 4.0 * rad.sin())
                })
                .collect();
            painter.add(egui::Shape::line(pts, s));
        }
        AndroidNavGlyph::Rotate => {
            let pts: Vec<Pos2> = (0..=12)
                .map(|i| {
                    let deg = -140.0 + (i as f32) * (260.0 / 12.0);
                    let rad = deg.to_radians();
                    Pos2::new(cx + 4.0 * rad.cos(), cy + 4.0 * rad.sin())
                })
                .collect();
            if let Some(&end) = pts.last() {
                painter.add(egui::Shape::line(pts, s));
                painter.line_segment([end, Pos2::new(end.x - 3.2, end.y - 0.8)], s);
                painter.line_segment([end, Pos2::new(end.x + 0.4, end.y - 3.4)], s);
            }
        }
    }
    if let Some(txt) = suffix {
        painter.text(
            Pos2::new(rect.left() + 6.0 + icon_w + 3.0, cy),
            egui::Align2::LEFT_CENTER,
            txt,
            egui::FontId::proportional(10.5),
            fg,
        );
    }
    resp.on_hover_text(tip).clicked()
}

/// Prism Family custom vector checkbox for `egui`:
/// 16x16 rounded-5px box with crisp border contrast in both Dark/Light themes and an optically
/// centered pure-white anti-aliased polyline checkmark (never clipped or misaligned).
pub(super) fn prism_checkbox(
    ui: &mut egui::Ui,
    checked: &mut bool,
    label: impl Into<egui::WidgetText>,
    enabled: bool,
    pal: HudPalette,
) -> egui::Response {
    let widget_text: egui::WidgetText = label.into();
    ui.add_enabled_ui(enabled, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let (rect, mut resp) =
                ui.allocate_exact_size(Vec2::new(16.0, 16.0), egui::Sense::click());
            let label_resp = ui.add(egui::Label::new(widget_text).sense(egui::Sense::click()));
            if resp.clicked() || label_resp.clicked() {
                *checked = !*checked;
                resp.mark_changed();
            }
            let hovered = resp.hovered() || label_resp.hovered();
            let alpha = if enabled { 255 } else { 115 };
            let painter = ui.painter();
            if *checked {
                painter.rect_filled(rect, CornerRadius::same(4), c32(pal.accent, alpha));
                if hovered && enabled {
                    painter.rect_stroke(
                        rect.expand(1.0),
                        CornerRadius::same(5),
                        Stroke::new(1.2_f32, c32(pal.accent, 180)),
                        egui::StrokeKind::Outside,
                    );
                }
                // Optically centered checkmark inside 16x16 box (padding ~3.5px on every side)
                let p0 = Pos2::new(rect.left() + 3.6, rect.top() + 8.2);
                let p1 = Pos2::new(rect.left() + 6.7, rect.top() + 11.4);
                let p2 = Pos2::new(rect.left() + 12.4, rect.top() + 4.9);
                let stroke = Stroke::new(2.0_f32, c32(pal.accent_fg, alpha));
                painter.line_segment([p0, p1], stroke);
                painter.line_segment([p1, p2], stroke);
            } else {
                painter.rect_filled(rect, CornerRadius::same(4), c32(pal.canvas_bg, alpha));
                let border_color = if hovered && enabled {
                    c32(pal.accent, 230)
                } else {
                    c32(pal.text_muted, 185)
                };
                painter.rect_stroke(
                    rect,
                    CornerRadius::same(4),
                    Stroke::new(1.4_f32, border_color),
                    egui::StrokeKind::Inside,
                );
            }
            resp.union(label_resp)
        })
        .inner
    })
    .inner
}

pub(super) fn subcard_frame(pal: HudPalette) -> egui::Frame {
    egui::Frame::new()
        .fill(c32(pal.elevated_bg, 155))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 180)))
        .inner_margin(egui::Margin::symmetric(10, 8))
}
