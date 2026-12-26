use egui::Rect;
use prismlink_client_core::ClientControlRole;
use prismlink_media_common::{ColorSpace, ScenePreset};
use prismlink_protocol::proto::{RemotePowerAction, SpecialKeyAction};

use crate::theme::{HudPalette, HudPosition, OsdDisplayMode};

use super::format_bytes_human;
use super::painters::{
    c32, paint_arrow_dir, paint_status_dot, prism_checkbox, subcard_frame, vector_close_button,
};
use super::state::{
    InStreamUiContext, UiAction, VoiceInputMode, files_unavailable, ordered_transfers,
};

fn power_action_label(action: RemotePowerAction, zh: bool) -> &'static str {
    match action {
        RemotePowerAction::Lock => {
            if zh {
                "锁屏"
            } else {
                "Lock"
            }
        }
        RemotePowerAction::Sleep => {
            if zh {
                "睡眠"
            } else {
                "Sleep"
            }
        }
        RemotePowerAction::Restart => {
            if zh {
                "重启"
            } else {
                "Restart"
            }
        }
        RemotePowerAction::Shutdown => {
            if zh {
                "关机"
            } else {
                "Shutdown"
            }
        }
        RemotePowerAction::Unspecified => {
            if zh {
                "未知操作"
            } else {
                "Unknown"
            }
        }
    }
}

pub(super) fn draw_quick_controls_tab(
    ui: &mut egui::Ui,
    stream_ctx: &mut InStreamUiContext<'_>,
    screen_rect: Rect,
    actions: &mut Vec<UiAction>,
) {
    let pal = HudPalette::for_theme(stream_ctx.hud_theme);
    let zh = stream_ctx.hud_locale.is_zh();
    let is_hdr10_active = stream_ctx.active_video.color_space == ColorSpace::Bt2020Hdr10;
    let is_android_host =
        stream_ctx.host_platform == prismlink_protocol::proto::PlatformOs::Android;

    egui::ScrollArea::vertical()
        .id_salt("prism_qc_scroll")
        .max_height((screen_rect.height() - 156.0).max(240.0))
        .auto_shrink([false, true])
        .show(ui, |ui| {
            // Sub-Card 1: Stream & Display
            subcard_frame(pal).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(
                    egui::RichText::new(if zh {
                        "画面与显示"
                    } else {
                        "STREAM & DISPLAY"
                    })
                    .monospace()
                    .size(10.5)
                    .color(c32(pal.text_muted, 255)),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh {
                            "串流档位"
                        } else {
                            "Stream Mode"
                        })
                        .size(12.5)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    ui.add_space(4.0);
                    for (preset, label_zh, label_en) in [
                        (ScenePreset::FpsEsports, "1440p · 120Hz", "1440p · 120Hz"),
                        (ScenePreset::Studio444, "4:4:4 锐利", "4:4:4 Crisp"),
                        (ScenePreset::MobileEco, "低码率省流", "Low Bitrate"),
                    ] {
                        let selected = stream_ctx.active_preset == preset;
                        let lbl = if zh { label_zh } else { label_en };
                        if ui.selectable_label(selected, lbl).clicked() && !selected {
                            actions.push(UiAction::SwitchPreset(preset));
                        }
                    }
                });

                let is_controller_now = !stream_ctx.view_only
                    && !stream_ctx.host_session_permissions.view_only
                    && stream_ctx.control_state.your_role == ClientControlRole::Controller;
                if !stream_ctx.host_displays.is_empty() {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "远端屏幕"
                            } else {
                                "Remote Screen"
                            })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                        );
                        for disp in stream_ctx.host_displays {
                            let active = stream_ctx.active_video.display_id == disp.display_id;
                            let short_name = format!(
                                "#{} {}×{}",
                                disp.display_id + 1,
                                disp.width,
                                disp.height
                            );
                            if ui
                                .add_enabled(
                                    is_controller_now,
                                    egui::Button::selectable(active, short_name),
                                )
                                .on_hover_text(&disp.name)
                                .clicked()
                                && !active
                            {
                                actions.push(UiAction::SwitchDisplay(disp.display_id));
                            }
                            let open_sid = stream_ctx
                                .open_secondary_displays
                                .iter()
                                .find(|&&(_, did)| did == disp.display_id)
                                .map(|&(sid, _)| sid);
                            if let Some(sid) = open_sid {
                                if ui
                                    .small_button(if zh { "关副窗" } else { "Close Win" })
                                    .clicked()
                                {
                                    actions.push(UiAction::CloseSecondaryDisplayWindow(sid));
                                }
                            } else if stream_ctx.host_displays.len() > 1
                                && ui
                                    .small_button(if zh { "新窗口" } else { "New Win" })
                                    .clicked()
                            {
                                actions
                                    .push(UiAction::OpenSecondaryDisplayWindow(disp.display_id));
                            }
                        }
                    });
                }

                if stream_ctx.local_displays.len() > 1 {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "本机屏幕"
                            } else {
                                "Local Screen"
                            })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                        );
                        for disp in stream_ctx.local_displays {
                            let active = stream_ctx.active_local_display_idx == disp.index;
                            let hz_suffix = if disp.refresh_rate_hz > 0 {
                                format!("@{}Hz", disp.refresh_rate_hz)
                            } else {
                                String::new()
                            };
                            let short_name = if disp.is_primary {
                                format!(
                                    "#{} {}×{}{} ({})",
                                    disp.index + 1,
                                    disp.width,
                                    disp.height,
                                    hz_suffix,
                                    if zh { "主" } else { "Main" }
                                )
                            } else {
                                format!(
                                    "#{} {}×{}{}",
                                    disp.index + 1,
                                    disp.width,
                                    disp.height,
                                    hz_suffix
                                )
                            };
                            if ui
                                .selectable_label(active, short_name)
                                .on_hover_text(&disp.name)
                                .clicked()
                                && !active
                            {
                                actions.push(UiAction::MoveToLocalDisplay(disp.index));
                            }
                        }
                    });
                }

                if stream_ctx.macos_accessibility_needed {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "macOS 系统快捷键拦截需「辅助功能」权限（升级新版后若已勾选仍无效，请点重置）"
                            } else {
                                "macOS Accessibility required for Cmd+Space / Cmd+Tab capture (use Reset if already toggled after upgrade)"
                            })
                            .size(12.0)
                            .color(c32(pal.status_derp, 255)),
                        );
                        if ui
                            .small_button(if zh {
                                "授权辅助功能"
                            } else {
                                "Grant Accessibility"
                            })
                            .clicked()
                        {
                            actions.push(UiAction::RequestMacosAccessibility);
                        }
                        if ui
                            .small_button(if zh {
                                "重置旧版授权"
                            } else {
                                "Reset Stale TCC"
                            })
                            .clicked()
                        {
                            actions.push(UiAction::ResetMacosAccessibility);
                        }
                    });
                }

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh { "画面布局" } else { "Viewport" })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    let rot_deg = (stream_ctx.video_rotation_quarter_turns & 3) * 90;
                    if ui
                        .small_button(if zh {
                            format!("旋转 90° ({rot_deg}°)")
                        } else {
                            format!("Rotate 90° ({rot_deg}°)")
                        })
                        .clicked()
                    {
                        actions.push(UiAction::RotateVideoCw);
                    }
                    if ui
                        .small_button(if zh {
                            "窗口适配画面比例"
                        } else {
                            "Fit Window to Aspect"
                        })
                        .clicked()
                    {
                        actions.push(UiAction::FitWindowToVideoAspect);
                    }
                });

                if !is_android_host {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "虚拟显示器"
                            } else {
                                "Virtual Display"
                            })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                        );
                        if ui
                            .add_enabled(
                                is_controller_now,
                                egui::Button::new("1080p120").small(),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::CreateVirtualDisplay {
                                width: 1920,
                                height: 1080,
                                refresh_mhz: 120_000,
                                hdr: false,
                            });
                        }
                        if ui
                            .add_enabled(
                                is_controller_now,
                                egui::Button::new("1440p120").small(),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::CreateVirtualDisplay {
                                width: 2560,
                                height: 1440,
                                refresh_mhz: 120_000,
                                hdr: false,
                            });
                        }
                        if ui
                            .add_enabled(is_controller_now, egui::Button::new("4K60").small())
                            .clicked()
                        {
                            actions.push(UiAction::CreateVirtualDisplay {
                                width: 3840,
                                height: 2160,
                                refresh_mhz: 60_000,
                                hdr: is_hdr10_active,
                            });
                        }
                        if stream_ctx.active_virtual_display_id.is_some()
                            && ui
                                .add_enabled(
                                    is_controller_now,
                                    egui::Button::new(if zh { "恢复实体屏" } else { "Restore" })
                                        .small(),
                                )
                                .clicked()
                        {
                            actions.push(UiAction::DestroyVirtualDisplay);
                        }
                        ui.separator();
                        let mut priv_on = stream_ctx.privacy_black_screen;
                        let priv_enabled = stream_ctx.privacy_supported
                            && !stream_ctx.host_session_permissions.view_only
                            && stream_ctx.host_session_permissions.allow_keyboard_mouse;
                        let priv_resp = prism_checkbox(
                            ui,
                            &mut priv_on,
                            if zh { "隐私黑屏" } else { "Privacy" },
                            priv_enabled,
                            pal,
                        );
                        if !stream_ctx.privacy_status_detail.is_empty() {
                            priv_resp
                                .clone()
                                .on_hover_text(stream_ctx.privacy_status_detail);
                        }
                        if priv_resp.changed() && priv_enabled {
                            actions.push(UiAction::TogglePrivacyMode(priv_on));
                        }
                    });
                }
            });

            ui.add_space(5.0);
            // Sub-Card 2: Audio & Voice
            subcard_frame(pal).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(
                    egui::RichText::new(if zh {
                        "音频与语音"
                    } else {
                        "AUDIO & VOICE"
                    })
                    .monospace()
                    .size(10.5)
                    .color(c32(pal.text_muted, 255)),
                );
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh { "音量" } else { "Volume" })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    let mut muted = stream_ctx.audio_muted;
                    if prism_checkbox(ui, &mut muted, if zh { "静音" } else { "Mute" }, true, pal)
                        .changed()
                    {
                        actions.push(UiAction::SetAudioMuted(muted));
                    }
                    let mut vol_pct = (stream_ctx.audio_volume * 100.0).round();
                    if ui
                        .add(
                            egui::Slider::new(&mut vol_pct, 0.0..=200.0)
                                .suffix("%")
                                .step_by(5.0),
                        )
                        .changed()
                    {
                        actions.push(UiAction::SetAudioVolume(vol_pct / 100.0));
                    }
                    let mut host_mute = stream_ctx.host_speakers_muted;
                    if prism_checkbox(
                        ui,
                        &mut host_mute,
                        if zh { "被控端静音" } else { "Mute Host" },
                        true,
                        pal,
                    )
                    .changed()
                    {
                        actions.push(UiAction::SetHostSpeakersMuted(host_mute));
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh { "语音麦克风" } else { "Microphone" })
                            .size(12.5)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    for (mode_opt, l_zh, l_en) in [
                        (VoiceInputMode::Muted, "静音", "Muted"),
                        (VoiceInputMode::PushToTalk, "按键", "PTT"),
                        (VoiceInputMode::Vad, "语音激活", "VAD"),
                        (VoiceInputMode::OpenMic, "自由麦", "Open"),
                    ] {
                        let sel = stream_ctx.voice_mode == mode_opt;
                        let lbl = if zh { l_zh } else { l_en };
                        if ui.selectable_label(sel, lbl).clicked() && !sel {
                            actions.push(UiAction::SetVoiceMode(mode_opt));
                        }
                    }
                    let mut aec = stream_ctx.aec_enabled;
                    let aec_hover = if zh {
                        format!(
                            "回声消除：{} · 麦克风 {:.0} dBFS",
                            stream_ctx.aec_backend, stream_ctx.mic_rms_dbfs
                        )
                    } else {
                        format!(
                            "Echo canceller: {} · Mic {:.0} dBFS",
                            stream_ctx.aec_backend, stream_ctx.mic_rms_dbfs
                        )
                    };
                    if prism_checkbox(ui, &mut aec, "AEC3", true, pal)
                        .on_hover_text(aec_hover)
                        .changed()
                    {
                        actions.push(UiAction::SetAecEnabled(aec));
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    let mut cb_on = stream_ctx.clipboard_sync_enabled;
                    if prism_checkbox(
                        ui,
                        &mut cb_on,
                        if zh {
                            "双向剪贴板"
                        } else {
                            "Clipboard Sync"
                        },
                        true,
                        pal,
                    )
                    .changed()
                    {
                        actions.push(UiAction::SetClipboardSync(cb_on));
                    }
                    ui.label(
                        egui::RichText::new(stream_ctx.clipboard_status)
                            .monospace()
                            .size(11.0)
                            .color(c32(pal.text_muted, 255)),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let vt_btn = egui::Button::new(
                            egui::RichText::new(if zh {
                                "语音听写 / UTF-8 注入"
                            } else {
                                "Voice Typing"
                            })
                            .size(12.0),
                        )
                        .selected(stream_ctx.voice_typing_open);
                        if ui.add(vt_btn).clicked() {
                            actions.push(UiAction::ToggleVoiceTypingWindow);
                        }
                    });
                });
            });

            ui.add_space(5.0);
            // Sub-Card 3: HUD, Tools & Power
            subcard_frame(pal).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(
                    egui::RichText::new(if zh {
                        "浮窗、工具与控制"
                    } else {
                        "HUD, TOOLS & POWER"
                    })
                    .monospace()
                    .size(10.5)
                    .color(c32(pal.text_muted, 255)),
                );
                // HUD Row 1: Style + Position
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new("HUD")
                            .size(12.0)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    for (m, l_zh, l_en) in [
                        (OsdDisplayMode::StatusDot, "状态点", "Dot"),
                        (OsdDisplayMode::MicroPill, "微胶囊", "Pill"),
                        (OsdDisplayMode::DetailedBar, "详细条", "Bar"),
                    ] {
                        let sel = stream_ctx.compact_hud_mode == m;
                        if ui
                            .selectable_label(sel, if zh { l_zh } else { l_en })
                            .clicked()
                            && !sel
                        {
                            actions.push(UiAction::SetCompactHudMode(m));
                        }
                    }
                    ui.separator();
                    for (pos, l_zh, l_en) in [
                        (HudPosition::TopCenter, "顶中", "TC"),
                        (HudPosition::TopLeft, "顶左", "TL"),
                        (HudPosition::TopRight, "顶右", "TR"),
                        (HudPosition::BottomLeft, "底左", "BL"),
                        (HudPosition::BottomRight, "底右", "BR"),
                    ] {
                        let sel = stream_ctx.hud_position == pos;
                        if ui
                            .selectable_label(sel, if zh { l_zh } else { l_en })
                            .clicked()
                            && !sel
                        {
                            actions.push(UiAction::SetHudPosition(pos));
                        }
                    }
                });

                // HUD Row 2: Opacity Slider
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(if zh { "不透明度" } else { "Opacity" })
                            .size(12.0)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    let mut opacity = stream_ctx.hud_opacity_percent.clamp(30, 100);
                    if ui
                        .add(
                            egui::Slider::new(&mut opacity, 30..=100)
                                .suffix("%")
                                .show_value(true),
                        )
                        .on_hover_text(if zh { "浮窗不透明度" } else { "HUD opacity" })
                        .changed()
                    {
                        actions.push(UiAction::SetHudOpacity(opacity));
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    let mut cam_on = stream_ctx.camera_active;
                    let cam_was_on = cam_on;
                    let cam_lbl = if cam_was_on {
                        if zh {
                            format!("摄像头推流 ({}帧)", stream_ctx.camera_frames_sent)
                        } else {
                            format!("Camera Live ({}f)", stream_ctx.camera_frames_sent)
                        }
                    } else if zh {
                        "摄像头上行".to_owned()
                    } else {
                        "Camera Uplink".to_owned()
                    };
                    if cam_was_on {
                        paint_status_dot(ui, c32(pal.status_danger, 255), false);
                    }
                    if prism_checkbox(
                        ui,
                        &mut cam_on,
                        egui::RichText::new(cam_lbl).color(if cam_was_on {
                            c32(pal.status_danger, 255)
                        } else {
                            c32(pal.text_primary, 255)
                        }),
                        true,
                        pal,
                    )
                    .changed()
                    {
                        actions.push(UiAction::ToggleCameraUplink(cam_on));
                    }
                    let host_locked_vo = stream_ctx.host_session_permissions.view_only
                        || stream_ctx.control_state.your_role == ClientControlRole::Observer;
                    let mut vo = stream_ctx.view_only || host_locked_vo;
                    let vo_label = if host_locked_vo {
                        if zh {
                            "仅观看（被控端锁定）"
                        } else {
                            "View-Only (Host Locked)"
                        }
                    } else if zh {
                        "仅观看模式"
                    } else {
                        "View-Only"
                    };
                    if prism_checkbox(ui, &mut vo, vo_label, !host_locked_vo, pal).changed()
                        && !host_locked_vo
                    {
                        actions.push(UiAction::ToggleViewOnly(vo));
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if is_android_host {
                            if zh {
                                "Android 导航"
                            } else {
                                "Android Keys"
                            }
                        } else if zh {
                            "特殊按键"
                        } else {
                            "Special Keys"
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    if is_android_host {
                        for (lbl_zh, lbl_en, act) in [
                            ("返回", "Back", SpecialKeyAction::AndroidBack),
                            ("主页", "Home", SpecialKeyAction::AndroidHome),
                            ("多任务", "Recents", SpecialKeyAction::AndroidRecents),
                            ("通知栏", "Shade", SpecialKeyAction::AndroidNotifications),
                            ("音量-", "Vol-", SpecialKeyAction::AndroidVolumeDown),
                            ("音量+", "Vol+", SpecialKeyAction::AndroidVolumeUp),
                            ("电源", "Power", SpecialKeyAction::AndroidPower),
                            (
                                "熄屏切换",
                                "Screen Off",
                                SpecialKeyAction::AndroidToggleScreenOff,
                            ),
                        ] {
                            if ui.small_button(if zh { lbl_zh } else { lbl_en }).clicked() {
                                actions.push(UiAction::SendSpecialKey(act));
                            }
                        }
                        let mut touch_swipe = stream_ctx.android_touch_swipe_mode;
                        if prism_checkbox(
                            ui,
                            &mut touch_swipe,
                            if zh {
                                "触控拖拽模式"
                            } else {
                                "Touch-Swipe Mode"
                            },
                            true,
                            pal,
                        )
                        .changed()
                        {
                            actions.push(UiAction::ToggleAndroidTouchSwipe(touch_swipe));
                        }
                    } else {
                        for (lbl, act) in [
                            ("Ctrl+Alt+Del", SpecialKeyAction::CtrlAltDel),
                            ("Alt+F4", SpecialKeyAction::AltF4),
                            ("Win", SpecialKeyAction::WinSuper),
                            ("Esc", SpecialKeyAction::Esc),
                        ] {
                            if ui.small_button(lbl).clicked() {
                                actions.push(UiAction::SendSpecialKey(act));
                            }
                        }
                    }
                });

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh {
                            "文件传输"
                        } else {
                            "File Transfer"
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    let fb_btn = egui::Button::new(
                        egui::RichText::new(if zh {
                            "打开双栏文件管理器"
                        } else {
                            "Open File Browser"
                        })
                        .size(11.5),
                    )
                    .selected(stream_ctx.file_browser_open);
                    if ui
                        .add_enabled(stream_ctx.files_allowed, fb_btn)
                        .on_disabled_hover_text(files_unavailable(zh))
                        .clicked()
                    {
                        actions.push(UiAction::ToggleFileBrowserWindow);
                    }
                    if !stream_ctx.active_file_transfers.is_empty() {
                        ui.label(
                            egui::RichText::new(if zh {
                                format!("{} 项传输记录", stream_ctx.active_file_transfers.len())
                            } else {
                                format!("{} transfers", stream_ctx.active_file_transfers.len())
                            })
                            .monospace()
                            .size(10.5)
                            .color(c32(pal.text_muted, 255)),
                        );
                    }
                });
                for offer in stream_ctx.pending_file_offers.iter().take(3) {
                    ui.horizontal(|ui| {
                        let size_kb = (offer.total_bytes as f64 / 1024.0).max(0.1);
                        ui.label(
                            egui::RichText::new(if zh {
                                format!("接收文件请求: {} ({size_kb:.1} KB)", offer.filename)
                            } else {
                                format!("Incoming file: {} ({size_kb:.1} KB)", offer.filename)
                            })
                            .size(11.0)
                            .strong()
                            .color(c32(pal.accent, 255)),
                        );
                        if ui
                            .small_button(if zh { "接受" } else { "Accept" })
                            .clicked()
                        {
                            actions.push(UiAction::RespondIncomingFileOffer {
                                transfer_id: offer.transfer_id,
                                accept: true,
                            });
                        }
                        if ui
                            .small_button(if zh { "拒绝" } else { "Decline" })
                            .clicked()
                        {
                            actions.push(UiAction::RespondIncomingFileOffer {
                                transfer_id: offer.transfer_id,
                                accept: false,
                            });
                        }
                    });
                }
                for ft in ordered_transfers(stream_ctx.active_file_transfers).take(3) {
                    let pct = ft.fraction();
                    let col = if ft.failed {
                        c32(pal.status_danger, 255)
                    } else if ft.completed {
                        c32(pal.status_lan, 255)
                    } else {
                        c32(pal.accent, 255)
                    };
                    ui.horizontal(|ui| {
                        paint_arrow_dir(ui, ft.direction == "upload", col);
                        ui.label(
                            egui::RichText::new(format!(
                                "{} · {} / {} · {}",
                                ft.filename,
                                format_bytes_human(ft.transferred_bytes),
                                format_bytes_human(ft.total_bytes),
                                ft.status_label(zh)
                            ))
                            .monospace()
                            .size(10.5)
                            .color(col),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ft.can_cancel()
                                && vector_close_button(
                                    ui,
                                    c32(pal.text_muted, 255),
                                    c32(pal.status_danger, 255),
                                )
                                .clicked()
                            {
                                actions.push(UiAction::CancelFileTransfer(ft.transfer_id));
                            }
                            ui.label(
                                egui::RichText::new(format!("{:.0}%", pct * 100.0))
                                    .monospace()
                                    .size(10.0)
                                    .color(c32(pal.text_muted, 255)),
                            );
                        });
                    });
                    ui.add(egui::ProgressBar::new(pct).desired_height(5.0).fill(col));
                }

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh {
                            "录制与协作"
                        } else {
                            "Capture & Collab"
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    let shot_label = match (stream_ctx.screenshot_busy, zh) {
                        (true, true) => "截图中…",
                        (true, false) => "Capturing…",
                        (false, true) => "截图 PNG",
                        (false, false) => "Screenshot",
                    };
                    if ui
                        .add_enabled(
                            !stream_ctx.screenshot_busy,
                            egui::Button::new(shot_label).small(),
                        )
                        .clicked()
                    {
                        actions.push(UiAction::TakeScreenshot);
                    }
                    let rec_lbl = if stream_ctx.is_recording {
                        let m = stream_ctx.recording_elapsed_secs / 60;
                        let s = stream_ctx.recording_elapsed_secs % 60;
                        if zh {
                            format!("停止录制 {m:02}:{s:02}")
                        } else {
                            format!("Stop Rec {m:02}:{s:02}")
                        }
                    } else if zh {
                        "录制 MKV".to_owned()
                    } else {
                        "Record MKV".to_owned()
                    };
                    if stream_ctx.is_recording {
                        paint_status_dot(ui, c32(pal.status_danger, 255), false);
                    }
                    let rec_btn = egui::Button::new(
                        egui::RichText::new(rec_lbl).size(11.5).color(
                            if stream_ctx.is_recording {
                                c32(pal.status_danger, 255)
                            } else {
                                c32(pal.text_primary, 255)
                            },
                        ),
                    )
                    .selected(stream_ctx.is_recording);
                    if ui.add(rec_btn).clicked() {
                        actions.push(UiAction::ToggleRecording);
                    }
                    let chat_lbl = if stream_ctx.chat_unread > 0 {
                        if zh {
                            format!("会话聊天 ({})", stream_ctx.chat_unread)
                        } else {
                            format!("Chat ({})", stream_ctx.chat_unread)
                        }
                    } else if zh {
                        "会话聊天".to_owned()
                    } else {
                        "Chat".to_owned()
                    };
                    let chat_btn = egui::Button::new(egui::RichText::new(chat_lbl).size(11.5))
                        .selected(stream_ctx.chat_open);
                    if ui.add(chat_btn).clicked() {
                        actions.push(UiAction::SetChatDrawerOpen(!stream_ctx.chat_open));
                    }
                    let wb_btn = egui::Button::new(
                        egui::RichText::new(if zh { "白板批注" } else { "Whiteboard" }).size(11.5),
                    )
                    .selected(stream_ctx.whiteboard_active);
                    if ui.add(wb_btn).clicked() {
                        actions.push(UiAction::ToggleWhiteboard);
                    }
                });
                if let Some(cap_st) = stream_ctx.capture_status {
                    ui.label(
                        egui::RichText::new(cap_st)
                            .monospace()
                            .size(10.5)
                            .color(c32(pal.accent, 255)),
                    );
                }

                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        egui::RichText::new(if zh {
                            "远程电源"
                        } else {
                            "Remote Power"
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    for (l_zh, l_en, act) in [
                        ("锁屏", "Lock", RemotePowerAction::Lock),
                        ("休眠", "Sleep", RemotePowerAction::Sleep),
                        ("重启", "Restart", RemotePowerAction::Restart),
                        ("关机", "Shutdown", RemotePowerAction::Shutdown),
                    ] {
                        if ui.small_button(if zh { l_zh } else { l_en }).clicked() {
                            *stream_ctx.pending_power_confirm = Some(act);
                        }
                    }
                    if let Some(st) = stream_ctx.power_status {
                        ui.label(
                            egui::RichText::new(st)
                                .size(10.5)
                                .color(c32(pal.text_muted, 255)),
                        );
                    }
                });
                if let Some(pending_act) = *stream_ctx.pending_power_confirm {
                    let act_lbl = power_action_label(pending_act, zh);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                format!("确认对远端执行「{act_lbl}」？")
                            } else {
                                format!("Confirm remote {act_lbl}?")
                            })
                            .size(11.5)
                            .strong()
                            .color(c32(pal.status_danger, 255)),
                        );
                        if ui
                            .small_button(if zh { "确认执行" } else { "Confirm" })
                            .clicked()
                        {
                            actions.push(UiAction::SendRemotePower {
                                action: pending_act,
                                dry_run: false,
                            });
                            *stream_ctx.pending_power_confirm = None;
                        }
                        if ui
                            .small_button(if zh { "取消" } else { "Cancel" })
                            .clicked()
                        {
                            *stream_ctx.pending_power_confirm = None;
                        }
                    });
                }
            });
        });
}
