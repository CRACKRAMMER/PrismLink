import { describe, expect, it } from "vitest";
import { formatHostPort, parsePairUri, translateErrorToGuide } from "../pairUri";

describe("parsePairUri", () => {
  it("parses compact multi-candidate pair URI with PIN and future expiry", () => {
    const futureExp = Math.floor(Date.now() / 1000) + 300;
    const parsed = parsePairUri(
      `prismlink://pair?v=1&hid=pl-11223344-55667788&name=Studio%20Linux&addrs=192.168.1.10,[fd7a::1]&tcp=48989&udp=48990&pin=654321&exp=${futureExp}`,
    );
    expect(parsed).not.toBeNull();
    expect(parsed?.hid).toBe("pl-11223344-55667788");
    expect(parsed?.hostName).toBe("Studio Linux");
    expect(parsed?.addrs).toEqual(["192.168.1.10", "fd7a::1"]);
    expect(parsed?.pin).toBe("654321");
    expect(parsed?.expired).toBe(false);
    expect(parsed?.scope).not.toBe("collab");
  });

  it("parses scope=collab, relay hint, and formats IPv4/IPv6 host:port cleanly", () => {
    const futureExp = Math.floor(Date.now() / 1000) + 300;
    const parsed = parsePairUri(
      `prismlink://pair?v=1&hid=pl-aabbccdd-11223344&addrs=fd7a::2&tcp=48990&udp=48990&pin=123456&exp=${futureExp}&scope=collab&relay=relay.example.com:48995`,
    );
    expect(parsed?.scope).toBe("collab");
    expect(parsed?.relay).toBe("relay.example.com:48995");
    expect(formatHostPort("192.168.1.10", 48989)).toBe("192.168.1.10:48989");
    expect(formatHostPort("fd7a::2", 48990)).toBe("[fd7a::2]:48990");
    expect(formatHostPort("[fd7a::2]", 48990)).toBe("[fd7a::2]:48990");
  });

  it("marks past expiry, handles uppercase scheme, and rejects invalid schemes", () => {
    const expired = parsePairUri("prismlink://pair?v=1&hid=pl-11223344&exp=1000");
    expect(expired?.expired).toBe(true);
    const upper = parsePairUri("PRISMLINK://PAIR?v=1&hid=pl-11223344&addrs=192.168.1.9&scope=collab");
    expect(upper?.hid).toBe("pl-11223344");
    expect(upper?.scope).toBe("collab");
    expect(parsePairUri("https://example.com")).toBeNull();
    expect(parsePairUri("prismlink://pair?v=1&hid=short")).toBeNull();
  });
});

describe("translateErrorToGuide", () => {
  it("offers explicit re-pairing for revoked peers without suggesting an approval bypass", () => {
    const guide = translateErrorToGuide("authentication rejected: Device revoked. Pair again in Collaboration.", "zh-CN");
    expect(guide.code).toBe("DEVICE_REVOKED");
    expect(guide.primaryActionKind).toBe("open_collaboration");
    expect(guide.fixSteps.join(" ")).toContain("审批");
    expect(translateErrorToGuide("generate a new PIN", "en").code).not.toBe("PIN_RATE_LIMITED");
    expect(translateErrorToGuide("RateLimited", "en").code).toBe("PIN_RATE_LIMITED");
  });

  it("maps security, approval, password, and network errors accurately", () => {
    expect(translateErrorToGuide("HTTP 429 too_many_attempts", "en").code).toBe("PIN_RATE_LIMITED");
    expect(translateErrorToGuide("approval_denied: operator declined", "zh-CN").code).toBe("APPROVAL_DENIED");
    expect(translateErrorToGuide("Invalid unattended password (401)", "en").code).toBe("PASSWORD_INVALID");
    expect(translateErrorToGuide("401 invalid_pin", "en").code).toBe("PIN_INVALID");
    expect(translateErrorToGuide("[ERR_PAKE_PIN_INVALID] Pairing code verification failed", "zh-CN").code).toBe("PIN_INVALID");
    expect(translateErrorToGuide("invalid or expired pairing PIN", "en").code).toBe("PIN_INVALID");
    expect(translateErrorToGuide("[ERR_PROTOCOL_UPGRADE_REQUIRED] plaintext PIN rejected", "zh-CN").code).toBe("PROTOCOL_UPGRADE_REQUIRED");
    expect(translateErrorToGuide("host skipped PAKE challenge during PIN pairing", "en").code).toBe("PROTOCOL_UPGRADE_REQUIRED");
    expect(translateErrorToGuide("Relayed via DERP", "en").code).toBe("TAILSCALE_DERP");
    expect(translateErrorToGuide("peer identity mismatch", "en").code).toBe("HOST_IDENTITY_MISMATCH");
    expect(translateErrorToGuide("session_already_connecting", "zh-CN").code).toBe("SESSION_ALREADY_CONNECTING");
    expect(translateErrorToGuide("session_already_active", "en").code).toBe("SESSION_ALREADY_ACTIVE");
  });
});
