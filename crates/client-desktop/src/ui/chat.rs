use egui::{Color32, CornerRadius, Pos2, Stroke};

use crate::theme::{HudLocale, HudPalette, HudTheme};

use super::format_unix_hhmm;
use super::painters::c32;
use super::state::{ChatUiState, UiAction};

/// Floating Session Text Chat drawer (`ChannelId::ControlSignaling` ChatMessage).
pub fn draw_chat_window(
    ctx: &egui::Context,
    state: &mut ChatUiState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }
    state.unread_count = 0;
    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();
    let mut keep_open = state.open;

    let win_w = 360.0f32;
    egui::Window::new(if zh { "会话聊天" } else { "Session Chat" })
        .id(egui::Id::new("prism_session_chat_win"))
        .open(&mut keep_open)
        .default_pos(Pos2::new(
            (ctx.content_rect().right() - win_w - 20.0).max(16.0),
            (ctx.content_rect().bottom() - 320.0).max(56.0),
        ))
        .default_width(win_w)
        .max_width(440.0)
        .default_height(290.0)
        .resizable(true)
        .frame(
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 248))
                .corner_radius(CornerRadius::same(12))
                .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                })
                .inner_margin(egui::Margin::same(12)),
        )
        .show(ctx, |ui| {
            egui::ScrollArea::vertical()
                .max_height((ui.available_height() - 48.0).max(160.0))
                .auto_shrink([false, false])
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    if state.messages.is_empty() {
                        ui.label(
                            egui::RichText::new(if zh {
                                "暂无消息。可与远端主控/被控端实时互发文本。"
                            } else {
                                "No messages yet. Send a quick note to the remote host."
                            })
                            .size(11.5)
                            .color(c32(pal.text_muted, 255)),
                        );
                    }
                    let list_w = ui.available_width().max(240.0);
                    let bubble_outer_w = (list_w * 0.84).max(190.0);
                    let bubble_inner_w = (bubble_outer_w - 22.0).max(160.0);
                    for msg in &state.messages {
                        let ts_label = format_unix_hhmm(msg.timestamp_unix);
                        let is_self = state.self_message_ids.contains(&msg.message_id);
                        let (bubble_fill, bubble_stroke, sender_col, display_sender) = if is_self {
                            (
                                c32(pal.accent, 42),
                                Stroke::new(1.0_f32, c32(pal.accent, 155)),
                                c32(pal.accent, 255),
                                if zh {
                                    "我".to_owned()
                                } else {
                                    "Me".to_owned()
                                },
                            )
                        } else if msg.from_host {
                            (
                                c32(pal.elevated_bg, 225),
                                Stroke::new(1.0_f32, c32(pal.status_lan, 140)),
                                c32(pal.status_lan, 255),
                                if zh {
                                    format!("被控端 · {}", msg.sender_name)
                                } else {
                                    format!("Host · {}", msg.sender_name)
                                },
                            )
                        } else {
                            (
                                c32(pal.elevated_bg, 195),
                                Stroke::new(1.0_f32, c32(pal.hairline, 210)),
                                c32(pal.text_secondary, 255),
                                msg.sender_name.clone(),
                            )
                        };
                        ui.horizontal(|ui| {
                            if is_self {
                                ui.add_space((list_w - bubble_outer_w).max(0.0));
                            }
                            egui::Frame::new()
                                .fill(bubble_fill)
                                .stroke(bubble_stroke)
                                .corner_radius(CornerRadius::same(10))
                                .inner_margin(egui::Margin::symmetric(10, 7))
                                .show(ui, |ui| {
                                    ui.vertical(|ui| {
                                        ui.set_width(bubble_inner_w);
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(&display_sender)
                                                    .strong()
                                                    .size(11.0)
                                                    .color(sender_col),
                                            );
                                            if !ts_label.is_empty() {
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(
                                                        egui::Align::Center,
                                                    ),
                                                    |ui| {
                                                        ui.label(
                                                            egui::RichText::new(&ts_label)
                                                                .monospace()
                                                                .size(9.5)
                                                                .color(c32(pal.text_muted, 220)),
                                                        );
                                                    },
                                                );
                                            }
                                        });
                                        ui.add_space(2.0);
                                        ui.add(
                                            egui::Label::new(
                                                egui::RichText::new(&msg.text)
                                                    .size(12.0)
                                                    .color(c32(pal.text_primary, 255)),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                        });
                        ui.add_space(5.0);
                    }
                });
            ui.add_space(4.0);
            ui.separator();
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let input_w = (ui.available_width() - 64.0).max(160.0);
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.input)
                        .desired_width(input_w)
                        .hint_text(if zh {
                            "输入消息，回车发送…"
                        } else {
                            "Type a message, Enter to send…"
                        }),
                );
                let submitted_via_enter =
                    resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let send_pressed =
                    submitted_via_enter || ui.button(if zh { "发送" } else { "Send" }).clicked();
                if send_pressed && !state.input.trim().is_empty() {
                    let text = state.input.trim().to_owned();
                    state.input.clear();
                    actions.push(UiAction::SendChatMessage(text));
                    if submitted_via_enter {
                        resp.request_focus();
                    }
                }
            });
        });

    state.open = keep_open;
    actions
}
