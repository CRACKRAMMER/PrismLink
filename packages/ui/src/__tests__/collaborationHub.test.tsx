import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import {
  CollaborationHub,
  type ClipboardHistoryItemDto,
  type PairedPeerDeviceDto,
  type PeerMediaStateDto,
  type SyncedNotificationDto,
} from "../components/CollaborationHub";
import { PrismUiProvider } from "../i18n";

describe("CollaborationHub", () => {
  it("renders Per-Peer ACL, Clipboard V2, Notifications deep-link/reply, and Media controls", () => {
    const noop = vi.fn();

    const peers: PairedPeerDeviceDto[] = [
      {
        device_id: "pl-peer-1",
        display_name: "Pixel 9 Pro",
        platform_os: "android",
        connected: true,
        via_relay: false,
        revoked: false,
        acl: {
          allow_telemetry: true,
          allow_clipboard: true,
          clipboard_in_app_only: false,
          clipboard_auto_fetch_lan_mb: 4,
          allow_file_share: true,
          allow_notifications: true,
          allow_media_control: true,
          allow_touchpad: false,
          allow_remote_fs: false,
          allow_remote_commands: false,
          incoming_remote_control: "ask",
        },
        telemetry: {
          online: true,
          battery_percent: 88,
          is_charging: true,
          network_type: "wifi",
          remote_host_ready: true,
          android_host_tier: "shell_adb",
          screen_locked: false,
        },
      },
    ];

    const clipboardItems: ClipboardHistoryItemDto[] = [
      {
        item_id: "img-1",
        origin_device_id: "pl-peer-1",
        origin_device_name: "Pixel 9 Pro",
        created_at_ms: 1700000000000,
        kind: "image",
        mime_type: "image/png",
        byte_len: 204800,
        preview_text: "Image 1080x2400",
        local_blob_ready: false,
      },
    ];

    const notifications: SyncedNotificationDto[] = [
      {
        from_device_id: "pl-peer-1",
        notif_key: "0|com.chat|1",
        package_name: "com.chat",
        app_name: "Chat",
        title: "Alice",
        body: "Hello from phone!",
        post_time_ms: 1700000001000,
        has_content_intent: true,
        can_inline_reply: true,
        reply_action_id: "reply-0",
      },
    ];

    const mediaStates: PeerMediaStateDto[] = [
      {
        device_id: "pl-peer-1",
        player_name: "Spotify",
        title: "Track One",
        artist: "Artist A",
        album: "Album",
        playback_state: "playing",
        position_ms: 10000,
        duration_ms: 200000,
        volume_pct: 60,
        muted: false,
      },
    ];

    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <CollaborationHub
          peers={peers}
          clipboardItems={clipboardItems}
          notifications={notifications}
          mediaStates={mediaStates}
          onUpdatePeerAcl={noop}
          onRingPeer={noop}
          onSelectClipboardItem={noop}
          onDismissNotification={noop}
          onReplyNotification={noop}
          onOpenNotificationRemote={noop}
          onMediaControl={noop}
          onShareUrl={noop}
        />
      </PrismUiProvider>,
    );

    expect(html).toContain("Pixel 9 Pro");
    expect(html).toContain("88%");
    expect(html).toContain("shell_adb");
    expect(html).toContain("响铃找设备");
    expect(html).toContain("remote-policy-pl-peer-1");
    expect(html).toContain("Image 1080x2400");
    expect(html).toContain("拉取原图/原文");
    expect(html).toContain("Hello from phone!");
    expect(html).toContain("远控直达");
    expect(html).toContain("发送回复");
    expect(html).toContain("Track One");
    expect(html).toContain("推送链接");
  });
});
