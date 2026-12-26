import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { PeerPermissions } from "../components/PeerPermissions";
import { incomingPolicy, presetPatch, remoteActions, remoteRestriction } from "../components/collaborationPolicy";
import type { PerPeerAclDto } from "../components/collaborationTypes";
import { PrismUiProvider } from "../i18n";

const acl: PerPeerAclDto = {
  incoming_remote_control: "ask",
  allow_telemetry: true,
  allow_clipboard: false,
  clipboard_in_app_only: false,
  clipboard_auto_fetch_lan_mb: 0,
  allow_file_share: true,
  allow_notifications: false,
  allow_media_control: true,
  allow_touchpad: false,
  allow_remote_fs: false,
  allow_remote_commands: false,
  rules: { "remote.clipboard": false, "remote.files": false, "remote.power": false, "remote.gamepad": false },
};

describe("Remote session permissions", () => {
  it("keeps migrated restrictions visible after applying a daily preset", () => {
    const migrated = { ...acl, ...presetPatch("my_device") };
    expect(remoteActions.filter((key) => remoteRestriction(migrated, key))).toEqual([
      "gamepad", "clipboard", "files", "power",
    ]);
    const html = renderToStaticMarkup(
      <PrismUiProvider>
        <PeerPermissions
          zh busy={false} update={vi.fn()}
          peer={{ acl: migrated, device_id: "old", display_name: "Test", platform_os: "android",
            connected: true, via_relay: false, revoked: false }}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("4 项受限");
    expect(html).toContain("远控剪贴板");
    expect(html).toContain("远控文件传输");
    expect(html.match(/此设备已关闭/g)).toHaveLength(4);
  });

  it("respects directional restrictions, view-only and remote blocks", () => {
    const current = { ...acl, allow_clipboard: true, rules: { ...acl.rules, "remote.clipboard": true } };
    expect(remoteRestriction(current, "clipboard")).toBeNull();
    expect(remoteRestriction(current, "files")).toBe("off");
    expect(remoteRestriction({ ...current, rules: { "clipboard.receive.image": false } }, "clipboard")).toBe("daily");
    expect(remoteRestriction({ ...current, rules: { "files.send.file": false } }, "files")).toBe("daily");
    expect(remoteRestriction({ ...current, rules: { "remote.input": false } }, "clipboard")).toBe("viewOnly");
    const blocked = { ...current, rules: { "block.remote": true } };
    expect(incomingPolicy(blocked)).toBe("deny");
    expect(remoteRestriction(blocked, "input")).toBe("denied");
  });
});
