mod chat;
mod dashboard;
mod file_browser;
mod osd_compact;
mod osd_drawer_controls;
mod osd_drawer_telemetry;
mod overlays;
mod painters;
mod state;
mod whiteboard;

use egui::{CornerRadius, Stroke, Vec2};
use prismlink_client_core::TelemetryHudModel;
use prismlink_media_common::AudioChannelLayout;
use prismlink_protocol::LinkProfileKind;

use crate::theme::{HudPalette, HudTheme};

use painters::c32;

pub use chat::draw_chat_window;
pub use dashboard::draw_dashboard;
pub use file_browser::draw_file_browser_window;
pub use osd_compact::draw_in_stream_osd;
pub use overlays::{
    draw_handoff_approval_card, draw_no_video_diagnostic_overlay, draw_notification_toast,
    draw_reconnect_banner, draw_voice_typing_window,
};
pub use state::{
    ChatUiState, ConnectedGamepadInfo, DashboardState, FileBrowserUiState, FileTransferUiItem,
    InStreamUiContext, LocalDirEntry, LocalDisplayHudItem, PendingFileOfferUi, PendingHandoffUi,
    PinModalState, ReconnectPhase, ReconnectUiState, UiAction, VoiceInputMode, VoiceTypingState,
    WhiteboardStroke, WhiteboardTool, WhiteboardUiState,
};
pub(crate) use state::{
    add_file_transfer, clear_session_panels, fail_file_transfer, files_unavailable,
    queued_download, queued_folder, transfer_reason,
};
pub use whiteboard::draw_whiteboard_overlay;

/// Configure `egui` with Prism Family tokens (Obsidian Indigo Dark / Crisp Alabaster Light).
pub fn apply_hud_theme_style(ctx: &egui::Context, theme: HudTheme) {
    let pal = HudPalette::for_theme(theme);
    let mut visuals = match theme {
        HudTheme::Dark => egui::Visuals::dark(),
        HudTheme::Light => egui::Visuals::light(),
    };
    visuals.window_fill = c32(pal.surface_bg, 246);
    visuals.panel_fill = c32(pal.canvas_bg, 255);
    visuals.faint_bg_color = c32(pal.elevated_bg, 235);
    visuals.extreme_bg_color = match theme {
        HudTheme::Dark => c32(pal.canvas_bg, 255),
        HudTheme::Light => c32(pal.hairline, 185),
    };
    visuals.slider_trailing_fill = true;
    visuals.window_stroke = Stroke::new(1.0_f32, c32(pal.hairline, 255));
    visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, c32(pal.hairline, 230));
    visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, c32(pal.text_primary, 255));
    visuals.widgets.inactive.bg_fill = c32(pal.elevated_bg, 225);
    visuals.widgets.inactive.weak_bg_fill = c32(pal.elevated_bg, 210);
    visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, c32(pal.hairline, 235));
    visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, c32(pal.text_primary, 245));
    visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    visuals.widgets.hovered.bg_fill = c32(pal.elevated_bg, 255);
    visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, c32(pal.accent, 210));
    visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, c32(pal.text_primary, 255));
    visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    visuals.widgets.active.bg_fill = c32(pal.accent, 55);
    visuals.widgets.active.bg_stroke = Stroke::new(1.0_f32, c32(pal.accent, 255));
    visuals.widgets.active.corner_radius = CornerRadius::same(7);
    visuals.selection.bg_fill = c32(pal.accent, 48);
    visuals.selection.stroke = Stroke::new(1.0_f32, c32(pal.accent, 255));
    ctx.set_visuals(visuals);

    ctx.style_mut(|s| {
        s.spacing.item_spacing = Vec2::new(8.0, 8.0);
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
    });
}

/// Stack-allocated frametime statistics (`min`, `avg`, `p99`) with ZERO heap allocations.
fn compute_frametime_stats(samples: &[f32]) -> Option<(f32, f32, f32)> {
    if samples.is_empty() {
        return None;
    }
    let mut sorted = [0.0f32; TelemetryHudModel::DEFAULT_HISTORY_LEN];
    let n = samples.len().min(sorted.len());
    let mut sum = 0.0f32;
    for (dst, &v) in sorted[..n].iter_mut().zip(&samples[..n]) {
        *dst = v;
        sum += v;
    }
    sorted[..n].sort_unstable_by(f32::total_cmp);
    let min_v = sorted[0];
    let avg_v = sum / (n as f32);
    let p99_idx = ((n.saturating_sub(1)) as f32 * 0.99).round() as usize;
    let p99_v = sorted[p99_idx.min(n - 1)];
    Some((min_v, avg_v, p99_v))
}

fn format_unix_hhmm(ts_unix: u64) -> String {
    if ts_unix == 0 {
        return String::new();
    }
    #[cfg(unix)]
    {
        if let Ok(raw_t) = libc::time_t::try_from(ts_unix) {
            let mut tm: libc::tm = unsafe { std::mem::zeroed() };
            // SAFETY: `raw_t` and `tm` are valid stack locals; `localtime_r` is thread-safe.
            let res = unsafe { libc::localtime_r(&raw_t, &mut tm) };
            if !res.is_null() {
                return format!(
                    "{:02}:{:02}",
                    tm.tm_hour.clamp(0, 23),
                    tm.tm_min.clamp(0, 59)
                );
            }
        }
    }
    #[cfg(windows)]
    {
        #[repr(C)]
        struct WinTm {
            tm_sec: i32,
            tm_min: i32,
            tm_hour: i32,
            tm_mday: i32,
            tm_mon: i32,
            tm_year: i32,
            tm_wday: i32,
            tm_yday: i32,
            tm_isdst: i32,
        }
        unsafe extern "C" {
            fn _localtime64_s(tm: *mut WinTm, time: *const i64) -> i32;
        }
        if let Ok(raw_t) = i64::try_from(ts_unix) {
            let mut tm = WinTm {
                tm_sec: 0,
                tm_min: 0,
                tm_hour: 0,
                tm_mday: 0,
                tm_mon: 0,
                tm_year: 0,
                tm_wday: 0,
                tm_yday: 0,
                tm_isdst: 0,
            };
            // SAFETY: Stack locals are valid pointers for `_localtime64_s`.
            if unsafe { _localtime64_s(&mut tm, &raw_t) } == 0 {
                return format!(
                    "{:02}:{:02}",
                    tm.tm_hour.clamp(0, 23),
                    tm.tm_min.clamp(0, 59)
                );
            }
        }
    }
    let secs_in_day = ts_unix % 86_400;
    let hh = secs_in_day / 3_600;
    let mm = (secs_in_day % 3_600) / 60;
    format!("{hh:02}:{mm:02}")
}

fn link_profile_label(kind: LinkProfileKind, zh: bool) -> &'static str {
    match kind {
        LinkProfileKind::LanDirect => {
            if zh {
                "局域网直连 (LAN)"
            } else {
                "LAN Direct"
            }
        }
        LinkProfileKind::TailscaleP2p => "Tailscale P2P",
        LinkProfileKind::TailscaleDerp => {
            if zh {
                "Tailscale DERP 中继"
            } else {
                "Tailscale DERP Relay"
            }
        }
        LinkProfileKind::RelayP2p => {
            if zh {
                "P2P 打洞直连"
            } else {
                "Relay P2P Direct"
            }
        }
        LinkProfileKind::RelayTunnel => {
            if zh {
                "加密中继隧道"
            } else {
                "Encrypted Relay Tunnel"
            }
        }
    }
}

fn audio_layout_short(layout: AudioChannelLayout) -> &'static str {
    match layout {
        AudioChannelLayout::Stereo20 => "2.0",
        AudioChannelLayout::Surround51 => "5.1",
        AudioChannelLayout::Surround71 => "7.1",
    }
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else if bytes < 1024 * 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else {
        format!("{:.2} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    }
}

#[cfg(test)]
mod tests {
    use super::state::ordered_transfers;
    use super::*;

    fn transfer(transfer_id: u64) -> FileTransferUiItem {
        FileTransferUiItem {
            transfer_id,
            direction: "upload".into(),
            filename: format!("{transfer_id}.txt"),
            transferred_bytes: 0,
            total_bytes: 100,
            status: String::new(),
            completed: false,
            failed: false,
        }
    }

    #[test]
    fn folder_queue_feedback_matches_locale_and_limits() {
        assert_eq!(
            queued_download("queued 12 file(s)", true),
            "已将 12 个文件加入下载队列"
        );
        assert_eq!(queued_download("", false), "Download queued");
        assert_eq!(queued_folder(1, false), "Queued 1 file for upload");
        assert_eq!(
            transfer_reason("folder exceeds 512 files", true),
            "文件夹超过 512 个文件，请分批传输"
        );
    }

    #[test]
    fn verification_and_failure_are_not_cancellable_transfers() {
        let mut item = transfer(3);
        item.transferred_bytes = item.total_bytes;
        assert!(item.is_active());
        assert!(!item.can_cancel());
        assert_eq!(item.status_label(true), "校验中…");
        let mut history = vec![item];
        let mut pending = vec![PendingFileOfferUi {
            transfer_id: 5,
            filename: "new.txt".into(),
            total_bytes: 120,
        }];
        fail_file_transfer(
            &mut history,
            &mut pending,
            3,
            "upload",
            "3.txt",
            "cancelled by client",
        );
        assert_eq!(history[0].status_label(true), "已取消");
        assert!(!history[0].is_active());
        fail_file_transfer(
            &mut history,
            &mut pending,
            5,
            "download",
            "new.txt",
            "file offer expired",
        );
        assert!(pending.is_empty());
        assert_eq!(history[0].status_label(false), "Offer expired");
        assert_eq!(history[0].total_bytes, 120);
        assert_eq!(history[0].fraction(), 0.0);
    }

    #[test]
    fn transfer_views_show_newest_active_first_and_keep_older_rows_accessible() {
        let mut history = Vec::new();
        for id in 1..=7 {
            add_file_transfer(&mut history, transfer(id));
        }
        history[1].completed = true; // 6
        history[3].failed = true; // 4
        let ids: Vec<_> = ordered_transfers(&history)
            .map(|ft| ft.transfer_id)
            .collect();
        assert_eq!(&ids[..3], &[7, 5, 3]);
        assert_eq!(ids, [7, 5, 3, 2, 1, 6, 4]);
    }

    #[test]
    fn transfer_history_evicts_oldest_finished_rows_before_active_ones() {
        let mut history = Vec::new();
        for id in 1..=12 {
            add_file_transfer(&mut history, transfer(id));
        }
        history[10].failed = true; // 2
        history[4].completed = true; // 8
        for (new_id, evicted) in [(13, 2), (14, 8), (15, 1)] {
            add_file_transfer(&mut history, transfer(new_id));
            assert_eq!(history.len(), 12);
            assert_eq!(history[0].transfer_id, new_id);
            assert!(!history.iter().any(|ft| ft.transfer_id == evicted));
            assert_eq!(history.iter().any(|ft| ft.transfer_id == 1), new_id < 15);
        }
    }

    #[test]
    fn returning_to_the_dashboard_clears_session_panels() {
        let mut chat = ChatUiState {
            unread_count: 3,
            input: "draft".into(),
            ..Default::default()
        };
        let mut browser = FileBrowserUiState {
            remote_path: "old-folder".into(),
            new_folder_name: "draft".into(),
            manual_upload_path: "old-file".into(),
            confirm_delete_path: Some("old-file".into()),
            loading_remote: true,
            ..Default::default()
        };
        let mut transfers = vec![transfer(1)];
        let mut offers = vec![PendingFileOfferUi {
            transfer_id: 2,
            filename: "old-offer".into(),
            total_bytes: 123,
        }];

        clear_session_panels(&mut chat, &mut browser, &mut transfers, &mut offers);
        assert!(chat.input.is_empty());
        assert_eq!(chat.unread_count, 0);
        assert!(browser.remote_path.is_empty());
        assert!(browser.new_folder_name.is_empty());
        assert!(browser.manual_upload_path.is_empty());
        assert!(browser.confirm_delete_path.is_none());
        assert!(!browser.loading_remote);
        assert!(transfers.is_empty());
        assert!(offers.is_empty());
    }

    #[test]
    fn opening_chat_again_keeps_the_drawer_and_draft_open() {
        let mut chat = ChatUiState {
            unread_count: 3,
            input: "draft".into(),
            ..Default::default()
        };
        chat.set_open(!chat.open);
        assert!(chat.open);
        assert_eq!(chat.unread_count, 0);
        chat.set_open(true);
        assert!(chat.open);
        assert_eq!(chat.input, "draft");
        chat.set_open(!chat.open);
        assert!(!chat.open);
    }

    #[test]
    fn compute_frametime_stats_handles_empty_and_ordered_p99() {
        assert_eq!(compute_frametime_stats(&[]), None);
        let samples = [16.5, 8.0, 8.2, 8.4, 8.1, 8.3, 12.0, 7.9, 8.5, 9.1];
        let (min_v, avg_v, p99_v) = compute_frametime_stats(&samples).expect("non-empty stats");
        assert!((min_v - 7.9).abs() < 1e-4);
        assert!((avg_v - 9.5).abs() < 1e-4);
        assert!((p99_v - 16.5).abs() < 1e-4);
    }

    #[test]
    fn format_unix_hhmm_formats_valid_local_time() {
        assert_eq!(format_unix_hhmm(0), "");
        let formatted = format_unix_hhmm(1_700_000_000);
        assert_eq!(formatted.len(), 5);
        assert_eq!(&formatted[2..3], ":");
        let hh: u32 = formatted[0..2].parse().expect("valid hour");
        let mm: u32 = formatted[3..5].parse().expect("valid minute");
        assert!(hh < 24 && mm < 60);
    }
}
