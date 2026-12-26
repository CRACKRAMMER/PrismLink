use egui::{CornerRadius, FontId, Stroke, Vec2};
use prismlink_media_common::{AudioChannelLayout, ScenePreset, VideoCodec};
use prismlink_net::format_mac;

use crate::theme::HudPalette;

use super::audio_layout_short;
use super::painters::{c32, paint_prism_mark, paint_status_dot, prism_checkbox};
use super::state::{DashboardState, UiAction};

/// Draw the launch Dashboard (shown only when not actively streaming).
pub fn draw_dashboard(ctx: &egui::Context, state: &mut DashboardState) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let pal = HudPalette::for_theme(state.theme);
    let zh = state.locale.is_zh();
    let online_count = state.host_cards.iter().filter(|c| c.online).count();
    let offline_count = state.host_cards.len().saturating_sub(online_count);

    egui::TopBottomPanel::top("prism_top_bar")
        .frame(
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 255))
                .inner_margin(egui::Margin::symmetric(16, 10))
                .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255))),
        )
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                paint_prism_mark(ui, 16.0, c32(pal.accent, 255), c32(pal.status_p2p, 235));
                ui.label(
                    egui::RichText::new("PrismLink")
                        .strong()
                        .size(16.0)
                        .color(c32(pal.text_primary, 255)),
                );
                ui.separator();
                ui.label(
                    egui::RichText::new(if zh {
                        format!("{online_count} 在线 · {offline_count} 已保存离线")
                    } else {
                        format!("{online_count} Online · {offline_count} Saved Offline")
                    })
                    .monospace()
                    .color(c32(pal.text_secondary, 255)),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui
                        .button(if zh {
                            "刷新局域网 / Tailscale"
                        } else {
                            "Refresh LAN + Tailscale"
                        })
                        .clicked()
                    {
                        actions.push(UiAction::RefreshDiscovery);
                    }
                });
            });
        });

    egui::CentralPanel::default()
        .frame(
            egui::Frame::new()
                .fill(c32(pal.canvas_bg, 255))
                .inner_margin(egui::Margin::same(20)),
        )
        .show(ctx, |ui| {
            // Quick Direct Connect + Stream Configuration Card
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 255))
                .corner_radius(CornerRadius::same(10))
                .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255)))
                .inner_margin(egui::Margin::same(14))
                .show(ui, |ui| {
                    ui.label(
                        egui::RichText::new(if zh {
                            "快速直连与串流预设"
                        } else {
                            "QUICK CONNECT & STREAM PROFILE"
                        })
                        .monospace()
                        .size(11.0)
                        .color(c32(pal.text_muted, 255)),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(if zh { "主机 TCP:" } else { "Host TCP:" });
                        ui.add(
                            egui::TextEdit::singleline(&mut state.direct_addr)
                                .desired_width(180.0)
                                .font(FontId::monospace(13.0)),
                        );
                        ui.label(if zh { "编码:" } else { "Codec:" });
                        egui::ComboBox::from_id_salt("codec_sel")
                            .width(72.0)
                            .selected_text(format!("{:?}", state.selected_codec))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::Hevc,
                                    "HEVC",
                                );
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::H264,
                                    "H.264",
                                );
                                ui.selectable_value(
                                    &mut state.selected_codec,
                                    VideoCodec::Av1,
                                    "AV1",
                                );
                            });
                        ui.label(if zh { "声道:" } else { "Audio:" });
                        egui::ComboBox::from_id_salt("audio_sel")
                            .width(72.0)
                            .selected_text(audio_layout_short(state.selected_audio_layout))
                            .show_ui(ui, |ui| {
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Stereo20,
                                    if zh { "2.0 立体声" } else { "2.0 Stereo" },
                                );
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Surround51,
                                    if zh { "5.1 环绕声" } else { "5.1 Surround" },
                                );
                                ui.selectable_value(
                                    &mut state.selected_audio_layout,
                                    AudioChannelLayout::Surround71,
                                    if zh { "7.1 环绕声" } else { "7.1 Surround" },
                                );
                            });
                        if ui
                            .button(
                                egui::RichText::new(if zh { "连接" } else { "Connect" })
                                    .strong()
                                    .color(c32(pal.status_lan, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ConnectDirect {
                                addr: state.direct_addr.clone(),
                                udp_port: state.direct_udp_port,
                                preset: state.selected_preset,
                                codec: state.selected_codec,
                                audio_layout: state.selected_audio_layout,
                                prefer_hdr10: state.prefer_hdr10,
                                prefer_yuv444: state.prefer_yuv444,
                            });
                        }
                    });

                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        let prev = state.selected_preset;
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::FpsEsports,
                            "1080p · 120Hz",
                        );
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::Studio444,
                            "4:4:4 · 60Hz",
                        );
                        ui.selectable_value(
                            &mut state.selected_preset,
                            ScenePreset::MobileEco,
                            if zh {
                                "1080p · 60Hz (省流)"
                            } else {
                                "1080p · 60Hz (Eco)"
                            },
                        );
                        if state.selected_preset != prev {
                            state.prefer_yuv444 = state.selected_preset == ScenePreset::Studio444;
                        }
                        ui.separator();
                        prism_checkbox(ui, &mut state.prefer_hdr10, "HDR", true, pal);
                        prism_checkbox(ui, &mut state.prefer_yuv444, "YUV 4:4:4", true, pal)
                            .on_hover_text(if zh {
                                "主机 GPU 支持时优先硬件 4:4:4；否则自动协商软件 4:4:4（≤60fps + 静帧降频 + 对称软解）。"
                            } else {
                                "Uses HW 4:4:4 when Host GPU supports it; otherwise automatically negotiates SW 4:4:4 (<=60fps + static-frame downclock + symmetric client SW decode)."
                            });
                    });
                });

            if let Some(msg) = &state.status_banner {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(msg)
                        .monospace()
                        .color(c32(pal.status_derp, 255)),
                );
            }

            ui.add_space(14.0);
            ui.label(
                egui::RichText::new(if zh {
                    "已发现与保存的主机（LAN mDNS · TAILSCALE · WOL）"
                } else {
                    "DISCOVERED & SAVED HOSTS (LAN mDNS · TAILSCALE · WOL)"
                })
                .monospace()
                .size(11.0)
                .color(c32(pal.text_muted, 255)),
            );
            ui.add_space(6.0);

            if state.host_cards.is_empty() {
                ui.label(
                    egui::RichText::new(if zh {
                        "暂未发现 LAN / Tailscale 主机，可点击右上角“刷新”或使用上方快速直连。"
                    } else {
                        "No LAN/Tailscale hosts discovered yet. Click 'Refresh LAN + Tailscale' or use Quick Connect above."
                    })
                    .color(c32(pal.text_secondary, 255)),
                );
            } else {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    for card in &state.host_cards {
                        egui::Frame::new()
                            .fill(c32(pal.surface_bg, 255))
                            .corner_radius(CornerRadius::same(10))
                            .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255)))
                            .inner_margin(egui::Margin::same(12))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.horizontal(|ui| {
                                            ui.label(
                                                egui::RichText::new(&card.display_name)
                                                    .strong()
                                                    .size(14.5)
                                                    .color(c32(pal.text_primary, 255)),
                                            );
                                            if !card.online {
                                                paint_status_dot(ui, c32(pal.text_muted, 220), true);
                                                ui.label(
                                                    egui::RichText::new(if zh {
                                                        "离线"
                                                    } else {
                                                        "Offline"
                                                    })
                                                    .monospace()
                                                    .size(11.0)
                                                    .color(c32(pal.text_muted, 255)),
                                                );
                                            } else {
                                                if card.has_lan {
                                                    paint_status_dot(ui, c32(pal.status_lan, 255), false);
                                                    ui.label(
                                                        egui::RichText::new(if zh {
                                                            "LAN 直连"
                                                        } else {
                                                            "LAN Direct"
                                                        })
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(c32(pal.status_lan, 255)),
                                                    );
                                                }
                                                if card.has_tailscale_p2p {
                                                    paint_status_dot(ui, c32(pal.status_p2p, 255), false);
                                                    ui.label(
                                                        egui::RichText::new("Tailscale P2P")
                                                            .monospace()
                                                            .size(11.0)
                                                            .color(c32(pal.status_p2p, 255)),
                                                    );
                                                }
                                                if let Some(derp) = &card.derp_region {
                                                    paint_status_dot(ui, c32(pal.status_derp, 255), false);
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "DERP ({derp})"
                                                        ))
                                                        .monospace()
                                                        .size(11.0)
                                                        .color(c32(pal.status_derp, 255)),
                                                    );
                                                }
                                            }
                                        });
                                        let mac_str = card
                                            .wol_mac
                                            .map(|m| format!(" · WoL {}", format_mac(m)))
                                            .unwrap_or_default();
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                format!(
                                                    "{} | {} | {} 个端点{}",
                                                    card.host_id.short_fingerprint(),
                                                    card.platform_os,
                                                    card.endpoints.len(),
                                                    mac_str
                                                )
                                            } else {
                                                format!(
                                                    "{} | {} | {} endpoints{}",
                                                    card.host_id.short_fingerprint(),
                                                    card.platform_os,
                                                    card.endpoints.len(),
                                                    mac_str
                                                )
                                            })
                                            .monospace()
                                            .size(11.0)
                                            .color(c32(pal.text_muted, 255)),
                                        );
                                    });
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            if !card.endpoints.is_empty()
                                                && ui
                                                    .button(
                                                        egui::RichText::new(if zh {
                                                            "连接"
                                                        } else {
                                                            "Connect"
                                                        })
                                                        .color(if card.online {
                                                            c32(pal.status_lan, 255)
                                                        } else {
                                                            c32(pal.text_secondary, 255)
                                                        }),
                                                    )
                                                    .clicked()
                                            {
                                                actions.push(UiAction::ConnectCard {
                                                    card: Box::new(card.clone()),
                                                    preset: state.selected_preset,
                                                    codec: state.selected_codec,
                                                    audio_layout: state.selected_audio_layout,
                                                    prefer_hdr10: state.prefer_hdr10,
                                                    prefer_yuv444: state.prefer_yuv444,
                                                });
                                            }
                                            if let Some(mac) = card.wol_mac
                                                && !card.online
                                                && ui
                                                    .button(
                                                        egui::RichText::new(if zh {
                                                            "唤醒 (WoL)"
                                                        } else {
                                                            "Wake (WoL)"
                                                        })
                                                        .color(c32(pal.status_derp, 255)),
                                                    )
                                                    .clicked()
                                            {
                                                actions.push(UiAction::WakeOnLan {
                                                    display_name: card.display_name.clone(),
                                                    mac,
                                                });
                                            }
                                        },
                                    );
                                });
                            });
                        ui.add_space(6.0);
                    }
                });
            }
        });

    // 6-digit PIN / Unattended Password pairing modal (mutually exclusive with Host input forwarding)
    if let Some(modal) = &mut state.pin_prompt {
        let mut submit_pin = None;
        let mut submit_pw = None;
        let mut cancelled = false;
        egui::Window::new(if zh {
            "需要主机身份验证"
        } else {
            "Host Authentication Required"
        })
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            ui.label(if zh {
                format!(
                    "主机：{}  （指纹：{}）",
                    modal.host_name, modal.host_fingerprint
                )
            } else {
                format!(
                    "Host: {}  (Fingerprint: {})",
                    modal.host_name, modal.host_fingerprint
                )
            });
            ui.add_space(6.0);
            if modal.unattended_password_accepted {
                ui.horizontal(|ui| {
                    ui.selectable_value(
                        &mut modal.use_password,
                        false,
                        if zh { "6 位配对码" } else { "6-Digit PIN" },
                    );
                    ui.selectable_value(
                        &mut modal.use_password,
                        true,
                        if zh {
                            "无人值守密码"
                        } else {
                            "Unattended Password"
                        },
                    );
                });
                ui.add_space(4.0);
            }
            let resp = if modal.use_password && modal.unattended_password_accepted {
                ui.label(if zh {
                    "请输入被控端固定无人值守访问密码："
                } else {
                    "Enter the Host's fixed unattended access password:"
                });
                ui.add(
                    egui::TextEdit::singleline(&mut modal.password_input)
                        .password(true)
                        .desired_width(220.0),
                )
            } else {
                ui.label(if zh {
                    "请输入 prismlink-host 显示的 6 位配对 PIN："
                } else {
                    "Enter the 6-digit pairing PIN displayed by prismlink-host:"
                });
                ui.add(
                    egui::TextEdit::singleline(&mut modal.pin_input)
                        .char_limit(6)
                        .desired_width(140.0)
                        .font(FontId::monospace(18.0)),
                )
            };
            if let Some(err) = &modal.error_msg {
                ui.label(egui::RichText::new(err).color(c32(pal.status_derp, 255)));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let submit_clicked = ui.button(if zh { "连接" } else { "Connect" }).clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if submit_clicked {
                    if modal.use_password && modal.unattended_password_accepted {
                        submit_pw = Some(modal.password_input.clone());
                    } else {
                        submit_pin = Some(modal.pin_input.clone());
                    }
                }
                if ui.button(if zh { "取消" } else { "Cancel" }).clicked() {
                    cancelled = true;
                }
            });
        });
        if let Some(pw) = submit_pw {
            actions.push(UiAction::SubmitUnattendedPassword(pw));
        } else if let Some(pin) = submit_pin {
            actions.push(UiAction::SubmitPin(pin));
        } else if cancelled {
            actions.push(UiAction::CancelPin);
        }
    }

    actions
}
