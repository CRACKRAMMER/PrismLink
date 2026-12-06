import { describe, expect, it } from "vitest";
import {
  base64ToUint8,
  mapBrowserGamepadToWire,
  sha256FallbackHex,
  uint8ToBase64,
} from "../webrtc";

describe("web client pure crypto, base64, and gamepad helpers", () => {
  it("computes exact FIPS 180-4 SHA-256 digests without crypto.subtle", () => {
    const empty = sha256FallbackHex(new Uint8Array(0));
    expect(empty).toBe("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");

    const abc = sha256FallbackHex(new TextEncoder().encode("abc"));
    expect(abc).toBe("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
  });

  it("round-trips binary buffers through Base64 cleanly", () => {
    const raw = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0xff]);
    const b64 = uint8ToBase64(raw);
    const decoded = base64ToUint8(b64);
    expect(Array.from(decoded)).toEqual(Array.from(raw));
  });

  it("maps W3C standard Gamepad buttons, triggers, and deadzone axes to wire format", () => {
    const buttons = Array.from({ length: 17 }, (_, i) => ({
      pressed: i === 0 || i === 5 || i === 9 || i === 12,
      value: i === 6 ? 0.5 : i === 7 ? 1.0 : 0,
    }));
    const wire = mapBrowserGamepadToWire({ buttons, axes: [0.03, -1.0, 0.5, 0.0] }, 0);
    // A (0), RB (10), Start (6), D-Up (11)
    expect(wire.buttons).toBe((1 << 0) | (1 << 10) | (1 << 6) | (1 << 11));
    expect(wire.lx).toBe(0); // inside 0.08 deadzone
    expect(wire.ly).toBe(-32767);
    expect(wire.rx).toBe(16384);
    expect(wire.lt).toBe(32768);
    expect(wire.rt).toBe(65535);
  });
});
