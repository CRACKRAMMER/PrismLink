import type { ClipboardHistoryItemDto, PeerMediaStateDto, SyncedNotificationDto } from "@prismlink/ui";
interface RawClipboardHistoryItem {
  item_id?: string;
  origin_device_id?: string;
  origin_device_name?: string;
  created_at_ms?: number;
  kind?: string;
  mime_type?: string;
  byte_len?: number;
  preview_text?: string;
  inline_text?: string | null;
  thumbnail_bytes?: number[];
  thumbnail_mime?: string;
  local_blob_ready?: boolean;
}

interface RawNotificationAction {
  action_id?: string;
  supports_inline_reply?: boolean;
}

interface RawSyncedNotification {
  from_device_id?: string;
  notif_key?: string;
  package_name?: string;
  app_name?: string;
  title?: string;
  body?: string;
  post_time_ms?: number;
  has_content_intent?: boolean;
  actions?: RawNotificationAction[];
  can_inline_reply?: boolean;
  reply_action_id?: string;
}

const ALLOWED_THUMBNAIL_MIMES = new Set(["image/webp", "image/png", "image/jpeg"]);

function bytesToSafeDataUrl(bytes?: number[], mime?: string): string | null {
  if (!Array.isArray(bytes) || bytes.length === 0 || bytes.length > 65_536) {
    return null;
  }
  const safeMime = mime && ALLOWED_THUMBNAIL_MIMES.has(mime.toLowerCase()) ? mime.toLowerCase() : null;
  if (!safeMime) {
    return null;
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    if (!Number.isInteger(bytes[i]) || bytes[i] < 0 || bytes[i] > 255) return null;
    binary += String.fromCharCode(bytes[i]);
  }
  try {
    return `data:${safeMime};base64,${btoa(binary)}`;
  } catch {
    return null;
  }
}

function normalizeClipboardKind(kind?: string): "text" | "image" | "rich_text" {
  const lower = (kind ?? "").toLowerCase();
  if (lower === "image") return "image";
  if (lower === "rich_text" || lower === "richtext") return "rich_text";
  return "text";
}

export function mapClipboardItems(raw: unknown): ClipboardHistoryItemDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as RawClipboardHistoryItem[]).map((item) => ({
    item_id: item.item_id ?? "",
    origin_device_id: item.origin_device_id ?? "",
    origin_device_name: item.origin_device_name ?? "",
    created_at_ms: Number(item.created_at_ms ?? 0),
    kind: normalizeClipboardKind(item.kind),
    mime_type: item.mime_type ?? "text/plain",
    byte_len: Number(item.byte_len ?? 0),
    preview_text: item.preview_text ?? "",
    inline_text: item.inline_text ?? null,
    thumbnail_data_url: bytesToSafeDataUrl(item.thumbnail_bytes, item.thumbnail_mime),
    local_blob_ready: Boolean(item.local_blob_ready),
  }));
}

export function mapNotifications(raw: unknown): SyncedNotificationDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as RawSyncedNotification[]).map((n) => {
    const replyAction = Array.isArray(n.actions)
      ? n.actions.find((a) => Boolean(a?.supports_inline_reply && a?.action_id))
      : undefined;
    return {
      from_device_id: n.from_device_id ?? "",
      notif_key: n.notif_key ?? "",
      package_name: n.package_name ?? "",
      app_name: n.app_name ?? "",
      title: n.title ?? "",
      body: n.body ?? "",
      post_time_ms: Number(n.post_time_ms ?? 0),
      has_content_intent: Boolean(n.has_content_intent),
      can_inline_reply: Boolean(n.can_inline_reply ?? replyAction),
      reply_action_id: n.reply_action_id ?? replyAction?.action_id,
    };
  });
}

export function mapMediaStates(raw: unknown): PeerMediaStateDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as (Partial<PeerMediaStateDto> & { cover_thumbnail?: number[]; cover_mime?: string })[]).map(
    (m) => ({
      device_id: m.device_id ?? "",
      player_name: m.player_name ?? "",
      player_id: m.player_id ?? "",
      can_play_pause: !!m.can_play_pause,
      can_next: !!m.can_next,
      can_previous: !!m.can_previous,
      can_seek: !!m.can_seek,
      can_volume: !!m.can_volume,
      can_mute: !!m.can_mute,
      cover_data_url: bytesToSafeDataUrl(m.cover_thumbnail, m.cover_mime),
      error_code: m.error_code ?? "",
      title: m.title ?? "",
      artist: m.artist ?? "",
      album: m.album ?? "",
      playback_state: m.playback_state ?? "stopped",
      position_ms: Number(m.position_ms ?? 0),
      duration_ms: Number(m.duration_ms ?? 0),
      volume_pct: Number(m.volume_pct ?? 50),
      muted: Boolean(m.muted),
    }),
  );
}

export function peerAddress(host: string, port: string) {
  const raw = host.trim().replace(/^\[([^\]]+)\]$/, "$1");
  if (!raw || !/^\d{1,5}$/.test(port) || Number(port) < 1 || Number(port) > 65535) return null;
  if (!/^[a-fA-F0-9.:]+$/.test(raw)) return null;
  if (raw.includes(":")) {
    try {
      const ip = new URL("http://[" + raw + "]/");
      return ip.hostname + ":" + Number(port);
    } catch {
      return null;
    }
  }
  const octets = raw.split(".");
  if (octets.length !== 4 || octets.some((s) => !/^(0|[1-9]\d{0,2})$/.test(s) || Number(s) > 255)) return null;
  return raw + ":" + Number(port);
}

export interface PendingFile {
  device_id: string;
  transfer_id: string;
  filename: string;
  total_bytes: number;
}

export function pendingFiles(raw: unknown): PendingFile[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter(
    (f): f is PendingFile =>
      f &&
      typeof f.device_id === "string" &&
      typeof f.transfer_id === "string" &&
      /^\d{1,20}$/.test(f.transfer_id) &&
      BigInt(f.transfer_id) <= 0xffffffffffffffffn &&
      typeof f.filename === "string" &&
      Number.isSafeInteger(f.total_bytes) &&
      f.total_bytes >= 0,
  );
}

export interface ReceivedShare {
  id: string;
  device_id: string;
  content: string;
  is_url: boolean;
}

export function receivedShares(raw: unknown): ReceivedShare[] {
  if (!Array.isArray(raw)) return [];
  return raw.filter(
    (s): s is ReceivedShare =>
      s &&
      typeof s.id === "string" &&
      typeof s.device_id === "string" &&
      typeof s.is_url === "boolean" &&
      typeof s.content === "string",
  );
}
