import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import {
  HostAdminConsole,
  createAdminEventBatcher,
  resolveAdminRefreshTargets,
} from "../components/HostAdminConsole";
import { RoomChatTab } from "../components/RoomChatTab";
import { DeviceDetailView } from "../components/DeviceDetailView";
import { PrismUiProvider } from "../i18n";
import type { HostAdminAdapter } from "../types";
import type { PairedPeerDeviceDto } from "../components/collaborationTypes";

function stubAdapter(): HostAdminAdapter {
  return {
    getOverview: vi.fn(),
    getPinStatus: vi.fn(),
    issuePin: vi.fn(),
    listDevices: vi.fn(),
    revokeDevice: vi.fn(),
    disconnectSession: vi.fn(),
    getHealth: vi.fn(),
    updateSettings: vi.fn(),
    listRoomChat: vi.fn(),
    sendRoomChat: vi.fn(),
    clearRoomChat: vi.fn(),
  };
}

describe("Room Chat Tab & Simplified Permissions", () => {
  it("places Room Chat tab immediately right of Pairing & Trusted Devices in both ops and full modes", () => {
    const adapter = stubAdapter();
    for (const mode of ["ops", "full"] as const) {
      const html = renderToStaticMarkup(
        <PrismUiProvider initialLocale="zh-CN">
          <HostAdminConsole adapter={adapter} mode={mode} />
        </PrismUiProvider>,
      );
      const pairIdx = html.indexOf("admin-tab-pair");
      const chatIdx = html.indexOf("admin-tab-chat");
      expect(pairIdx).toBeGreaterThan(-1);
      expect(chatIdx).toBeGreaterThan(pairIdx);
      expect(html).toContain("会议室聊天");
    }
  });

  it("renders RoomChatTab with participants, clear button, and broadcast prompt", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <RoomChatTab
          adapter={stubAdapter()}
          hostName="Arch-Host"
          activeSessions={[
            {
              session_id: "101",
              client_name: "MacBook-Pro",
              peer_addr: "192.168.1.20:55000",
              link_profile: "LanDirect",
              transport: "native-udp",
              connected_since_unix: 1800000000,
              is_controller: true,
            },
          ]}
          draft=""
          sending={false}
          onDraftChange={vi.fn()}
          onSend={async () => null}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("会议室广播聊天");
    expect(html).toContain("Arch-Host");
    expect(html).toContain("MacBook-Pro");
    expect(html).toContain("清空记录");
    expect(html).toContain("向会议室发送消息");
  });

  it("hides passwordless reconnect for migrated_v02_known_host and renders custom alias in DeviceDetailView", () => {
    const peer: PairedPeerDeviceDto = {
      device_id: "pl-migrated-1",
      display_name: "Old-Workstation",
      custom_alias: "客厅主力机",
      platform_os: "linux",
      trust_source: "migrated_v02_known_host",
      connected: false,
      via_relay: false,
      revoked: false,
      acl: {
        allow_telemetry: true,
        allow_clipboard: true,
        clipboard_in_app_only: false,
        clipboard_auto_fetch_lan_mb: 4,
        allow_file_share: true,
        allow_notifications: false,
        allow_media_control: true,
        allow_touchpad: false,
        allow_remote_fs: false,
        allow_remote_commands: false,
        incoming_remote_control: "ask",
      },
    };
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <DeviceDetailView
          zh
          peer={peer}
          enabled
          mediaStates={[]}
          onBack={vi.fn()}
          onRenamePeer={vi.fn()}
          onUpdatePeerAcl={vi.fn()}
          onRingPeer={vi.fn()}
          onReconnect={vi.fn()}
          onPairAgain={vi.fn()}
          onMediaControl={vi.fn()}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("协同中心");
    expect(html).toContain("客厅主力机");
    expect(html).toContain("Old-Workstation");
    expect(html).toContain("重新配对");
    expect(html).not.toContain("立即重连");
    expect(html).not.toContain("远控期间");
  });

  it("coalesces burst SSE kinds within 40ms without dropping approvals or pin_status and cleans up on dispose", async () => {
    vi.useFakeTimers();
    try {
      const batches: Array<Set<string>> = [];
      const batcher = createAdminEventBatcher((batch) => {
        batches.push(batch);
      }, 40);

      // Simulate burst: "approvals" followed immediately by "pin_status" within 40ms
      batcher.push("approvals");
      vi.advanceTimersByTime(10);
      batcher.push("pin_status");
      batcher.push("room_chat"); // ignored by admin slice batcher
      vi.advanceTimersByTime(35);

      expect(batches).toHaveLength(1);
      const targets = resolveAdminRefreshTargets(batches[0]);
      expect(targets.approvals).toBe(true);
      expect(targets.pinStatus).toBe(true);
      expect(targets.overview).toBe(false);
      expect(targets.devices).toBe(false);

      // Reconnect "ready" refreshes all slices
      const readyTargets = resolveAdminRefreshTargets(new Set(["ready"]));
      expect(readyTargets).toEqual({
        pinStatus: true,
        overview: true,
        devices: true,
        approvals: true,
      });

      // Dispose cancels pending timer cleanly across 100 rapid cycles
      for (let i = 0; i < 100; i += 1) {
        const b = createAdminEventBatcher(() => {
          throw new Error("disposed batcher must not fire");
        }, 40);
        b.push("overview");
        b.dispose();
      }
      vi.advanceTimersByTime(100);
      batcher.dispose();
    } finally {
      vi.useRealTimers();
    }
  });
});
