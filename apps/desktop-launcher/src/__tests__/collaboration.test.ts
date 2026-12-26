import { describe, expect, it } from "vitest";
import { normalizeDaemonEvent } from "../tauriBridge";
import {
  joinTarget,
  pairingTarget,
  inviteIsCurrent,
  knownPeerAt,
  pairingRequest,
  collaborationFailure,
  mapMediaStates,
  mapClipboardItems,
  mapNotifications,
  peerAddress,
  pendingFiles,
} from "../collaboration";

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

describe("collaboration connection and trust recovery", () => {
  const peer = {
    device_id: "pl-123456789",
    display_name: "Phone",
    trust_source: "pairing_pin",
    addresses: ["example.invalid", "192.168.1.5", "2001:db8::1"],
    tcp_port: 51999,
    revoked: false,
  };

  it("reconnects pinned peers without reusing an old PIN or assuming the remote streaming port", () => {
    const target = joinTarget(peer);
    expect(target.mode).toBe("reconnect");
    expect(pairingRequest(target, target.host, target.port, "123456")).toEqual({
      tcpAddr: "192.168.1.5:51999",
      pairingPin: undefined,
      expectedDeviceId: peer.device_id,
    });
    expect(pairingRequest({ ...target, id: "" }, target.host, target.port, "")).toBeNull();
  });

  it("requires a fresh PIN and original identity for explicit and revoked pairings", () => {
    for (const target of [joinTarget(peer, true), joinTarget({ ...peer, revoked: true })]) {
      expect(target.mode).toBe("pair-again");
      expect(pairingRequest(target, target.host, target.port, "")).toBeNull();
      expect(pairingRequest(target, target.host, target.port, "00001")).toBeNull();
      expect(pairingRequest(target, "::1", target.port, "000012")).toEqual({
        tcpAddr: "[::1]:51999",
        pairingPin: "000012",
        expectedDeviceId: peer.device_id,
      });
    }
  });

  it("treats legacy known addresses without verified keys as unpaired", () => {
    const legacy = { ...peer, trust_source: "migrated_v02_known_host", tcp_port: 48989 };
    expect(joinTarget(legacy)).toMatchObject({ port: "48990", mode: "pair-again" });
    expect(knownPeerAt("192.168.1.5:48990", [legacy])).toBe(legacy);
  });

  it("only prefills a single unambiguous address, including IPv6", () => {
    const second = { ...peer, device_id: "pl-other" };
    expect(knownPeerAt("[2001:db8::1]:51999", [peer])).toBe(peer);
    expect(knownPeerAt("192.168.1.5:48990", [peer])).toBeUndefined();
    expect(knownPeerAt("192.168.1.5:51999", [peer, second])).toBeUndefined();
    expect(knownPeerAt(null, [peer])).toBeUndefined();
  });

  it("permits an explicitly verified new device at a reused address only in Add device", () => {
    const add = { mode: "pair" as const, id: "", name: "", host: "", port: "48990" };
    const revoked = joinTarget({ ...peer, revoked: true });
    const pinned = joinTarget(peer);
    expect(pairingTarget(add, revoked, false)).toEqual(revoked);
    expect(pairingTarget(pinned, undefined, true)).toEqual(pinned);
    expect(pairingTarget(revoked, pinned, true)).toEqual(revoked);
    const fresh = pairingTarget(add, revoked, true);
    expect(pairingRequest(fresh, revoked.host, revoked.port, "")).toBeNull();
    const request = pairingRequest(fresh, revoked.host, revoked.port, "000123");
    expect(request).not.toBeNull();
    expect(request?.expectedDeviceId).toBeUndefined();
    expect(request?.pairingPin).toHaveLength(6);
  });

  it("hides the invite on consumption, revocation, replacement, pause or missing status", () => {
    const enabled = { collaboration_enabled: true };
    expect(inviteIsCurrent("a", { ...enabled, pairing_generation: "a" })).toBe(true);
    expect(inviteIsCurrent("a", { ...enabled, pairing_generation: "b" })).toBe(false);
    expect(inviteIsCurrent("a", { ...enabled, pairing_generation: null })).toBe(false);
    expect(inviteIsCurrent("a", enabled)).toBe(false);
    expect(inviteIsCurrent("a", { collaboration_enabled: false, pairing_generation: "a" })).toBe(false);
    expect(inviteIsCurrent("", { ...enabled, pairing_generation: "" })).toBe(false);
  });

  it("distinguishes stale pairings from identity failures, rate limits and policy errors", () => {
    expect(collaborationFailure("peer rejected control plane handshake (PinRequired)", true).pairAgain).toBe(true);
    expect(collaborationFailure("outbound peer is not trusted or was revoked locally", false).pairAgain).toBe(
      true,
    );
    expect(collaborationFailure("invalid certificate: identity mismatch", true).pairAgain).toBe(false);
    expect(collaborationFailure("RateLimited", true).message).toContain("稍后");
    expect(collaborationFailure("permission_denied", true).message).toContain("设备与权限");
    expect(collaborationFailure("connection refused", true).message).toContain("48990");
    expect(collaborationFailure("timeout", true).message).not.toContain("播放器");
    expect(
      collaborationFailure("background PrismLink user-session daemon is not reachable", false).message,
    ).toContain("daemon");
    expect(collaborationFailure("bad input 123456", true).message).not.toContain("123456");
    expect(
      collaborationFailure(
        "[ERR_PAKE_PIN_INVALID] Pairing code verification failed (wrong or expired PIN)",
        false,
      ).pairAgain,
    ).toBe(true);
    expect(
      collaborationFailure(
        "[ERR_PROTOCOL_UPGRADE_REQUIRED] plaintext PIN pairing is disabled; please upgrade both devices to PAKE pairing",
        false,
      ).message,
    ).toContain("Update PrismLink");
    expect(
      collaborationFailure(
        "[ERR_IDENTITY_MISMATCH] peer NodeId mismatch: expected a, got b",
        false,
      ).pairAgain,
    ).toBe(false);
  });

  it("normalizes Rust DaemonIpcEvent snake_case wire payloads and drops heartbeats", () => {
    expect(normalizeDaemonEvent({ event: "clipboard_changed" })).toEqual({ event: "clipboard_changed" });
    expect(normalizeDaemonEvent({ event: "pairing_generation_changed" })).toEqual({
      event: "pairing_generation_changed",
    });
    expect(normalizeDaemonEvent({ event: "peers_changed" })).toEqual({ event: "peers_changed" });
    expect(normalizeDaemonEvent({ event: "config_reloaded" })).toEqual({ event: "config_reloaded" });
    expect(normalizeDaemonEvent({ event: "heartbeat" })).toBeNull();
    expect(normalizeDaemonEvent({ event: "unknown_event" })).toBeNull();
  });
});
