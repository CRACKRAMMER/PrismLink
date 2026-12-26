use std::time::Instant;

use egui::{Color32, CornerRadius, Pos2, Stroke, Vec2};
use prismlink_client_core::{ClientAnnotationAction, ClientAnnotationEvent};

use crate::theme::{HudLocale, HudPalette, HudTheme};

use super::painters::c32;
use super::{UiAction, WhiteboardStroke, WhiteboardTool, WhiteboardUiState};

const WHITEBOARD_PALETTE: [Color32; 5] = [
    Color32::from_rgb(239, 68, 68),
    Color32::from_rgb(34, 211, 238),
    Color32::from_rgb(250, 204, 21),
    Color32::from_rgb(34, 197, 94),
    Color32::from_rgb(248, 250, 252),
];

/// Transparent full-canvas Whiteboard + Fading Laser Pointer overlay.
pub fn draw_whiteboard_overlay(
    ctx: &egui::Context,
    state: &mut WhiteboardUiState,
    display_id: u32,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let now = Instant::now();
    // Expire fading laser pointer after 1.5s
    if let Some((_, ts)) = state.laser_pos
        && now.duration_since(ts) > std::time::Duration::from_millis(1500)
    {
        state.laser_pos = None;
    }

    let screen = ctx.content_rect();
    let has_content =
        !state.strokes.is_empty() || state.active_stroke.is_some() || state.laser_pos.is_some();

    if !state.active && !has_content {
        return actions;
    }

    // 1. Always render existing strokes & fading laser dot on a non-blocking foreground painter
    let fg = ctx.layer_painter(egui::LayerId::new(
        egui::Order::Foreground,
        egui::Id::new("prism_whiteboard_strokes"),
    ));
    let to_screen = |nx: f32, ny: f32| -> Pos2 {
        Pos2::new(
            screen.left() + nx.clamp(0.0, 1.0) * screen.width(),
            screen.top() + ny.clamp(0.0, 1.0) * screen.height(),
        )
    };
    for st in state.strokes.iter().chain(state.active_stroke.iter()) {
        if st.points.len() >= 2 {
            let pts: Vec<Pos2> = st.points.iter().map(|&(x, y)| to_screen(x, y)).collect();
            fg.add(egui::Shape::line(pts, Stroke::new(st.width, st.color)));
        }
    }
    let cur_color = WHITEBOARD_PALETTE[state.color_idx % WHITEBOARD_PALETTE.len()];
    if let Some(((lx, ly), ts)) = state.laser_pos {
        let age = now.duration_since(ts).as_secs_f32();
        let alpha = ((1.0 - age / 1.5).clamp(0.0, 1.0) * 235.0) as u8;
        let center = to_screen(lx, ly);
        fg.circle_filled(
            center,
            11.0,
            Color32::from_rgba_unmultiplied(cur_color.r(), cur_color.g(), cur_color.b(), alpha / 3),
        );
        fg.circle_filled(
            center,
            5.0,
            Color32::from_rgba_unmultiplied(cur_color.r(), cur_color.g(), cur_color.b(), alpha),
        );
    }

    if !state.active {
        return actions;
    }

    // 2. Interactive transparent canvas capturing pointer drags when Whiteboard mode is ON
    egui::Area::new(egui::Id::new("prism_whiteboard_canvas"))
        .fixed_pos(screen.min)
        .order(egui::Order::Middle)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
            let color_argb =
                u32::from_be_bytes([cur_color.a(), cur_color.r(), cur_color.g(), cur_color.b()]);
            if let Some(pos) = resp.interact_pointer_pos() {
                let nx = ((pos.x - screen.left()) / screen.width().max(1.0)).clamp(0.0, 1.0);
                let ny = ((pos.y - screen.top()) / screen.height().max(1.0)).clamp(0.0, 1.0);
                match state.tool {
                    WhiteboardTool::Pen => {
                        if resp.drag_started() {
                            let sid = state.next_stroke_id;
                            state.next_stroke_id += 1;
                            state.active_stroke = Some(WhiteboardStroke {
                                stroke_id: sid,
                                color: cur_color,
                                width: state.stroke_width,
                                points: vec![(nx, ny)],
                            });
                        } else if resp.dragged()
                            && let Some(st) = &mut state.active_stroke
                            && st.points.len() < 512
                        {
                            let should_push = st
                                .points
                                .last()
                                .is_none_or(|&(px, py)| (px - nx).hypot(py - ny) >= 0.002);
                            if should_push {
                                st.points.push((nx, ny));
                            }
                        }
                    }
                    WhiteboardTool::Line => {
                        if resp.drag_started() {
                            let sid = state.next_stroke_id;
                            state.next_stroke_id += 1;
                            state.active_stroke = Some(WhiteboardStroke {
                                stroke_id: sid,
                                color: cur_color,
                                width: state.stroke_width,
                                points: vec![(nx, ny), (nx, ny)],
                            });
                        } else if resp.dragged()
                            && let Some(st) = &mut state.active_stroke
                            && st.points.len() >= 2
                        {
                            st.points[1] = (nx, ny);
                        }
                    }
                    WhiteboardTool::Rect => {
                        if resp.drag_started() {
                            let sid = state.next_stroke_id;
                            state.next_stroke_id += 1;
                            state.active_stroke = Some(WhiteboardStroke {
                                stroke_id: sid,
                                color: cur_color,
                                width: state.stroke_width,
                                points: vec![(nx, ny), (nx, ny), (nx, ny), (nx, ny), (nx, ny)],
                            });
                        } else if resp.dragged()
                            && let Some(st) = &mut state.active_stroke
                            && !st.points.is_empty()
                        {
                            let (sx, sy) = st.points[0];
                            st.points = vec![(sx, sy), (nx, sy), (nx, ny), (sx, ny), (sx, sy)];
                        }
                    }
                    WhiteboardTool::Laser => {
                        if resp.dragged() || resp.clicked() {
                            state.laser_pos = Some(((nx, ny), now));
                            actions.push(UiAction::SendAnnotation(ClientAnnotationEvent {
                                stroke_id: 0,
                                action: ClientAnnotationAction::Laser,
                                display_id,
                                color_argb,
                                stroke_width: 10.0,
                                points: vec![(nx, ny)],
                                from_host: false,
                            }));
                        }
                    }
                }
            }
            if resp.drag_stopped()
                && let Some(finished) = state.active_stroke.take()
                && finished.points.len() >= 2
                && finished
                    .points
                    .windows(2)
                    .any(|w| (w[0].0 - w[1].0).hypot(w[0].1 - w[1].1) >= 0.002)
            {
                let ev = ClientAnnotationEvent {
                    stroke_id: finished.stroke_id,
                    action: ClientAnnotationAction::Stroke,
                    display_id,
                    color_argb,
                    stroke_width: finished.width,
                    points: finished.points.clone(),
                    from_host: false,
                };
                state.strokes.push(finished);
                actions.push(UiAction::SendAnnotation(ev));
            }
        });

    // 3. Compact floating Whiteboard toolbar (Bottom-Center)
    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();
    egui::Area::new(egui::Id::new("prism_whiteboard_toolbar"))
        .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -18.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 245))
                .corner_radius(CornerRadius::same(12))
                .stroke(Stroke::new(1.0_f32, c32(pal.accent, 210)))
                .inner_margin(egui::Margin::symmetric(12, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        for (tool_opt, lbl_zh, lbl_en) in [
                            (WhiteboardTool::Pen, "画笔", "Pen"),
                            (WhiteboardTool::Line, "直线", "Line"),
                            (WhiteboardTool::Rect, "矩形", "Rect"),
                            (WhiteboardTool::Laser, "激光笔", "Laser"),
                        ] {
                            let btn = egui::Button::new(if zh { lbl_zh } else { lbl_en })
                                .selected(state.tool == tool_opt);
                            if ui.add(btn).clicked() {
                                state.tool = tool_opt;
                            }
                        }
                        ui.separator();
                        for (idx, col) in WHITEBOARD_PALETTE.iter().enumerate() {
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                            ui.painter().circle_filled(rect.center(), 6.5, *col);
                            if state.color_idx == idx {
                                ui.painter().circle_stroke(
                                    rect.center(),
                                    8.0,
                                    Stroke::new(1.5_f32, c32(pal.text_primary, 255)),
                                );
                            }
                            if resp.clicked() {
                                state.color_idx = idx;
                            }
                        }
                        ui.separator();
                        if ui.small_button(if zh { "撤销" } else { "Undo" }).clicked()
                            && let Some(popped) = state.strokes.pop()
                        {
                            actions.push(UiAction::SendAnnotation(ClientAnnotationEvent {
                                stroke_id: popped.stroke_id,
                                action: ClientAnnotationAction::Undo,
                                display_id,
                                color_argb: 0,
                                stroke_width: 0.0,
                                points: Vec::new(),
                                from_host: false,
                            }));
                        }
                        if ui.small_button(if zh { "清空" } else { "Clear" }).clicked() {
                            state.strokes.clear();
                            state.active_stroke = None;
                            state.laser_pos = None;
                            actions.push(UiAction::SendAnnotation(ClientAnnotationEvent {
                                stroke_id: 0,
                                action: ClientAnnotationAction::Clear,
                                display_id,
                                color_argb: 0,
                                stroke_width: 0.0,
                                points: Vec::new(),
                                from_host: false,
                            }));
                        }
                        if ui
                            .small_button(if zh { "退出批注" } else { "Done" })
                            .clicked()
                        {
                            actions.push(UiAction::ToggleWhiteboard);
                        }
                    });
                });
        });

    actions
}
