use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, Vec2};
use prismlink_client_core::{TelemetryHudModel, ThrottledNumericReadout};
use prismlink_media_common::{
    AudioChannelLayout, ChromaSubsampling, ColorSpace, GamepadKind, VideoCodec,
};

use crate::theme::HudPalette;

use super::painters::{c32, paint_chevron, paint_status_glyph, prism_checkbox};
use super::state::{InStreamUiContext, UiAction};
use super::{audio_layout_short, compute_frametime_stats};

fn codec_from_proto_i32(c: i32) -> VideoCodec {
    match c {
        1 => VideoCodec::H264,
        3 => VideoCodec::Av1,
        _ => VideoCodec::Hevc,
    }
}

fn gamepad_kind_label(kind: GamepadKind) -> &'static str {
    match kind {
        GamepadKind::Xbox360 => "Xbox",
        GamepadKind::DualSense => "DualSense",
        GamepadKind::SwitchPro => "SwitchPro",
    }
}

pub(super) fn draw_advanced_telemetry_tab(
    ui: &mut egui::Ui,
    telemetry: &TelemetryHudModel,
    readout: &ThrottledNumericReadout,
    stream_ctx: &mut InStreamUiContext<'_>,
    actions: &mut Vec<UiAction>,
) {
    let pal = HudPalette::for_theme(stream_ctx.hud_theme);
    let zh = stream_ctx.hud_locale.is_zh();

    let active_codec = stream_ctx.active_video.codec;
    let active_cap = stream_ctx
        .negotiated_codecs
        .iter()
        .find(|vc| codec_from_proto_i32(vc.codec) == active_codec);
    let supports_hdr10 = active_cap.is_some_and(|c| c.supports_hdr10);
    let supports_hw_444 = active_cap.is_some_and(|c| c.supports_yuv444);
    let supports_sw_444 = active_cap.is_some_and(|c| c.supports_sw_yuv444);
    let is_hdr10_active = stream_ctx.active_video.color_space == ColorSpace::Bt2020Hdr10;
    let is_444_active = stream_ctx.active_video.chroma == ChromaSubsampling::Yuv444;

    // Stack-allocated fixed buffer: ZERO hot-path heap allocations!
    let mut samples = [0.0f32; TelemetryHudModel::DEFAULT_HISTORY_LEN];
    let count = telemetry.copy_ordered_samples(&mut samples);

    // Render path & decoder badge
    let is_zero_copy = stream_ctx.render_path_label.starts_with("Zero-Copy");
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new(format!(
                "{} · MTU {}B",
                stream_ctx.render_path_label, telemetry.max_udp_payload_bytes
            ))
            .monospace()
            .size(11.5)
            .color(if is_zero_copy {
                c32(pal.status_lan, 255)
            } else {
                c32(pal.accent, 255)
            }),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.label(
                egui::RichText::new(if zh {
                    format!("解码器：{}", stream_ctx.decoder_backend)
                } else {
                    format!("Dec: {}", stream_ctx.decoder_backend)
                })
                .monospace()
                .size(11.0)
                .color(c32(pal.text_muted, 255)),
            );
        });
    });

    ui.add_space(4.0);
    // 5-Stage Latency Waterfall (Capture | Convert+Encode | Network | Decode | Render)
    let wf = &readout.waterfall;
    let enc_total = wf.convert_ms + wf.encode_ms;
    let enc_mode = if wf.is_software_encoder { "SW" } else { "HW" };
    ui.label(
        egui::RichText::new(if zh {
            format!(
                "采 {:.1} | {enc_mode}编 {:.1} (转 {:.1}) | 网 {:.1} | 解 {:.1} | 渲 {:.1} ms",
                wf.capture_ms,
                enc_total,
                wf.convert_ms,
                wf.network_rtt_ms,
                wf.decode_ms,
                wf.render_ms
            )
        } else {
            format!(
                "Cap {:.1} | {enc_mode} Enc {:.1} (Conv {:.1}) | Net {:.1} | Dec {:.1} | Rnd {:.1} ms",
                wf.capture_ms,
                enc_total,
                wf.convert_ms,
                wf.network_rtt_ms,
                wf.decode_ms,
                wf.render_ms
            )
        })
        .monospace()
        .size(10.8)
        .color(c32(pal.text_secondary, 255)),
    );

    let frame_budget_ms = 1000.0 / stream_ctx.active_video.fps.max(15) as f32;
    if wf.is_software_encoder && enc_total > frame_budget_ms * 0.70 {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            paint_status_glyph(
                ui,
                false,
                c32(pal.status_lan, 255),
                c32(pal.status_derp, 255),
            );
            ui.label(
                egui::RichText::new(if zh {
                    "被控端正在 CPU 软编且编码耗时较高，建议 720p–1080p @ 60fps 以降低延迟"
                } else {
                    "Host CPU software encoder is near frame budget — recommend 720p–1080p @ 60fps"
                })
                .size(11.0)
                .color(c32(pal.status_derp, 255)),
            );
        });
    }

    let chart_w = ui.available_width().max(240.0);
    let (bar_rect, _) = ui.allocate_exact_size(Vec2::new(chart_w, 10.0), egui::Sense::hover());
    let bar_painter = ui.painter_at(bar_rect);
    bar_painter.rect_filled(bar_rect, CornerRadius::same(5), c32(pal.canvas_bg, 225));
    let net_one_way = wf.network_rtt_ms * 0.5;
    let total_ms = (wf.capture_ms + enc_total + net_one_way + wf.decode_ms + wf.render_ms).max(1.0);
    let segments: [(&str, &str, f32, Color32); 5] = [
        ("采集", "Cap", wf.capture_ms, c32(pal.status_p2p, 245)),
        ("编码", "Enc", enc_total, c32(pal.accent, 250)),
        ("网络", "Net", net_one_way, c32(pal.status_lan, 245)),
        ("解码", "Dec", wf.decode_ms, c32(pal.status_derp, 245)),
        ("渲染", "Rnd", wf.render_ms, c32(pal.status_danger, 230)),
    ];
    let mut x_cursor = bar_rect.left();
    for &(_, _, ms, color) in &segments {
        let seg_w = (ms / total_ms) * bar_rect.width();
        if seg_w >= 1.5 {
            bar_painter.rect_filled(
                Rect::from_min_max(
                    Pos2::new(x_cursor, bar_rect.top()),
                    Pos2::new((x_cursor + seg_w).min(bar_rect.right()), bar_rect.bottom()),
                ),
                CornerRadius::same(3),
                color,
            );
            x_cursor += seg_w;
        }
    }
    // Colored 5-stage waterfall legend strip
    ui.add_space(3.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        for &(lbl_zh, lbl_en, ms, color) in &segments {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let (sw_rect, _) = ui.allocate_exact_size(Vec2::splat(7.0), egui::Sense::hover());
                ui.painter()
                    .rect_filled(sw_rect, CornerRadius::same(2), color);
                ui.label(
                    egui::RichText::new(format!(
                        "{} {:.1}ms",
                        if zh { lbl_zh } else { lbl_en },
                        ms
                    ))
                    .monospace()
                    .size(10.2)
                    .color(c32(pal.text_secondary, 255)),
                );
            });
        }
    });

    // 120-frame frametime sparkline with gradient area fill, gridline ticks & Min/Avg/P99
    ui.add_space(5.0);
    if let Some((min_ms, avg_ms, p99_ms)) = compute_frametime_stats(&samples[..count]) {
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(if zh {
                    "帧时间波形 (120 帧)"
                } else {
                    "FRAMETIME (120 FRAMES)"
                })
                .monospace()
                .size(10.0)
                .color(c32(pal.text_muted, 255)),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.label(
                    egui::RichText::new(format!(
                        "Min {min_ms:.1}ms · Avg {avg_ms:.1}ms · P99 {p99_ms:.1}ms"
                    ))
                    .monospace()
                    .size(10.5)
                    .color(c32(pal.text_primary, 240)),
                );
            });
        });
    }
    let (rect, _) = ui.allocate_exact_size(Vec2::new(chart_w, 68.0), egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(7), c32(pal.canvas_bg, 225));
    painter.rect_stroke(
        rect,
        CornerRadius::same(7),
        Stroke::new(1.0_f32, c32(pal.hairline, 180)),
        egui::StrokeKind::Inside,
    );
    let max_ms = 24.0f32;
    let y_120 = rect.bottom() - (8.33 / max_ms) * rect.height();
    let y_60 = rect.bottom() - (16.67 / max_ms) * rect.height();
    painter.line_segment(
        [
            Pos2::new(rect.left() + 1.0, y_120),
            Pos2::new(rect.right() - 1.0, y_120),
        ],
        Stroke::new(1.0_f32, c32(pal.status_lan, 75)),
    );
    painter.line_segment(
        [
            Pos2::new(rect.left() + 1.0, y_60),
            Pos2::new(rect.right() - 1.0, y_60),
        ],
        Stroke::new(1.0_f32, c32(pal.status_derp, 75)),
    );
    if count >= 2 {
        let step_x = rect.width() / ((TelemetryHudModel::DEFAULT_HISTORY_LEN - 1) as f32);
        let mut area_mesh = egui::Mesh::default();
        let top_fill = c32(pal.accent, 78);
        let bot_fill = c32(pal.accent, 4);
        for (i, &sample_ms) in samples.iter().enumerate().take(count) {
            let x = rect.left() + (i as f32) * step_x;
            let y = rect.bottom() - (sample_ms.clamp(0.0, max_ms) / max_ms) * rect.height();
            let base_idx = area_mesh.vertices.len() as u32;
            area_mesh.vertices.push(egui::epaint::Vertex {
                pos: Pos2::new(x, y),
                uv: egui::epaint::WHITE_UV,
                color: top_fill,
            });
            area_mesh.vertices.push(egui::epaint::Vertex {
                pos: Pos2::new(x, rect.bottom() - 1.0),
                uv: egui::epaint::WHITE_UV,
                color: bot_fill,
            });
            if i > 0 {
                let prev = base_idx - 2;
                area_mesh.add_triangle(prev, base_idx, prev + 1);
                area_mesh.add_triangle(prev + 1, base_idx, base_idx + 1);
            }
        }
        painter.add(egui::Shape::mesh(area_mesh));
        for i in 1..count {
            let x0 = rect.left() + ((i - 1) as f32) * step_x;
            let x1 = rect.left() + (i as f32) * step_x;
            let y0 = rect.bottom() - (samples[i - 1].clamp(0.0, max_ms) / max_ms) * rect.height();
            let y1 = rect.bottom() - (samples[i].clamp(0.0, max_ms) / max_ms) * rect.height();
            painter.line_segment(
                [Pos2::new(x0, y0), Pos2::new(x1, y1)],
                Stroke::new(1.75_f32, c32(pal.accent, 250)),
            );
        }
    }
    // Crisp right-aligned reference tick labels on top of fill
    painter.text(
        Pos2::new(rect.right() - 5.0, y_120 - 2.0),
        egui::Align2::RIGHT_BOTTOM,
        "8.3ms · 120Hz",
        FontId::monospace(9.5),
        c32(pal.status_lan, 215),
    );
    painter.text(
        Pos2::new(rect.right() - 5.0, y_60 - 2.0),
        egui::Align2::RIGHT_BOTTOM,
        "16.7ms · 60Hz",
        FontId::monospace(9.5),
        c32(pal.status_derp, 215),
    );

    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(if zh {
            format!(
                "视频 FEC：{} · 音频 FEC：{} · 丢包：{:.2}%",
                readout.fec_recovered_shards,
                readout.audio_fec_recovered,
                readout.packet_loss_percent
            )
        } else {
            format!(
                "Video FEC: {} · Audio FEC: {} · Loss: {:.2}%",
                readout.fec_recovered_shards,
                readout.audio_fec_recovered,
                readout.packet_loss_percent
            )
        })
        .font(FontId::new(10.5, FontFamily::Monospace))
        .color(c32(pal.text_muted, 255)),
    );
    let rtt_src_lbl = match readout.rtt_source {
        prismlink_client_core::RttSource::UdpDataPath => "UDP",
        prismlink_client_core::RttSource::TcpFallback => "TCP",
        prismlink_client_core::RttSource::Unknown => "--",
    };
    ui.label(
        egui::RichText::new(if zh {
            format!(
                "诊断：RTT源 {rtt_src_lbl} · PLI {} · 硬解自愈 {} · 主循环卡顿 {} (峰值 {:.0}ms) · 剪贴板阻塞 {}",
                readout.pli_requests_sent,
                readout.hw_decoder_recoveries,
                readout.main_loop_stalls,
                readout.max_main_loop_stall_ms,
                readout.clipboard_stalls,
            )
        } else {
            format!(
                "Diag: RTT {rtt_src_lbl} · PLI {} · HW Recov {} · UI Stalls {} (max {:.0}ms) · Clip {}",
                readout.pli_requests_sent,
                readout.hw_decoder_recoveries,
                readout.main_loop_stalls,
                readout.max_main_loop_stall_ms,
                readout.clipboard_stalls,
            )
        })
        .font(FontId::new(10.0, FontFamily::Monospace))
        .color(c32(pal.text_muted, 235)),
    );

    ui.add_space(6.0);
    // Advanced Codec, HDR10, 4:4:4, and Multi-Channel Audio Overrides
    ui.horizontal_wrapped(|ui| {
        ui.label(if zh { "编码:" } else { "Codec:" });
        for (codec, label) in [
            (VideoCodec::Hevc, "HEVC"),
            (VideoCodec::H264, "H264"),
            (VideoCodec::Av1, "AV1"),
        ] {
            let supported = stream_ctx
                .negotiated_codecs
                .iter()
                .any(|vc| codec_from_proto_i32(vc.codec) == codec);
            let selected = active_codec == codec;
            if ui
                .add_enabled(supported, egui::Button::selectable(selected, label))
                .clicked()
                && !selected
            {
                actions.push(UiAction::SwitchCodec(codec));
            }
        }
        ui.separator();
        ui.label(if zh { "声道:" } else { "Audio:" });
        for layout in [
            AudioChannelLayout::Stereo20,
            AudioChannelLayout::Surround51,
            AudioChannelLayout::Surround71,
        ] {
            let selected = stream_ctx.active_audio_layout == layout;
            if ui
                .selectable_label(selected, audio_layout_short(layout))
                .clicked()
                && !selected
            {
                actions.push(UiAction::SwitchAudioLayout(layout));
            }
        }
    });

    ui.add_space(4.0);
    // Dynamic live bitrate override slider (1–150 Mbps, commits on release)
    ui.horizontal(|ui| {
        ui.label(if zh { "码率:" } else { "Bitrate:" });
        let draft_id = egui::Id::new("prism_bitrate_draft_mbps");
        let dragging_id = egui::Id::new("prism_bitrate_dragging");
        let live_mbps =
            (stream_ctx.active_video.target_bitrate_kbps as f32 / 1000.0).clamp(1.0, 150.0);
        let was_dragging = ui
            .ctx()
            .data(|d| d.get_temp::<bool>(dragging_id))
            .unwrap_or(false);
        let mut mbps = if was_dragging {
            ui.ctx()
                .data(|d| d.get_temp::<f32>(draft_id))
                .unwrap_or(live_mbps)
        } else {
            ui.ctx().data_mut(|d| d.insert_temp(draft_id, live_mbps));
            live_mbps
        };
        let resp = ui.add(
            egui::Slider::new(&mut mbps, 1.0..=150.0)
                .suffix(" Mbps")
                .step_by(1.0),
        );
        if resp.changed() || resp.dragged() {
            ui.ctx().data_mut(|d| {
                d.insert_temp(draft_id, mbps);
                d.insert_temp(dragging_id, resp.dragged());
            });
        }
        if resp.drag_stopped() || resp.lost_focus() || (!resp.dragged() && resp.changed()) {
            ui.ctx().data_mut(|d| {
                d.insert_temp(dragging_id, false);
            });
            actions.push(UiAction::SetBitrateKbps((mbps * 1000.0).round() as u32));
        }
    });

    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let mut hdr = is_hdr10_active;
        if prism_checkbox(ui, &mut hdr, "HDR", supports_hdr10, pal).changed() {
            actions.push(UiAction::ToggleHdr10(hdr));
        }
        let mut yuv444 = is_444_active;
        let label_444 = if supports_hw_444 {
            "YUV 4:4:4"
        } else if supports_sw_444 {
            "SW 4:4:4"
        } else if zh {
            "不支持 4:4:4"
        } else {
            "4:4:4 N/A"
        };
        if prism_checkbox(
            ui,
            &mut yuv444,
            label_444,
            supports_hw_444 || supports_sw_444,
            pal,
        )
        .changed()
        {
            actions.push(UiAction::ToggleYuv444(yuv444));
        }
    });

    ui.add_space(4.0);
    // Orthogonal frame pacing mode: Dynamic VFR vs Fixed CFR
    ui.horizontal_wrapped(|ui| {
        ui.label(if zh { "帧率:" } else { "Pacing:" });
        let is_cfr = stream_ctx.active_video.constant_fps;
        if ui
            .selectable_label(!is_cfr, if zh { "动态 VFR" } else { "Dynamic VFR" })
            .on_hover_text(if zh {
                "画面静止时按需降频编码，省电低带宽"
            } else {
                "Encodes on screen updates to save GPU & bandwidth"
            })
            .clicked()
            && is_cfr
        {
            actions.push(UiAction::ToggleConstantFps(false));
        }
        let cfr_btn = ui.add_enabled(
            stream_ctx.supports_constant_fps,
            egui::Button::selectable(is_cfr, if zh { "固定 CFR" } else { "Fixed CFR" }),
        );
        let cfr_tip = if !stream_ctx.supports_constant_fps {
            if zh {
                "被控端版本较旧，不支持固定恒定帧率 (CFR)"
            } else {
                "Upgrade Host to enable constant frame rate (CFR)"
            }
        } else if zh {
            "恒定目标刷新率输出，静止画面补帧保顺滑（略增功耗）"
        } else {
            "Steady target refresh pacing by repeating GPU frames"
        };
        if cfr_btn.on_hover_text(cfr_tip).clicked() && !is_cfr {
            actions.push(UiAction::ToggleConstantFps(true));
        }
    });

    ui.add_space(4.0);
    // Scroll sensitivity slider (50% - 300%)
    ui.horizontal(|ui| {
        ui.label(if zh { "滚轮:" } else { "Scroll:" });
        let mut pct = stream_ctx.scroll_sensitivity_percent.clamp(50, 300) as f32;
        let resp = ui.add(
            egui::Slider::new(&mut pct, 50.0..=300.0)
                .suffix("%")
                .step_by(10.0),
        );
        if resp.changed() {
            actions.push(UiAction::SetScrollSensitivityPercent(pct.round() as u32));
        }
    });

    // Gamepads & Host Diagnostics
    if !stream_ctx.gamepads.is_empty() {
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(if zh { "手柄:" } else { "Gamepads:" });
            for gp in stream_ctx.gamepads {
                let imu_tag = if gp.has_imu { " +IMU" } else { "" };
                ui.label(
                    egui::RichText::new(format!(
                        "P{}:{}{}",
                        gp.slot + 1,
                        gamepad_kind_label(gp.kind),
                        imu_tag
                    ))
                    .monospace()
                    .size(11.0)
                    .color(c32(pal.status_lan, 255)),
                )
                .on_hover_text(&gp.name);
                if ui
                    .small_button(if zh { "测试震动" } else { "Rumble" })
                    .clicked()
                {
                    actions.push(UiAction::TestGamepadRumble(gp.slot));
                }
            }
        });
    }

    if !stream_ctx.host_health_checks.is_empty() {
        ui.add_space(4.0);
        let toggle_txt = format!(
            "{} ({})",
            if zh {
                "被控端环境体检"
            } else {
                "Host Diagnostics"
            },
            stream_ctx.host_health_checks.len()
        );
        ui.horizontal(|ui| {
            paint_chevron(
                ui,
                *stream_ctx.show_health_drawer,
                c32(pal.text_secondary, 255),
            );
            if ui
                .selectable_label(*stream_ctx.show_health_drawer, toggle_txt)
                .clicked()
            {
                *stream_ctx.show_health_drawer = !*stream_ctx.show_health_drawer;
            }
        });
        if *stream_ctx.show_health_drawer {
            egui::Frame::new()
                .fill(c32(pal.canvas_bg, 210))
                .corner_radius(CornerRadius::same(6))
                .inner_margin(egui::Margin::same(8))
                .show(ui, |ui| {
                    for item in stream_ctx.host_health_checks {
                        let col = if item.ok {
                            c32(pal.status_lan, 255)
                        } else {
                            c32(pal.status_derp, 255)
                        };
                        ui.horizontal(|ui| {
                            paint_status_glyph(
                                ui,
                                item.ok,
                                c32(pal.status_lan, 255),
                                c32(pal.status_derp, 255),
                            );
                            ui.label(
                                egui::RichText::new(format!("{}: {}", item.component, item.detail))
                                    .monospace()
                                    .size(10.5)
                                    .color(col),
                            );
                        });
                    }
                });
        }
    }
}
