use egui::{Color32, CornerRadius, Stroke, Vec2};

use crate::theme::{HudLocale, HudPalette, HudTheme};

use super::format_bytes_human;
use super::painters::{
    c32, paint_arrow_dir, paint_file_icon, paint_folder_icon, paint_prism_mark, vector_close_button,
};
use super::state::{FileBrowserUiState, FileTransferUiItem, UiAction, ordered_transfers};

/// Floating Dual-Pane Remote File Browser (Local Machine <-> Remote Host).
pub fn draw_file_browser_window(
    ctx: &egui::Context,
    state: &mut FileBrowserUiState,
    transfers: &[FileTransferUiItem],
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();
    let fb_w = (ctx.content_rect().width() - 24.0).clamp(360.0, 760.0);

    egui::Area::new(egui::Id::new("prism_dual_pane_file_browser"))
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 248))
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, c32(pal.accent, 190)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 14],
                    blur: 28,
                    spread: 0,
                    color: Color32::from_black_alpha(130),
                })
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(fb_w);
                    // Header
                    ui.horizontal(|ui| {
                        paint_prism_mark(
                            ui,
                            14.0,
                            c32(pal.accent, 255),
                            c32(pal.status_p2p, 235),
                        );
                        ui.label(
                            egui::RichText::new(if zh {
                                "双栏远程文件管理（断点续传 · 文件夹递归传输）"
                            } else {
                                "Dual-Pane Remote File Browser (Resumable · Folder Sync)"
                            })
                            .size(13.5)
                            .strong()
                            .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(if zh { "关闭" } else { "Close" }).clicked() {
                                actions.push(UiAction::ToggleFileBrowserWindow);
                            }
                            if ui.small_button(if zh { "刷新" } else { "Refresh" }).clicked() {
                                actions.push(UiAction::BrowseLocalDir(state.local_dir.clone()));
                                actions.push(UiAction::BrowseRemoteDir(state.remote_path.clone()));
                            }
                        });
                    });

                    ui.add_space(8.0);
                    ui.columns(2, |cols| {
                        // Left Pane: Local Client Filesystem
                        cols[0].group(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(if zh { "本地目录" } else { "Local" })
                                        .strong()
                                        .size(12.0)
                                        .color(c32(pal.accent, 255)),
                                );
                                if let Some(parent) = state.local_dir.parent()
                                    && ui.small_button("..").clicked()
                                {
                                    actions.push(UiAction::BrowseLocalDir(parent.to_path_buf()));
                                }
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(
                                            state.local_dir.to_string_lossy().as_ref(),
                                        )
                                        .monospace()
                                        .size(10.5)
                                        .color(c32(pal.text_muted, 255)),
                                    )
                                    .truncate(),
                                );
                            });
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .id_salt("fb_local_scroll")
                                .max_height(260.0)
                                .show(ui, |ui| {
                                    for entry in &state.local_entries {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            if entry.is_dir {
                                                paint_folder_icon(ui, c32(pal.accent, 255));
                                                if ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&entry.name)
                                                                .size(11.5)
                                                                .strong()
                                                                .color(c32(pal.text_primary, 255)),
                                                        )
                                                        .truncate()
                                                        .sense(egui::Sense::click()),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(UiAction::BrowseLocalDir(
                                                        entry.full_path.clone(),
                                                    ));
                                                }
                                            } else {
                                                paint_file_icon(ui, c32(pal.text_muted, 230));
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&entry.name)
                                                            .size(11.5)
                                                            .color(c32(pal.text_secondary, 255)),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    if ui
                                                        .small_button(if zh {
                                                            "上传 →"
                                                        } else {
                                                            "Upload →"
                                                        })
                                                        .clicked()
                                                    {
                                                        actions.push(
                                                            UiAction::UploadLocalToRemote {
                                                                local_path: entry.full_path.clone(),
                                                                is_dir: entry.is_dir,
                                                                remote_dir: state
                                                                    .remote_path
                                                                    .clone(),
                                                            },
                                                        );
                                                    }
                                                    if !entry.is_dir {
                                                        ui.label(
                                                            egui::RichText::new(
                                                                format_bytes_human(
                                                                    entry.size_bytes,
                                                                ),
                                                            )
                                                            .monospace()
                                                            .size(10.0)
                                                            .color(c32(pal.text_muted, 255)),
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });
                        });

                        // Right Pane: Remote Host Filesystem
                        cols[1].group(|ui| {
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(if zh { "远程主机" } else { "Remote Host" })
                                        .strong()
                                        .size(12.0)
                                        .color(c32(pal.status_lan, 255)),
                                );
                                if !state.remote_path.is_empty() && ui.small_button("..").clicked()
                                {
                                    let parent = state
                                        .remote_path
                                        .rsplit_once('/')
                                        .map(|(p, _)| p.to_owned())
                                        .unwrap_or_default();
                                    actions.push(UiAction::BrowseRemoteDir(parent));
                                }
                                let display_path = if state.remote_path.is_empty() {
                                    format!("/ ({})", state.remote_root_label)
                                } else {
                                    format!("/{}", state.remote_path)
                                };
                                ui.add(
                                    egui::Label::new(
                                        egui::RichText::new(display_path)
                                            .monospace()
                                            .size(10.5)
                                            .color(c32(pal.text_muted, 255)),
                                    )
                                    .truncate(),
                                );
                            });
                            ui.horizontal(|ui| {
                                let mkdir_resp = ui.add(
                                    egui::TextEdit::singleline(&mut state.new_folder_name)
                                        .desired_width(180.0)
                                        .hint_text(if zh {
                                            "新建远端文件夹…"
                                        } else {
                                            "New remote folder…"
                                        }),
                                );
                                let submit_mkdir = ui
                                    .small_button(if zh { "新建" } else { "Mkdir" })
                                    .clicked()
                                    || (mkdir_resp.lost_focus()
                                        && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                                if submit_mkdir && !state.new_folder_name.trim().is_empty() {
                                    let name = state.new_folder_name.trim().trim_matches('/');
                                    let target = if state.remote_path.is_empty() {
                                        name.to_owned()
                                    } else {
                                        format!("{}/{name}", state.remote_path)
                                    };
                                    actions.push(UiAction::RemoteMkdir(target));
                                    state.new_folder_name.clear();
                                }
                            });
                            ui.separator();
                            egui::ScrollArea::vertical()
                                .id_salt("fb_remote_scroll")
                                .max_height(234.0)
                                .show(ui, |ui| {
                                    if state.loading_remote {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "正在加载远端目录…"
                                            } else {
                                                "Loading remote directory…"
                                            })
                                            .size(11.0)
                                            .color(c32(pal.text_muted, 255)),
                                        );
                                    }
                                    for entry in &state.remote_entries {
                                        ui.horizontal(|ui| {
                                            ui.spacing_mut().item_spacing.x = 6.0;
                                            if entry.is_dir {
                                                paint_folder_icon(ui, c32(pal.status_lan, 255));
                                                if ui
                                                    .add(
                                                        egui::Label::new(
                                                            egui::RichText::new(&entry.name)
                                                                .size(11.5)
                                                                .strong()
                                                                .color(c32(pal.text_primary, 255)),
                                                        )
                                                        .truncate()
                                                        .sense(egui::Sense::click()),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(UiAction::BrowseRemoteDir(
                                                        entry.rel_path.clone(),
                                                    ));
                                                }
                                            } else {
                                                paint_file_icon(ui, c32(pal.text_muted, 230));
                                                ui.add(
                                                    egui::Label::new(
                                                        egui::RichText::new(&entry.name)
                                                            .size(11.5)
                                                            .color(c32(pal.text_secondary, 255)),
                                                    )
                                                    .truncate(),
                                                );
                                            }
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    let confirming_del = state
                                                        .confirm_delete_path
                                                        .as_deref()
                                                        == Some(entry.rel_path.as_str());
                                                    let del_lbl = if confirming_del {
                                                        egui::RichText::new(if zh {
                                                            "确认删?"
                                                        } else {
                                                            "Confirm?"
                                                        })
                                                        .color(c32(pal.status_danger, 255))
                                                    } else {
                                                        egui::RichText::new(if zh {
                                                            "删"
                                                        } else {
                                                            "Del"
                                                        })
                                                    };
                                                    if ui
                                                        .small_button(del_lbl)
                                                        .on_hover_text(if zh {
                                                            "二次点击确认删除（需主机端开启允许删除）"
                                                        } else {
                                                            "Click twice to confirm deletion (requires Host opt-in)"
                                                        })
                                                        .clicked()
                                                    {
                                                        if confirming_del {
                                                            state.confirm_delete_path = None;
                                                            actions.push(UiAction::RemoteDelete(
                                                                entry.rel_path.clone(),
                                                            ));
                                                        } else {
                                                            state.confirm_delete_path =
                                                                Some(entry.rel_path.clone());
                                                        }
                                                    }
                                                    if ui
                                                        .small_button(if zh {
                                                            "← 下载"
                                                        } else {
                                                            "← Pull"
                                                        })
                                                        .clicked()
                                                    {
                                                        actions.push(UiAction::DownloadRemotePath(
                                                            entry.rel_path.clone(),
                                                        ));
                                                    }
                                                    if !entry.is_dir {
                                                        ui.label(
                                                            egui::RichText::new(
                                                                format_bytes_human(
                                                                    entry.size_bytes,
                                                                ),
                                                            )
                                                            .monospace()
                                                            .size(10.0)
                                                            .color(c32(pal.text_muted, 255)),
                                                        );
                                                    }
                                                },
                                            );
                                        });
                                    }
                                });
                        });
                    });

                    // Quick direct-path upload bar inside File Browser footer (kept out of Quick Controls)
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(if zh {
                                "快速发送本地路径:"
                            } else {
                                "Quick Send Path:"
                            })
                            .size(11.0)
                            .color(c32(pal.text_secondary, 255)),
                        );
                        let resp = ui.add(
                            egui::TextEdit::singleline(&mut state.manual_upload_path)
                                .desired_width((fb_w - 220.0).max(160.0))
                                .hint_text(if zh {
                                    "/路径/文件（按 Enter 立即上传）"
                                } else {
                                    "/path/to/file (Enter to send)"
                                }),
                        );
                        let send_now = ui
                            .small_button(if zh { "发送" } else { "Send" })
                            .clicked()
                            || (resp.lost_focus()
                                && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if send_now && !state.manual_upload_path.trim().is_empty() {
                            actions.push(UiAction::SendFilePath(
                                state.manual_upload_path.trim().to_owned(),
                            ));
                        }
                    });

                    if let Some(status) = &state.status {
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(status)
                                .monospace()
                                .size(11.0)
                                .color(c32(pal.accent, 255)),
                        );
                    }

                    if !transfers.is_empty() {
                        ui.add_space(6.0);
                        ui.separator();
                        egui::ScrollArea::vertical()
                            .id_salt("fb_transfer_scroll")
                            .max_height(124.0)
                            .show(ui, |ui| {
                                for ft in ordered_transfers(transfers) {
                                    let pct = ft.fraction();
                                    let bar_col = if ft.failed {
                                        c32(pal.status_danger, 255)
                                    } else if ft.completed {
                                        c32(pal.status_lan, 255)
                                    } else {
                                        c32(pal.accent, 255)
                                    };
                                    ui.horizontal(|ui| {
                                        paint_arrow_dir(ui, ft.direction != "download", bar_col);
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · {} / {} ({:.0}%) · {}",
                                                ft.filename,
                                                format_bytes_human(ft.transferred_bytes),
                                                format_bytes_human(ft.total_bytes),
                                                pct * 100.0,
                                                ft.status_label(zh)
                                            ))
                                            .monospace()
                                            .size(10.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if ft.can_cancel()
                                                    && vector_close_button(
                                                        ui,
                                                        c32(pal.text_muted, 255),
                                                        c32(pal.status_danger, 255),
                                                    )
                                                    .clicked()
                                                {
                                                    actions.push(UiAction::CancelFileTransfer(
                                                        ft.transfer_id,
                                                    ));
                                                }
                                            },
                                        );
                                    });
                                    ui.add(
                                        egui::ProgressBar::new(pct)
                                            .desired_height(6.0)
                                            .fill(bar_col),
                                    );
                                }
                            });
                    }
                });
        });

    actions
}
