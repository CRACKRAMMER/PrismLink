export type IncomingRemotePolicyDto = "deny" | "ask" | "unattended";

export interface PerPeerAclDto {
  rules?: Record<string, boolean>;
  migration_review?: boolean;
  allow_telemetry: boolean;
  allow_clipboard: boolean;
  clipboard_in_app_only: boolean;
  clipboard_auto_fetch_lan_mb: number;
  allow_file_share: boolean;
  allow_notifications: boolean;
  allow_media_control: boolean;
  allow_touchpad: boolean;
  allow_remote_fs: boolean;
  allow_remote_commands: boolean;
  incoming_remote_control: IncomingRemotePolicyDto;
}

export interface PeerDeviceTelemetryDto {
  online: boolean;
  battery_percent: number;
  is_charging: boolean;
  network_type: string;
  remote_host_ready: boolean;
  android_host_tier: "none" | "shell_adb" | "shizuku" | "root" | string;
  screen_locked: boolean;
}

export interface PairedPeerDeviceDto {
  device_id: string;
  display_name: string;
  custom_alias?: string | null;
  platform_os: string;
  trust_source?: string;
  connected: boolean;
  via_relay: boolean;
  revoked: boolean;
  acl: PerPeerAclDto;
  addresses?: string[];
  tcp_port?: number;
  last_seen_unix?: number;
  last_dial_error?: string | null;
  telemetry?: PeerDeviceTelemetryDto | null;
}

export function effectivePeerName(
  peer: Pick<PairedPeerDeviceDto, "device_id" | "display_name" | "custom_alias">,
): string {
  const alias = peer.custom_alias?.trim();
  if (alias) return alias;
  const name = peer.display_name?.trim();
  if (name) return name;
  return peer.device_id;
}

export interface ClipboardHistoryItemDto {
  item_id: string;
  origin_device_id: string;
  origin_device_name: string;
  created_at_ms: number;
  kind: "text" | "image" | "rich_text";
  mime_type: string;
  byte_len: number;
  preview_text: string;
  inline_text?: string | null;
  thumbnail_data_url?: string | null;
  local_blob_ready: boolean;
  pinned?: boolean;
}

export interface SyncedNotificationDto {
  from_device_id: string;
  notif_key: string;
  package_name: string;
  app_name: string;
  title: string;
  body: string;
  post_time_ms: number;
  has_content_intent: boolean;
  can_inline_reply: boolean;
  reply_action_id?: string;
}

export interface PeerMediaStateDto {
  device_id: string;
  player_name: string;
  player_id?: string;
  can_play_pause?: boolean;
  can_next?: boolean;
  can_previous?: boolean;
  can_seek?: boolean;
  can_volume?: boolean;
  can_mute?: boolean;
  cover_data_url?: string | null;
  error_code?: string;
  title: string;
  artist: string;
  album: string;
  playback_state: "playing" | "paused" | "stopped" | string;
  position_ms: number;
  duration_ms: number;
  volume_pct: number;
  muted: boolean;
}

export type MediaCommand = "play" | "pause" | "previous" | "next" | "seek" | "set_volume" | "mute" | "unmute";

export interface PlayerTarget {
  device_id: string;
  player_id: string;
}

export interface CollaborationHubProps {
  zh?: boolean;
  localDeviceId?: string;
  focusDeviceId?: string | null;
  busy?: boolean;
  mediaBusy?: boolean;
  enabled?: boolean;
  target?: PlayerTarget | null;
  onTargetChange?: (target: PlayerTarget) => void;
  onRevokePeer?: (id: string) => Promise<void> | void;
  onRenamePeer?: (deviceId: string, alias: string | null) => Promise<void> | void;
  onPairAgain?: (peer: PairedPeerDeviceDto) => void;
  onReconnect?: (peer: PairedPeerDeviceDto) => void;
  onOpenRemotePeer?: (peer: PairedPeerDeviceDto) => void;
  onOpenClipboardPopup?: () => void;
  onClearFocusDevice?: () => void;
  onShareFile?: (id: string) => void;
  sendingTo?: string | null;
  peers: PairedPeerDeviceDto[];
  clipboardItems: ClipboardHistoryItemDto[];
  notifications: SyncedNotificationDto[];
  mediaStates: PeerMediaStateDto[];
  onUpdatePeerAcl: (deviceId: string, acl: PerPeerAclDto) => void;
  onRingPeer: (deviceId: string) => void;
  onSelectClipboardItem: (item: ClipboardHistoryItemDto) => void;
  onDismissNotification: (deviceId: string, notifKey: string) => void;
  onReplyNotification: (deviceId: string, notifKey: string, actionId: string, text: string) => void;
  onOpenNotificationRemote?: (deviceId: string, notifKey: string, packageName: string) => void;
  onMediaControl: (deviceId: string, command: MediaCommand, value?: number, playerId?: string) => void;
  onShareText?: (deviceId: string, text: string) => void;
  onShareUrl?: (deviceId: string, url: string) => void;
}
