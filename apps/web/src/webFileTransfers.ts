import type { WebFileBrowserResponse, WebFileTransferUpdate } from "./webrtc";
import { base64ToUint8, computeSha256Hex, IncrementalSha256, uint8ToBase64 } from "./webFileBytes";

const CHUNK = 24 * 1024;
const HASH_BLOCK = 256 * 1024;
const MAX_UPLOADS = 4; // Matches the Host's incoming file limit.
const MAX_DOWNLOAD_BYTES = 128 * 1024 * 1024;
const TIMEOUT = 30_000;

type Phase = "queued" | "hashing" | "offered" | "sending" | "verifying" | "requested" | "receiving";
interface Job {
  id: number;
  filename: string;
  total: number;
  offset: number;
  phase: Phase;
  timer?: ReturnType<typeof setTimeout>;
  upload?: { file: File; dir: string; done: (id: number) => void };
  download?: { path: string; chunks: Uint8Array[]; hash: IncrementalSha256; digest: string };
}

const pause = (ms: number) => new Promise<void>(resolve => setTimeout(resolve, ms));

/** Single owner of each transfer from queueing to exactly one terminal update.
 * Positive IDs are uploads. Negative IDs refer to browser download requests. */
export class WebFileTransfers {
  private nextUpload = 1;
  private jobs = new Map<number, Job>();
  private uploading = 0;
  private downloading = false;

  constructor(
    private channel: () => RTCDataChannel | null,
    private notify: (update: WebFileTransferUpdate) => void,
  ) {}

  private emit(job: Job, status: WebFileTransferUpdate["status"], detail?: string) {
    this.notify({
      transferId: job.id, filename: job.filename, direction: job.upload ? "upload" : "download",
      bytesTransferred: job.offset, totalBytes: job.total, status, detail,
      canCancel: job.phase !== "verifying" && (status === "active" || status === "queued"),
      sha256Verified: status === "completed" && Boolean(job.upload || job.download?.digest),
    });
  }

  private send(message: Record<string, unknown>) {
    const dc = this.channel();
    if (dc?.readyState !== "open") throw new Error("Disconnected");
    dc.send(JSON.stringify(message));
  }

  private finish(job: Job, status: "completed" | "failed" | "cancelled", detail?: string, withdraw = false) {
    if (!this.jobs.delete(job.id)) return;
    clearTimeout(job.timer);
    if (job.phase !== "queued") {
      if (job.upload) this.uploading--;
      else this.downloading = false;
    }
    if (withdraw && job.phase !== "queued" && job.phase !== "hashing") {
      try {
        this.send(job.upload ? { type: "file_cancel", transfer_id: job.id }
          : { type: "file_download_cancel", request_id: -job.id });
      } catch { /* Local cleanup must still finish after channel closure. */ }
    }
    this.emit(job, status, detail);
    job.upload?.done(job.id);
    queueMicrotask(() => this.pump());
  }

  private deadline(job: Job, detail: string) {
    clearTimeout(job.timer);
    job.timer = setTimeout(() => this.finish(job, "failed", detail, true), TIMEOUT);
  }

  cancel(id: number) {
    const job = this.jobs.get(id);
    // Once the final block has been submitted the Host may already have saved it.
    if (job && job.phase !== "verifying") this.finish(job, "cancelled", undefined, true);
  }

  disconnect() {
    for (const job of this.jobs.values()) this.finish(job, "failed", "Disconnected");
  }

  revoke() {
    for (const job of this.jobs.values()) {
      if (job.phase !== "verifying") this.finish(job, "failed", "File transfer disabled", true);
    }
  }

  upload(file: File, dir = ""): Promise<number> {
    return new Promise(done => {
      const id = this.nextUpload++;
      this.enqueue({ id, filename: file.name, total: file.size, offset: 0, phase: "queued", upload: { file, dir, done } });
    });
  }

  download(requestId: number, path: string) {
    this.enqueue({
      id: -requestId, filename: path.split("/").pop() || "download.bin", total: 0, offset: 0, phase: "queued",
      download: { path, chunks: [], hash: new IncrementalSha256(), digest: "" },
    });
  }

  private enqueue(job: Job) {
    this.jobs.set(job.id, job);
    if (this.channel()?.readyState !== "open") return this.finish(job, "failed", "Disconnected");
    this.emit(job, "queued");
    this.pump();
  }

  private pump() {
    for (const job of this.jobs.values()) {
      if (job.phase !== "queued") continue;
      if (job.upload && this.uploading < MAX_UPLOADS) {
        this.uploading++;
        job.phase = "hashing";
        this.emit(job, "active", "Computing SHA-256…");
        void this.offer(job).catch(() => this.finish(job, "failed", "Cannot prepare upload", true));
      } else if (job.download && !this.downloading) {
        // The Host streams one download at a time. Start the deadline only at the front.
        this.downloading = true;
        job.phase = "requested";
        this.emit(job, "active", "Waiting for Host…");
        this.deadline(job, "Download timed out");
        try {
          this.send({ type: "file_browser_download", request_id: -job.id, path: job.download.path });
        } catch {
          this.finish(job, "failed", "Cannot request download");
        }
      }
    }
  }

  private async offer(job: Job) {
    const { file, dir } = job.upload!;
    let digest: string;
    if (file.size <= HASH_BLOCK) {
      digest = await computeSha256Hex(await file.arrayBuffer());
    } else {
      // Hash bounded slices, yielding between reads so a large file never monopolizes the UI.
      const hash = new IncrementalSha256();
      for (let i = 0; i < file.size; i += HASH_BLOCK) {
        const block = await file.slice(i, i + HASH_BLOCK).arrayBuffer();
        if (!this.jobs.has(job.id)) return;
        if (block.byteLength !== Math.min(HASH_BLOCK, file.size - i)) throw new Error("Short read");
        hash.update(new Uint8Array(block));
      }
      digest = hash.digestHex();
    }
    if (!this.jobs.has(job.id)) return;
    job.phase = "offered";
    this.emit(job, "active", "Waiting for Host…");
    this.deadline(job, "Host did not accept in time");
    this.send({
      type: "file_offer", transfer_id: job.id, filename: job.filename, total_bytes: job.total,
      sha256_hex: digest, relative_dir: dir, resume_offset: 0,
    });
  }

  private async sendChunks(job: Job) {
    const { file } = job.upload!;
    // Even an empty file or a fully resumed part needs a final marker.
    while (this.jobs.has(job.id)) {
      const end = Math.min(job.offset + CHUNK, job.total);
      const chunk = await file.slice(job.offset, end).arrayBuffer();
      if (chunk.byteLength !== end - job.offset) throw new Error("Short read");
      const start = performance.now();
      while (this.jobs.has(job.id) && (this.channel()?.bufferedAmount ?? 0) > 256 * 1024) {
        if (performance.now() - start >= TIMEOUT) return this.finish(job, "failed", "Upload stalled", true);
        await pause(10);
      }
      if (!this.jobs.has(job.id)) return;
      const last = end === job.total;
      if (last) job.phase = "verifying";
      this.send({
        type: "file_chunk", transfer_id: job.id, offset: job.offset, is_last: last,
        data_b64: uint8ToBase64(new Uint8Array(chunk)),
      });
      job.offset = end;
      if (!this.jobs.has(job.id)) return;
      this.emit(job, "active", last ? "Verifying…" : undefined);
      if (last) {
        this.deadline(job, "Host confirmation timed out");
        return;
      }
      await pause(4);
    }
  }

  browserError(response: WebFileBrowserResponse) {
    const job = this.jobs.get(-response.requestId);
    if (job?.download && !response.ok) this.finish(job, "failed", response.error || "Download failed");
  }

  receive(msg: Record<string, unknown>) {
    if (msg.type === "file_accept" || msg.type === "file_complete") {
      const job = this.jobs.get(Number(msg.transfer_id));
      if (!job?.upload) return;
      if (msg.type === "file_accept" && job.phase === "offered") {
        clearTimeout(job.timer);
        if (msg.accepted !== true) return this.finish(job, "failed", String(msg.reason || "Rejected by Host"));
        const offset = Number(msg.accepted_resume_offset ?? 0);
        if (!Number.isSafeInteger(offset) || offset < 0 || offset > job.total) {
          return this.finish(job, "failed", "Invalid resume offset", true);
        }
        job.offset = offset;
        job.phase = "sending";
        void this.sendChunks(job).catch(() => this.finish(job, "failed", "Upload interrupted", true));
      } else if (msg.type === "file_complete") {
        if (msg.ok !== true) this.finish(job, "failed", String(msg.detail || "Upload failed"));
        else if (job.phase === "verifying") {
          this.finish(job, "completed", msg.saved_path ? "Saved: " + msg.saved_path : undefined);
        }
      }
      return;
    }
    const job = this.jobs.get(-Number(msg.request_id));
    const dl = job?.download;
    if (!job || !dl || job.phase === "queued") return;
    if (msg.type === "file_download_start" && job.phase === "requested") {
      const size = Number(msg.total_bytes);
      if (!Number.isSafeInteger(size) || size < 0 || size > MAX_DOWNLOAD_BYTES) {
        return this.finish(job, "failed", "Invalid download size (max 128 MiB)", true);
      }
      job.total = size;
      if (typeof msg.filename === "string") job.filename = msg.filename;
      dl.digest = String(msg.sha256_hex ?? "").toLowerCase();
      job.phase = "receiving";
      this.deadline(job, "Download timed out");
      this.emit(job, "active");
    } else if (msg.type === "file_download_chunk" && job.phase === "receiving") {
      try {
        if (typeof msg.data_b64 !== "string" || Number(msg.offset) !== job.offset) {
          return this.finish(job, "failed", "Invalid download chunk", true);
        }
        const bytes = base64ToUint8(msg.data_b64);
        const end = job.offset + bytes.length;
        if (end > job.total || (msg.is_last ? end !== job.total : bytes.length === 0)) {
          return this.finish(job, "failed", "Download size mismatch", true);
        }
        dl.chunks.push(bytes);
        dl.hash.update(bytes);
        job.offset = end;
        if (!msg.is_last) {
          this.deadline(job, "Download timed out");
          this.emit(job, "active");
          return;
        }
        if (dl.digest && dl.hash.digestHex() !== dl.digest) {
          return this.finish(job, "failed", "SHA-256 mismatch on download");
        }
        const url = URL.createObjectURL(new Blob(dl.chunks as BlobPart[]));
        const a = document.createElement("a");
        try {
          a.href = url;
          a.download = job.filename;
          document.body.appendChild(a);
          a.click();
        } finally {
          a.remove();
          setTimeout(() => URL.revokeObjectURL(url), 5000);
        }
        this.finish(job, "completed", dl.digest ? "Sent to browser" : "No server digest");
      } catch {
        this.finish(job, "failed", "Download failed", true);
      }
    }
  }
}
