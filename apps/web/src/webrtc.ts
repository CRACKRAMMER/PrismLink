export interface WebRtcConnectConfig {
  pin: string;
  codec: "h264" | "av1";
  bitrateKbps: number;
}

export interface HostStatusInfo {
  host_name: string;
  platform_os: string;
  codecs: string[];
  pin_required: boolean;
  active_peers: number;
}

export interface TelemetryStats {
  rttMs: number;
  fps: number;
  bitrateMbps: number;
  packetsLost: number;
  codecLabel: string;
}

export interface WebFileTransferUpdate {
  transferId: number;
  filename: string;
  bytesTransferred: number;
  totalBytes: number;
  status: "queued" | "active" | "completed" | "failed" | "cancelled";
  sha256Verified?: boolean;
  detail?: string;
}

export interface WebRtcCallbacks {
  onRemoteStream: (stream: MediaStream) => void;
  onStateChange: (state: RTCPeerConnectionState) => void;
  onRemoteClipboardText: (text: string) => void;
  onTelemetry: (stats: TelemetryStats) => void;
  onCameraStatus?: (active: boolean, detail?: string) => void;
  onFileTransferUpdate?: (update: WebFileTransferUpdate) => void;
}

const FILE_CHUNK_BYTES = 24 * 1024; // Guardrail #2: strictly 24 KB chunks

function uint8ToBase64(bytes: Uint8Array): string {
  let bin = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    bin += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(bin);
}

/** Pure-JS FIPS 180-4 SHA-256 fallback for non-HTTPS LAN origins where `crypto.subtle` is absent. */
function sha256FallbackHex(data: Uint8Array): string {
  const K = new Uint32Array([
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
  ]);
  let h0 = 0x6a09e667;
  let h1 = 0xbb67ae85;
  let h2 = 0x3c6ef372;
  let h3 = 0xa54ff53a;
  let h4 = 0x510e527f;
  let h5 = 0x9b05688c;
  let h6 = 0x1f83d9ab;
  let h7 = 0x5be0cd19;

  const bitLen = data.length * 8;
  const paddedLen = Math.ceil((data.length + 9) / 64) * 64;
  const padded = new Uint8Array(paddedLen);
  padded.set(data);
  padded[data.length] = 0x80;
  const view = new DataView(padded.buffer);
  view.setUint32(paddedLen - 8, Math.floor(bitLen / 0x100000000), false);
  view.setUint32(paddedLen - 4, bitLen >>> 0, false);

  const w = new Uint32Array(64);
  for (let off = 0; off < paddedLen; off += 64) {
    for (let i = 0; i < 16; i++) w[i] = view.getUint32(off + i * 4, false);
    for (let i = 16; i < 64; i++) {
      const s0 = ((w[i - 15] >>> 7) | (w[i - 15] << 25)) ^ ((w[i - 15] >>> 18) | (w[i - 15] << 14)) ^ (w[i - 15] >>> 3);
      const s1 = ((w[i - 2] >>> 17) | (w[i - 2] << 15)) ^ ((w[i - 2] >>> 19) | (w[i - 2] << 13)) ^ (w[i - 2] >>> 10);
      w[i] = (w[i - 16] + s0 + w[i - 7] + s1) >>> 0;
    }
    let a = h0, b = h1, c = h2, d = h3, e = h4, f = h5, g = h6, h = h7;
    for (let i = 0; i < 64; i++) {
      const S1 = ((e >>> 6) | (e << 26)) ^ ((e >>> 11) | (e << 21)) ^ ((e >>> 25) | (e << 7));
      const ch = (e & f) ^ (~e & g);
      const t1 = (h + S1 + ch + K[i] + w[i]) >>> 0;
      const S0 = ((a >>> 2) | (a << 30)) ^ ((a >>> 13) | (a << 19)) ^ ((a >>> 22) | (a << 10));
      const maj = (a & b) ^ (a & c) ^ (b & c);
      const t2 = (S0 + maj) >>> 0;
      h = g; g = f; f = e; e = (d + t1) >>> 0;
      d = c; c = b; b = a; a = (t1 + t2) >>> 0;
    }
    h0 = (h0 + a) >>> 0; h1 = (h1 + b) >>> 0; h2 = (h2 + c) >>> 0; h3 = (h3 + d) >>> 0;
    h4 = (h4 + e) >>> 0; h5 = (h5 + f) >>> 0; h6 = (h6 + g) >>> 0; h7 = (h7 + h) >>> 0;
  }
  return [h0, h1, h2, h3, h4, h5, h6, h7]
    .map((x) => x.toString(16).padStart(8, "0"))
    .join("");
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
  private micStream: MediaStream | null = null;
  private micSender: RTCRtpSender | null = null;
  private camStream: MediaStream | null = null;
  private camTimer: number | null = null;
  private camFrameIdx = 0;
  private statsTimer: number | null = null;
  private prevBytes = 0;
  private prevTs = 0;
  private nextTransferId = 1;
  private cancelledTransfers = new Set<number>();
  private acceptResolvers = new Map<number, (res: { accepted: boolean; reason?: string }) => void>();
  private completeResolvers = new Map<number, (res: { ok: boolean; detail?: string; savedPath?: string }) => void>();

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
      if (!remoteStream.getTracks().some((t) => t.id === ev.track.id)) {
        remoteStream.addTrack(ev.track);
      }
      if (!attachedRemoteStream) {
        attachedRemoteStream = true;
        this.callbacks.onRemoteStream(remoteStream);
      }
    };

    pc.onconnectionstatechange = () => {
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
    dc.onmessage = (ev) => {
      if (typeof ev.data !== "string") return;
      try {
        const msg = JSON.parse(ev.data) as Record<string, unknown>;
        const kind = msg.type;
        if (kind === "clipboard" && typeof msg.text === "string") {
          this.callbacks.onRemoteClipboardText(msg.text);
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
        }
      } catch {
        // Ignore malformed control messages
      }
    };

    const offer = await pc.createOffer();
    await pc.setLocalDescription(offer);
    await this.waitForIceGathering(pc, 1200);

    const localSdp = pc.localDescription?.sdp ?? offer.sdp ?? "";
    const resp = await fetch("/api/webrtc/offer", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        pin: cfg.pin.trim(),
        sdp: localSdp,
        preferred_codec: cfg.codec,
        max_bitrate_kbps: cfg.bitrateKbps,
      }),
    });

    if (resp.status === 429) {
      this.disconnect();
      throw new Error("Too many invalid PIN attempts. Wait 60 seconds and try again.");
    }
    if (resp.status === 401 || resp.status === 403) {
      this.disconnect();
      throw new Error("Invalid or expired 6-digit PIN.");
    }
    if (!resp.ok) {
      const body = await resp.text();
      this.disconnect();
      throw new Error(`Signaling failed (${resp.status}): ${body || resp.statusText}`);
    }

    const answerPayload = (await resp.json()) as { sdp: string; codec?: string };
    await pc.setRemoteDescription({ type: "answer", sdp: answerPayload.sdp });

    this.prevBytes = 0;
    this.prevTs = performance.now();
    this.statsTimer = window.setInterval(() => {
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
    this.sendControl({ type: "file_cancel", transfer_id: transferId });
  }

  async sendFile(file: File): Promise<number> {
    const transferId = this.nextTransferId++;
    const emit = (partial: Partial<WebFileTransferUpdate>) => {
      this.callbacks.onFileTransferUpdate?.({
        transferId,
        filename: file.name,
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

    const acceptPromise = new Promise<{ accepted: boolean; reason?: string }>((resolve) => {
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
    });

    const acc = await acceptPromise;
    if (!acc.accepted) {
      emit({ status: "failed", detail: acc.reason ?? "Rejected by Host" });
      return transferId;
    }

    const completePromise = new Promise<{ ok: boolean; detail?: string; savedPath?: string }>((resolve) => {
      const t = window.setTimeout(() => {
        this.completeResolvers.delete(transferId);
        resolve({ ok: false, detail: "Timed out waiting for SHA-256 verification" });
      }, 15000);
      this.completeResolvers.set(transferId, (res) => {
        window.clearTimeout(t);
        resolve(res);
      });
    });

    let offset = 0;
    while (offset < bytes.length || (bytes.length === 0 && offset === 0)) {
      if (this.cancelledTransfers.has(transferId)) {
        this.cancelledTransfers.delete(transferId);
        emit({ status: "cancelled", bytesTransferred: offset, detail: "Cancelled" });
        return transferId;
      }
      while (this.controlDc && this.controlDc.bufferedAmount > 256 * 1024) {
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

  sendControl(payload: Record<string, unknown>): void {
    if (this.controlDc?.readyState === "open") {
      this.controlDc.send(JSON.stringify(payload));
    }
  }

  disconnect(): void {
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
    this.controlDc?.close();
    this.controlDc = null;
    this.pc?.close();
    this.pc = null;
  }
}
