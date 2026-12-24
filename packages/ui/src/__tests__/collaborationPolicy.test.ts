import { describe, expect, it } from "vitest";
import {
  mediaAllowed,
  permits,
  selectPlayer,
  shareableUrl,
  validFolder,
  replaceRule,
  presetPatch,
} from "../components/collaborationPolicy";
import type { PeerMediaStateDto, PerPeerAclDto } from "../components/collaborationTypes";

const acl: PerPeerAclDto = {
  allow_media_control: true,
  allow_telemetry: true,
  allow_file_share: true,
  allow_notifications: false,
  allow_clipboard: false,
  allow_remote_commands: false,
  allow_touchpad: false,
  allow_remote_fs: false,
  incoming_remote_control: "ask",
  clipboard_in_app_only: false,
  clipboard_auto_fetch_lan_mb: 4,
};

const state: PeerMediaStateDto = {
  device_id: "phone",
  player_id: "1",
  player_name: "Test",
  can_play_pause: true,
  can_next: true,
  can_mute: true,
  can_volume: true,
  can_seek: true,
  duration_ms: 6000,
  position_ms: 0,
  title: "Song",
  artist: "",
  album: "",
  muted: false,
  playback_state: "playing",
  volume_pct: 50,
};

describe("device authority", () => {
  it("uses directional rules below capability gates and cross-context blocks", () => {
    expect(permits({ ...acl, rules: { "clipboard.send.text": true } }, "clipboard", "send", "text")).toBe(false);
    const perPeer = { ...acl, rules: { "files.receive.file": false } };
    expect(permits(perPeer, "files", "receive", "file")).toBe(false);
    expect(permits(perPeer, "files", "send", "file")).toBe(true);
    expect(permits(perPeer, "files", "receive", "url")).toBe(true);
    expect(
      permits({ ...perPeer, rules: { "block.files": true, "files.send.url": true } }, "files", "send", "url"),
    ).toBe(false);
  });
  it("requires both player support and permission and honors operation aliases", () => {
    const limited = {
      ...acl,
      rules: { "media.send.play": false, "media.send.volume": false, "media.send.mute": false },
    };
    expect(mediaAllowed(limited, state, "pause")).toBe(false);
    expect(mediaAllowed(limited, state, "set_volume")).toBe(false);
    expect(mediaAllowed(limited, state, "unmute")).toBe(false);
    expect(mediaAllowed(limited, state, "next")).toBe(true);
    expect(mediaAllowed(limited, state, "previous")).toBe(false);
    expect(mediaAllowed(acl, { ...state, duration_ms: 0 }, "seek")).toBe(false);
    expect(mediaAllowed({ ...acl, rules: { "media.receive.state": false } }, state, "play")).toBe(false);
    expect(mediaAllowed(acl, { ...state, error_code: "timeout" }, "play")).toBe(false);
  });
  it("never retargets an ended player or selects among multiple active players", () => {
    const second = { ...state, device_id: "tablet" };
    expect(selectPlayer([state, second])).toBeUndefined();
    const target = { device_id: "phone", player_id: "1" };
    expect(selectPlayer([second, state], target)).toBe(state);
    expect(selectPlayer([second], target)).toBeUndefined();
    expect(selectPlayer([state, { ...second, player_id: "", error_code: "unsupported" }])).toBe(state);
  });
  it("excludes executable schemes and credentials from quick sharing", () => {
    expect(shareableUrl("https://example.com/hello")).toBe(true);
    for (const unsafe of ["javascript:alert(1)", "file:///foo", "https://user:pass@example.org", "bad"])
      expect(shareableUrl(unsafe)).toBe(false);
  });
});
describe("advanced settings", () => {
  it("replaces only a single setting and preserves all unrelated restrictions", () => {
    const rules = {
      "files.limit_mb.100": true,
      "files.receive.file": false,
      "block.files": true,
      "files.limit_mb.50": false,
    };
    const current = replaceRule(rules, "files.limit_mb.", "10");
    expect(current).toEqual({ "files.limit_mb.10": true, "files.receive.file": false, "block.files": true });
    expect(replaceRule(current, "files.limit_mb.", "")).toEqual({
      "files.receive.file": false,
      "block.files": true,
    });
    expect({ ...acl, rules, ...presetPatch("media") }).toMatchObject({
      allow_file_share: false,
      allow_media_control: true,
      rules,
    });
    expect({ ...acl, rules, ...presetPatch("private") }).toMatchObject({
      allow_telemetry: false,
      allow_media_control: false,
      rules,
    });
    expect({ ...acl, rules, ...presetPatch("my_device") }).toMatchObject({
      allow_clipboard: true,
      allow_file_share: true,
      allow_notifications: true,
      allow_media_control: true,
      allow_telemetry: true,
      incoming_remote_control: "ask",
      rules,
    });
    expect({ ...acl, rules, ...presetPatch("partner") }).toMatchObject({
      allow_clipboard: false,
      allow_file_share: true,
      allow_notifications: false,
      allow_media_control: true,
      allow_telemetry: true,
      incoming_remote_control: "ask",
      rules,
    });
    expect({ ...acl, rules, ...presetPatch("guest") }).toMatchObject({
      allow_clipboard: false,
      allow_file_share: true,
      allow_notifications: false,
      allow_media_control: false,
      allow_telemetry: false,
      incoming_remote_control: "deny",
      rules,
    });
  });
  it("permits a single folder name, never traversal or device paths", () => {
    for (const n of ["", "文档", "Laptop Files", "New-2"]) expect(validFolder(n)).toBe(true);
    for (const n of [".", "..", "../abc", "/tmp", "abc/def", "NUL", "COM1.txt", "x\\y", "file."])
      expect(validFolder(n)).toBe(false);
  });
});
