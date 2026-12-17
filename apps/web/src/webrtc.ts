export interface WebRtcConnectConfig {
  pin?: string;
  unattendedPassword?: string;
  clientName?: string;
  codec: "h264" | "av1";
  bitrateKbps: number;
}

export interface HostDisplaySummary {
  display_id: number;
  name: string;
  width: number;
  height: number;
  refresh_mhz: number;
  primary: boolean;
}

export interface HostStatusInfo {
  host_name: string;
  platform_os: string;
  codecs: string[];
  pin_required: boolean;
  is_https?: boolean;
  unattended_password_accepted?: boolean;
  unattended_password_over_https_only?: boolean;
  require_session_approval?: boolean;
  privacy_supported?: boolean;
  gamepad_supported?: boolean;
  displays?: HostDisplaySummary[];
  active_peers?: number;
}

export interface TelemetryStats {
  rttMs: number;
  fps: number;
  bitrateMbps: number;
  packetsLost: number;
  codecLabel: string;
}

export interface WebFileBrowserEntry {
  name: string;
  rel_path: string;
  is_dir: boolean;
  size_bytes: number;
  modified_unix_secs: number;
}

export interface WebFileBrowserResponse {
  requestId: number;
  ok: boolean;
  currentPath: string;
  rootLabel: string;
  error?: string;
  entries: WebFileBrowserEntry[];
}

export interface WebFileTransferUpdate {
  transferId: number;
  filename: string;
  direction?: "upload" | "download";
  bytesTransferred: number;
  totalBytes: number;
  status: "queued" | "active" | "completed" | "failed" | "cancelled";
  sha256Verified?: boolean;
  detail?: string;
}

export interface WebSessionPermissions {
  view_only: boolean;
  allow_keyboard_mouse: boolean;
  allow_clipboard: boolean;
  allow_file_transfer: boolean;
  allow_gamepad: boolean;
  allow_remote_power: boolean;
}

export interface WebControlState {
  controller_session_id: string;
  controller_name: string;
  your_role: "controller" | "observer";
  connected_clients: number;
  observer_count: number;
  handoff_available: boolean;
  pending_handoff_request_id: number;
  pending_requester_name: string;
}

export interface WebHandoffRequest {
  request_id: number;
  requester_session_id: string;
  requester_name: string;
  reason: string;
  timeout_secs: number;
}

export interface WebHandoffResult {
  request_id: number;
  approved: boolean;
  new_controller_session_id: string;
  new_controller_name: string;
  reason: string;
}

export interface WebChatMessage {
  id: string;
  sender: string;
  fromHost: boolean;
  text: string;
  timestampUnix: number;
}

export interface WebAnnotationEvent {
  stroke_id: number;
  action: "stroke" | "laser" | "undo" | "clear";
  display_id: number;
  color_argb: number;
  stroke_width: number;
  points: Array<[number, number]>;
  from_host?: boolean;
}

export interface WebGamepadWireState {
  slot: number;
  buttons: number;
  lx: number;
  ly: number;
  rx: number;
  ry: number;
  lt: number;
  rt: number;
}

export interface WebRtcCallbacks {
  onRemoteStream: (stream: MediaStream) => void;
  onStateChange: (state: RTCPeerConnectionState) => void;
  onRemoteClipboardText: (text: string) => void;
  onRemoteClipboardImage?: (pngBytes: Uint8Array) => void;
  onTelemetry: (stats: TelemetryStats) => void;
  onCameraStatus?: (active: boolean, detail?: string) => void;
  onFileTransferUpdate?: (update: WebFileTransferUpdate) => void;
  onFileBrowserResponse?: (resp: WebFileBrowserResponse) => void;
  onPermissionsUpdate?: (perms: WebSessionPermissions) => void;
  onDisplays?: (displays: HostDisplaySummary[]) => void;
  onDisplaySwitched?: (displayId: number) => void;
  onPrivacyModeStatus?: (status: {
    blackScreen: boolean;
    lockPhysicalInput: boolean;
    supported: boolean;
    detail: string;
  }) => void;
  onRemotePowerResult?: (res: { accepted: boolean; message: string }) => void;
  onControlState?: (state: WebControlState) => void;
  onHandoffRequest?: (req: WebHandoffRequest) => void;
  onHandoffResult?: (res: WebHandoffResult) => void;
  onChatMessage?: (msg: WebChatMessage) => void;
  onAnnotationEvent?: (ev: WebAnnotationEvent) => void;
}

const FILE_CHUNK_BYTES = 24 * 1024; // Guardrail #2: strictly 24 KB chunks

export function uint8ToBase64(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

export function base64ToUint8(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) {
    out[i] = bin.charCodeAt(i);
  }
  return out;
}

/** Map a W3C standard Gamepad snapshot to PrismLink wire gamepad bitmask & axes. */
export function mapBrowserGamepadToWire(
  pad: {
    buttons: ReadonlyArray<{ pressed: boolean; value: number }>;
    axes: ReadonlyArray<number>;
  },
  slot = 0,
): WebGamepadWireState {
  const b = (i: number) => Boolean(pad.buttons[i]?.pressed);
  let buttons = 0;
  if (b(0)) buttons |= 1 << 0; // A
  if (b(1)) buttons |= 1 << 1; // B
  if (b(2)) buttons |= 1 << 2; // X
  if (b(3)) buttons |= 1 << 3; // Y
  if (b(8)) buttons |= 1 << 4; // Back/Select
  if (b(16)) buttons |= 1 << 5; // Guide
  if (b(9)) buttons |= 1 << 6; // Start
  if (b(10)) buttons |= 1 << 7; // L3
  if (b(11)) buttons |= 1 << 8; // R3
  if (b(4)) buttons |= 1 << 9; // LB
  if (b(5)) buttons |= 1 << 10; // RB
  if (b(12)) buttons |= 1 << 11; // D-Up
  if (b(13)) buttons |= 1 << 12; // D-Down
  if (b(14)) buttons |= 1 << 13; // D-Left
  if (b(15)) buttons |= 1 << 14; // D-Right

  const axis = (i: number) => {
    const raw = pad.axes[i] ?? 0;
    if (Math.abs(raw) < 0.08) return 0;
    return Math.max(-32767, Math.min(32767, Math.round(raw * 32767)));
  };
  const trig = (i: number) => {
    const v = Math.max(0, Math.min(1, pad.buttons[i]?.value ?? 0));
    return Math.round(v * 65535);
  };
  return {
    slot: Math.max(0, Math.min(3, slot)),
    buttons,
    lx: axis(0),
    ly: axis(1),
    rx: axis(2),
    ry: axis(3),
    lt: trig(6),
    rt: trig(7),
  };
}

const SHA256_K = new Uint32Array([
  0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
  0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
  0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
  0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
  0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
  0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
  0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
  0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
]);

/** Browser-safe memory ceiling for in-memory WebRTC file downloads (512 MiB). */
const MAX_WEB_DOWNLOAD_BYTES = 512 * 1024 * 1024;

/** Streaming FIPS 180-4 SHA-256 hasher (constant ~320B working memory, zero full-file copies). */
export class IncrementalSha256 {
  private readonly h = new Uint32Array([
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
    0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
  ]);
  private readonly block = new Uint8Array(64);
  private readonly blockView = new DataView(this.block.buffer);
  private readonly w = new Uint32Array(64);
  private blockLen = 0;
  private totalBytes = 0;

  private compress(): void {
    const { w, h, blockView } = this;
    for (let i = 0; i < 16; i++) w[i] = blockView.getUint32(i * 4, false);
    for (let i = 16; i < 64; i++) {
      const s0 = ((w[i - 15] >>> 7) | (w[i - 15] << 25)) ^ ((w[i - 15] >>> 18) | (w[i - 15] << 14)) ^ (w[i - 15] >>> 3);
      const s1 = ((w[i - 2] >>> 17) | (w[i - 2] << 15)) ^ ((w[i - 2] >>> 19) | (w[i - 2] << 13)) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let a = h[0], b = h[1], c = h[2], d = h[3], e = h[4], f = h[5], g = h[6], hh = h[7];
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (hh + S1 + ch + SHA256_K[i] + w[i]) >>> 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      hh = g; g = f; f = e; e = (d + t1) >>> 0;
      d = c; c = b; b = a; a = (t1 + t2) >>> 0;
    }
    h[0] = (h[0] + a) >>> 0; h[1] = (h[1] + b) >>> 0; h[2] = (h[2] + c) >>> 0; h[3] = (h[3] + d) >>> 0;
    h[4] = (h[4] + e) >>> 0; h[5] = (h[5] + f) >>> 0; h[6] = (h[6] + g) >>> 0; h[7] = (h[7] + hh) >>> 0;
  }

  update(data: Uint8Array): void {
    let offset = 0;
    this.totalBytes += data.length;
    if (this.blockLen > 0) {
      const take = Math.min(64 - this.blockLen, data.length);
      this.block.set(data.subarray(0, take), this.blockLen);
      this.blockLen += take;
      offset += take;
      if (this.blockLen === 64) {
        this.compress();
        this.blockLen = 0;
      }
    }
    while (offset + 64 <= data.length) {
      this.block.set(data.subarray(offset, offset + 64), 0);
      this.compress();
      offset += 64;
    }
    if (offset < data.length) {
      this.block.set(data.subarray(offset), 0);
      this.blockLen = data.length - offset;
    }
  }

  digestHex(): string {
    const bitLen = this.totalBytes * 8;
    this.block[this.blockLen++] = 0x80;
    if (this.blockLen > 56) {
      this.block.fill(0, this.blockLen, 64);
      this.compress();
      this.blockLen = 0;
    }
    this.block.fill(0, this.blockLen, 56);
    this.blockView.setUint32(56, Math.floor(bitLen / 0x100000000), false);
    this.blockView.setUint32(60, bitLen >>> 0, false);
    this.compress();
    return Array.from(this.h)
      .map((x) => x.toString(16).padStart(8, "0"))
      .join("");
  }
}

/** Pure-JS FIPS 180-4 SHA-256 fallback for non-HTTPS LAN origins where `crypto.subtle` is absent. */
export function sha256FallbackHex(data: Uint8Array): string {
  const hasher = new IncrementalSha256();
  hasher.update(data);
  return hasher.digestHex();
}

async function computeSha256Hex(buf: ArrayBuffer): Promise<string> {
  if (typeof crypto !== "undefined" && crypto.subtle) {
    const hash = await crypto.subtle.digest("SHA-256", buf);
    return Array.from(new Uint8Array(hash))
      .map((b) => b.toString(16).padStart(2, "0"))
      .join("");
  }
  return sha256FallbackHex(new Uint8Array(buf));
}

/** Generate compact 160×120 animated SMPTE color-bar I420 frame for synthetic camera verification. */
function makeSyntheticI420(width: number, height: number, frameIdx: number): Uint8Array {
  const yLen = width * height;
  const uvLen = (width / 2) * (height / 2);
  const out = new Uint8Array(yLen + uvLen * 2);
  const bars: Array<[number, number, number]> = [
    [235, 128, 128],
    [210, 16, 146],
    [170, 166, 16],
    [145, 54, 34],
    [106, 202, 222],
    [81, 90, 240],
    [41, 240, 110],
    [16, 128, 128],
  ];
  for (let row = 0; row < height; row++) {
    for (let col = 0; col < width; col++) {
      const idx = Math.min(7, Math.floor((col * 8) / width));
      out[row * width + col] = bars[idx][0];
    }
  }
  const cw = width / 2;
  const ch = height / 2;
  for (let row = 0; row < ch; row++) {
    for (let col = 0; col < cw; col++) {
      const idx = Math.min(7, Math.floor((col * 8) / cw));
      out[yLen + row * cw + col] = bars[idx][1];
      out[yLen + uvLen + row * cw + col] = bars[idx][2];
    }
  }
  // Animated moving block
  const bx = (frameIdx * 6) % Math.max(2, width - 20);
  const by = Math.floor(height / 2) - 8;
  for (let r = by; r < by + 16 && r < height; r++) {
    for (let c = bx; c < bx + 16 && c < width; c++) {
      out[r * width + c] = 235;
    }
  }
  return out;
}

export class PrismLinkWebRtcSession {
  private pc: RTCPeerConnection | null = null;
  private controlDc: RTCDataChannel | null = null;
  private fastInputDc: RTCDataChannel | null = null;
  private pendingMouseDx = 0;
  private pendingMouseDy = 0;
  private mouseFlushRaf: number | null = null;
  private micStream: MediaStream | null = null;
  private micSender: RTCRtpSender | null = null;
  private camStream: MediaStream | null = null;
  private camTimer: number | null = null;
  private camFrameIdx = 0;
  private statsTimer: number | null = null;
  private prevBytes = 0;
  private prevTs = 0;
  private connectGen = 0;
  private nextTransferId = 1;
  private nextBrowserReqId = 1;
  private cancelledTransfers = new Set<number>();
  private acceptResolvers = new Map<
    number,
    (res: { accepted: boolean; reason?: string; acceptedResumeOffset?: number }) => void
  >();
  private completeResolvers = new Map<number, (res: { ok: boolean; detail?: string; savedPath?: string }) => void>();
  private browserResolvers = new Map<number, (res: WebFileBrowserResponse) => void>();
  private activeDownloads = new Map<
    number,
    {
      filename: string;
      totalBytes: number;
      expectedShaHex: string;
      chunks: Uint8Array[];
      received: number;
      hasher: IncrementalSha256;
    }
  >();

  constructor(private readonly callbacks: WebRtcCallbacks) {}

  static async fetchStatus(): Promise<HostStatusInfo | null> {
    try {
      const resp = await fetch("/api/status", { cache: "no-store" });
      if (!resp.ok) return null;
      return (await resp.json()) as HostStatusInfo;
    } catch {
      return null;
    }
  }

  async connect(cfg: WebRtcConnectConfig): Promise<void> {
    this.disconnect();
    const gen = ++this.connectGen;
    const isStale = () => gen !== this.connectGen;

    const pc = new RTCPeerConnection({
      iceServers: [],
      bundlePolicy: "max-bundle",
    });
    this.pc = pc;

    // Always merge video + audio tracks into one unified MediaStream: `str0m` assigns distinct
    // `a=msid` streams per m-line, so setting `video.srcObject = ev.streams[0]` on the audio track
    // would overwrite and evict the video track!
    const remoteStream = new MediaStream();
    let attachedRemoteStream = false;
    pc.ontrack = (ev) => {
      if (isStale()) return;
      // Minimize browser jitter buffer / playout delay for interactive FPS control.
      const rx = ev.receiver as RTCRtpReceiver & {
        jitterBufferTarget?: number | null;
        playoutDelayHint?: number;
      };
      try {
        if ("jitterBufferTarget" in rx) rx.jitterBufferTarget = 0;
        if ("playoutDelayHint" in rx) rx.playoutDelayHint = 0;
      } catch {
        // ignore unsupported browser receiver hint
      }
      if (!remoteStream.getTracks().some((t) => t.id === ev.track.id)) {
        remoteStream.addTrack(ev.track);
      }
      if (!attachedRemoteStream) {
        attachedRemoteStream = true;
        this.callbacks.onRemoteStream(remoteStream);
      }
    };

    pc.onconnectionstatechange = () => {
      if (isStale()) return;
      this.callbacks.onStateChange(pc.connectionState);
    };

    const videoTransceiver = pc.addTransceiver("video", { direction: "recvonly" });
    pc.addTransceiver("audio", { direction: "sendrecv" });

    if (
      typeof RTCRtpReceiver !== "undefined" &&
      typeof RTCRtpReceiver.getCapabilities === "function" &&
      typeof videoTransceiver.setCodecPreferences === "function"
    ) {
      const caps = RTCRtpReceiver.getCapabilities("video");
      if (caps?.codecs) {
        const wantMime = cfg.codec === "av1" ? "video/AV1" : "video/H264";
        const preferred = caps.codecs.filter(
          (c) => c.mimeType.toLowerCase() === wantMime.toLowerCase(),
        );
        const others = caps.codecs.filter(
          (c) => c.mimeType.toLowerCase() !== wantMime.toLowerCase(),
        );
        if (preferred.length > 0) {
          try {
            videoTransceiver.setCodecPreferences([...preferred, ...others]);
          } catch {
            // ignore
          }
        }
      }
    }

    const dc = pc.createDataChannel("prismlink-control", {
      ordered: true,
    });
    this.controlDc = dc;
    // Secondary unordered/unreliable DataChannel for high-frequency mouse movement & scroll
    // so pointer events never suffer SCTP head-of-line blocking behind file chunks or clipboard.
    this.fastInputDc = pc.createDataChannel("prismlink-input-fast", {
      ordered: false,
      maxRetransmits: 0,
    });
    dc.onmessage = (ev) => {
      if (isStale() || typeof ev.data !== "string") return;
      try {
        const msg = JSON.parse(ev.data) as Record<string, unknown>;
        const kind = msg.type;
        if (kind === "clipboard" && typeof msg.text === "string") {
          this.callbacks.onRemoteClipboardText(msg.text);
        } else if (kind === "clipboard_image" && typeof msg.data_b64 === "string") {
          try {
            const bytes = base64ToUint8(msg.data_b64);
            if (bytes.length >= 8) {
              this.callbacks.onRemoteClipboardImage?.(bytes);
            }
          } catch {
            // ignore corrupt base64 image
          }
        } else if (kind === "permissions_update" && msg.permissions && typeof msg.permissions === "object") {
          const p = msg.permissions as Record<string, unknown>;
          this.callbacks.onPermissionsUpdate?.({
            view_only: Boolean(p.view_only),
            allow_keyboard_mouse: p.allow_keyboard_mouse !== false,
            allow_clipboard: p.allow_clipboard !== false,
            allow_file_transfer: p.allow_file_transfer !== false,
            allow_gamepad: p.allow_gamepad !== false,
            allow_remote_power: Boolean(p.allow_remote_power),
          });
          if (Array.isArray(msg.displays)) {
            this.callbacks.onDisplays?.(msg.displays as HostDisplaySummary[]);
          }
        } else if (kind === "display_switched") {
          this.callbacks.onDisplaySwitched?.(Number(msg.display_id ?? 0));
        } else if (kind === "privacy_mode_status") {
          this.callbacks.onPrivacyModeStatus?.({
            blackScreen: Boolean(msg.black_screen),
            lockPhysicalInput: Boolean(msg.lock_physical_input),
            supported: Boolean(msg.supported),
            detail: typeof msg.detail === "string" ? msg.detail : "",
          });
        } else if (kind === "remote_power_result") {
          this.callbacks.onRemotePowerResult?.({
            accepted: Boolean(msg.accepted),
            message: typeof msg.message === "string" ? msg.message : "",
          });
        } else if (kind === "control_state") {
          this.callbacks.onControlState?.({
            controller_session_id: String(msg.controller_session_id ?? "0"),
            controller_name: typeof msg.controller_name === "string" ? msg.controller_name : "",
            your_role: msg.your_role === "controller" ? "controller" : "observer",
            connected_clients: Number(msg.connected_clients ?? 1),
            observer_count: Number(msg.observer_count ?? 0),
            handoff_available: Boolean(msg.handoff_available),
            pending_handoff_request_id: Number(msg.pending_handoff_request_id ?? 0),
            pending_requester_name:
              typeof msg.pending_requester_name === "string" ? msg.pending_requester_name : "",
          });
        } else if (kind === "handoff_request") {
          this.callbacks.onHandoffRequest?.({
            request_id: Number(msg.request_id ?? 0),
            requester_session_id: String(msg.requester_session_id ?? "0"),
            requester_name: typeof msg.requester_name === "string" ? msg.requester_name : "",
            reason: typeof msg.reason === "string" ? msg.reason : "",
            timeout_secs: Number(msg.timeout_secs ?? 25),
          });
        } else if (kind === "handoff_result") {
          this.callbacks.onHandoffResult?.({
            request_id: Number(msg.request_id ?? 0),
            approved: Boolean(msg.approved),
            new_controller_session_id: String(msg.new_controller_session_id ?? "0"),
            new_controller_name:
              typeof msg.new_controller_name === "string" ? msg.new_controller_name : "",
            reason: typeof msg.reason === "string" ? msg.reason : "",
          });
        } else if (kind === "chat" && typeof msg.text === "string") {
          const ts = Number(msg.timestamp_unix ?? Math.floor(Date.now() / 1000));
          this.callbacks.onChatMessage?.({
            id: String(msg.message_id ?? `${ts}-${Math.random().toString(36).slice(2, 8)}`),
            sender: typeof msg.sender === "string" ? msg.sender : msg.from_host ? "Host" : "Peer",
            fromHost: Boolean(msg.from_host),
            text: msg.text,
            timestampUnix: ts,
          });
        } else if (kind === "annotation") {
          const action =
            msg.action === "laser" || msg.action === "undo" || msg.action === "clear"
              ? msg.action
              : "stroke";
          const rawPts = Array.isArray(msg.points) ? msg.points : [];
          const points: Array<[number, number]> = [];
          for (const pt of rawPts) {
            if (Array.isArray(pt) && pt.length >= 2) {
              points.push([Number(pt[0]), Number(pt[1])]);
            }
          }
          this.callbacks.onAnnotationEvent?.({
            stroke_id: Number(msg.stroke_id ?? 0),
            action,
            display_id: Number(msg.display_id ?? 0),
            color_argb: Number(msg.color_argb ?? 0xffff3b30),
            stroke_width: Number(msg.stroke_width ?? 3),
            points,
            from_host: Boolean(msg.from_host),
          });
        } else if (kind === "camera_status") {
          this.callbacks.onCameraStatus?.(
            Boolean(msg.active),
            typeof msg.error === "string" ? msg.error : undefined,
          );
        } else if (kind === "file_accept") {
          const tid = Number(msg.transfer_id ?? 0);
          const resolver = this.acceptResolvers.get(tid);
          if (resolver) {
            this.acceptResolvers.delete(tid);
            resolver({
              accepted: Boolean(msg.accepted),
              reason: typeof msg.reason === "string" ? msg.reason : undefined,
              acceptedResumeOffset:
                typeof msg.accepted_resume_offset === "number" ? msg.accepted_resume_offset : 0,
            });
          }
        } else if (kind === "file_complete") {
          const tid = Number(msg.transfer_id ?? 0);
          const resolver = this.completeResolvers.get(tid);
          if (resolver) {
            this.completeResolvers.delete(tid);
            resolver({
              ok: Boolean(msg.ok),
              detail: typeof msg.detail === "string" ? msg.detail : undefined,
              savedPath: typeof msg.saved_path === "string" ? msg.saved_path : undefined,
            });
          }
        } else if (kind === "file_browser_response") {
          const reqId = Number(msg.request_id ?? 0);
          const resp: WebFileBrowserResponse = {
            requestId: reqId,
            ok: Boolean(msg.ok),
            currentPath: typeof msg.current_path === "string" ? msg.current_path : "",
            rootLabel: typeof msg.root_label === "string" ? msg.root_label : "Host",
            error: typeof msg.error === "string" ? msg.error : undefined,
            entries: Array.isArray(msg.entries) ? (msg.entries as WebFileBrowserEntry[]) : [],
          };
          const resolver = this.browserResolvers.get(reqId);
          if (resolver) {
            this.browserResolvers.delete(reqId);
            resolver(resp);
          }
          this.callbacks.onFileBrowserResponse?.(resp);
        } else if (kind === "file_download_start") {
          const reqId = Number(msg.request_id ?? 0);
          const filename = typeof msg.filename === "string" ? msg.filename : "download.bin";
          const totalBytes = Number(msg.total_bytes ?? 0);
          const expectedShaHex = typeof msg.sha256_hex === "string" ? msg.sha256_hex : "";
          if (totalBytes > MAX_WEB_DOWNLOAD_BYTES) {
            this.sendControl({ type: "file_download_cancel", request_id: reqId });
            this.callbacks.onFileTransferUpdate?.({
              transferId: 100_000 + reqId,
              filename,
              direction: "download",
              bytesTransferred: 0,
              totalBytes,
              status: "failed",
              detail: "File exceeds browser 512 MiB download limit; use native desktop client",
            });
            return;
          }
          this.activeDownloads.set(reqId, {
            filename,
            totalBytes,
            expectedShaHex,
            chunks: [],
            received: 0,
            hasher: new IncrementalSha256(),
          });
          this.callbacks.onFileTransferUpdate?.({
            transferId: 100_000 + reqId,
            filename,
            direction: "download",
            bytesTransferred: 0,
            totalBytes,
            status: "active",
            detail: "Downloading from Host…",
          });
        } else if (kind === "file_download_chunk") {
          const reqId = Number(msg.request_id ?? 0);
          const dl = this.activeDownloads.get(reqId);
          if (dl && typeof msg.data_b64 === "string") {
            const bytes = base64ToUint8(msg.data_b64);
            if (dl.received + bytes.length > MAX_WEB_DOWNLOAD_BYTES) {
              this.activeDownloads.delete(reqId);
              this.sendControl({ type: "file_download_cancel", request_id: reqId });
              this.callbacks.onFileTransferUpdate?.({
                transferId: 100_000 + reqId,
                filename: dl.filename,
                direction: "download",
                bytesTransferred: dl.received,
                totalBytes: dl.totalBytes,
                status: "failed",
                detail: "Download exceeded browser 512 MiB safety limit",
              });
              return;
            }
            dl.chunks.push(bytes);
            dl.hasher.update(bytes);
            dl.received += bytes.length;
            const isLast = Boolean(msg.is_last);
            this.callbacks.onFileTransferUpdate?.({
              transferId: 100_000 + reqId,
              filename: dl.filename,
              direction: "download",
              bytesTransferred: dl.received,
              totalBytes: dl.totalBytes,
              status: "active",
            });
            if (isLast) {
              this.activeDownloads.delete(reqId);
              const actualHex = dl.hasher.digestHex();
              const hasExpectedHash = Boolean(
                dl.expectedShaHex && /^[0-9a-f]{64}$/i.test(dl.expectedShaHex),
              );
              const ok =
                !hasExpectedHash ||
                actualHex.toLowerCase() === dl.expectedShaHex.toLowerCase();
              if (ok) {
                const blob = new Blob(dl.chunks as BlobPart[]);
                dl.chunks.length = 0;
                const url = URL.createObjectURL(blob);
                const a = document.createElement("a");
                a.href = url;
                a.download = dl.filename;
                document.body.appendChild(a);
                a.click();
                a.remove();
                window.setTimeout(() => URL.revokeObjectURL(url), 5000);
                this.callbacks.onFileTransferUpdate?.({
                  transferId: 100_000 + reqId,
                  filename: dl.filename,
                  direction: "download",
                  bytesTransferred: dl.totalBytes,
                  totalBytes: dl.totalBytes,
                  status: "completed",
                  sha256Verified: hasExpectedHash,
                  detail: hasExpectedHash
                    ? "SHA-256 Verified · Downloaded"
                    : "Downloaded (no server digest)",
                });
              } else {
                dl.chunks.length = 0;
                this.callbacks.onFileTransferUpdate?.({
                  transferId: 100_000 + reqId,
                  filename: dl.filename,
                  direction: "download",
                  bytesTransferred: dl.received,
                  totalBytes: dl.totalBytes,
                  status: "failed",
                  detail: "SHA-256 mismatch on download",
                });
              }
            }
          }
        }
      } catch {
        // Ignore malformed control messages
      }
    };

    const offer = await pc.createOffer();
    if (isStale()) {
      pc.close();
      return;
    }
    await pc.setLocalDescription(offer);
    if (isStale()) {
      pc.close();
      return;
    }
    await this.waitForIceGathering(pc, 1200);
    if (isStale()) {
      pc.close();
      return;
    }

    const localSdp = pc.localDescription?.sdp ?? offer.sdp ?? "";
    const resp = await fetch("/api/webrtc/offer", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        pin: (cfg.pin ?? "").trim(),
        unattended_password: cfg.unattendedPassword || undefined,
        client_name: cfg.clientName || "PrismLink-Web",
        sdp: localSdp,
        preferred_codec: cfg.codec,
        max_bitrate_kbps: cfg.bitrateKbps,
      }),
    });
    if (isStale()) {
      pc.close();
      return;
    }

    const cleanupCurrent = () => {
      if (!isStale()) {
        this.disconnect();
      } else {
        pc.close();
      }
    };

    if (resp.status === 429) {
      cleanupCurrent();
      throw new Error("Too many invalid authentication attempts (429). Wait 60 seconds and try again.");
    }
    if (resp.status === 403) {
      const body = await resp.text().catch(() => "");
      cleanupCurrent();
      if (body.includes("approval_denied")) {
        throw new Error(`approval_denied: ${body}`);
      }
      throw new Error("Access denied (403).");
    }
    if (resp.status === 401) {
      cleanupCurrent();
      throw new Error(
        cfg.unattendedPassword
          ? "Invalid unattended password (401)."
          : "Invalid or expired 6-digit PIN (401).",
      );
    }
    if (!resp.ok) {
      const body = await resp.text();
      cleanupCurrent();
      throw new Error(`Signaling failed (${resp.status}): ${body || resp.statusText}`);
    }

    const answerPayload = (await resp.json()) as { sdp: string; codec?: string };
    if (isStale()) {
      pc.close();
      return;
    }
    await pc.setRemoteDescription({ type: "answer", sdp: answerPayload.sdp });
    if (isStale()) {
      pc.close();
      return;
    }

    this.prevBytes = 0;
    this.prevTs = performance.now();
    this.statsTimer = window.setInterval(() => {
      if (isStale()) return;
      void this.pollStats(answerPayload.codec ?? cfg.codec.toUpperCase());
    }, 500);
  }

  private waitForIceGathering(pc: RTCPeerConnection, timeoutMs: number): Promise<void> {
    if (pc.iceGatheringState === "complete") {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      const timer = window.setTimeout(resolve, timeoutMs);
      pc.onicegatheringstatechange = () => {
        if (pc.iceGatheringState === "complete") {
          window.clearTimeout(timer);
          resolve();
        }
      };
    });
  }

  private async pollStats(codecLabel: string): Promise<void> {
    if (!this.pc) return;
    try {
      const report = await this.pc.getStats();
      let fps = 0;
      let bytesReceived = 0;
      let packetsLost = 0;
      let rttMs = 0;
      report.forEach((stat) => {
        if (stat.type === "inbound-rtp" && stat.kind === "video") {
          fps = Number(stat.framesPerSecond ?? 0);
          bytesReceived = Number(stat.bytesReceived ?? 0);
          packetsLost = Number(stat.packetsLost ?? 0);
        } else if (stat.type === "candidate-pair" && stat.state === "succeeded") {
          rttMs = Number(stat.currentRoundTripTime ?? 0) * 1000;
        }
      });
      const now = performance.now();
      const dtSec = Math.max(0.05, (now - this.prevTs) / 1000);
      const deltaBytes = Math.max(0, bytesReceived - this.prevBytes);
      const bitrateMbps = (deltaBytes * 8) / (dtSec * 1_000_000);
      this.prevBytes = bytesReceived;
      this.prevTs = now;
      this.callbacks.onTelemetry({
        rttMs,
        fps,
        bitrateMbps,
        packetsLost,
        codecLabel,
      });
    } catch {
      // ignore
    }
  }

  async setMicrophoneEnabled(enable: boolean): Promise<boolean> {
    if (!this.pc) return false;
    if (!enable) {
      if (this.micSender) {
        await this.micSender.replaceTrack(null);
      }
      this.micStream?.getTracks().forEach((t) => t.stop());
      this.micStream = null;
      return false;
    }
    if (!navigator.mediaDevices?.getUserMedia) {
      throw new Error("Microphone API requires HTTPS (secure context).");
    }
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: {
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
        channelCount: 1,
        sampleRate: 48000,
      },
      video: false,
    });
    const track = stream.getAudioTracks()[0];
    this.micStream = stream;
    const audioSender = this.pc
      .getSenders()
      .find((s) => s.track?.kind === "audio" || s.dtmf !== null);
    if (audioSender) {
      await audioSender.replaceTrack(track);
      this.micSender = audioSender;
    } else {
      this.micSender = this.pc.addTrack(track, stream);
    }
    return true;
  }

  /**
   * Enable/disable camera uplink to Host PipeWire Virtual Camera.
   * Uses `getUserMedia` when available, gracefully falling back to a 160×120 animated
   * SMPTE I420 synthetic stream over DataChannel when no physical webcam exists!
   */
  async setCameraEnabled(enable: boolean, forceSynthetic = false): Promise<{ active: boolean; source: string }> {
    if (this.camTimer !== null) {
      window.clearInterval(this.camTimer);
      this.camTimer = null;
    }
    this.camStream?.getTracks().forEach((t) => t.stop());
    this.camStream = null;

    if (!enable) {
      this.sendControl({ type: "camera_config", enabled: false });
      return { active: false, source: "off" };
    }

    let source = "synthetic";
    const width = 160;
    const height = 120;
    let videoEl: HTMLVideoElement | null = null;
    let canvas: HTMLCanvasElement | null = null;
    let ctx: CanvasRenderingContext2D | null = null;

    if (!forceSynthetic && navigator.mediaDevices?.getUserMedia) {
      try {
        const stream = await navigator.mediaDevices.getUserMedia({
          video: { width: { ideal: 640 }, height: { ideal: 360 }, frameRate: { ideal: 15 } },
          audio: false,
        });
        this.camStream = stream;
        videoEl = document.createElement("video");
        videoEl.srcObject = stream;
        videoEl.muted = true;
        await videoEl.play();
        canvas = document.createElement("canvas");
        canvas.width = width;
        canvas.height = height;
        ctx = canvas.getContext("2d");
        source = "webcam";
      } catch {
        source = "synthetic";
      }
    }

    this.sendControl({
      type: "camera_config",
      enabled: true,
      width,
      height,
      fps: 10,
    });

    this.camFrameIdx = 0;
    this.camTimer = window.setInterval(() => {
      if (this.controlDc?.readyState !== "open") return;
      if (this.controlDc.bufferedAmount > 256 * 1024) return;
      let i420: Uint8Array;
      if (videoEl && ctx && canvas && videoEl.readyState >= 2) {
        ctx.drawImage(videoEl, 0, 0, width, height);
        const rgba = ctx.getImageData(0, 0, width, height).data;
        const yLen = width * height;
        const uvLen = (width / 2) * (height / 2);
        i420 = new Uint8Array(yLen + uvLen * 2);
        for (let r = 0; r < height; r++) {
          for (let c = 0; c < width; c++) {
            const p = (r * width + c) * 4;
            const R = rgba[p], G = rgba[p + 1], B = rgba[p + 2];
            i420[r * width + c] = Math.max(0, Math.min(255, Math.round(0.299 * R + 0.587 * G + 0.114 * B)));
            if ((r & 1) === 0 && (c & 1) === 0) {
              const uvIdx = (r >> 1) * (width >> 1) + (c >> 1);
              i420[yLen + uvIdx] = Math.max(0, Math.min(255, Math.round(-0.169 * R - 0.331 * G + 0.5 * B + 128)));
              i420[yLen + uvLen + uvIdx] = Math.max(0, Math.min(255, Math.round(0.5 * R - 0.419 * G - 0.081 * B + 128)));
            }
          }
        }
      } else {
        i420 = makeSyntheticI420(width, height, this.camFrameIdx);
      }
      this.camFrameIdx++;
      this.sendControl({
        type: "camera_frame",
        format: "i420",
        width,
        height,
        pts_us: Math.round(performance.now() * 1000),
        data_b64: uint8ToBase64(i420),
      });
    }, 100);

    return { active: true, source };
  }

  cancelFileTransfer(transferId: number): void {
    this.cancelledTransfers.add(transferId);
    if (transferId >= 100_000) {
      const reqId = transferId - 100_000;
      const dl = this.activeDownloads.get(reqId);
      this.activeDownloads.delete(reqId);
      this.sendControl({ type: "file_download_cancel", request_id: reqId });
      if (dl) {
        this.callbacks.onFileTransferUpdate?.({
          transferId,
          filename: dl.filename,
          direction: "download",
          bytesTransferred: dl.received,
          totalBytes: dl.totalBytes,
          status: "cancelled",
          detail: "Cancelled",
        });
      }
      return;
    }
    this.sendControl({ type: "file_cancel", transfer_id: transferId });
  }

  private sendBrowserRequest(
    type: "file_browser_list" | "file_browser_mkdir" | "file_browser_delete",
    path: string,
  ): Promise<WebFileBrowserResponse> {
    const requestId = this.nextBrowserReqId++;
    if (this.controlDc?.readyState !== "open") {
      return Promise.resolve({
        requestId,
        ok: false,
        currentPath: "",
        rootLabel: "Host",
        error: "Not connected to Host",
        entries: [],
      });
    }
    return new Promise((resolve) => {
      const t = window.setTimeout(() => {
        this.browserResolvers.delete(requestId);
        resolve({
          requestId,
          ok: false,
          currentPath: "",
          rootLabel: "Host",
          error: "Timed out waiting for remote file browser response",
          entries: [],
        });
      }, 6000);
      this.browserResolvers.set(requestId, (res) => {
        window.clearTimeout(t);
        resolve(res);
      });
      this.sendControl({ type, request_id: requestId, path });
    });
  }

  listRemoteDir(path = ""): Promise<WebFileBrowserResponse> {
    return this.sendBrowserRequest("file_browser_list", path);
  }

  remoteMkdir(path: string): Promise<WebFileBrowserResponse> {
    return this.sendBrowserRequest("file_browser_mkdir", path);
  }

  remoteDelete(path: string): Promise<WebFileBrowserResponse> {
    return this.sendBrowserRequest("file_browser_delete", path);
  }

  downloadRemoteFile(path: string): void {
    const requestId = this.nextBrowserReqId++;
    this.sendControl({ type: "file_browser_download", request_id: requestId, path });
  }

  async sendFile(file: File, relativeDir = ""): Promise<number> {
    const transferId = this.nextTransferId++;
    const emit = (partial: Partial<WebFileTransferUpdate>) => {
      this.callbacks.onFileTransferUpdate?.({
        transferId,
        filename: file.name,
        direction: "upload",
        bytesTransferred: 0,
        totalBytes: file.size,
        status: "queued",
        ...partial,
      });
    };

    if (this.controlDc?.readyState !== "open") {
      emit({ status: "failed", detail: "Not connected to Host" });
      return transferId;
    }

    emit({ status: "active", detail: "Computing SHA-256…" });
    const buf = await file.arrayBuffer();
    const bytes = new Uint8Array(buf);
    const sha256Hex = await computeSha256Hex(buf);

    const acceptPromise = new Promise<{
      accepted: boolean;
      reason?: string;
      acceptedResumeOffset?: number;
    }>((resolve) => {
      const t = window.setTimeout(() => {
        this.acceptResolvers.delete(transferId);
        resolve({ accepted: false, reason: "Timed out waiting for Host accept" });
      }, 6000);
      this.acceptResolvers.set(transferId, (res) => {
        window.clearTimeout(t);
        resolve(res);
      });
    });

    this.sendControl({
      type: "file_offer",
      transfer_id: transferId,
      filename: file.name,
      total_bytes: file.size,
      sha256_hex: sha256Hex,
      relative_dir: relativeDir,
      resume_offset: 0,
    });

    const acc = await acceptPromise;
    if (!acc.accepted) {
      emit({ status: "failed", detail: acc.reason ?? "Rejected by Host" });
      return transferId;
    }

    let completeTimer: number | null = null;
    const completePromise = new Promise<{ ok: boolean; detail?: string; savedPath?: string }>((resolve) => {
      this.completeResolvers.set(transferId, (res) => {
        if (completeTimer !== null) {
          window.clearTimeout(completeTimer);
          completeTimer = null;
        }
        resolve(res);
      });
    });

    let offset = Math.min(bytes.length, Math.max(0, acc.acceptedResumeOffset ?? 0));
    if (offset > 0) {
      emit({ status: "active", bytesTransferred: offset, detail: `Resuming from ${offset}B…` });
    }
    while (offset < bytes.length || (bytes.length === 0 && offset === 0)) {
      if (this.cancelledTransfers.has(transferId) || this.controlDc?.readyState !== "open") {
        this.cancelledTransfers.delete(transferId);
        this.completeResolvers.delete(transferId);
        emit({
          status: this.controlDc?.readyState !== "open" ? "failed" : "cancelled",
          bytesTransferred: offset,
          detail: this.controlDc?.readyState !== "open" ? "Disconnected during upload" : "Cancelled",
        });
        return transferId;
      }
      const stallStart = performance.now();
      while (this.controlDc && this.controlDc.bufferedAmount > 256 * 1024) {
        if (performance.now() - stallStart > 30_000) {
          this.completeResolvers.delete(transferId);
          emit({ status: "failed", bytesTransferred: offset, detail: "Upload stalled (DataChannel backpressure timeout)" });
          return transferId;
        }
        await new Promise((r) => window.setTimeout(r, 10));
      }
      const end = Math.min(bytes.length, offset + FILE_CHUNK_BYTES);
      const slice = bytes.subarray(offset, end);
      const isLast = end >= bytes.length;
      this.sendControl({
        type: "file_chunk",
        transfer_id: transferId,
        offset,
        is_last: isLast,
        data_b64: uint8ToBase64(slice),
      });
      offset = end;
      emit({ status: "active", bytesTransferred: offset });
      if (isLast) break;
      await new Promise((r) => window.setTimeout(r, 4));
    }

    // Start verification timeout ONLY after the final chunk is transmitted so multi-GB files never time out mid-stream!
    if (this.completeResolvers.has(transferId)) {
      completeTimer = window.setTimeout(() => {
        const res = this.completeResolvers.get(transferId);
        if (res) {
          this.completeResolvers.delete(transferId);
          res({ ok: false, detail: "Timed out waiting for SHA-256 verification" });
        }
      }, 30_000);
    }

    const done = await completePromise;
    if (done.ok) {
      emit({
        status: "completed",
        bytesTransferred: file.size,
        sha256Verified: true,
        detail: done.savedPath ? `Saved: ${done.savedPath}` : "SHA-256 Verified",
      });
    } else {
      emit({
        status: "failed",
        bytesTransferred: offset,
        detail: done.detail ?? "Integrity check failed",
      });
    }
    return transferId;
  }

  private sendFastPayload(payload: Record<string, unknown>): void {
    const ch =
      this.fastInputDc?.readyState === "open"
        ? this.fastInputDc
        : this.controlDc?.readyState === "open"
          ? this.controlDc
          : null;
    if (ch) {
      ch.send(JSON.stringify(payload));
    }
  }

  private flushPendingMouse(): void {
    if (this.mouseFlushRaf !== null) {
      window.cancelAnimationFrame(this.mouseFlushRaf);
      this.mouseFlushRaf = null;
    }
    const dx = this.pendingMouseDx;
    const dy = this.pendingMouseDy;
    this.pendingMouseDx = 0;
    this.pendingMouseDy = 0;
    if (dx !== 0 || dy !== 0) {
      this.sendFastPayload({ type: "mouse_rel", dx, dy });
    }
  }

  /** Coalesce high-frequency mouse deltas into one unreliable packet per frame. */
  sendFastMouseRel(dx: number, dy: number): void {
    this.pendingMouseDx += dx;
    this.pendingMouseDy += dy;
    if (this.mouseFlushRaf === null) {
      this.mouseFlushRaf = window.requestAnimationFrame(() => {
        this.mouseFlushRaf = null;
        this.flushPendingMouse();
      });
    }
  }

  sendClipboardImage(pngBytes: Uint8Array): void {
    if (pngBytes.length < 8 || pngBytes.length > 8 * 1024 * 1024) return;
    this.sendControl({
      type: "clipboard_image",
      mime: "image/png",
      data_b64: uint8ToBase64(pngBytes),
    });
  }

  sendChat(text: string): void {
    const trimmed = text.trim();
    if (!trimmed) return;
    this.sendControl({ type: "chat", text: trimmed.slice(0, 2048) });
  }

  sendAnnotation(ev: WebAnnotationEvent): void {
    this.sendControl({ type: "annotation", ...ev });
  }

  switchDisplay(displayId: number): void {
    this.sendControl({ type: "switch_display", display_id: displayId });
  }

  setPrivacyMode(blackScreen: boolean, lockPhysicalInput = false): void {
    this.sendControl({
      type: "privacy_mode",
      black_screen: blackScreen,
      lock_physical_input: lockPhysicalInput,
    });
  }

  sendRemotePower(action: "lock" | "sleep" | "restart" | "shutdown", dryRun = false): void {
    this.sendControl({ type: "remote_power", action, dry_run: dryRun });
  }

  requestControlHandoff(reason = ""): void {
    this.sendControl({ type: "control_handoff_request", reason });
  }

  respondControlHandoff(requestId: number, approve: boolean, reason = ""): void {
    this.sendControl({
      type: "control_handoff_decision",
      request_id: requestId,
      approve,
      reason,
    });
  }

  releaseControl(): void {
    this.sendControl({ type: "control_release" });
  }

  sendGamepadState(state: WebGamepadWireState): void {
    this.sendFastPayload({ type: "gamepad_state", ...state });
  }

  sendControl(payload: Record<string, unknown>): void {
    const kind = payload.type;
    if (kind === "mouse_btn" || kind === "key") {
      this.flushPendingMouse();
    }
    if (kind === "mouse_scroll" || kind === "mouse_abs" || kind === "gamepad_state") {
      this.sendFastPayload(payload);
      return;
    }
    if (this.controlDc?.readyState === "open") {
      this.controlDc.send(JSON.stringify(payload));
    }
  }

  disconnect(): void {
    this.connectGen += 1;
    if (this.mouseFlushRaf !== null) {
      window.cancelAnimationFrame(this.mouseFlushRaf);
      this.mouseFlushRaf = null;
    }
    this.pendingMouseDx = 0;
    this.pendingMouseDy = 0;
    if (this.statsTimer !== null) {
      window.clearInterval(this.statsTimer);
      this.statsTimer = null;
    }
    if (this.camTimer !== null) {
      window.clearInterval(this.camTimer);
      this.camTimer = null;
    }
    this.camStream?.getTracks().forEach((t) => t.stop());
    this.camStream = null;
    this.micStream?.getTracks().forEach((t) => t.stop());
    this.micStream = null;
    this.micSender = null;
    this.fastInputDc?.close();
    this.fastInputDc = null;
    this.controlDc?.close();
    this.controlDc = null;
    this.pc?.close();
    this.pc = null;
    // Resolve all pending transfer/browser promises cleanly so callers never leak dangling awaits.
    for (const [, res] of this.acceptResolvers) {
      res({ accepted: false, reason: "Disconnected" });
    }
    this.acceptResolvers.clear();
    for (const [, res] of this.completeResolvers) {
      res({ ok: false, detail: "Disconnected" });
    }
    this.completeResolvers.clear();
    for (const [reqId, res] of this.browserResolvers) {
      res({ requestId: reqId, ok: false, currentPath: "", rootLabel: "Host", error: "Disconnected", entries: [] });
    }
    this.browserResolvers.clear();
    this.activeDownloads.clear();
    this.cancelledTransfers.clear();
  }
}
