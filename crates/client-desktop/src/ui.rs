use std::path::PathBuf;
use std::time::Instant;

use egui::{Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Stroke, Vec2};
use prismlink_client_core::{
    ClientAnnotationAction, ClientAnnotationEvent, ClientChatMessage, ClientControlRole,
    ClientControlState, ClientFileBrowserEntry, MouseMode, TelemetryHudModel,
    ThrottledNumericReadout, UnifiedHostCard,
};
use prismlink_media_common::{
    AudioChannelLayout, ChromaSubsampling, ColorSpace, GamepadKind, ScenePreset, StreamVideoConfig,
    VideoCodec,
};
use prismlink_net::format_mac;
use prismlink_protocol::{
    LinkProfileKind,
    proto::{HealthCheckItem, RemotePowerAction, SpecialKeyAction, VideoCodecCapability},
};

use crate::theme::{
    HudDrawerTab, HudLocale, HudPalette, HudPosition, HudTheme, OsdDisplayMode, RgbColor,
};

fn c32(c: RgbColor, alpha: u8) -> Color32 {
    Color32::from_rgba_unmultiplied(c.0, c.1, c.2, alpha)
}

/// Crisp vector Prism diamond emblem painted with `egui::Painter` (replaces raw `◆`).
fn paint_prism_mark(ui: &mut egui::Ui, size: f32, accent: Color32, highlight: Color32) {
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
fn paint_status_dot(ui: &mut egui::Ui, color: Color32, hollow: bool) {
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
fn paint_folder_icon(ui: &mut egui::Ui, color: Color32) {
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
fn paint_file_icon(ui: &mut egui::Ui, color: Color32) {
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
fn paint_chevron(ui: &mut egui::Ui, expanded: bool, color: Color32) {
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
fn paint_status_glyph(ui: &mut egui::Ui, ok: bool, ok_col: Color32, warn_col: Color32) {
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
fn paint_arrow_dir(ui: &mut egui::Ui, up: bool, color: Color32) {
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
fn vector_close_button(ui: &mut egui::Ui, color: Color32, hover_color: Color32) -> egui::Response {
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
    let secs_in_day = ts_unix % 86_400;
    let hh = secs_in_day / 3_600;
    let mm = (secs_in_day % 3_600) / 60;
    format!("{hh:02}:{mm:02}")
}

/// Prism Family custom vector checkbox for `egui`:
/// 16x16 rounded-5px box with crisp border contrast in both Dark/Light themes and an optically
/// centered pure-white anti-aliased polyline checkmark (never clipped or misaligned).
fn prism_checkbox(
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

/// Summary of a locally attached SDL3 gamepad slot shown in the Control Center.
#[derive(Debug, Clone)]
pub struct ConnectedGamepadInfo {
    pub slot: u8,
    pub name: String,
    pub kind: GamepadKind,
    pub has_imu: bool,
}

/// Client uplink voice mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceInputMode {
    Muted,
    PushToTalk,
    Vad,
    OpenMic,
}

/// Pending Host-pushed file awaiting user confirmation in `FileReceiveMode::Prompt`.
#[derive(Debug, Clone)]
pub struct PendingFileOfferUi {
    pub transfer_id: u64,
    pub filename: String,
    pub total_bytes: u64,
}

/// Pending incoming control handoff approval request shown to the active controller.
#[derive(Debug, Clone)]
pub struct PendingHandoffUi {
    pub request_id: u64,
    pub requester_name: String,
    pub reason: String,
    pub created_at: Instant,
    pub expires_at: Instant,
}

/// Active or completed file transfer progress entry displayed inside the Control Center.
#[derive(Debug, Clone)]
pub struct FileTransferUiItem {
    pub transfer_id: u64,
    pub direction: String,
    pub filename: String,
    pub transferred_bytes: u64,
    pub total_bytes: u64,
    pub status: String,
    pub completed: bool,
    pub failed: bool,
}

impl FileTransferUiItem {
    fn is_active(&self) -> bool {
        !self.completed && !self.failed
    }

    fn can_cancel(&self) -> bool {
        self.is_active() && self.transferred_bytes < self.total_bytes
    }

    fn fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            return if self.completed { 1.0 } else { 0.0 };
        }
        (self.transferred_bytes as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
    }

    fn status_label(&self, zh: bool) -> &str {
        if self.completed {
            return if zh { "校验通过" } else { "Verified" };
        }
        if self.failed {
            return transfer_reason(&self.status, zh);
        }
        match (self.can_cancel(), zh) {
            (false, true) => "校验中…",
            (false, false) => "Verifying…",
            (true, true) => "传输中…",
            (true, false) => "Transferring…",
        }
    }
}

pub(crate) fn queued_folder(count: usize, zh: bool) -> String {
    if zh {
        format!("已将 {count} 个文件加入上传队列")
    } else if count == 1 {
        "Queued 1 file for upload".to_owned()
    } else {
        format!("Queued {count} files for upload")
    }
}

pub(crate) fn queued_download(message: &str, zh: bool) -> String {
    let count = message
        .strip_prefix("queued ")
        .and_then(|m| m.strip_suffix(" file(s)"))
        .and_then(|n| n.parse::<usize>().ok());
    match (count, zh) {
        (Some(n), true) => format!("已将 {n} 个文件加入下载队列"),
        (Some(1), false) => "Queued 1 file for download".into(),
        (Some(n), false) => format!("Queued {n} files for download"),
        (None, true) => "已加入下载队列".into(),
        (None, false) => "Download queued".into(),
    }
}

pub(crate) fn files_unavailable(zh: bool) -> &'static str {
    if zh {
        "当前会话未开放文件传输"
    } else {
        "File transfer is unavailable for this session"
    }
}

pub(crate) fn transfer_reason(reason: &str, zh: bool) -> &str {
    match reason {
        "cancelled by client" => {
            if zh {
                "已取消"
            } else {
                "Cancelled"
            }
        }
        "declined by user" => {
            if zh {
                "已拒收"
            } else {
                "Declined"
            }
        }
        "file offer expired" => {
            if zh {
                "接收邀请已过期"
            } else {
                "Offer expired"
            }
        }
        "download timed out" if zh => "下载超时，请重试",
        "folder exceeds 512 files" if zh => "文件夹超过 512 个文件，请分批传输",
        "directory contains no uploadable regular files" if zh => "文件夹内没有可上传的文件",
        "directory contains no downloadable regular files" if zh => "文件夹内没有可下载的文件",
        "source file unavailable" if zh => "源文件不可用",
        "source file size changed" if zh => "源文件大小已改变，请重试",
        "file transfer disabled by client settings" if zh => "本机已关闭文件传输",
        "file transfer disabled by host permissions" if zh => "被控端已关闭文件传输",
        "session disconnected" if zh => "会话已断开",
        "timed out waiting for host confirmation" if zh => "等待被控端确认超时",
        "timed out waiting for host accept" if zh => "等待被控端接收超时",
        _ => reason,
    }
}

/// Failures can precede Started, for example when the receive directory cannot be opened.
pub(crate) fn fail_file_transfer(
    history: &mut Vec<FileTransferUiItem>,
    offers: &mut Vec<PendingFileOfferUi>,
    transfer_id: u64,
    direction: &str,
    filename: &str,
    reason: &str,
) {
    let mut total_bytes = 0;
    if let Some(idx) = offers.iter().position(|o| o.transfer_id == transfer_id) {
        total_bytes = offers.remove(idx).total_bytes;
    }
    if let Some(item) = history.iter_mut().find(|ft| ft.transfer_id == transfer_id) {
        if item.is_active() {
            item.failed = true;
            item.status = reason.to_owned();
        }
        return;
    }
    add_file_transfer(
        history,
        FileTransferUiItem {
            transfer_id,
            direction: direction.to_owned(),
            filename: filename.to_owned(),
            transferred_bytes: 0,
            total_bytes,
            status: reason.to_owned(),
            completed: false,
            failed: true,
        },
    );
}

const FILE_TRANSFER_HISTORY_LIMIT: usize = 12;

/// Keep start order, newest first. Prefer retiring the oldest finished row when full.
pub(crate) fn add_file_transfer(history: &mut Vec<FileTransferUiItem>, item: FileTransferUiItem) {
    if history.len() >= FILE_TRANSFER_HISTORY_LIMIT {
        let index = history
            .iter()
            .rposition(|entry| !entry.is_active())
            .unwrap_or(history.len() - 1);
        history.remove(index);
    }
    history.insert(0, item);
}

/// Both views prioritize active jobs without reordering the history on every progress update.
fn ordered_transfers(history: &[FileTransferUiItem]) -> impl Iterator<Item = &FileTransferUiItem> {
    history
        .iter()
        .filter(|entry| entry.is_active())
        .chain(history.iter().filter(|entry| !entry.is_active()))
}

/// Floating Voice Typing / Local ASR Dictation dialog state.
#[derive(Debug, Clone, Default)]
pub struct VoiceTypingState {
    pub open: bool,
    pub text_input: String,
    pub recording: bool,
    pub status: Option<String>,
    pub asr_available: bool,
}

#[derive(Debug, Clone, Copy)]
pub enum ReconnectPhase {
    Countdown(u32),
    Connecting,
    AwaitingApproval,
}

/// Non-blocking auto-reconnect HUD state.
#[derive(Debug, Clone)]
pub struct ReconnectUiState {
    pub host_name: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub phase: ReconnectPhase,
    pub last_error: Option<String>,
}

/// Entry displayed inside the local pane of the Dual-Pane File Browser.
#[derive(Debug, Clone)]
pub struct LocalDirEntry {
    pub name: String,
    pub full_path: PathBuf,
    pub is_dir: bool,
    pub size_bytes: u64,
}

/// Dual-Pane Remote File Browser floating window state (Local Client <-> Remote Host).
#[derive(Debug, Clone)]
pub struct FileBrowserUiState {
    pub open: bool,
    pub local_dir: PathBuf,
    pub local_entries: Vec<LocalDirEntry>,
    pub remote_path: String,
    pub remote_root_label: String,
    pub remote_entries: Vec<ClientFileBrowserEntry>,
    pub new_folder_name: String,
    pub manual_upload_path: String,
    pub confirm_delete_path: Option<String>,
    pub status: Option<String>,
    pub loading_remote: bool,
}

impl Default for FileBrowserUiState {
    fn default() -> Self {
        let local_dir = std::env::var_os("HOME")
            .or_else(|| std::env::var_os("USERPROFILE"))
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."));
        Self {
            open: false,
            local_dir,
            local_entries: Vec::new(),
            remote_path: String::new(),
            remote_root_label: "Host".to_owned(),
            remote_entries: Vec::new(),
            new_folder_name: String::new(),
            manual_upload_path: String::new(),
            confirm_delete_path: None,
            status: None,
            loading_remote: false,
        }
    }
}

/// Floating Session Text Chat drawer state.
#[derive(Debug, Clone, Default)]
pub struct ChatUiState {
    pub open: bool,
    pub input: String,
    pub messages: Vec<ClientChatMessage>,
    pub unread_count: u32,
}

impl ChatUiState {
    pub(crate) fn set_open(&mut self, open: bool) {
        self.open = open;
        if open {
            self.unread_count = 0;
        }
    }
}

pub(crate) fn clear_session_panels(
    chat: &mut ChatUiState,
    browser: &mut FileBrowserUiState,
    transfers: &mut Vec<FileTransferUiItem>,
    offers: &mut Vec<PendingFileOfferUi>,
) {
    *chat = ChatUiState::default();
    *browser = FileBrowserUiState::default();
    transfers.clear();
    offers.clear();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WhiteboardTool {
    #[default]
    Pen,
    Line,
    Rect,
    Laser,
}

#[derive(Debug, Clone)]
pub struct WhiteboardStroke {
    pub stroke_id: u64,
    pub color: Color32,
    pub width: f32,
    pub points: Vec<(f32, f32)>,
}

/// Transparent full-canvas whiteboard & fading laser pointer state.
#[derive(Debug, Clone)]
pub struct WhiteboardUiState {
    pub active: bool,
    pub tool: WhiteboardTool,
    pub color_idx: usize,
    pub stroke_width: f32,
    pub strokes: Vec<WhiteboardStroke>,
    pub active_stroke: Option<WhiteboardStroke>,
    pub laser_pos: Option<((f32, f32), Instant)>,
    pub next_stroke_id: u64,
}

impl Default for WhiteboardUiState {
    fn default() -> Self {
        Self {
            active: false,
            tool: WhiteboardTool::Pen,
            color_idx: 0,
            stroke_width: 3.0,
            strokes: Vec::new(),
            active_stroke: None,
            laser_pos: None,
            next_stroke_id: 1,
        }
    }
}

/// Local output monitor on the controlling machine (Client) selectable in-stream.
#[derive(Debug, Clone)]
pub struct LocalDisplayHudItem {
    pub index: usize,
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub refresh_rate_hz: u32,
    pub is_primary: bool,
}

/// Live stream state snapshot passed into `draw_in_stream_osd`.
pub struct InStreamUiContext<'a> {
    pub active_preset: ScenePreset,
    pub active_video: &'a StreamVideoConfig,
    pub active_audio_layout: AudioChannelLayout,
    pub audio_muted: bool,
    pub audio_volume: f32,
    pub host_speakers_muted: bool,
    pub voice_mode: VoiceInputMode,
    pub mic_transmitting: bool,
    pub mic_rms_dbfs: f32,
    pub aec_enabled: bool,
    pub aec_backend: &'a str,
    pub clipboard_sync_enabled: bool,
    pub clipboard_status: &'a str,
    pub voice_typing_open: bool,
    pub file_browser_open: bool,
    pub files_allowed: bool,
    pub active_virtual_display_id: Option<u32>,
    pub mouse_captured: bool,
    pub mouse_mode: MouseMode,
    pub view_only: bool,
    pub host_session_permissions: prismlink_client_core::ClientSessionPermissions,
    pub control_state: &'a ClientControlState,
    pub can_show_launcher: bool,
    pub camera_active: bool,
    pub camera_frames_sent: u64,
    pub active_file_transfers: &'a [FileTransferUiItem],
    pub pending_file_offers: &'a [PendingFileOfferUi],
    pub pending_power_confirm: &'a mut Option<RemotePowerAction>,
    pub power_status: Option<&'a str>,
    pub decoder_backend: &'a str,
    pub render_path_label: &'a str,
    pub negotiated_codecs: &'a [VideoCodecCapability],
    pub host_displays: &'a [prismlink_protocol::proto::DisplayInfo],
    pub open_secondary_displays: &'a [(u8, u32)],
    pub local_displays: &'a [LocalDisplayHudItem],
    pub active_local_display_idx: usize,
    pub supports_constant_fps: bool,
    pub scroll_sensitivity_percent: u32,
    pub macos_accessibility_needed: bool,
    pub privacy_black_screen: bool,
    pub privacy_supported: bool,
    pub privacy_status_detail: &'a str,
    pub host_health_checks: &'a [HealthCheckItem],
    pub gamepads: &'a [ConnectedGamepadInfo],
    pub show_health_drawer: &'a mut bool,
    pub hud_theme: HudTheme,
    pub hud_locale: HudLocale,
    pub hud_position: HudPosition,
    pub hud_opacity_percent: u32,
    pub compact_hud_mode: OsdDisplayMode,
    pub drawer_tab: &'a mut HudDrawerTab,
    pub is_recording: bool,
    pub recording_elapsed_secs: u64,
    pub screenshot_busy: bool,
    pub capture_status: Option<&'a str>,
    pub chat_open: bool,
    pub chat_unread: u32,
    pub whiteboard_active: bool,
    pub host_platform: prismlink_protocol::proto::PlatformOs,
    pub video_rotation_quarter_turns: u32,
    pub android_touch_swipe_mode: bool,
    pub hotkey_hint: &'a str,
}

/// Actions emitted by the Precision Telemetry Dark 2.0 UI to the SDL3/session controller.
#[derive(Debug, Clone)]
pub enum UiAction {
    ConnectDirect {
        addr: String,
        udp_port: u16,
        preset: ScenePreset,
        codec: VideoCodec,
        audio_layout: AudioChannelLayout,
        prefer_hdr10: bool,
        prefer_yuv444: bool,
    },
    ConnectCard {
        card: Box<UnifiedHostCard>,
        preset: ScenePreset,
        codec: VideoCodec,
        audio_layout: AudioChannelLayout,
        prefer_hdr10: bool,
        prefer_yuv444: bool,
    },
    WakeOnLan {
        display_name: String,
        mac: [u8; 6],
    },
    SubmitPin(String),
    SubmitUnattendedPassword(String),
    CancelPin,
    RefreshDiscovery,
    SwitchPreset(ScenePreset),
    SwitchCodec(VideoCodec),
    SetBitrateKbps(u32),
    ToggleHdr10(bool),
    ToggleYuv444(bool),
    ToggleConstantFps(bool),
    SetScrollSensitivityPercent(u32),
    SwitchAudioLayout(AudioChannelLayout),
    SetAudioMuted(bool),
    SetAudioVolume(f32),
    SetHostSpeakersMuted(bool),
    SetVoiceMode(VoiceInputMode),
    SetAecEnabled(bool),
    SetClipboardSync(bool),
    ToggleVoiceTypingWindow,
    SendAsrText(String),
    ToggleAsrMicRecord,
    CreateVirtualDisplay {
        width: u32,
        height: u32,
        refresh_mhz: u32,
        hdr: bool,
    },
    DestroyVirtualDisplay,
    SwitchDisplay(u32),
    MoveToLocalDisplay(usize),
    RequestMacosAccessibility,
    ResetMacosAccessibility,
    OpenSecondaryDisplayWindow(u32),
    CloseSecondaryDisplayWindow(u8),
    TogglePrivacyMode(bool),
    ToggleViewOnly(bool),
    ToggleCameraUplink(bool),
    SendSpecialKey(SpecialKeyAction),
    RotateVideoCw,
    FitWindowToVideoAspect,
    ToggleAndroidTouchSwipe(bool),
    SendRemotePower {
        action: RemotePowerAction,
        dry_run: bool,
    },
    SendFilePath(String),
    CancelFileTransfer(u64),
    RespondIncomingFileOffer {
        transfer_id: u64,
        accept: bool,
    },
    ToggleFileBrowserWindow,
    BrowseRemoteDir(String),
    BrowseLocalDir(PathBuf),
    RemoteMkdir(String),
    RemoteDelete(String),
    DownloadRemotePath(String),
    UploadLocalToRemote {
        local_path: PathBuf,
        is_dir: bool,
        remote_dir: String,
    },
    TestGamepadRumble(u8),
    RequestIdr,
    ToggleMouseCapture,
    RequestControlHandoff,
    RespondControlHandoff {
        request_id: u64,
        approve: bool,
    },
    ReleaseControl,
    ShowLauncher,
    SetOsdMode(OsdDisplayMode),
    /// Update the preferred collapsed HUD style (`StatusDot` / `MicroPill` / `DetailedBar`)
    /// without closing the currently expanded Control Center drawer.
    SetCompactHudMode(OsdDisplayMode),
    SetHudPosition(HudPosition),
    SetHudOpacity(u32),
    ToggleRecording,
    TakeScreenshot,
    SetChatDrawerOpen(bool),
    SendChatMessage(String),
    ToggleWhiteboard,
    SendAnnotation(ClientAnnotationEvent),
    CancelReconnect,
    ReconnectNow,
    Disconnect,
}

pub struct DashboardState {
    pub direct_addr: String,
    pub direct_udp_port: u16,
    pub selected_preset: ScenePreset,
    pub selected_codec: VideoCodec,
    pub selected_audio_layout: AudioChannelLayout,
    pub prefer_hdr10: bool,
    pub prefer_yuv444: bool,
    pub host_cards: Vec<UnifiedHostCard>,
    pub status_banner: Option<String>,
    pub pin_prompt: Option<PinModalState>,
    pub theme: HudTheme,
    pub locale: HudLocale,
}

pub struct PinModalState {
    pub host_name: String,
    pub host_fingerprint: String,
    pub pin_input: String,
    pub password_input: String,
    pub unattended_password_accepted: bool,
    pub use_password: bool,
    pub error_msg: Option<String>,
}

impl Default for DashboardState {
    fn default() -> Self {
        Self {
            direct_addr: format!("127.0.0.1:{}", prismlink_net::DEFAULT_TCP_PORT),
            direct_udp_port: prismlink_net::DEFAULT_UDP_PORT,
            selected_preset: ScenePreset::FpsEsports,
            selected_codec: VideoCodec::Hevc,
            selected_audio_layout: AudioChannelLayout::Stereo20,
            prefer_hdr10: false,
            prefer_yuv444: false,
            host_cards: Vec::new(),
            status_banner: None,
            pin_prompt: None,
            theme: HudTheme::detect_system(),
            locale: HudLocale::detect_system(),
        }
    }
}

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

fn audio_layout_short(layout: AudioChannelLayout) -> &'static str {
    match layout {
        AudioChannelLayout::Stereo20 => "2.0",
        AudioChannelLayout::Surround51 => "5.1",
        AudioChannelLayout::Surround71 => "7.1",
    }
}

fn codec_from_proto_i32(c: i32) -> VideoCodec {
    match c {
        1 => VideoCodec::H264,
        3 => VideoCodec::Av1,
        _ => VideoCodec::Hevc,
    }
}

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

fn gamepad_kind_label(kind: GamepadKind) -> &'static str {
    match kind {
        GamepadKind::Xbox360 => "Xbox",
        GamepadKind::DualSense => "DualSense",
        GamepadKind::SwitchPro => "SwitchPro",
    }
}

fn compact_area_anchor(screen: Rect, pos: HudPosition) -> (egui::Align2, Pos2) {
    let pad_x = 14.0;
    let pad_y = 12.0;
    match pos {
        HudPosition::TopCenter => (
            egui::Align2::CENTER_TOP,
            Pos2::new(screen.center().x, screen.top() + pad_y),
        ),
        HudPosition::TopLeft => (
            egui::Align2::LEFT_TOP,
            Pos2::new(screen.left() + pad_x, screen.top() + pad_y),
        ),
        HudPosition::TopRight => (
            egui::Align2::RIGHT_TOP,
            Pos2::new(screen.right() - pad_x, screen.top() + pad_y),
        ),
        HudPosition::BottomLeft => (
            egui::Align2::LEFT_BOTTOM,
            Pos2::new(screen.left() + pad_x, screen.bottom() - pad_y),
        ),
        HudPosition::BottomRight => (
            egui::Align2::RIGHT_BOTTOM,
            Pos2::new(screen.right() - pad_x, screen.bottom() - pad_y),
        ),
    }
}

fn subcard_frame(pal: HudPalette) -> egui::Frame {
    egui::Frame::new()
        .fill(c32(pal.elevated_bg, 155))
        .corner_radius(CornerRadius::same(8))
        .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 180)))
        .inner_margin(egui::Margin::symmetric(10, 8))
}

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
                            "1440p · 120Hz",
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

/// Draw the in-stream Magnetic MicroPill OR Expanded Precision Telemetry Control Center 2.0.
///
/// NOTE: Caller MUST NOT call this function at all when `mode == OsdDisplayMode::Hidden`
/// (guarantees zero egui CPU/GPU pass overhead in Zen gaming mode).
pub fn draw_in_stream_osd(
    ctx: &egui::Context,
    mode: OsdDisplayMode,
    telemetry: &mut TelemetryHudModel,
    stream_ctx: InStreamUiContext<'_>,
    now: Instant,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let readout: ThrottledNumericReadout = telemetry.throttled_readout(now);
    let pal = HudPalette::for_theme(stream_ctx.hud_theme);
    let zh = stream_ctx.hud_locale.is_zh();
    let badge_rgb = pal.link_color(telemetry.link_kind);
    let badge_label = match (telemetry.link_kind, zh) {
        (LinkProfileKind::LanDirect, true) => "LAN 直连",
        (LinkProfileKind::TailscaleP2p, true) => "Tailscale P2P",
        (LinkProfileKind::RelayP2p, true) => "穿透直连",
        (LinkProfileKind::TailscaleDerp, true) => "DERP 中继",
        (LinkProfileKind::RelayTunnel, true) => "加密中继",
        (k, false) => HudPalette::link_badge_label(k),
    };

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

    let screen_rect = ctx.content_rect();
    let compact_alpha = pal.scaled_alpha(stream_ctx.hud_opacity_percent, stream_ctx.mouse_captured);
    let text_alpha = if stream_ctx.mouse_captured {
        ((stream_ctx.hud_opacity_percent.clamp(30, 100) as f32 / 100.0) * 215.0)
            .round()
            .clamp(110.0, 255.0) as u8
    } else {
        255
    };
    let collapse_target = match stream_ctx.compact_hud_mode {
        OsdDisplayMode::StatusDot | OsdDisplayMode::MicroPill | OsdDisplayMode::DetailedBar => {
            stream_ctx.compact_hud_mode
        }
        _ => OsdDisplayMode::MicroPill,
    };

    let is_android_host =
        stream_ctx.host_platform == prismlink_protocol::proto::PlatformOs::Android;

    // Floating compact Android Navigation & Casting Pill at bottom-center when controlling an Android Host
    if is_android_host
        && mode != OsdDisplayMode::ExpandedControlCenter
        && !stream_ctx.view_only
        && !stream_ctx.host_session_permissions.view_only
    {
        egui::Area::new(egui::Id::new("prism_android_nav_bar"))
            .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, -14.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha.max(210)))
                    .corner_radius(CornerRadius::same(99))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 220)))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            let can_act = stream_ctx.host_session_permissions.allow_keyboard_mouse
                                && stream_ctx.control_state.your_role
                                    != prismlink_client_core::ClientControlRole::Observer;
                            for (lbl, tip_zh, tip_en, act) in [
                                ("◀", "返回", "Back", SpecialKeyAction::AndroidBack),
                                ("●", "主页", "Home", SpecialKeyAction::AndroidHome),
                                ("▢", "多任务", "Recents", SpecialKeyAction::AndroidRecents),
                                (
                                    "↓",
                                    "通知栏",
                                    "Notifications",
                                    SpecialKeyAction::AndroidNotifications,
                                ),
                                ("Vol-", "音量-", "Vol-", SpecialKeyAction::AndroidVolumeDown),
                                ("Vol+", "音量+", "Vol+", SpecialKeyAction::AndroidVolumeUp),
                                ("⏻", "电源键", "Power", SpecialKeyAction::AndroidPower),
                                (
                                    if zh { "熄屏" } else { "Screen" },
                                    "切换手机实体屏开关",
                                    "Toggle phone physical screen",
                                    SpecialKeyAction::AndroidToggleScreenOff,
                                ),
                            ] {
                                if ui
                                    .add_enabled(can_act, egui::Button::new(lbl).small())
                                    .on_hover_text(if zh { tip_zh } else { tip_en })
                                    .clicked()
                                {
                                    actions.push(UiAction::SendSpecialKey(act));
                                }
                            }
                            ui.separator();
                            let rot_lbl = match stream_ctx.video_rotation_quarter_turns & 3 {
                                1 => "↻90°",
                                2 => "↻180°",
                                3 => "↻270°",
                                _ => "↻",
                            };
                            if ui
                                .small_button(rot_lbl)
                                .on_hover_text(if zh {
                                    "顺时针旋转画面 90°"
                                } else {
                                    "Rotate video 90° CW"
                                })
                                .clicked()
                            {
                                actions.push(UiAction::RotateVideoCw);
                            }
                            if ui
                                .small_button(if zh { "适配" } else { "Fit" })
                                .on_hover_text(if zh {
                                    "按画面比例调整窗口大小"
                                } else {
                                    "Fit window to stream aspect"
                                })
                                .clicked()
                            {
                                actions.push(UiAction::FitWindowToVideoAspect);
                            }
                        });
                    });
            });
    }

    // Always surface incoming Host file confirmation prompts even when HUD is minimized/hidden
    if !stream_ctx.pending_file_offers.is_empty() && mode != OsdDisplayMode::ExpandedControlCenter {
        egui::Area::new(egui::Id::new("prism_incoming_file_prompt"))
            .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 56.0))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(c32(pal.surface_bg, 240))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, c32(pal.accent, 220)))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        for offer in stream_ctx.pending_file_offers.iter().take(3) {
                            let size_kb = (offer.total_bytes as f64 / 1024.0).max(0.1);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!(
                                            "远端请求发送文件: {} ({size_kb:.1} KB)",
                                            offer.filename
                                        )
                                    } else {
                                        format!(
                                            "Incoming file from Host: {} ({size_kb:.1} KB)",
                                            offer.filename
                                        )
                                    })
                                    .size(12.0)
                                    .strong()
                                    .color(c32(pal.text_primary, 255)),
                                );
                                if ui
                                    .small_button(if zh { "接受保存" } else { "Accept" })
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
                    });
            });
    }

    match mode {
        OsdDisplayMode::Hidden => {}
        OsdDisplayMode::StatusDot => {
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_dot_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(68.0, 28.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(99))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(10, 5))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (dot_rect, _) =
                                ui.allocate_exact_size(Vec2::new(8.0, 8.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                dot_rect.center(),
                                4.0,
                                c32(badge_rgb, text_alpha),
                            );
                            ui.label(
                                egui::RichText::new(format!("{:.0}", readout.fps))
                                    .monospace()
                                    .size(11.5)
                                    .strong()
                                    .color(c32(pal.text_primary, text_alpha)),
                            );
                        });
                    });
                if !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::MicroPill => {
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_micropill_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(320.0, 32.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let mut pill_action_clicked = false;
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(16))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 6))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 7.0;
                            paint_status_dot(ui, c32(badge_rgb, text_alpha), false);
                            ui.label(
                                egui::RichText::new(badge_label)
                                    .size(12.0)
                                    .strong()
                                    .color(c32(badge_rgb, text_alpha)),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.1}ms · {:.0} FPS · {:.1} Mbps",
                                    readout.waterfall.network_rtt_ms,
                                    readout.fps,
                                    readout.bitrate_mbps,
                                ))
                                .monospace()
                                .size(12.0)
                                .color(c32(pal.text_primary, text_alpha)),
                            );
                            if stream_ctx.mic_transmitting {
                                paint_status_dot(ui, c32(pal.status_lan, 255), false);
                                ui.label(
                                    egui::RichText::new(if zh { "麦克风" } else { "MIC" })
                                        .size(11.5)
                                        .strong()
                                        .color(c32(pal.status_lan, 255)),
                                );
                            }
                            if stream_ctx.camera_active {
                                paint_status_dot(ui, c32(pal.status_danger, 255), false);
                                ui.label(
                                    egui::RichText::new(if zh { "摄像头" } else { "CAM" })
                                        .size(11.5)
                                        .strong()
                                        .color(c32(pal.status_danger, 255)),
                                );
                            }
                            if stream_ctx.control_state.your_role == ClientControlRole::Observer {
                                ui.label(
                                    egui::RichText::new(if zh { "观看中" } else { "OBSERVER" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                                if stream_ctx.control_state.handoff_available
                                    && !stream_ctx.mouse_captured
                                {
                                    let req_lbl =
                                        if stream_ctx.control_state.controller_session_id == 0 {
                                            if zh { "接管控制" } else { "Take Control" }
                                        } else if zh {
                                            "请求控制"
                                        } else {
                                            "Request"
                                        };
                                    if ui
                                        .small_button(
                                            egui::RichText::new(req_lbl)
                                                .size(10.5)
                                                .strong()
                                                .color(c32(pal.accent, 255)),
                                        )
                                        .clicked()
                                    {
                                        pill_action_clicked = true;
                                        actions.push(UiAction::RequestControlHandoff);
                                    }
                                }
                            } else if stream_ctx.control_state.observer_count > 0 {
                                let n = stream_ctx.control_state.observer_count;
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!("控端 (+{n})")
                                    } else {
                                        format!("CTRL (+{n})")
                                    })
                                    .size(11.0)
                                    .strong()
                                    .color(c32(pal.accent, 255)),
                                );
                            } else if stream_ctx.view_only {
                                ui.label(
                                    egui::RichText::new(if zh { "仅观看" } else { "VIEW" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                            }
                            if !stream_ctx.mouse_captured {
                                // Crisp vector downward chevron — zero font glyph fallback risk
                                let (chev_rect, _) = ui.allocate_exact_size(
                                    Vec2::new(10.0, 10.0),
                                    egui::Sense::hover(),
                                );
                                let stroke = Stroke::new(1.5_f32, c32(pal.text_secondary, 235));
                                let p = ui.painter();
                                let cx = chev_rect.center().x;
                                let cy = chev_rect.center().y;
                                p.line_segment(
                                    [Pos2::new(cx - 3.5, cy - 1.5), Pos2::new(cx, cy + 2.0)],
                                    stroke,
                                );
                                p.line_segment(
                                    [Pos2::new(cx, cy + 2.0), Pos2::new(cx + 3.5, cy - 1.5)],
                                    stroke,
                                );
                            }
                        });
                    });
                if !pill_action_clicked
                    && !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::DetailedBar => {
            let wf = &readout.waterfall;
            let enc_total = wf.convert_ms + wf.encode_ms;
            let enc_tag = if wf.is_software_encoder { "SW" } else { "HW" };
            let (pivot, pos) = compact_area_anchor(screen_rect, stream_ctx.hud_position);
            egui::Area::new(egui::Id::new(format!(
                "prism_hud_detailed_{}",
                stream_ctx.hud_position.as_str()
            )))
            .pivot(pivot)
            .default_pos(pos)
            .default_size(Vec2::new(560.0, 34.0))
            .movable(!stream_ctx.mouse_captured)
            .interactable(!stream_ctx.mouse_captured)
            .show(ctx, |ui| {
                let mut bar_action_clicked = false;
                let frame_resp = egui::Frame::new()
                    .fill(c32(pal.surface_bg, compact_alpha))
                    .corner_radius(CornerRadius::same(10))
                    .stroke(Stroke::new(1.0_f32, c32(pal.hairline, compact_alpha)))
                    .inner_margin(egui::Margin::symmetric(14, 7))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 8.0;
                            paint_status_dot(ui, c32(badge_rgb, text_alpha), false);
                            ui.label(
                                egui::RichText::new(badge_label)
                                    .size(11.5)
                                    .strong()
                                    .color(c32(badge_rgb, text_alpha)),
                            );
                            ui.label(
                                egui::RichText::new(format!(
                                    "{:.0} FPS · {:.1} Mbps · E2E {:.1}ms",
                                    readout.fps,
                                    readout.bitrate_mbps,
                                    wf.estimated_e2e_ms(),
                                ))
                                .monospace()
                                .size(11.5)
                                .strong()
                                .color(c32(pal.text_primary, text_alpha)),
                            );
                            let stages_txt = if zh {
                                format!(
                                    "采{:.1} | {enc_tag}编{:.1} | 网{:.1} | 解{:.1} | 渲{:.1} ms · 丢包{:.1}%",
                                    wf.capture_ms,
                                    enc_total,
                                    wf.network_rtt_ms,
                                    wf.decode_ms,
                                    wf.render_ms,
                                    readout.packet_loss_percent
                                )
                            } else {
                                format!(
                                    "Cap {:.1} | {enc_tag} Enc {:.1} | Net {:.1} | Dec {:.1} | Rnd {:.1} ms · Loss {:.1}%",
                                    wf.capture_ms,
                                    enc_total,
                                    wf.network_rtt_ms,
                                    wf.decode_ms,
                                    wf.render_ms,
                                    readout.packet_loss_percent
                                )
                            };
                            ui.label(
                                egui::RichText::new(stages_txt)
                                    .monospace()
                                    .size(11.0)
                                    .color(c32(pal.text_secondary, text_alpha)),
                            );
                            if stream_ctx.control_state.your_role == ClientControlRole::Observer {
                                ui.label(
                                    egui::RichText::new(if zh { "观看中" } else { "OBSERVER" })
                                        .size(11.0)
                                        .strong()
                                        .color(c32(pal.status_derp, 255)),
                                );
                                if stream_ctx.control_state.handoff_available
                                    && !stream_ctx.mouse_captured
                                    && ui
                                        .small_button(
                                            egui::RichText::new(if zh {
                                                "请求控制"
                                            } else {
                                                "Request"
                                            })
                                            .size(10.5)
                                            .strong()
                                            .color(c32(pal.accent, 255)),
                                        )
                                        .clicked()
                                {
                                    bar_action_clicked = true;
                                    actions.push(UiAction::RequestControlHandoff);
                                }
                            } else if stream_ctx.control_state.observer_count > 0 {
                                let n = stream_ctx.control_state.observer_count;
                                ui.label(
                                    egui::RichText::new(if zh {
                                        format!("控端 (+{n})")
                                    } else {
                                        format!("CTRL (+{n})")
                                    })
                                    .size(11.0)
                                    .strong()
                                    .color(c32(pal.accent, 255)),
                                );
                            }
                        });
                    });
                if !bar_action_clicked
                    && !stream_ctx.mouse_captured
                    && frame_resp.response.interact(egui::Sense::click()).clicked()
                {
                    actions.push(UiAction::SetOsdMode(OsdDisplayMode::ExpandedControlCenter));
                }
            });
        }
        OsdDisplayMode::ExpandedControlCenter => {
            // Stack-allocated fixed buffer: ZERO hot-path heap allocations!
            let mut samples = [0.0f32; TelemetryHudModel::DEFAULT_HISTORY_LEN];
            let count = telemetry.copy_ordered_samples(&mut samples);
            let drawer_w = (screen_rect.width() - 28.0).clamp(320.0, 596.0);

            egui::Area::new(egui::Id::new("prism_hud_drawer"))
                .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 10.0))
                .default_size(Vec2::new(
                    drawer_w + 32.0,
                    (screen_rect.height() - 20.0).max(320.0),
                ))
                .show(ctx, |ui| {
                    let drawer_alpha = pal.scaled_alpha(
                        stream_ctx.hud_opacity_percent.max(82),
                        false,
                    );
                    egui::Frame::new()
                        .fill(c32(pal.surface_bg, drawer_alpha))
                        .corner_radius(CornerRadius::same(12))
                        .stroke(Stroke::new(1.0_f32, c32(pal.hairline, 255)))
                        .shadow(egui::epaint::Shadow {
                            offset: [0, 12],
                            blur: 28,
                            spread: 0,
                            color: Color32::from_black_alpha(120),
                        })
                        .inner_margin(egui::Margin::symmetric(16, 12))
                        .show(ui, |ui| {
                            ui.set_width(drawer_w);

                            // Top Bar: Brand + 2-Tab Switcher (Quick Controls | Advanced Telemetry) + Collapse/Zen
                            ui.horizontal(|ui| {
                                paint_prism_mark(
                                    ui,
                                    14.0,
                                    c32(pal.accent, 255),
                                    c32(pal.status_p2p, 235),
                                );
                                ui.label(
                                    egui::RichText::new("PrismLink")
                                        .size(13.5)
                                        .strong()
                                        .color(c32(pal.text_primary, 255)),
                                );
                                ui.add_space(6.0);

                                let quick_lbl = if zh { "快捷控制" } else { "Quick Controls" };
                                let tel_lbl = if zh { "高级遥测" } else { "Telemetry" };
                                if ui
                                    .selectable_label(
                                        *stream_ctx.drawer_tab == HudDrawerTab::QuickControls,
                                        egui::RichText::new(quick_lbl).size(12.5).strong(),
                                    )
                                    .clicked()
                                {
                                    *stream_ctx.drawer_tab = HudDrawerTab::QuickControls;
                                }
                                if ui
                                    .selectable_label(
                                        *stream_ctx.drawer_tab == HudDrawerTab::AdvancedTelemetry,
                                        egui::RichText::new(tel_lbl).size(12.5).strong(),
                                    )
                                    .clicked()
                                {
                                    *stream_ctx.drawer_tab = HudDrawerTab::AdvancedTelemetry;
                                }

                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .small_button(if zh { "收起" } else { "Collapse" })
                                            .clicked()
                                        {
                                            actions.push(UiAction::SetOsdMode(collapse_target));
                                        }
                                        if ui
                                            .small_button(if zh { "隐藏" } else { "Zen" })
                                            .clicked()
                                        {
                                            actions
                                                .push(UiAction::SetOsdMode(OsdDisplayMode::Hidden));
                                        }
                                    },
                                );
                            });

                            ui.add_space(4.0);
                            // Compact live link summary strip
                            ui.horizontal(|ui| {
                                let derp_tag = telemetry
                                    .derp_region
                                    .as_deref()
                                    .map(|r| format!(" ({r})"))
                                    .unwrap_or_default();
                                paint_status_dot(ui, c32(badge_rgb, 255), false);
                                ui.label(
                                    egui::RichText::new(format!("{badge_label}{derp_tag}"))
                                        .size(12.0)
                                        .strong()
                                        .color(c32(badge_rgb, 255)),
                                );
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "E2E {:.1}ms · {:.0} FPS · {:.1} Mbps",
                                                readout.waterfall.estimated_e2e_ms(),
                                                readout.fps,
                                                readout.bitrate_mbps
                                            ))
                                            .monospace()
                                            .size(11.5)
                                            .color(c32(pal.text_secondary, 255)),
                                        );
                                    },
                                );
                            });

                            if telemetry.link_kind == LinkProfileKind::TailscaleDerp {
                                ui.add_space(4.0);
                                egui::Frame::new()
                                    .fill(c32(pal.status_derp, 28))
                                    .corner_radius(CornerRadius::same(8))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.label(
                                            egui::RichText::new(if zh {
                                                "当前经由 Tailscale DERP 中继（1150B 应急档），已优先保障操控响应"
                                            } else {
                                                "Tailscale DERP relay active (1150B emergency mode) — prioritizing input responsiveness"
                                            })
                                            .size(11.5)
                                            .color(c32(pal.status_derp, 255)),
                                        );
                                    });
                            }

                            // Multi-Client Authoritative Control Role Banner
                            let cs = stream_ctx.control_state;
                            if cs.your_role == ClientControlRole::Observer || cs.observer_count > 0 {
                                ui.add_space(4.0);
                                let banner_col = if cs.your_role == ClientControlRole::Observer {
                                    pal.status_derp
                                } else {
                                    pal.accent
                                };
                                egui::Frame::new()
                                    .fill(c32(banner_col, 24))
                                    .corner_radius(CornerRadius::same(8))
                                    .stroke(Stroke::new(1.0_f32, c32(banner_col, 95)))
                                    .inner_margin(egui::Margin::symmetric(10, 6))
                                    .show(ui, |ui| {
                                        ui.horizontal(|ui| {
                                            if cs.your_role == ClientControlRole::Observer {
                                                let ctrl_desc = if cs.controller_session_id == 0 {
                                                    if zh {
                                                        "当前无主控端 · 仅观看模式".to_owned()
                                                    } else {
                                                        "Control vacant · Observing".to_owned()
                                                    }
                                                } else {
                                                    let cname = if cs.controller_name.trim().is_empty() {
                                                        if zh { "其他客户端" } else { "another client" }
                                                    } else {
                                                        cs.controller_name.as_str()
                                                    };
                                                    if zh {
                                                        format!("观看模式 · 当前由「{cname}」控制")
                                                    } else {
                                                        format!("Observing · Controlled by {cname}")
                                                    }
                                                };
                                                ui.label(
                                                    egui::RichText::new(ctrl_desc)
                                                        .size(11.5)
                                                        .strong()
                                                        .color(c32(pal.text_primary, 255)),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if cs.handoff_available {
                                                            let btn_lbl = if cs.controller_session_id == 0 {
                                                                if zh { "立即接管控制" } else { "Take Control" }
                                                            } else if zh {
                                                                "请求接管控制"
                                                            } else {
                                                                "Request Control"
                                                            };
                                                            if ui
                                                                .small_button(
                                                                    egui::RichText::new(btn_lbl)
                                                                        .strong()
                                                                        .color(c32(pal.accent, 255)),
                                                                )
                                                                .clicked()
                                                            {
                                                                actions.push(
                                                                    UiAction::RequestControlHandoff,
                                                                );
                                                            }
                                                        }
                                                    },
                                                );
                                            } else {
                                                let n = cs.observer_count;
                                                ui.label(
                                                    egui::RichText::new(if zh {
                                                        format!("当前为主控端 · {n} 位观看者在线")
                                                    } else {
                                                        format!(
                                                            "Active Controller · {n} viewer(s) watching"
                                                        )
                                                    })
                                                    .size(11.5)
                                                    .strong()
                                                    .color(c32(pal.text_primary, 255)),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(egui::Align::Center),
                                                    |ui| {
                                                        if ui
                                                            .small_button(if zh {
                                                                "释放控制权"
                                                            } else {
                                                                "Release Control"
                                                            })
                                                            .clicked()
                                                        {
                                                            actions.push(UiAction::ReleaseControl);
                                                        }
                                                    },
                                                );
                                            }
                                        });
                                    });
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);

                            match *stream_ctx.drawer_tab {
                                HudDrawerTab::QuickControls => {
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
                                                    && stream_ctx.control_state.your_role
                                                        == ClientControlRole::Controller;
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
                                                            let active = stream_ctx.active_video.display_id
                                                                == disp.display_id;
                                                            let short_name = format!(
                                                                "#{} {}×{}",
                                                                disp.display_id + 1,
                                                                disp.width,
                                                                disp.height
                                                            );
                                                            if ui
                                                                .add_enabled(
                                                                    is_controller_now,
                                                                    egui::Button::selectable(
                                                                        active, short_name,
                                                                    ),
                                                                )
                                                                .on_hover_text(&disp.name)
                                                                .clicked()
                                                                && !active
                                                            {
                                                                actions.push(UiAction::SwitchDisplay(
                                                                    disp.display_id,
                                                                ));
                                                            }
                                                            let open_sid = stream_ctx
                                                                .open_secondary_displays
                                                                .iter()
                                                                .find(|&&(_, did)| did == disp.display_id)
                                                                .map(|&(sid, _)| sid);
                                                            if let Some(sid) = open_sid {
                                                                if ui
                                                                    .small_button(if zh {
                                                                        "关副窗"
                                                                    } else {
                                                                        "Close Win"
                                                                    })
                                                                    .clicked()
                                                                {
                                                                    actions.push(
                                                                        UiAction::CloseSecondaryDisplayWindow(
                                                                            sid,
                                                                        ),
                                                                    );
                                                                }
                                                            } else if stream_ctx.host_displays.len() > 1
                                                                && ui
                                                                    .small_button(if zh {
                                                                        "新窗口"
                                                                    } else {
                                                                        "New Win"
                                                                    })
                                                                    .clicked()
                                                            {
                                                                actions.push(
                                                                    UiAction::OpenSecondaryDisplayWindow(
                                                                        disp.display_id,
                                                                    ),
                                                                );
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
                                                            let active = stream_ctx.active_local_display_idx
                                                                == disp.index;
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
                                                                actions.push(
                                                                    UiAction::MoveToLocalDisplay(
                                                                        disp.index,
                                                                    ),
                                                                );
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
                                                            actions.push(
                                                                UiAction::RequestMacosAccessibility,
                                                            );
                                                        }
                                                        if ui
                                                            .small_button(if zh {
                                                                "重置旧版授权"
                                                            } else {
                                                                "Reset Stale TCC"
                                                            })
                                                            .clicked()
                                                        {
                                                            actions.push(
                                                                UiAction::ResetMacosAccessibility,
                                                            );
                                                        }
                                                    });
                                                }

                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(if zh {
                                                            "画面布局"
                                                        } else {
                                                            "Viewport"
                                                        })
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
                                                        .add_enabled(
                                                            is_controller_now,
                                                            egui::Button::new("4K60").small(),
                                                        )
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
                                                                egui::Button::new(if zh {
                                                                    "恢复实体屏"
                                                                } else {
                                                                    "Restore"
                                                                })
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
                                                        priv_resp.clone().on_hover_text(stream_ctx.privacy_status_detail);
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
                                                        egui::RichText::new(if zh {
                                                            "音量"
                                                        } else {
                                                            "Volume"
                                                        })
                                                        .size(12.5)
                                                        .color(c32(pal.text_secondary, 255)),
                                                    );
                                                    let mut muted = stream_ctx.audio_muted;
                                                    if prism_checkbox(
                                                        ui,
                                                        &mut muted,
                                                        if zh { "静音" } else { "Mute" },
                                                        true,
                                                        pal,
                                                    )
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
                                                        egui::RichText::new(if zh {
                                                            "语音麦克风"
                                                        } else {
                                                            "Microphone"
                                                        })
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
                                                        if zh { "双向剪贴板" } else { "Clipboard Sync" },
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
                                                    ui.with_layout(
                                                        egui::Layout::right_to_left(egui::Align::Center),
                                                        |ui| {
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
                                                        },
                                                    );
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
                                                        egui::RichText::new(if zh {
                                                            "不透明度"
                                                        } else {
                                                            "Opacity"
                                                        })
                                                        .size(12.0)
                                                        .color(c32(pal.text_secondary, 255)),
                                                    );
                                                    let mut opacity =
                                                        stream_ctx.hud_opacity_percent.clamp(30, 100);
                                                    if ui
                                                        .add(
                                                            egui::Slider::new(&mut opacity, 30..=100)
                                                                .suffix("%")
                                                                .show_value(true),
                                                        )
                                                        .on_hover_text(if zh {
                                                            "浮窗不透明度"
                                                        } else {
                                                            "HUD opacity"
                                                        })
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
                                                    if prism_checkbox(
                                                        ui,
                                                        &mut vo,
                                                        vo_label,
                                                        !host_locked_vo,
                                                        pal,
                                                    )
                                                    .changed()
                                                        && !host_locked_vo
                                                    {
                                                        actions.push(UiAction::ToggleViewOnly(vo));
                                                    }
                                                });

                                                ui.horizontal_wrapped(|ui| {
                                                    ui.label(
                                                        egui::RichText::new(if is_android_host {
                                                            if zh { "Android 导航" } else { "Android Keys" }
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
                                                            ("熄屏切换", "Screen Off", SpecialKeyAction::AndroidToggleScreenOff),
                                                        ] {
                                                            if ui.small_button(if zh { lbl_zh } else { lbl_en }).clicked() {
                                                                actions.push(UiAction::SendSpecialKey(act));
                                                            }
                                                        }
                                                        let mut touch_swipe = stream_ctx.android_touch_swipe_mode;
                                                        if prism_checkbox(
                                                            ui,
                                                            &mut touch_swipe,
                                                            if zh { "触控拖拽模式" } else { "Touch-Swipe Mode" },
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
                                                    if ui.add_enabled(stream_ctx.files_allowed, fb_btn)
                                                        .on_disabled_hover_text(files_unavailable(zh))
                                                        .clicked() {
                                                        actions.push(UiAction::ToggleFileBrowserWindow);
                                                    }
                                                    if !stream_ctx.active_file_transfers.is_empty() {
                                                        ui.label(
                                                            egui::RichText::new(if zh {
                                                                format!(
                                                                    "{} 项传输记录",
                                                                    stream_ctx.active_file_transfers.len()
                                                                )
                                                            } else {
                                                                format!(
                                                                    "{} transfers",
                                                                    stream_ctx.active_file_transfers.len()
                                                                )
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
                                                                format!(
                                                                    "接收文件请求: {} ({size_kb:.1} KB)",
                                                                    offer.filename
                                                                )
                                                            } else {
                                                                format!(
                                                                    "Incoming file: {} ({size_kb:.1} KB)",
                                                                    offer.filename
                                                                )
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
                                                                ui.label(
                                                                    egui::RichText::new(format!(
                                                                        "{:.0}%",
                                                                        pct * 100.0
                                                                    ))
                                                                    .monospace()
                                                                    .size(10.0)
                                                                    .color(c32(pal.text_muted, 255)),
                                                                );
                                                            },
                                                        );
                                                    });
                                                    ui.add(
                                                        egui::ProgressBar::new(pct)
                                                            .desired_height(5.0)
                                                            .fill(col),
                                                    );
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
                                                    if ui.add_enabled(
                                                        !stream_ctx.screenshot_busy,
                                                        egui::Button::new(shot_label).small(),
                                                    ).clicked() {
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
                                                    let chat_btn = egui::Button::new(
                                                        egui::RichText::new(chat_lbl).size(11.5),
                                                    )
                                                    .selected(stream_ctx.chat_open);
                                                    if ui.add(chat_btn).clicked() {
                                                        actions.push(UiAction::SetChatDrawerOpen(!stream_ctx.chat_open));
                                                    }
                                                    let wb_btn = egui::Button::new(
                                                        egui::RichText::new(if zh {
                                                            "白板批注"
                                                        } else {
                                                            "Whiteboard"
                                                        })
                                                        .size(11.5),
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
                                HudDrawerTab::AdvancedTelemetry => {
                                    // Render path & decoder badge
                                    let is_zero_copy =
                                        stream_ctx.render_path_label.starts_with("Zero-Copy");
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            egui::RichText::new(format!(
                                                "{} · MTU {}B",
                                                stream_ctx.render_path_label,
                                                telemetry.max_udp_payload_bytes
                                            ))
                                            .monospace()
                                            .size(11.5)
                                            .color(if is_zero_copy {
                                                c32(pal.status_lan, 255)
                                            } else {
                                                c32(pal.accent, 255)
                                            }),
                                        );
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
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
                                            },
                                        );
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

                                    let frame_budget_ms =
                                        1000.0 / stream_ctx.active_video.fps.max(15) as f32;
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
                                    let (bar_rect, _) = ui.allocate_exact_size(
                                        Vec2::new(chart_w, 10.0),
                                        egui::Sense::hover(),
                                    );
                                    let bar_painter = ui.painter_at(bar_rect);
                                    bar_painter.rect_filled(
                                        bar_rect,
                                        CornerRadius::same(5),
                                        c32(pal.canvas_bg, 225),
                                    );
                                    let net_one_way = wf.network_rtt_ms * 0.5;
                                    let total_ms = (wf.capture_ms
                                        + enc_total
                                        + net_one_way
                                        + wf.decode_ms
                                        + wf.render_ms)
                                        .max(1.0);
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
                                                    Pos2::new(
                                                        (x_cursor + seg_w).min(bar_rect.right()),
                                                        bar_rect.bottom(),
                                                    ),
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
                                                let (sw_rect, _) = ui.allocate_exact_size(
                                                    Vec2::splat(7.0),
                                                    egui::Sense::hover(),
                                                );
                                                ui.painter().rect_filled(
                                                    sw_rect,
                                                    CornerRadius::same(2),
                                                    color,
                                                );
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
                                    if let Some((min_ms, avg_ms, p99_ms)) =
                                        compute_frametime_stats(&samples[..count])
                                    {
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
                                            ui.with_layout(
                                                egui::Layout::right_to_left(egui::Align::Center),
                                                |ui| {
                                                    ui.label(
                                                        egui::RichText::new(format!(
                                                            "Min {min_ms:.1}ms · Avg {avg_ms:.1}ms · P99 {p99_ms:.1}ms"
                                                        ))
                                                        .monospace()
                                                        .size(10.5)
                                                        .color(c32(pal.text_primary, 240)),
                                                    );
                                                },
                                            );
                                        });
                                    }
                                    let (rect, _) = ui.allocate_exact_size(
                                        Vec2::new(chart_w, 68.0),
                                        egui::Sense::hover(),
                                    );
                                    let painter = ui.painter_at(rect);
                                    painter.rect_filled(
                                        rect,
                                        CornerRadius::same(7),
                                        c32(pal.canvas_bg, 225),
                                    );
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
                                        let step_x = rect.width()
                                            / ((TelemetryHudModel::DEFAULT_HISTORY_LEN - 1) as f32);
                                        let mut area_mesh = egui::Mesh::default();
                                        let top_fill = c32(pal.accent, 78);
                                        let bot_fill = c32(pal.accent, 4);
                                        for (i, &sample_ms) in samples.iter().enumerate().take(count) {
                                            let x = rect.left() + (i as f32) * step_x;
                                            let y = rect.bottom()
                                                - (sample_ms.clamp(0.0, max_ms) / max_ms)
                                                    * rect.height();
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
                                            let y0 = rect.bottom()
                                                - (samples[i - 1].clamp(0.0, max_ms) / max_ms)
                                                    * rect.height();
                                            let y1 = rect.bottom()
                                                - (samples[i].clamp(0.0, max_ms) / max_ms)
                                                    * rect.height();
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
                                                .add_enabled(
                                                    supported,
                                                    egui::Button::selectable(selected, label),
                                                )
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
                                            let selected =
                                                stream_ctx.active_audio_layout == layout;
                                            if ui
                                                .selectable_label(
                                                    selected,
                                                    audio_layout_short(layout),
                                                )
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
                                        let live_mbps = (stream_ctx.active_video.target_bitrate_kbps
                                            as f32
                                            / 1000.0)
                                            .clamp(1.0, 150.0);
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
                                        if resp.drag_stopped()
                                            || resp.lost_focus()
                                            || (!resp.dragged() && resp.changed())
                                        {
                                            ui.ctx().data_mut(|d| {
                                                d.insert_temp(dragging_id, false);
                                            });
                                            actions.push(UiAction::SetBitrateKbps(
                                                (mbps * 1000.0).round() as u32,
                                            ));
                                        }
                                    });

                                    ui.add_space(4.0);
                                    ui.horizontal(|ui| {
                                        let mut hdr = is_hdr10_active;
                                        if prism_checkbox(
                                            ui,
                                            &mut hdr,
                                            "HDR",
                                            supports_hdr10,
                                            pal,
                                        )
                                        .changed()
                                        {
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
                                            .selectable_label(
                                                !is_cfr,
                                                if zh { "动态 VFR" } else { "Dynamic VFR" },
                                            )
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
                                            egui::Button::selectable(
                                                is_cfr,
                                                if zh { "固定 CFR" } else { "Fixed CFR" },
                                            ),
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
                                        let mut pct = stream_ctx
                                            .scroll_sensitivity_percent
                                            .clamp(50, 300) as f32;
                                        let resp = ui.add(
                                            egui::Slider::new(&mut pct, 50.0..=300.0)
                                                .suffix("%")
                                                .step_by(10.0),
                                        );
                                        if resp.changed() {
                                            actions.push(UiAction::SetScrollSensitivityPercent(
                                                pct.round() as u32,
                                            ));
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
                                                    .small_button(if zh {
                                                        "测试震动"
                                                    } else {
                                                        "Rumble"
                                                    })
                                                    .clicked()
                                                {
                                                    actions
                                                        .push(UiAction::TestGamepadRumble(gp.slot));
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
                                                .selectable_label(
                                                    *stream_ctx.show_health_drawer,
                                                    toggle_txt,
                                                )
                                                .clicked()
                                            {
                                                *stream_ctx.show_health_drawer =
                                                    !*stream_ctx.show_health_drawer;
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
                                                                egui::RichText::new(format!(
                                                                    "{}: {}",
                                                                    item.component, item.detail
                                                                ))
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
                            }

                            ui.add_space(4.0);
                            ui.separator();
                            ui.add_space(4.0);

                            // Footer Quick Actions
                            let can_control_now = !stream_ctx.view_only
                                && !stream_ctx.host_session_permissions.view_only
                                && stream_ctx.host_session_permissions.allow_keyboard_mouse
                                && stream_ctx.control_state.your_role == ClientControlRole::Controller;
                            ui.horizontal(|ui| {
                                let smart_tag = if stream_ctx.mouse_mode == MouseMode::SmartHybrid {
                                    if zh { " · 智能" } else { " · Smart" }
                                } else {
                                    ""
                                };
                                let mouse_btn_lbl = if stream_ctx.mouse_captured {
                                    if zh {
                                        format!("切换办公鼠标{smart_tag}")
                                    } else {
                                        format!("Office Mouse{smart_tag}")
                                    }
                                } else if zh {
                                    format!("锁定游戏鼠标{smart_tag}")
                                } else {
                                    format!("Game Mouse{smart_tag}")
                                };
                                if ui
                                    .add_enabled(can_control_now, egui::Button::new(mouse_btn_lbl))
                                    .clicked()
                                {
                                    actions.push(UiAction::SetOsdMode(collapse_target));
                                    actions.push(UiAction::ToggleMouseCapture);
                                }
                                if ui
                                    .button(if zh {
                                        "刷新画面"
                                    } else {
                                        "Force IDR"
                                    })
                                    .clicked()
                                {
                                    actions.push(UiAction::RequestIdr);
                                }
                                if stream_ctx.can_show_launcher
                                    && ui
                                        .button(if zh {
                                            "切回控制台"
                                        } else {
                                            "Console"
                                        })
                                        .clicked()
                                {
                                    actions.push(UiAction::ShowLauncher);
                                }
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui
                                            .button(
                                                egui::RichText::new(if zh {
                                                    "安全断开"
                                                } else {
                                                    "Disconnect"
                                                })
                                                .strong()
                                                .color(c32(pal.status_danger, 255)),
                                            )
                                            .clicked()
                                        {
                                            actions.push(UiAction::Disconnect);
                                        }
                                    },
                                );
                            });

                            ui.add_space(2.0);
                            ui.label(
                                egui::RichText::new(stream_ctx.hotkey_hint)
                                    .size(10.5)
                                    .color(c32(pal.text_muted, 255)),
                            );
                        });
                });
        }
    }

    actions
}

/// Floating driverless Voice Typing & UTF-8 text injection panel (`Ctrl+Alt+Shift+V`).
pub fn draw_voice_typing_window(
    ctx: &egui::Context,
    state: &mut VoiceTypingState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
    whiteboard_active: bool,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    if !state.open {
        return actions;
    }

    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();
    let y_off = if whiteboard_active { -76.0 } else { -32.0 };
    let win_w = (ctx.content_rect().width() - 24.0).clamp(280.0, 450.0);

    egui::Area::new(egui::Id::new("prism_voice_typing_float"))
        .anchor(egui::Align2::CENTER_BOTTOM, Vec2::new(0.0, y_off))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 246))
                .corner_radius(CornerRadius::same(14))
                .stroke(Stroke::new(1.0_f32, c32(pal.accent, 190)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 12],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(115),
                })
                .inner_margin(egui::Margin::same(16))
                .show(ui, |ui| {
                    ui.set_width(win_w);
                    ui.horizontal(|ui| {
                        paint_prism_mark(
                            ui,
                            14.0,
                            c32(pal.accent, 255),
                            c32(pal.status_p2p, 235),
                        );
                        ui.label(
                            egui::RichText::new(if zh {
                                "语音听写与 UTF-8 焦点注入"
                            } else {
                                "Voice Typing & UTF-8 Focus Inject"
                            })
                            .size(13.5)
                            .strong()
                            .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button(if zh { "关闭" } else { "Close" }).clicked() {
                                actions.push(UiAction::ToggleVoiceTypingWindow);
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if zh {
                            "免虚拟声卡驱动，直接将中文/UTF-8 文本或本地 ASR 听写结果注入被控端当前光标。"
                        } else {
                            "Inject UTF-8 text or local ASR dictation directly into the Host's active cursor (driverless)."
                        })
                        .size(11.5)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    ui.add_space(8.0);
                    let resp = ui.add(
                        egui::TextEdit::singleline(&mut state.text_input)
                            .desired_width((win_w - 14.0).max(200.0))
                            .hint_text(if zh {
                                "输入中文或英文文本，按 Enter 立即注入被控端…"
                            } else {
                                "Type UTF-8 text and press Enter to inject…"
                            }),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        let send_now = ui
                            .button(if zh { "立即注入焦点" } else { "Inject to Host" })
                            .clicked()
                            || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                        if send_now && !state.text_input.trim().is_empty() {
                            let payload = std::mem::take(&mut state.text_input);
                            actions.push(UiAction::SendAsrText(payload));
                        }
                        let rec_label = if state.recording {
                            if zh {
                                "停止并本地识别"
                            } else {
                                "Stop & Transcribe"
                            }
                        } else if zh {
                            "开始本地语音听写"
                        } else {
                            "Record Local ASR"
                        };
                        if state.recording {
                            paint_status_dot(ui, c32(pal.status_danger, 255), false);
                        }
                        if ui
                            .add_enabled(state.asr_available, egui::Button::new(rec_label))
                            .on_disabled_hover_text(if zh {
                                "配置环境变量 PRISMLINK_ASR_CMD（例如 'whisper-cli -m model.bin -f {wav} --no-timestamps'）以启用本地麦克风语音识别。"
                            } else {
                                "Set PRISMLINK_ASR_CMD (e.g. 'whisper-cli -m model.bin -f {wav} --no-timestamps') to enable local mic ASR."
                            })
                            .clicked()
                        {
                            actions.push(UiAction::ToggleAsrMicRecord);
                        }
                    });
                    if let Some(status) = &state.status {
                        ui.add_space(6.0);
                        ui.label(
                            egui::RichText::new(status)
                                .monospace()
                                .size(11.0)
                                .color(c32(pal.accent, 255)),
                        );
                    }
                });
        });

    actions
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

/// Non-blocking top-center auto-reconnect countdown banner with manual Cancel button.
pub fn draw_reconnect_banner(
    ctx: &egui::Context,
    state: &ReconnectUiState,
    hud_theme: HudTheme,
    hud_locale: HudLocale,
) -> Vec<UiAction> {
    let mut actions = Vec::new();
    let pal = HudPalette::for_theme(hud_theme);
    let zh = hud_locale.is_zh();

    egui::Area::new(egui::Id::new("prism_auto_reconnect_banner"))
        .anchor(egui::Align2::CENTER_TOP, Vec2::new(0.0, 20.0))
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(c32(pal.surface_bg, 248))
                .corner_radius(CornerRadius::same(12))
                .stroke(Stroke::new(1.2_f32, c32(pal.status_derp, 230)))
                .shadow(egui::epaint::Shadow {
                    offset: [0, 10],
                    blur: 22,
                    spread: 0,
                    color: Color32::from_black_alpha(120),
                })
                .inner_margin(egui::Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let host = &state.host_name;
                        let attempt = state.attempt;
                        let max = state.max_attempts;
                        let msg = match (state.phase, zh) {
                            (ReconnectPhase::Countdown(seconds), true) => {
                                format!("{seconds} 秒后重连 {host}（第 {attempt}/{max} 次）")
                            }
                            (ReconnectPhase::Countdown(seconds), false) => {
                                format!("Retrying {host} in {seconds}s ({attempt}/{max})")
                            }
                            (ReconnectPhase::Connecting, true) => {
                                format!("正在重连 {host}（第 {attempt}/{max} 次）…")
                            }
                            (ReconnectPhase::Connecting, false) => {
                                format!("Reconnecting to {host} ({attempt}/{max})…")
                            }
                            (ReconnectPhase::AwaitingApproval, true) => {
                                format!("等待 {host} 批准重连…")
                            }
                            (ReconnectPhase::AwaitingApproval, false) => {
                                format!("Waiting for {host} to approve reconnection…")
                            }
                        };
                        ui.label(
                            egui::RichText::new(msg)
                                .size(12.5)
                                .strong()
                                .color(c32(pal.status_derp, 255)),
                        );
                        ui.add_space(10.0);
                        if ui.button(if zh { "取消重连" } else { "Cancel" }).clicked() {
                            actions.push(UiAction::CancelReconnect);
                        }
                    });
                    if let Some(err) = &state.last_error {
                        ui.label(
                            egui::RichText::new(err)
                                .monospace()
                                .size(10.5)
                                .color(c32(pal.text_muted, 255)),
                        );
                    }
                });
        });

    actions
}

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
            ui.set_width(win_w - 24.0);
            egui::ScrollArea::vertical()
                .max_height(204.0)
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
                        let (bubble_fill, bubble_stroke, sender_col) = if msg.from_host {
                            (
                                c32(pal.elevated_bg, 225),
                                Stroke::new(1.0_f32, c32(pal.hairline, 210)),
                                c32(pal.status_lan, 255),
                            )
                        } else {
                            (
                                c32(pal.accent, 42),
                                Stroke::new(1.0_f32, c32(pal.accent, 155)),
                                c32(pal.accent, 255),
                            )
                        };
                        ui.horizontal(|ui| {
                            if !msg.from_host {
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
                                                egui::RichText::new(&msg.sender_name)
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
                let resp = ui.add(
                    egui::TextEdit::singleline(&mut state.input)
                        .desired_width((win_w - 92.0).max(180.0))
                        .hint_text(if zh {
                            "输入消息，回车发送…"
                        } else {
                            "Type a message, Enter to send…"
                        }),
                );
                let send_pressed = (resp.lost_focus()
                    && ui.input(|i| i.key_pressed(egui::Key::Enter)))
                    || ui.button(if zh { "发送" } else { "Send" }).clicked();
                if send_pressed && !state.input.trim().is_empty() {
                    let text = state.input.trim().to_owned();
                    state.input.clear();
                    actions.push(UiAction::SendChatMessage(text));
                }
            });
        });

    state.open = keep_open;
    actions
}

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

/// Non-intrusive floating corner toast pill inside the streaming viewport
/// (configurable `top_right` / `bottom_right`, auto-offsets around HUD/handoff cards,
/// and reports hover state so auto-dismiss pauses while the user reads or interacts).
#[allow(clippy::too_many_arguments)]
pub fn draw_notification_toast(
    ctx: &egui::Context,
    title: &str,
    body: &str,
    open_chat_on_click: bool,
    toast_position: &str,
    hud_position: &str,
    has_handoff_banner: bool,
    theme: HudTheme,
    locale: HudLocale,
) -> (Vec<UiAction>, bool, bool) {
    let pal = HudPalette::for_theme(theme);
    let mut actions = Vec::new();
    let mut dismissed = false;
    let (anchor, offset) = if toast_position == "bottom_right" {
        let y = if hud_position == "bottom_right" {
            -70.0
        } else {
            -20.0
        };
        (egui::Align2::RIGHT_BOTTOM, egui::vec2(-18.0, y))
    } else {
        let y = if has_handoff_banner {
            156.0
        } else if hud_position == "top_right" {
            62.0
        } else {
            20.0
        };
        (egui::Align2::RIGHT_TOP, egui::vec2(-18.0, y))
    };
    let area_resp = egui::Area::new(egui::Id::new("prismlink_stream_toast"))
        .anchor(anchor, offset)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, pal.glass_alpha))
                .stroke(egui::Stroke::new(1.0_f32, c32(pal.accent, 230)))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(14, 10))
                .show(ui, |ui| {
                    ui.set_max_width((ctx.content_rect().width() - 66.0).clamp(120.0, 340.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new(title)
                                .strong()
                                .size(12.5)
                                .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let label = if locale.is_zh() {
                                "关闭通知"
                            } else {
                                "Dismiss notification"
                            };
                            let close = vector_close_button(
                                ui,
                                c32(pal.text_secondary, 255),
                                c32(pal.text_primary, 255),
                            )
                            .on_hover_text(label);
                            close.widget_info(|| {
                                egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label)
                            });
                            if close.clicked() {
                                dismissed = true;
                            }
                            if open_chat_on_click {
                                let label = match locale {
                                    HudLocale::ZhCn => "打开聊天",
                                    HudLocale::En => "Open Chat",
                                };
                                if ui
                                    .small_button(
                                        egui::RichText::new(label)
                                            .size(11.0)
                                            .color(c32(pal.accent, 255)),
                                    )
                                    .clicked()
                                {
                                    actions.push(UiAction::SetChatDrawerOpen(true));
                                    dismissed = true;
                                }
                            }
                        });
                    });
                    if !body.is_empty() {
                        ui.add_space(3.0);
                        ui.label(
                            egui::RichText::new(body)
                                .size(12.0)
                                .color(c32(pal.text_secondary, 255)),
                        );
                    }
                });
        });
    let hovered = area_resp.response.hovered()
        || ctx
            .pointer_hover_pos()
            .is_some_and(|p| area_resp.response.rect.contains(p));
    (actions, dismissed, hovered)
}

/// Non-blocking top-right Control Handoff Approval card rendered for the active controller even
/// when `OsdDisplayMode::Hidden` is active. Supports both pointer click and `Ctrl+Alt+Y / N`.
pub fn draw_handoff_approval_card(
    ctx: &egui::Context,
    pending: &PendingHandoffUi,
    now: Instant,
    theme: HudTheme,
    locale: HudLocale,
) -> Vec<UiAction> {
    let pal = HudPalette::for_theme(theme);
    let zh = locale.is_zh();
    let mut actions = Vec::new();
    let total_secs = pending
        .expires_at
        .saturating_duration_since(pending.created_at)
        .as_secs_f32()
        .max(1.0);
    let rem_secs = pending
        .expires_at
        .saturating_duration_since(now)
        .as_secs_f32();
    let progress = (rem_secs / total_secs).clamp(0.0, 1.0);
    let rem_display = rem_secs.ceil() as u32;
    let requester = if pending.requester_name.trim().is_empty() {
        if zh {
            "其他客户端"
        } else {
            "Another client"
        }
    } else {
        pending.requester_name.as_str()
    };

    egui::Area::new(egui::Id::new("prismlink_handoff_approval_card"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-18.0, 18.0))
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, 246))
                .stroke(egui::Stroke::new(1.5_f32, c32(pal.accent, 245)))
                .corner_radius(egui::CornerRadius::same(12))
                .inner_margin(egui::Margin::symmetric(14, 11))
                .show(ui, |ui| {
                    ui.set_max_width(340.0);
                    ui.horizontal(|ui| {
                        paint_status_dot(ui, c32(pal.accent, 255), false);
                        ui.label(
                            egui::RichText::new(if zh {
                                "控制权接管请求"
                            } else {
                                "Control Handoff Request"
                            })
                            .strong()
                            .size(13.0)
                            .color(c32(pal.text_primary, 255)),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                egui::RichText::new(format!("{rem_display}s"))
                                    .monospace()
                                    .size(11.5)
                                    .strong()
                                    .color(c32(pal.status_derp, 255)),
                            );
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(if zh {
                            format!("「{requester}」请求接管此主机的远程控制权")
                        } else {
                            format!("{requester} is requesting control of this host")
                        })
                        .size(12.0)
                        .color(c32(pal.text_secondary, 255)),
                    );
                    if !pending.reason.trim().is_empty() {
                        ui.label(
                            egui::RichText::new(&pending.reason)
                                .size(11.0)
                                .color(c32(pal.text_muted, 255)),
                        );
                    }
                    ui.add_space(6.0);
                    ui.add(
                        egui::ProgressBar::new(progress)
                            .desired_height(4.0)
                            .fill(c32(pal.accent, 240)),
                    );
                    ui.add_space(7.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    "同意移交 (Ctrl+Alt+Y)"
                                } else {
                                    "Approve (Ctrl+Alt+Y)"
                                })
                                .strong()
                                .size(11.5)
                                .color(c32(pal.status_lan, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RespondControlHandoff {
                                request_id: pending.request_id,
                                approve: true,
                            });
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    "拒绝 (Ctrl+Alt+N)"
                                } else {
                                    "Deny (Ctrl+Alt+N)"
                                })
                                .size(11.5)
                                .color(c32(pal.status_danger, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RespondControlHandoff {
                                request_id: pending.request_id,
                                approve: false,
                            });
                        }
                    });
                });
        });

    actions
}

/// Centered diagnostic overlay rendered when a streaming session has been connected for >= 4s
/// without receiving a decoded first video frame, preventing silent black screens.
#[allow(clippy::too_many_arguments)]
pub fn draw_no_video_diagnostic_overlay(
    ctx: &egui::Context,
    host_name: &str,
    host_udp_port: u16,
    link_kind: LinkProfileKind,
    udp_rx_packets: u64,
    elapsed_secs: u64,
    relay_configured: bool,
    auto_relay_attempted: bool,
    theme: HudTheme,
    locale: HudLocale,
) -> Vec<UiAction> {
    let pal = HudPalette::for_theme(theme);
    let zh = locale.is_zh();
    let mut actions = Vec::new();
    let udp_blocked = udp_rx_packets == 0;

    egui::Area::new(egui::Id::new("prismlink_no_video_diag"))
        .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
        .order(egui::Order::Foreground)
        .show(ctx, |ui| {
            egui::Frame::window(ui.style())
                .fill(c32(pal.surface_bg, 246))
                .stroke(egui::Stroke::new(
                    1.2_f32,
                    if udp_blocked {
                        c32(pal.status_derp, 235)
                    } else {
                        c32(pal.accent, 225)
                    },
                ))
                .corner_radius(egui::CornerRadius::same(14))
                .inner_margin(egui::Margin::symmetric(20, 16))
                .show(ui, |ui| {
                    ui.set_max_width(440.0);
                    ui.horizontal(|ui| {
                        paint_status_glyph(
                            ui,
                            false,
                            c32(pal.status_lan, 255),
                            if udp_blocked {
                                c32(pal.status_derp, 255)
                            } else {
                                c32(pal.accent, 255)
                            },
                        );
                        ui.label(
                            egui::RichText::new(if udp_blocked {
                                if zh {
                                    "未收到远程视频流（UDP 可能被拦截）"
                                } else {
                                    "No Video Stream Received (UDP Blocked)"
                                }
                            } else if zh {
                                "正在等待被控端关键帧画面"
                            } else {
                                "Waiting for First Video Keyframe"
                            })
                            .strong()
                            .size(14.5)
                            .color(c32(pal.text_primary, 255)),
                        );
                    });
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(if zh {
                            format!(
                                "主机：{host_name} · 链路：{link_kind:?} · 已等待 {elapsed_secs}s · UDP 收包：{udp_rx_packets}"
                            )
                        } else {
                            format!(
                                "Host: {host_name} · Link: {link_kind:?} · Elapsed: {elapsed_secs}s · UDP RX: {udp_rx_packets}"
                            )
                        })
                        .monospace()
                        .size(11.5)
                        .color(c32(pal.text_muted, 255)),
                    );
                    ui.add_space(8.0);
                    let explanation = if udp_blocked {
                        if zh {
                            let port_hint = if host_udp_port > 0 {
                                format!("UDP {host_udp_port}")
                            } else {
                                "UDP 媒体端口".to_owned()
                            };
                            if auto_relay_attempted {
                                format!(
                                    "控制通道已连上，但未收到任何视频 UDP 数据包（已尝试自动切换中继）。请检查防火墙是否放行 {port_hint}，或确认 Clash/Mihomo/Surge TUN 代理未劫持局域网/中继 UDP。"
                                )
                            } else if !relay_configured {
                                format!(
                                    "控制通道已连上，但未收到任何视频 UDP 数据包。常见原因：被控端防火墙未放行 {port_hint}、跨网 NAT 拦截，或本机代理 TUN（Clash/Mihomo/Surge）拦截了 UDP。可在设置中配置中继服务器（Relay）自动穿透。"
                                )
                            } else {
                                format!(
                                    "控制通道已连上，但未收到视频 UDP 数据包。请检查 {port_hint} 或中继节点连通性。"
                                )
                            }
                        } else {
                            let port_hint = if host_udp_port > 0 {
                                format!("UDP {host_udp_port}")
                            } else {
                                "the UDP media port".to_owned()
                            };
                            format!(
                                "Control TCP connected, but 0 video UDP packets arrived. Verify firewall allows {port_hint}, check local VPN/TUN proxy rules (Clash/Mihomo/Surge), or configure a PrismLink Relay server."
                            )
                        }
                    } else if zh {
                        "已收到 UDP 数据包，但尚未完成首帧解码。可能是被控端处于锁屏/受保护界面、无屏幕刷新或硬件编码器正在重启，可尝试点击“强制刷新关键帧”。"
                            .to_owned()
                    } else {
                        "UDP packets are arriving, but the first keyframe has not decoded yet. The host may be on a protected/static screen or reinitializing its encoder. Try Force Keyframe."
                            .to_owned()
                    };
                    ui.label(
                        egui::RichText::new(explanation)
                            .size(12.2)
                            .color(c32(pal.text_secondary, 255)),
                    );
                    ui.add_space(12.0);
                    ui.horizontal(|ui| {
                        if ui
                            .button(
                                egui::RichText::new(if zh {
                                    "强制刷新关键帧 (IDR)"
                                } else {
                                    "Force Keyframe (IDR)"
                                })
                                .strong()
                                .size(12.0)
                                .color(c32(pal.accent, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::RequestIdr);
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh { "重新连接" } else { "Reconnect" })
                                    .size(12.0)
                                    .color(c32(pal.text_primary, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::ReconnectNow);
                        }
                        if ui
                            .button(
                                egui::RichText::new(if zh { "断开连接" } else { "Disconnect" })
                                    .size(12.0)
                                    .color(c32(pal.status_danger, 255)),
                            )
                            .clicked()
                        {
                            actions.push(UiAction::Disconnect);
                        }
                    });
                });
        });

    actions
}

#[cfg(test)]
mod tests {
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
    fn format_unix_hhmm_formats_day_modulo_cleanly() {
        assert_eq!(format_unix_hhmm(0), "");
        assert_eq!(format_unix_hhmm(14 * 3600 + 5 * 60 + 23), "14:05");
        assert_eq!(format_unix_hhmm(86_400 + 3600 * 9 + 42 * 60), "09:42");
    }
}
