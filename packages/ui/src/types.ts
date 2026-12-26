export type ThemeMode = "system" | "dark" | "light";
export type ResolvedTheme = "dark" | "light";
export type Locale = "zh-CN" | "en";
export type LocaleMode = "system" | Locale;
export type HudDisplayMode = "hidden" | "status_dot" | "micro_pill" | "detailed_bar";
export type HudPosition = "top_center" | "top_left" | "top_right" | "bottom_left" | "bottom_right";

export type ScenePresetId = "fps_competitive" | "sharp_office" | "mobile_saver";
export type ClientPresetMode = ScenePresetId | "custom";

export type LinkBadgeKind =
  | "lan"
  | "wan"
  | "tailscale_p2p"
  | "zerotier"
  | "tailscale_derp"
  | "relay_p2p"
  | "relay_tunnel"
  | "udp_restricted"
  | "offline";

export type HostOsKind = "linux" | "windows" | "macos" | "android" | "unknown";

export interface HostAppSummaryDto {
  id: string;
  name: string;
}

export interface HostEndpointDto {
  ip: string;
  tcpPort: number;
  udpPort: number;
  source: string;
  rttMs?: number | null;
  reachable: boolean;
}

export interface UnifiedHostCardDto {
  hostId: string;
  hostIdSynthetic?: boolean;
  shortFingerprint: string;
  displayName: string;
  customAlias?: string | null;
  tags?: string[];
  favorite?: boolean;
  notes?: string;
  lastConnectedUnix?: number;
  connectCount?: number;
  apps?: HostAppSummaryDto[];
  platformOs: HostOsKind;
  linkKind: LinkBadgeKind;
  rttMs?: number | null;
  derpRegion?: string | null;
  primaryTcpAddr?: string | null;
  udpPort: number;
  candidateAddrs: string[];
  endpoints?: HostEndpointDto[];
  preferredIp?: string | null;
  wolMac?: string | null;
  online: boolean;
  paired: boolean;
  isLocalHost?: boolean;
  presetOverride?: ScenePresetId | null;
}

export interface ParsedPairUri {
  hid: string;
  hostName?: string;
  addrs: string[];
  tcpPort: number;
  udpPort: number;
  pin?: string;
  scope?: "remote" | "collab";
  relay?: string;
  expiresUnixSecs?: number;
  expired: boolean;
}

export interface HumanErrorGuide {
  code: string;
  title: string;
  summary: string;
  severity: "warn" | "error";
  fixSteps: string[];
  fixCommand?: string;
  primaryActionLabel?: string;
  primaryActionKind?: "retry" | "wol" | "open_pin" | "open_collaboration" | "switch_saver" | "open_health";
}

// ============================================================================
// Host Admin Console Types
// ============================================================================

export type ForcedEncoder =
  | "auto"
  | "vaapi"
  | "nvenc"
  | "amf"
  | "qsv"
  | "video_toolbox"
  | "sw_x264"
  | "sw_x265";

export type SwEncoderPreset = "ultrafast" | "superfast" | "veryfast";
export type SwRateControl = "cbr" | "vbr" | "crf";

export interface DisplayInfoDto {
  display_id: number;
  name: string;
  width: number;
  height: number;
  refresh_mhz: number;
  primary: boolean;
  hdr_capable: boolean;
  virtual_display: boolean;
}

export interface HostAppConfig {
  id: string;
  name: string;
  launch_cmd: string | null;
  prep_cmd: string | null;
  undo_cmd: string | null;
  working_dir: string | null;
}

export interface AuditLogEntry {
  timestamp_unix: number;
  event: string;
  client_name: string;
  client_id: string;
  peer_addr: string;
  link_profile: string;
  detail: string;
}

export interface SessionPermissionsDto {
  allow_keyboard_mouse: boolean;
  allow_gamepad: boolean;
  allow_clipboard: boolean;
  allow_file_transfer: boolean;
  allow_remote_power: boolean;
  view_only: boolean;
}

export interface PendingApprovalInfo {
  request_id: string;
  client_id: string;
  client_name: string;
  peer_addr: string;
  via?: string;
  requested_at_unix?: number;
  remaining_secs: number;
}

export interface FileBrowserEntryDto {
  name: string;
  rel_path: string;
  is_dir: boolean;
  size_bytes: number;
  modified_unix_secs: number;
}

export interface ActiveSessionInfo {
  session_id: string;
  client_name: string;
  peer_addr: string;
  link_profile: string;
  transport: string;
  connected_since_unix: number;
  is_controller?: boolean;
  permissions?: SessionPermissionsDto;
}

export interface AppUpdateAsset {
  name: string;
  download_url: string;
  size: number;
  sha256?: string | null;
}

export interface AppUpdateCheckResult {
  current_version: string;
  latest_version?: string | null;
  has_update: boolean;
  status: "update_available" | "up_to_date" | "no_published_release" | "error" | string;
  message?: string | null;
  prerelease?: boolean;
  release_name?: string | null;
  release_notes?: string | null;
  published_at?: string | null;
  release_url?: string | null;
  recommended_asset?: AppUpdateAsset | null;
  install_hint?: string | null;
  assets?: AppUpdateAsset[];
  platform: string;
  mode: string;
  checked_at: string;
}

export interface PersistedHostSettings {
  host_name: string;
  ui_language: string;
  log_level: string;
  autostart_enabled: boolean;
  start_minimized_tray: boolean;

  bind_ip: string;
  tcp_port: number;
  udp_port: number;
  web_port: number;
  admin_port: number;
  enable_mdns: boolean;
  enable_tailscale_discovery: boolean;
  relay_server?: string | null;
  relay_key?: string | null;
  require_pin_always: boolean;
  unattended_password_configured?: boolean;
  require_session_approval?: boolean;
  skip_approval_for_paired?: boolean;
  persist_tailscale_whois_trust?: boolean;
  allow_remote_power?: boolean;
  max_concurrent_sessions?: number;
  control_mode?: "exclusive" | "shared" | string;
  allow_control_handoff?: boolean;
  auto_promote_observer_on_disconnect?: boolean;
  max_video_streams?: number;
  enable_webrtc_gateway: boolean;
  web_tls_cert: string | null;
  web_tls_key: string | null;
  max_bitrate_kbps: number;
  fec_mode: string;
  fec_min_parity_percent: number;
  link_profile_override: string;
  mtu_override: number | null;

  wayland_backend: string;
  selected_display_id: number;
  virtual_display_enabled: boolean;
  virtual_display_width: number;
  virtual_display_height: number;
  virtual_display_refresh_hz: number;
  virtual_display_hdr: boolean;
  forced_encoder: ForcedEncoder;
  sw_preset: SwEncoderPreset;
  sw_threads: number;
  sw_rate_control: SwRateControl;
  sw_crf: number;
  sw_vbv_ms: number;
  hw_low_latency: boolean;
  static_frame_downclock: boolean;
  lock_on_disconnect: boolean;
  auto_unlock_on_connect?: boolean;
  privacy_black_screen: boolean;
  privacy_lock_physical_input?: boolean;

  preferred_audio_device: string | null;
  mute_host_on_connect: boolean;
  virtual_mic_enabled: boolean;
  virtual_camera_enabled: boolean;
  allow_keyboard_mouse: boolean;
  allow_gamepad: boolean;
  gamepad_emulation: string;
  clipboard_enabled: boolean;
  clipboard_direction: string;
  clipboard_max_mb: number;
  file_transfer_enabled: boolean;
  file_save_dir: string;
  file_max_mb: number;
  file_rate_limit_mbps: number;
  file_browser_enabled?: boolean;
  file_browser_root?: string | null;
  allow_file_browser_delete?: boolean;

  notifications_enabled?: boolean;
  notify_on_connect?: boolean;
  notify_on_disconnect?: boolean;
  notify_on_chat?: boolean;
  notify_on_file_transfer?: boolean;

  global_prep_cmd: string | null;
  global_undo_cmd: string | null;
  apps: HostAppConfig[];
}

export interface AdminOverviewResponse {
  host_id: string;
  short_fingerprint: string;
  host_name: string;
  platform_os: string;
  bind_ip: string;
  tcp_port: number;
  udp_port: number;
  admin_port: number;
  web_enabled: boolean;
  web_port: number;
  web_is_https: boolean;
  web_url: string | null;
  local_addrs: string[];
  tailscale_ip: string | null;
  tailscale_state: string;
  tailscale_derp_region: string | null;
  require_pin_always: boolean;
  unattended_password_configured?: boolean;
  relay_key_configured?: boolean;
  pending_approvals?: PendingApprovalInfo[];
  virtual_display_supported: boolean;
  active_virtual_display_id: number | null;
  virtual_camera_supported: boolean;
  virtual_camera_frames: number;
  displays: DisplayInfoDto[];
  audio_outputs: string[];
  active_sessions: ActiveSessionInfo[];
  web_active_peers: number;
  hardware_codecs: string[];
  supports_hw_444: boolean;
  supports_sw_444: boolean;
  settings: PersistedHostSettings;
  rebound_admin_port?: number | null;
  rebound_bootstrap_url?: string | null;
}

export interface PinStatusSnapshot {
  active: boolean;
  consumed: boolean;
  pin: string | null;
  remaining_secs: number;
  total_ttl_secs: number;
  expires_unix_secs: number | null;
  qr_payload: string | null;
  web_qr_payload: string | null;
}

export interface AuthorizedClient {
  client_id: string;
  client_name: string;
  ed25519_pubkey_hex: string;
  trust_source: "PairingPin" | "TailscaleWhoIs" | "PreProvisioned";
  allow_auto_unlock?: boolean;
  skip_approval?: boolean;
}

export interface AuthorizedClientPolicyPatch {
  allow_auto_unlock?: boolean;
  skip_approval?: boolean;
  client_name?: string;
}

export type UnifiedSettingsCategory =
  | "general"
  | "display"
  | "audio"
  | "input"
  | "collab"
  | "network";

export interface AdminHealthItem {
  component: string;
  title: string;
  ok: boolean;
  severity: "ok" | "warn" | "error";
  detail: string;
  fix_guide: string | null;
  fix_command: string | null;
}

export interface AdminSettingsPatch {
  host_name?: string;
  ui_language?: string;
  log_level?: string;
  autostart_enabled?: boolean;
  start_minimized_tray?: boolean;

  bind_ip?: string;
  tcp_port?: number;
  udp_port?: number;
  web_port?: number;
  admin_port?: number;
  enable_mdns?: boolean;
  enable_tailscale_discovery?: boolean;
  relay_server?: string | null;
  relay_key?: string | null;
  require_pin_always?: boolean;
  require_session_approval?: boolean;
  skip_approval_for_paired?: boolean;
  persist_tailscale_whois_trust?: boolean;
  allow_remote_power?: boolean;
  max_concurrent_sessions?: number;
  control_mode?: "exclusive" | "shared" | string;
  allow_control_handoff?: boolean;
  auto_promote_observer_on_disconnect?: boolean;
  max_video_streams?: number;
  enable_webrtc_gateway?: boolean;
  web_tls_cert?: string | null;
  web_tls_key?: string | null;
  max_bitrate_kbps?: number;
  fec_mode?: string;
  fec_min_parity_percent?: number;
  link_profile_override?: string;
  mtu_override?: number | null;

  wayland_backend?: string;
  selected_display_id?: number;
  virtual_display_active?: boolean;
  virtual_display_enabled?: boolean;
  virtual_display_width?: number;
  virtual_display_height?: number;
  virtual_display_refresh_hz?: number;
  virtual_display_hdr?: boolean;
  forced_encoder?: ForcedEncoder;
  sw_preset?: SwEncoderPreset;
  sw_threads?: number;
  sw_rate_control?: SwRateControl;
  sw_crf?: number;
  sw_vbv_ms?: number;
  hw_low_latency?: boolean;
  static_frame_downclock?: boolean;
  lock_on_disconnect?: boolean;
  auto_unlock_on_connect?: boolean;
  privacy_black_screen?: boolean;
  privacy_lock_physical_input?: boolean;

  preferred_audio_device?: string | null;
  mute_host_on_connect?: boolean;
  virtual_mic_enabled?: boolean;
  virtual_camera_enabled?: boolean;
  allow_keyboard_mouse?: boolean;
  allow_gamepad?: boolean;
  gamepad_emulation?: string;
  clipboard_enabled?: boolean;
  clipboard_direction?: string;
  clipboard_max_mb?: number;
  file_transfer_enabled?: boolean;
  file_save_dir?: string;
  file_max_mb?: number;
  file_rate_limit_mbps?: number;
  file_browser_enabled?: boolean;
  file_browser_root?: string | null;
  allow_file_browser_delete?: boolean;

  notifications_enabled?: boolean;
  notify_on_connect?: boolean;
  notify_on_disconnect?: boolean;
  notify_on_chat?: boolean;
  notify_on_file_transfer?: boolean;

  global_prep_cmd?: string | null;
  global_undo_cmd?: string | null;
  apps?: HostAppConfig[];
}

export interface ChatLogEntry {
  message_id: number;
  sender_name: string;
  sender_session_id?: string | null;
  from_host: boolean;
  text: string;
  timestamp_unix: number;
}

export interface RoomChatParticipant {
  session_id: string;
  client_name: string;
  transport: string;
  is_controller?: boolean;
}

export interface RoomChatSnapshot {
  messages: ChatLogEntry[];
  participants: RoomChatParticipant[];
  idle_clear_secs?: number;
}

export interface HostAdminAdapter {
  getOverview(): Promise<AdminOverviewResponse>;
  getPinStatus(): Promise<PinStatusSnapshot>;
  issuePin(): Promise<PinStatusSnapshot>;
  listDevices(): Promise<AuthorizedClient[]>;
  updateDevicePolicy?(
    clientId: string,
    patch: AuthorizedClientPolicyPatch,
  ): Promise<AuthorizedClient>;
  revokeDevice(clientId: string): Promise<boolean>;
  disconnectSession(sessionId: string): Promise<boolean>;
  getHealth(): Promise<AdminHealthItem[]>;
  updateSettings(patch: AdminSettingsPatch): Promise<AdminOverviewResponse>;
  getAuditLog?(): Promise<AuditLogEntry[]>;
  exportConfig?(): Promise<string>;
  importConfig?(rawJson: string): Promise<AdminOverviewResponse>;
  resetConfig?(): Promise<AdminOverviewResponse>;
  sendFileToSession?(path: string, sessionId?: string): Promise<{ transfer_started: boolean; session_id: string; sha256: string }>;
  setUnattendedPassword?(password: string | null): Promise<{ unattended_password_configured: boolean }>;
  listApprovals?(): Promise<PendingApprovalInfo[]>;
  decideApproval?(
    approvalId: string,
    decision: { accepted: boolean; view_only?: boolean; reason?: string; permissions?: Partial<SessionPermissionsDto> },
  ): Promise<{ decided: boolean }>;
  updateSessionPermissions?(
    sessionId: string,
    permissions: Partial<SessionPermissionsDto>,
  ): Promise<SessionPermissionsDto>;
  grantControl?(sessionId: string): Promise<boolean>;
  checkAppUpdate?(includePrerelease?: boolean): Promise<AppUpdateCheckResult>;
  listSessionChat?(sessionId: string): Promise<ChatLogEntry[]>;
  sendSessionChat?(sessionId: string, text: string): Promise<ChatLogEntry>;
  listRoomChat?(): Promise<RoomChatSnapshot>;
  sendRoomChat?(text: string): Promise<ChatLogEntry>;
  clearRoomChat?(): Promise<{ cleared: number }>;
  subscribeEvents?(onEvent: (kind: string) => void): () => void;
  shutdownHost?(): Promise<void>;
}

// ============================================================================
// Client Settings Types (1:1 with crates/client-core/src/client_settings.rs)
// ============================================================================

export type ResolutionMode = "preset" | "match_client" | "custom";
export type FpsMode = "preset" | "match_display" | "custom";
export type FrameRateMode = "dynamic_vfr" | "fixed_cfr";
export type CodecPreference = "auto" | "h264" | "hevc" | "av1";
export type DecoderPreference = "auto" | "vaapi" | "vulkan" | "software";
export type RenderBackendPreference = "auto" | "vulkan" | "compatibility";
export type ChromaPreference = "yuv420" | "yuv444";
export type DisplayWindowMode = "windowed" | "borderless" | "fullscreen";
export type ScaleMode = "aspect_fit" | "native1_to1" | "stretch";
export type CursorMode = "remote_game" | "dual_overlay";
export type ShortcutCaptureScope = "never" | "fullscreen" | "always";
export type MouseMode = "relative_game" | "absolute_desktop" | "smart_hybrid";
export type MicInputMode = "muted" | "push_to_talk" | "vad" | "open";
export type NoiseSuppressionLevel = "off" | "low" | "medium" | "high";
export type ClipboardDirection = "bidirectional" | "client_to_host" | "host_to_client";
export type FileReceiveMode = "prompt" | "auto_save";
export type HotkeyProfile = "default" | "kde_safe" | "custom";

export interface KeyChord {
  ctrl: boolean;
  alt: boolean;
  shift: boolean;
  super_key: boolean;
  key: string;
}

export type HotkeyActionKey =
  | "toggle_hud"
  | "toggle_hud_visibility"
  | "toggle_mouse_lock"
  | "show_launcher"
  | "disconnect"
  | "toggle_mic_mute"
  | "push_to_talk"
  | "voice_typing"
  | "toggle_fullscreen"
  | "switch_display"
  | "force_idr"
  | "toggle_shortcut_passthrough"
  | "toggle_clipboard";

export interface ClientHotkeySettings {
  profile: HotkeyProfile;
  toggle_hud: KeyChord;
  toggle_hud_visibility: KeyChord;
  toggle_mouse_lock: KeyChord;
  show_launcher: KeyChord;
  disconnect: KeyChord;
  toggle_mic_mute: KeyChord;
  push_to_talk: KeyChord;
  voice_typing: KeyChord;
  toggle_fullscreen: KeyChord;
  switch_display: KeyChord;
  force_idr: KeyChord;
  toggle_shortcut_passthrough: KeyChord;
  toggle_clipboard?: KeyChord;
}

export interface ClientVideoSettings {
  preset: ClientPresetMode;
  resolution_mode: ResolutionMode;
  width: number;
  height: number;
  fps: number;
  fps_mode?: FpsMode;
  frame_rate_mode?: FrameRateMode;
  bitrate_kbps: number;
  unlock_bitrate_limit: boolean;
  abr_enabled: boolean;
  codec: CodecPreference;
  decoder_mode: DecoderPreference;
  render_backend: RenderBackendPreference;
  chroma: ChromaPreference;
  hdr10: boolean;
  display_mode: DisplayWindowMode;
  target_display?: string | null;
  vsync: boolean;
  frame_pacing: boolean;
  scale_mode: ScaleMode;
  cursor_mode: CursorMode;
  show_performance_stats: boolean;
}

export interface ClientSessionSettings {
  view_only: boolean;
  keep_awake: boolean;
  auto_reconnect: boolean;
  reconnect_max_attempts: number;
  reconnect_interval_secs: number;
  optimize_game_settings: boolean;
  quit_app_on_disconnect: boolean;
  auto_unlock_on_connect?: boolean;
  relay_server?: string | null;
  relay_key?: string | null;
}

export interface ClientAudioSettings {
  output_device: string | null;
  output_volume_percent: number;
  channel_layout: string;
  mute_host_speakers: boolean;
  mute_when_unfocused: boolean;
  input_device: string | null;
  input_gain_percent: number;
  input_mode: MicInputMode;
  vad_threshold_db: number;
  aec3_enabled: boolean;
  noise_suppression: NoiseSuppressionLevel;
  agc_enabled: boolean;
  hpf_enabled: boolean;
}

export interface ClientCameraSettings {
  enabled: boolean;
  device: string;
  width: number;
  height: number;
  fps: number;
}

export interface ClientClipboardSettings {
  enabled: boolean;
  direction: ClipboardDirection;
  sync_images: boolean;
  max_item_mb: number;
  rate_limit_mbps: number;
}

export interface ClientFileTransferSettings {
  enabled: boolean;
  receive_mode?: FileReceiveMode;
  default_save_dir: string;
  max_file_mb: number;
  rate_limit_mbps: number;
}

export interface ClientInputSettings {
  mouse_mode: MouseMode;
  confine_cursor_in_office_fullscreen?: boolean;
  capture_system_shortcuts: ShortcutCaptureScope;
  touchscreen_trackpad: boolean;
  swap_mouse_buttons: boolean;
  reverse_scroll: boolean;
  scroll_sensitivity_percent?: number;
  swap_cmd_ctrl: boolean;
  swap_opt_alt: boolean;
  gamepad_swap_ab_xy: boolean;
  gamepad_force_slot1: boolean;
  gamepad_start_mouse_mode: boolean;
  gamepad_background_input: boolean;
  gamepad_rumble: boolean;
  gamepad_gyro: boolean;
  gamepad_deadzone_percent: number;
}

export interface ClientUiSettings {
  theme: string;
  locale: string;
  hud_default_mode: HudDisplayMode | string;
  hud_position: HudPosition | string;
  hud_opacity_percent: number;
  gui_display_mode: string;
  show_connection_warnings: boolean;
  show_config_warnings: boolean;
  auto_discover_lan: boolean;
  auto_detect_blocked: boolean;
  allow_remote_control?: boolean;
  minimize_to_tray_on_close?: boolean;
  show_self_in_host_list?: boolean;
}

export type ToastPosition = "top_right" | "bottom_right";

export interface ClientNotificationSettings {
  enabled: boolean;
  notify_chat: boolean;
  notify_file_transfer: boolean;
  notify_disconnect: boolean;
  toast_position: ToastPosition;
  toast_duration_secs: number;
}

export interface ClientProfile {
  id: string;
  name: string;
  video: ClientVideoSettings;
  audio_channel_layout: string;
  audio_input_mode: MicInputMode;
  mouse_mode: MouseMode;
  clipboard_enabled: boolean;
}

export interface HostOverrideSettings {
  profile_id?: string | null;
  preset?: ClientPresetMode | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  fps_mode?: FpsMode | null;
  frame_rate_mode?: FrameRateMode | null;
  bitrate_kbps?: number | null;
  abr_enabled?: boolean | null;
  codec?: CodecPreference | null;
  decoder_mode?: DecoderPreference | null;
  render_backend?: RenderBackendPreference | null;
  chroma?: ChromaPreference | null;
  hdr10?: boolean | null;
  target_display?: string | null;
  mute_host_speakers?: boolean | null;
  view_only?: boolean | null;
  auto_unlock_on_connect?: boolean | null;
  mouse_mode?: MouseMode | null;
  hotkey_profile?: HotkeyProfile | null;
}

export interface ClientSettings {
  active_profile_id: string | null;
  profiles: ClientProfile[];
  video: ClientVideoSettings;
  session: ClientSessionSettings;
  audio: ClientAudioSettings;
  camera: ClientCameraSettings;
  clipboard: ClientClipboardSettings;
  file_transfer: ClientFileTransferSettings;
  input: ClientInputSettings;
  hotkeys: ClientHotkeySettings;
  notifications?: ClientNotificationSettings;
  ui: ClientUiSettings;
  host_overrides: Record<string, HostOverrideSettings>;
}

export interface LocalAudioDevicesDto {
  outputs: string[];
  inputs: string[];
}

export interface LocalCameraDto {
  id: string;
  name: string;
  synthetic: boolean;
}

export interface LocalMonitorDto {
  id: string;
  index: number;
  name: string;
  width: number;
  height: number;
  refresh_rate_hz?: number | null;
  x: number;
  y: number;
  scale_factor: number;
  is_primary: boolean;
  is_current: boolean;
}

export interface MacosAccessibilityDto {
  supported: boolean;
  granted: boolean;
}

export interface ClipboardHotkeyStatus {
  spec: string;
  registered: boolean;
  backend: string;
  detail?: string | null;
}

export interface FileTransferItemDto {
  id: string;
  filename: string;
  direction: "upload" | "download";
  bytesTransferred: number;
  totalBytes: number;
  status: "queued" | "active" | "completed" | "failed" | "cancelled";
  sha256Verified?: boolean;
  canCancel?: boolean;
  detail?: string;
}

export const HOTKEY_ACTIONS: HotkeyActionKey[] = [
  "toggle_hud",
  "toggle_hud_visibility",
  "toggle_mouse_lock",
  "show_launcher",
  "disconnect",
  "toggle_mic_mute",
  "push_to_talk",
  "voice_typing",
  "toggle_fullscreen",
  "switch_display",
  "force_idr",
  "toggle_shortcut_passthrough",
  "toggle_clipboard",
];

export function presetDefaultHotkeys(): ClientHotkeySettings {
  return {
    profile: "default",
    toggle_hud: { ctrl: true, alt: true, shift: true, super_key: false, key: "P" },
    toggle_hud_visibility: { ctrl: true, alt: true, shift: true, super_key: false, key: "H" },
    toggle_mouse_lock: { ctrl: true, alt: true, shift: true, super_key: false, key: "Z" },
    show_launcher: { ctrl: true, alt: true, shift: true, super_key: false, key: "B" },
    disconnect: { ctrl: true, alt: true, shift: true, super_key: false, key: "Q" },
    toggle_mic_mute: { ctrl: true, alt: true, shift: true, super_key: false, key: "M" },
    push_to_talk: { ctrl: false, alt: false, shift: false, super_key: false, key: "RightAlt" },
    voice_typing: { ctrl: true, alt: true, shift: true, super_key: false, key: "V" },
    toggle_fullscreen: { ctrl: true, alt: true, shift: true, super_key: false, key: "F" },
    switch_display: { ctrl: true, alt: true, shift: true, super_key: false, key: "D" },
    force_idr: { ctrl: true, alt: true, shift: true, super_key: false, key: "I" },
    toggle_shortcut_passthrough: { ctrl: true, alt: true, shift: true, super_key: false, key: "K" },
    toggle_clipboard: { ctrl: true, alt: true, shift: false, super_key: false, key: "V" },
  };
}

export function presetKdeSafeHotkeys(): ClientHotkeySettings {
  return {
    profile: "kde_safe",
    toggle_hud: { ctrl: true, alt: false, shift: true, super_key: false, key: "F1" },
    toggle_hud_visibility: { ctrl: true, alt: false, shift: true, super_key: false, key: "F10" },
    toggle_mouse_lock: { ctrl: true, alt: false, shift: true, super_key: false, key: "F2" },
    show_launcher: { ctrl: true, alt: false, shift: true, super_key: false, key: "F11" },
    disconnect: { ctrl: true, alt: false, shift: true, super_key: false, key: "F3" },
    toggle_mic_mute: { ctrl: true, alt: false, shift: true, super_key: false, key: "F4" },
    push_to_talk: { ctrl: false, alt: false, shift: false, super_key: false, key: "RightAlt" },
    voice_typing: { ctrl: true, alt: false, shift: true, super_key: false, key: "F5" },
    toggle_fullscreen: { ctrl: true, alt: false, shift: true, super_key: false, key: "F6" },
    switch_display: { ctrl: true, alt: false, shift: true, super_key: false, key: "F7" },
    force_idr: { ctrl: true, alt: false, shift: true, super_key: false, key: "F8" },
    toggle_shortcut_passthrough: { ctrl: true, alt: false, shift: true, super_key: false, key: "F9" },
    toggle_clipboard: { ctrl: true, alt: false, shift: true, super_key: false, key: "F12" },
  };
}

export function formatKeyChord(c: KeyChord): string {
  const parts: string[] = [];
  if (c.ctrl) parts.push("Ctrl");
  if (c.alt) parts.push("Alt");
  if (c.shift) parts.push("Shift");
  if (c.super_key) parts.push("Super");
  parts.push(c.key);
  return parts.join("+");
}

export function findHotkeyConflicts(h: ClientHotkeySettings): Array<[HotkeyActionKey, HotkeyActionKey, string]> {
  const seen = new Map<string, HotkeyActionKey>();
  const conflicts: Array<[HotkeyActionKey, HotkeyActionKey, string]> = [];
  const fallback = h.profile === "kde_safe" ? presetKdeSafeHotkeys() : presetDefaultHotkeys();
  for (const act of HOTKEY_ACTIONS) {
    const chord = (h[act] ?? fallback[act])!;
    const sig = `${chord.ctrl ? 1 : 0}:${chord.alt ? 1 : 0}:${chord.shift ? 1 : 0}:${chord.super_key ? 1 : 0}:${chord.key.toUpperCase()}`;
    const prev = seen.get(sig);
    if (prev) {
      conflicts.push([prev, act, formatKeyChord(chord)]);
    } else {
      seen.set(sig, act);
    }
  }
  return conflicts;
}

export function defaultClientSettings(): ClientSettings {
  return {
    active_profile_id: null,
    profiles: [],
    video: {
      preset: "custom",
      resolution_mode: "preset",
      width: 1920,
      height: 1080,
      fps: 120,
      fps_mode: "preset",
      frame_rate_mode: "dynamic_vfr",
      bitrate_kbps: 50000,
      unlock_bitrate_limit: false,
      abr_enabled: true,
      codec: "auto",
      decoder_mode: "auto",
      render_backend: "auto",
      chroma: "yuv420",
      hdr10: false,
      display_mode: "windowed",
      target_display: null,
      vsync: false,
      frame_pacing: false,
      scale_mode: "aspect_fit",
      cursor_mode: "remote_game",
      show_performance_stats: false,
    },
    session: {
      view_only: false,
      keep_awake: true,
      auto_reconnect: true,
      reconnect_max_attempts: 5,
      reconnect_interval_secs: 3,
      optimize_game_settings: true,
      quit_app_on_disconnect: false,
      auto_unlock_on_connect: false,
      relay_server: null,
      relay_key: null,
    },
    audio: {
      output_device: null,
      output_volume_percent: 100,
      channel_layout: "2.0",
      mute_host_speakers: false,
      mute_when_unfocused: false,
      input_device: null,
      input_gain_percent: 100,
      input_mode: "push_to_talk",
      vad_threshold_db: -38,
      aec3_enabled: true,
      noise_suppression: "medium",
      agc_enabled: false,
      hpf_enabled: true,
    },
    camera: {
      enabled: false,
      device: "auto",
      width: 1280,
      height: 720,
      fps: 30,
    },
    clipboard: {
      enabled: true,
      direction: "bidirectional",
      sync_images: true,
      max_item_mb: 16,
      rate_limit_mbps: 16,
    },
    file_transfer: {
      enabled: true,
      receive_mode: "prompt",
      default_save_dir: "~/Downloads/PrismLink-Received",
      max_file_mb: 2048,
      rate_limit_mbps: 25,
    },
    input: {
      mouse_mode: "relative_game",
      confine_cursor_in_office_fullscreen: false,
      capture_system_shortcuts: "fullscreen",
      touchscreen_trackpad: false,
      swap_mouse_buttons: false,
      reverse_scroll: false,
      scroll_sensitivity_percent: 100,
      swap_cmd_ctrl: false,
      swap_opt_alt: false,
      gamepad_swap_ab_xy: false,
      gamepad_force_slot1: false,
      gamepad_start_mouse_mode: true,
      gamepad_background_input: false,
      gamepad_rumble: true,
      gamepad_gyro: true,
      gamepad_deadzone_percent: 8,
    },
    hotkeys: presetDefaultHotkeys(),
    notifications: {
      enabled: true,
      notify_chat: true,
      notify_file_transfer: true,
      notify_disconnect: true,
      toast_position: "top_right",
      toast_duration_secs: 5,
    },
    ui: {
      theme: "system",
      locale: "system",
      hud_default_mode: "micro_pill",
      hud_position: "top_center",
      hud_opacity_percent: 88,
      gui_display_mode: "windowed",
      show_connection_warnings: true,
      show_config_warnings: true,
      auto_discover_lan: true,
      auto_detect_blocked: true,
      allow_remote_control: false,
      minimize_to_tray_on_close: true,
      show_self_in_host_list: false,
    },
    host_overrides: {},
  };
}
