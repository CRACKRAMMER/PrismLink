import crypto from "node:crypto";
import { describe, expect, it } from "vitest";
import { IncrementalSha256, sha256FallbackHex } from "../webrtc";

describe("IncrementalSha256 & sha256FallbackHex", () => {
  it("matches Node FIPS 180-4 SHA-256 across empty, block-boundary, and multi-chunk inputs", () => {
    const lengths = [0, 1, 55, 56, 57, 63, 64, 65, 119, 120, 128, 1000, 131073];
    for (const len of lengths) {
      const buf = crypto.randomBytes(len);
      const expected = crypto.createHash("sha256").update(buf).digest("hex");

      expect(sha256FallbackHex(new Uint8Array(buf))).toBe(expected);

      const hasher = new IncrementalSha256();
      for (let off = 0; off < buf.length; off += 17) {
        hasher.update(new Uint8Array(buf.subarray(off, Math.min(buf.length, off + 17))));
      }
      expect(hasher.digestHex()).toBe(expected);
    }
  });
});
