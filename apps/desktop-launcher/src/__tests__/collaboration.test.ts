import { describe, expect, it } from "vitest";
import { mapMediaStates, mapClipboardItems, mapNotifications, peerAddress, pendingFiles } from "../collaboration";

describe("local IPC decoding", () => {
  it("keeps scoped IPv6 brackets and rejects invalid numeric addresses and ports", () => {
    expect(peerAddress("[2001:db8::1]", "48990")).toBe("[2001:db8::1]:48990");
    expect(peerAddress("::1", "1")).toBe("[::1]:1");
    expect(peerAddress("192.168.1.22", "48990")).toBe("192.168.1.22:48990");
    for (const bad of ["10.0.01.2", "256.0.0.1", "example.com", "10.0.0.1:80", ":::"]) {
      expect(peerAddress(bad, "48990")).toBeNull();
    }
    for (const bad of ["0", "65536", "-1", "1e2", ""]) expect(peerAddress("127.0.0.1", bad)).toBeNull();
  });

  it("never rounds or fabricates a transfer ID", () => {
    const f = { device_id: "a", filename: "abc.txt", total_bytes: 23, transfer_id: "18446744073709551615" };
    expect(
      pendingFiles([
        null,
        f,
        { ...f, transfer_id: 123 },
        { ...f, transfer_id: "18446744073709551616" },
        { ...f, transfer_id: "0x1" },
      ]),
    ).toEqual([f]);
  });

  it("retains player identity, supported commands and per-peer errors", () => {
    const states = mapMediaStates([
      {
        device_id: "laptop",
        player_id: "p",
        title: "A",
        can_play_pause: true,
        can_seek: true,
        cover_thumbnail: [0, 255],
        cover_mime: "image/png",
      },
      { device_id: "phone", error_code: "permission_denied" },
    ]);
    expect(states[0]).toMatchObject({
      player_id: "p",
      can_play_pause: true,
      can_seek: true,
      can_next: false,
      cover_data_url: "data:image/png;base64,AP8=",
    });
    expect(states[1]).toMatchObject({ player_id: "", error_code: "permission_denied", can_play_pause: false });
    expect(mapMediaStates([{ cover_thumbnail: [1], cover_mime: "image/svg+xml" }])[0].cover_data_url).toBeNull();
    expect(
      mapClipboardItems([{ thumbnail_bytes: [-1], thumbnail_mime: "image/png" }])[0].thumbnail_data_url,
    ).toBeNull();
    expect(
      mapNotifications([{ actions: [{ action_id: "r", supports_inline_reply: true }] }])[0].reply_action_id,
    ).toBe("r");
  });
});
