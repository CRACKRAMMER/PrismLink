import { describe, expect, it, vi } from "vitest";
import type { WebFileTransferUpdate } from "../webrtc";
import { WebFileTransfers } from "../webFileTransfers";

function fixture() {
  const messages: Record<string, unknown>[] = [];
  const updates: WebFileTransferUpdate[] = [];
  const dc = { bufferedAmount: 0, readyState: "open", send: (message: string) => messages.push(JSON.parse(message)) };
  const files = new WebFileTransfers(() => dc as unknown as RTCDataChannel, event => updates.push(event));
  const accept = (id = 1, offset = 0) => files.receive({
    type: "file_accept", transfer_id: id, accepted: true, accepted_resume_offset: offset,
  });
  const complete = (id = 1, ok = true) => files.receive({ type: "file_complete", transfer_id: id, ok });
  const ofType = (type: string) => messages.filter(m => m.type === type);
  const offered = async (n = 1) => vi.waitFor(() => expect(ofType("file_offer")).toHaveLength(n));
  return { files, messages, updates, dc, accept, complete, ofType, offered };
}

const file = (size = 4) => new File([new Uint8Array(size)], "sample.bin");
const terminal = (updates: WebFileTransferUpdate[]) =>
  updates.filter(event => !["queued", "active"].includes(event.status));

describe("WebRTC file lifecycle", () => {
  it.each([0, 4])("sends a final marker for an already received %i byte file and waits for confirmation", async n => {
    const { files, updates, offered, accept, complete, ofType } = fixture();
    const sent = files.upload(file(n));
    await offered();
    accept(1, n);
    await vi.waitFor(() => expect(ofType("file_chunk")).toHaveLength(1));
    expect(ofType("file_chunk")[0]).toMatchObject({ offset: n, is_last: true, data_b64: "" });
    expect(updates.at(-1)).toMatchObject({ status: "active", canCancel: false });
    files.cancel(1);
    expect(ofType("file_cancel")).toHaveLength(0);
    complete();
    complete();
    expect(await sent).toBe(1);
    expect(terminal(updates)).toMatchObject([{ status: "completed", sha256Verified: true }]);
  });

  it("cancels a pending offer immediately and ignores late acceptance", async () => {
    const { files, offered, accept, updates, ofType } = fixture();
    const done = files.upload(file());
    await offered();
    files.cancel(1);
    files.cancel(1);
    accept();
    await done;
    expect(ofType("file_cancel")).toHaveLength(1);
    expect(ofType("file_chunk")).toHaveLength(0);
    expect(terminal(updates)).toMatchObject([{ status: "cancelled" }]);
  });

  it("does not send files to a new session when hashing finishes after disconnect", async () => {
    const { files, messages, updates } = fixture();
    const source = file();
    let release!: (b: ArrayBuffer) => void;
    source.arrayBuffer = () => new Promise(resolve => { release = resolve; });
    const sent = files.upload(source);
    files.disconnect();
    release(new ArrayBuffer(4));
    await sent;
    await new Promise(r => setTimeout(r, 10));
    expect(messages).toHaveLength(0);
    expect(terminal(updates)).toMatchObject([{ status: "failed" }]);
  });

  it("keeps at most four uploads on the wire and skips a queued cancellation", async () => {
    const { files, ofType, offered, updates } = fixture();
    const jobs = Array.from({ length: 6 }, () => files.upload(file()));
    await offered(4);
    files.cancel(5);
    files.cancel(1);
    await offered(5);
    expect(ofType("file_offer").at(-1)?.transfer_id).toBe(6);
    files.revoke();
    await Promise.all(jobs);
    expect(terminal(updates)).toHaveLength(6);
    expect(ofType("file_cancel")).toHaveLength(5);
  });

  it("stops immediately on a negative peer receipt even while the channel is full", async () => {
    const { files, dc, offered, accept, complete, updates, ofType } = fixture();
    const sent = files.upload(file(80_000));
    await offered();
    dc.bufferedAmount = 300_000;
    accept();
    await new Promise(r => setTimeout(r, 20));
    complete(1, false);
    dc.bufferedAmount = 0;
    await sent;
    await new Promise(r => setTimeout(r, 25));
    expect(terminal(updates)).toMatchObject([{ status: "failed" }]);
    expect(ofType("file_chunk")).toHaveLength(0);
  });

  it("hashes large files incrementally and reports unreadable sources", async () => {
    const { files, offered, updates, ofType } = fixture();
    const source = file(300_000);
    source.arrayBuffer = vi.fn().mockRejectedValue(new Error("whole file read"));
    const done = files.upload(source);
    await offered();
    expect(source.arrayBuffer).not.toHaveBeenCalled();
    expect(ofType("file_offer")[0].sha256_hex).toMatch(/^[a-f0-9]{64}$/);
    files.cancel(1);
    await done;
    const missing = file();
    missing.arrayBuffer = vi.fn().mockRejectedValue(new Error("removed"));
    await files.upload(missing);
    expect(terminal(updates)).toMatchObject([{ status: "cancelled" }, { status: "failed" }]);
  });

  it("attributes Host errors to the matching download, then starts the next download", async () => {
    const { files, ofType, updates } = fixture();
    files.download(3, "sub/file.txt");
    files.download(4, "next");
    expect(ofType("file_browser_download")).toHaveLength(1);
    files.receive({ type: "file_download_start", request_id: 3, total_bytes: 4 });
    files.browserError({ requestId: 3, ok: false, currentPath: "", rootLabel: "", entries: [], error: "revoked" });
    await Promise.resolve();
    expect(ofType("file_browser_download")).toHaveLength(2);
    files.cancel(-4);
    files.receive({ type: "file_download_start", request_id: 4, total_bytes: 4 });
    expect(terminal(updates)).toMatchObject([
      { status: "failed", detail: "revoked", filename: "file.txt" },
      { status: "cancelled", filename: "next" },
    ]);
    expect(updates.at(-1)?.status).toBe("cancelled");
  });

  it.each([
    [1, "YWJj", "Invalid download chunk"],
    [0, "YQ==", "Download size mismatch"],
    [0, "YWJj", "SHA-256 mismatch on download"],
  ] as const)("refuses incomplete or inconsistent downloads at offset %i", (offset, data, detail) => {
    const { files, updates } = fixture();
    files.download(1, "report");
    files.receive({ type: "file_download_start", request_id: 1, total_bytes: 3, sha256_hex: "0".repeat(64) });
    files.receive({ type: "file_download_chunk", request_id: 1, offset, data_b64: data, is_last: true });
    expect(terminal(updates)).toMatchObject([{ status: "failed", detail }]);
  });

  it("settles silent downloads and clears all pending timers on disconnect", async () => {
    vi.useFakeTimers();
    try {
      const { files, updates, ofType } = fixture();
      files.download(7, "unavailable");
      await vi.advanceTimersByTimeAsync(30_001);
      expect(ofType("file_download_cancel")).toHaveLength(1);
      files.download(8, "interrupted");
      files.disconnect();
      expect(terminal(updates)).toMatchObject([{ detail: "Download timed out" }, { detail: "Disconnected" }]);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });
});
