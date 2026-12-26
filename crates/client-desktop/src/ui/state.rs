use std::path::PathBuf;
use std::time::Instant;

use egui::Color32;
use prismlink_client_core::{
    ClientAnnotationEvent, ClientChatMessage, ClientControlState, ClientFileBrowserEntry,
    MouseMode, UnifiedHostCard,
};
use prismlink_media_common::{
    AudioChannelLayout, GamepadKind, ScenePreset, StreamVideoConfig, VideoCodec,
};
use prismlink_protocol::proto::{
    HealthCheckItem, RemotePowerAction, SpecialKeyAction, VideoCodecCapability,
};

use crate::theme::{HudDrawerTab, HudLocale, HudPosition, HudTheme, OsdDisplayMode};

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
    pub(super) fn is_active(&self) -> bool {
        !self.completed && !self.failed
    }

    pub(super) fn can_cancel(&self) -> bool {
        self.is_active() && self.transferred_bytes < self.total_bytes
    }

    pub(super) fn fraction(&self) -> f32 {
        if self.total_bytes == 0 {
            return if self.completed { 1.0 } else { 0.0 };
        }
        (self.transferred_bytes as f32 / self.total_bytes as f32).clamp(0.0, 1.0)
    }

    pub(super) fn status_label(&self, zh: bool) -> &str {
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
pub(super) fn ordered_transfers(
    history: &[FileTransferUiItem],
) -> impl Iterator<Item = &FileTransferUiItem> {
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
    pub self_message_ids: std::collections::HashSet<u64>,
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
