import type {
  PairedPeerDeviceDto,
  ClipboardHistoryItemDto,
  PeerMediaStateDto,
  SyncedNotificationDto,
} from "@prismlink/ui";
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
  thumbnail_bytes?: string | number[];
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
const BASE64_PATTERN = /^[A-Za-z0-9+/]+={0,2}$/;

export function bytesToSafeDataUrl(bytes?: string | number[], mime?: string): string | null {
  const safeMime = mime && ALLOWED_THUMBNAIL_MIMES.has(mime.toLowerCase()) ? mime.toLowerCase() : null;
  if (!safeMime) {
    return null;
  }
  if (typeof bytes === "string") {
    const trimmed = bytes.trim();
    if (trimmed.length === 0 || trimmed.length > 88_000 || trimmed.length % 4 !== 0) {
      return null;
    }
    if (!BASE64_PATTERN.test(trimmed)) {
      return null;
    }
    return `data:${safeMime};base64,${trimmed}`;
  }
  if (!Array.isArray(bytes) || bytes.length === 0 || bytes.length > 65_536) {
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
  return (
    raw as (Partial<PeerMediaStateDto> & {
      cover_thumbnail?: string | number[];
      cover_mime?: string;
    })[]
  ).map(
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

export type JoinTarget = {
  mode: "pair" | "reconnect" | "pair-again";
  id: string;
  name: string;
  host: string;
  port: string;
  pin?: string;
  expectedId?: string;
};

type PeerEndpoint = Pick<
  PairedPeerDeviceDto,
  "device_id" | "display_name" | "addresses" | "tcp_port" | "trust_source" | "revoked"
>;

function peerPort(peer: PeerEndpoint) {
  // A migrated v0.2.x record contains the streaming Host port, never the
  // current collaboration listener. Keep discovered custom peer ports.
  return String(peer.trust_source === "migrated_v02_known_host" ? 48990 : peer.tcp_port || 48990);
}

export function joinTarget(peer: PeerEndpoint, pairAgain = false): JoinTarget {
  const port = peerPort(peer);
  return {
    mode:
      pairAgain || peer.revoked || peer.trust_source === "migrated_v02_known_host" ? "pair-again" : "reconnect",
    id: peer.device_id,
    name: peer.display_name || peer.device_id,
    host: peer.addresses?.find((a) => !!peerAddress(a, port)) ?? "",
    port,
  };
}

// An IP is only a prefill hint. When a saved address uniquely matches, bind
// the connection (and any fresh PIN) to that exact TLS device identity.
export function knownPeerAt(addr: string | null, peers: PeerEndpoint[]) {
  if (!addr) return undefined;
  const matching = peers.filter((p) => p.addresses?.some((a) => peerAddress(a, peerPort(p)) === addr));
  return matching.length === 1 ? matching[0] : undefined;
}

// Only the Add device flow may discard an inferred address match after
// explicit verification. A row opened from an existing peer stays pinned.
export function pairingTarget(
  initial: JoinTarget,
  matched: JoinTarget | undefined,
  confirmedNew: boolean,
): JoinTarget {
  if (initial.id || initial.mode !== "pair") return initial;
  return confirmedNew ? initial : (matched ?? initial);
}

export function inviteIsCurrent(
  generation: string,
  status: { collaboration_enabled: boolean; pairing_generation?: string | null },
) {
  return !!generation && status.collaboration_enabled && status.pairing_generation === generation;
}

export function pairingRequest(target: JoinTarget, host: string, port: string, pin: string) {
  const tcpAddr = peerAddress(host, port);
  if (!tcpAddr || (target.mode !== "pair" && !target.id)) return null;
  const needsPin = target.mode !== "reconnect";
  if (needsPin && !/^\d{6}$/.test(pin)) return null;
  return { tcpAddr, expectedDeviceId: target.id || undefined, pairingPin: needsPin ? pin : undefined };
}

export function collaborationFailure(error: unknown, zh: boolean) {
  const raw = String(error).toLowerCase();
  const message = (cn: string, en: string, pairAgain = false) => ({ message: zh ? cn : en, pairAgain });
  if (
    /\[err_protocol_upgrade_required\]|plaintext pin|upgrade both devices|skipped pake|older.*daemon|旧版协同|unknown variant|unknown command/.test(
      raw,
    )
  )
    return message(
      "配对协议已升级。请将两端 PrismLink 更新至最新版本并重启后台后重新配对。",
      "Pairing protocol upgraded. Update PrismLink on both devices, restart the daemon, and pair again.",
    );
  if (/\[err_rate_limited\]|rate[ _-]?limit|too many attempts/.test(raw))
    return message(
      "尝试次数过多。稍后在对方协同页生成新码再试。",
      "Too many attempts. Wait, then generate a fresh PIN in Collaboration on the other device.",
    );
  if (
    /\[err_identity_mismatch\]|certificate|different device|pinned|peer nodeid mismatch|device.?id mismatch|peer.?id mismatch|identity does not match/.test(
      raw,
    )
  )
    return message(
      "设备身份校验失败。请停止连接，核对对方的设备 ID 和地址。",
      "Device verification failed. Stop and verify the peer’s device ID and address.",
    );
  if (
    /\[err_pake_pin_invalid\]|pake verification failed|pake confirmation|wrong or expired pin|wrong pin|pin[ _-]?(invalid|required|expired)|invalid pin|invalid or (missing|expired) pin|requires pin|pin verification|revoked|unpaired|not trusted|pin pairing/.test(
      raw,
    )
  )
    return message(
      "协同验证未通过，请在对方协同页生成新协同码并在 60 秒内重试。若仍失败，请检查两端版本。",
      "Pairing verification failed. Generate a fresh 6-digit Sync code on the other device and enter it within 60 seconds.",
      true,
    );
  if (/paused|collaboration (is )?disabled|协同已暂停/.test(raw))
    return message(
      "协同已暂停。请确认两端的「启用协同」均已打开。",
      "Collaboration is paused. Enable it on both devices.",
    );
  if (/protected credential|local regular file/.test(raw))
    return message(
      "请选择普通文件。凭据和配置文件受保护，不能分享。",
      "Choose a regular file. Credential and configuration files cannot be shared.",
    );
  if (/daemon|ipc (connection|socket|timeout)|协同后台/.test(raw))
    return message(
      "无法连接本机协同后台。请重试连接，若仍失败请检查后台是否运行以及 TCP 48990 是否已被占用。",
      "Cannot reach the local collaboration service. Retry and check that the daemon is running and TCP port 48990 is available.",
    );
  if (/alpn|tls dial failed|handshake failed|unexpected eof|early eof/.test(raw))
    return message(
      "协同握手失败。请确认对端版本兼容，并使用协同 TCP 端口（默认 48990）。",
      "Handshake failed. Check version compatibility and the collaboration TCP port (default 48990).",
    );
  if (/not connected|offline|unreachable|refused|connection reset|no route|broken pipe|disconnected/.test(raw))
    return message(
      "设备离线或网络不通。请在对方启用协同，核对 IP 和 TCP 端口（默认 48990），再重新连接。",
      "Peer unreachable. Enable collaboration there, check its IP and TCP port (default 48990), then reconnect.",
    );
  if (/timeout|timed out|expired|已过期/.test(raw))
    return message(
      "请求超时或已过期。请检查网络和对方确认状态，刷新后再试。",
      "Request timed out or expired. Check the network and any pending confirmation before retrying.",
    );
  if (/file.*(large|limit)|size limit|duplicate/.test(raw))
    return message(
      "请检查接收方的文件大小上限和同名文件处理设置。",
      "Check the recipient’s file size limit and duplicate filename policy.",
    );
  if (/declin|reject|cancel/.test(raw))
    return message(
      "对方拒绝或已取消请求。请确认对方愿意接收后再试。",
      "Request declined or cancelled. Check with the recipient before retrying.",
    );
  if (/denied|disabled|not allowed|not permitted|blocked|permission|forbidden|acl/.test(raw))
    return message(
      "权限不足。请在两端「设备与权限」核对本机发送、对方接收和统一禁止设置。",
      "Check both devices’ permissions for this action, including outgoing, incoming and global blocks.",
    );
  if (/clipboard|notallowederror/.test(raw))
    return message(
      "剪贴板不可用。请确认本机允许剪贴板访问，并检查双方的同步方向。",
      "Check local clipboard access and the sync direction on both devices.",
    );
  if (/unsupported|not supported|not implemented|unavailable/.test(raw))
    return message(
      "此功能暂不可用。请检查两端版本及系统授权。",
      "This feature is unavailable. Check both app versions and system permissions.",
    );
  return message(
    "未收到有效确认。请刷新设备列表，确认双方协同在线和对应权限后再试。",
    "No valid confirmation. Refresh the device list and check both devices’ collaboration status and permissions.",
  );
}
