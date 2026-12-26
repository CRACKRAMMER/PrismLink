import { WebFileTransfers } from "./webFileTransfers";
import { base64ToUint8, uint8ToBase64 } from "./webFileBytes";
export { base64ToUint8, uint8ToBase64, IncrementalSha256, sha256FallbackHex } from "./webFileBytes";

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
  allow_file_browser_delete?: boolean;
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
  canCancel?: boolean;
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
  isSelf?: boolean;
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
  private gamepadSeq = 0;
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
  private connectAbort: AbortController | null = null;
  private connectGen = 0;
  private nextBrowserReqId = 1;
  private browserResolvers = new Map<number, (res: WebFileBrowserResponse, more?: boolean) => void>();
  private readonly transfers: WebFileTransfers;

  constructor(private readonly callbacks: WebRtcCallbacks) {
    this.transfers = new WebFileTransfers(
      () => this.controlDc,
      update => callbacks.onFileTransferUpdate?.(update),
    );
  }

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
      const st = pc.connectionState;
      if (st === "closed" || st === "failed" || st === "disconnected") {
        // Release mic/webcam tracks and polling timers immediately so media devices never stay
        // actively recording after an unexpected disconnect or kick (P1-7).
        if (st === "closed" || st === "failed") {
          this.stopLocalMediaAndTimers();
          this.endFileRequests();
        }
      }
      this.callbacks.onStateChange(st);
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
    dc.onclose = () => {
      if (!isStale()) this.endFileRequests();
    };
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
          if (p.view_only || p.allow_file_transfer === false) this.endFileRequests(true);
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
          if (msg.your_role !== "controller") this.endFileRequests(true);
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
          if (resolver) resolver(resp, msg.more === true);
          else this.transfers.browserError(resp);
        } else if (typeof kind === "string" && kind.startsWith("file_")) {
          this.transfers.receive(msg);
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
    const abort = new AbortController();
    this.connectAbort = abort;
    let resp: Response;
    try {
      resp = await fetch("/api/webrtc/offer", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        signal: abort.signal,
        body: JSON.stringify({
          pin: (cfg.pin ?? "").trim(),
          unattended_password: cfg.unattendedPassword || undefined,
          client_name: cfg.clientName || "PrismLink-Web",
          sdp: localSdp,
          preferred_codec: cfg.codec,
          max_bitrate_kbps: cfg.bitrateKbps,
        }),
      });
    } finally {
      if (this.connectAbort === abort) {
        this.connectAbort = null;
      }
    }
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
    this.transfers.cancel(transferId);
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
      const entries: WebFileBrowserEntry[] = [];
      this.browserResolvers.set(requestId, (res, more) => {
        if (type === "file_browser_list" && res.ok) {
          entries.push(...res.entries);
          if (more) return;
          res.entries = entries;
        }
        this.browserResolvers.delete(requestId);
        window.clearTimeout(t);
        resolve(res);
        this.callbacks.onFileBrowserResponse?.(res);
      });
      try {
        this.sendControl({ type, request_id: requestId, path, accept_pages: type === "file_browser_list" });
      } catch {
        this.browserResolvers.delete(requestId);
        window.clearTimeout(t);
        resolve({ requestId, ok: false, currentPath: "", rootLabel: "Host", error: "File request failed", entries: [] });
      }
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
    this.transfers.download(this.nextBrowserReqId++, path);
  }

  sendFile(file: File, relativeDir = ""): Promise<number> {
    return this.transfers.upload(file, relativeDir);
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
    const trimmed = text.trim().slice(0, 2048);
    if (!trimmed) return;
    const nowSecs = Math.floor(Date.now() / 1000);
    const messageId = nowSecs * 65536 + Math.floor(Math.random() * 65535);
    this.sendControl({ type: "chat", message_id: messageId, text: trimmed });
    this.callbacks.onChatMessage?.({
      id: String(messageId),
      sender: "Me",
      fromHost: false,
      isSelf: true,
      text: trimmed,
      timestampUnix: nowSecs,
    });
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

  sendGamepadState(state: WebGamepadWireState, reliable = false): void {
    const payload = { type: "gamepad_state", ...state, seq: ++this.gamepadSeq };
    if (reliable && this.controlDc?.readyState === "open") {
      this.controlDc.send(JSON.stringify(payload));
    } else {
      this.sendFastPayload(payload);
    }
  }

  detachGamepad(slot: number): void {
    // Neutralize older hosts that do not understand the detach message.
    this.sendGamepadState({ slot, buttons: 0, lx: 0, ly: 0, rx: 0, ry: 0, lt: 0, rt: 0 }, true);
    this.sendControl({ type: "gamepad_detach", slot, seq: ++this.gamepadSeq });
  }

  sendControl(payload: Record<string, unknown>): void {
    const kind = payload.type;
    if (kind === "view_only" && payload.enabled === true) this.endFileRequests(true);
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

  private stopLocalMediaAndTimers(): void {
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
  }

  disconnect(): void {
    this.connectGen += 1;
    this.connectAbort?.abort();
    this.connectAbort = null;
    this.stopLocalMediaAndTimers();
    this.fastInputDc?.close();
    this.fastInputDc = null;
    this.controlDc?.close();
    this.controlDc = null;
    this.pc?.close();
    this.pc = null;
    this.endFileRequests();
  }

  private endFileRequests(revoked = false): void {
    if (revoked) this.transfers.revoke();
    else this.transfers.disconnect();
    const error = revoked ? "File transfer disabled" : "Disconnected";
    for (const [reqId, res] of this.browserResolvers) {
      res({ requestId: reqId, ok: false, currentPath: "", rootLabel: "Host", error, entries: [] });
    }
    this.browserResolvers.clear();
  }
}
