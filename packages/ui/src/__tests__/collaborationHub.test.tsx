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
      {
        item_id: "local-1",
        origin_device_id: "pl-local-self",
        origin_device_name: "This Machine",
        created_at_ms: 1700000000500,
        kind: "text",
        mime_type: "text/plain",
        byte_len: 16,
        preview_text: "Local clipboard note",
        local_blob_ready: true,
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
        player_id: "test-session",
        can_play_pause: true,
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

    const renderHub = (enabled = true, allowRepair = false, focusDeviceId?: string) =>
      renderToStaticMarkup(
        <PrismUiProvider initialLocale="zh-CN">
          <CollaborationHub
            enabled={enabled}
            localDeviceId="pl-local-self"
            focusDeviceId={focusDeviceId}
            onPairAgain={allowRepair ? noop : undefined}
            onReconnect={noop}
            onOpenRemotePeer={noop}
            onRenamePeer={noop}
            onOpenClipboardPopup={noop}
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

    const html = renderHub();
    expect(html).toContain("Pixel 9 Pro");
    expect(html).toContain("88%");
    expect(html).toContain("shell_adb");
    expect(html).toContain("响铃找设备");
    expect(html).toContain("管理");
    expect(html).toContain("独立浮窗");
    expect(html).toContain("Image 1080x2400");
    expect(html).toContain("Local clipboard note");
    expect(html).toContain('class="pl-peer-card-trigger"');
    expect(html).toContain("拉取原图/原文");
    expect(html).toContain("Hello from phone!");
    expect(html).toContain("远控直达");
    expect(html).toContain("发送回复");
    expect(html).toContain("Track One");
    expect(html).toContain("推送链接");

    // Dedicated breadcrumb DeviceDetailView renders when a peer is focused.
    const detail = renderHub(true, false, "pl-peer-1");
    expect(detail).toContain("协同中心");
    expect(detail).toContain("Pixel 9 Pro");
    expect(detail).toContain("远程控制");
    expect(detail).toContain("修改名称");
    expect(detail).toContain('aria-label="Pixel 9 Pro 远控接入审批策略"');
    expect(detail).toContain("本机控制对方");
    expect(detail).toContain("对方控制本机");
    // Connection approval sits ABOVE Everyday Collaboration and "远控期间" is completely removed.
    expect(detail.indexOf("连接审批")).toBeGreaterThan(-1);
    expect(detail.indexOf("日常协同")).toBeGreaterThan(detail.indexOf("连接审批"));
    expect(detail).not.toContain("远控期间");
    expect(detail).not.toContain("会话剪贴板");
    expect(detail).not.toContain("电源操作");

    const paused = renderHub(false);
    expect(paused).toContain("设备与权限");
    expect(paused).not.toContain("Hello from phone!");
    expect(paused).not.toContain("Image 1080x2400");
    expect(paused).not.toContain("Track One");

    peers[0].acl.rules = {
      "media.receive.state": false,
      "notifications.hide_body": true,
      "block.clipboard": true,
    };
    const restricted = renderHub();
    expect(restricted).toContain("已隐藏正文");
    expect(restricted).not.toContain("Hello from phone!");
    expect(restricted).not.toContain("Image 1080x2400");
    expect(restricted).not.toContain("Track One");
    const restrictedDetail = renderHub(true, false, "pl-peer-1");
    expect(restrictedDetail).toContain("对该设备始终禁止");

    peers[0].acl.rules["notifications.block.com.chat"] = true;
    expect(renderHub()).not.toContain("notif-item-0|com.chat|1");
    peers[0].acl.rules = {};
    peers[0].connected = false;
    peers[0].last_dial_error = "connection refused";
    const offline = renderHub(true, true);
    expect(offline).toContain("重新连接");
    expect(offline).toContain("重新配对");
    expect(offline).toContain("connection refused");
    peers[0].connected = true;
    peers[0].revoked = true;
    expect(renderHub()).not.toContain("Pixel 9 Pro");
    const revoked = renderHub(true, true);
    expect(revoked).toContain("已解除配对");
    expect(revoked).toContain("Pixel 9 Pro");
    expect(revoked).toContain("重新配对");
    expect(revoked).not.toContain("peer-acl-card-pl-peer-1");
    expect(revoked).not.toContain("响铃找设备");
    expect(revoked).not.toContain("Hello from phone!");
    expect(revoked).not.toContain("Image 1080x2400");
    expect(revoked).not.toContain("Track One");
    expect(renderHub(false, true)).toContain("启用协同后可重新配对");
  });
});
