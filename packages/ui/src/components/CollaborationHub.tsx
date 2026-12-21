import { useState } from "react";
import { Button, Card, Input, Select, Slider, Switch } from "../controls";

export type IncomingRemotePolicyDto = "deny" | "ask" | "unattended";

export interface PerPeerAclDto {
  allow_telemetry: boolean;
  allow_clipboard: boolean;
  clipboard_in_app_only: boolean;
  clipboard_auto_fetch_lan_mb: number;
  allow_file_share: boolean;
  allow_notifications: boolean;
  allow_media_control: boolean;
  allow_touchpad: boolean;
  allow_remote_fs: boolean;
  allow_remote_commands: boolean;
  incoming_remote_control: IncomingRemotePolicyDto;
}

export interface PeerDeviceTelemetryDto {
  online: boolean;
  battery_percent: number;
  is_charging: boolean;
  network_type: string;
  remote_host_ready: boolean;
  android_host_tier: "none" | "shell_adb" | "shizuku" | "root" | string;
  screen_locked: boolean;
}

export interface PairedPeerDeviceDto {
  device_id: string;
  display_name: string;
  platform_os: string;
  connected: boolean;
  via_relay: boolean;
  revoked: boolean;
  acl: PerPeerAclDto;
  telemetry?: PeerDeviceTelemetryDto | null;
}

export interface ClipboardHistoryItemDto {
  item_id: string;
  origin_device_id: string;
  origin_device_name: string;
  created_at_ms: number;
  kind: "text" | "image" | "rich_text";
  mime_type: string;
  byte_len: number;
  preview_text: string;
  inline_text?: string | null;
  thumbnail_data_url?: string | null;
  local_blob_ready: boolean;
}

export interface SyncedNotificationDto {
  from_device_id: string;
  notif_key: string;
  package_name: string;
  app_name: string;
  title: string;
  body: string;
  post_time_ms: number;
  has_content_intent: boolean;
  can_inline_reply: boolean;
  reply_action_id?: string;
}

export interface PeerMediaStateDto {
  device_id: string;
  player_name: string;
  title: string;
  artist: string;
  album: string;
  playback_state: "playing" | "paused" | "stopped" | string;
  position_ms: number;
  duration_ms: number;
  volume_pct: number;
  muted: boolean;
}

export interface CollaborationHubProps {
  peers: PairedPeerDeviceDto[];
  clipboardItems: ClipboardHistoryItemDto[];
  notifications: SyncedNotificationDto[];
  mediaStates: PeerMediaStateDto[];
  onUpdatePeerAcl: (deviceId: string, acl: PerPeerAclDto) => void;
  onRingPeer: (deviceId: string) => void;
  onSelectClipboardItem: (item: ClipboardHistoryItemDto) => void;
  onDismissNotification: (deviceId: string, notifKey: string) => void;
  onReplyNotification: (deviceId: string, notifKey: string, actionId: string, text: string) => void;
  onOpenNotificationRemote: (deviceId: string, notifKey: string, packageName: string) => void;
  onMediaControl: (deviceId: string, command: string, value?: number) => void;
  onShareUrl?: (deviceId: string, url: string) => void;
}

export function CollaborationHub({
  peers,
  clipboardItems,
  notifications,
  mediaStates,
  onUpdatePeerAcl,
  onRingPeer,
  onSelectClipboardItem,
  onDismissNotification,
  onReplyNotification,
  onOpenNotificationRemote,
  onMediaControl,
  onShareUrl,
}: CollaborationHubProps) {
  const [replyDrafts, setReplyDrafts] = useState<Record<string, string>>({});
  const [shareUrlInput, setShareUrlInput] = useState("");
  const [selectedPeerId, setSelectedPeerId] = useState<string>(peers[0]?.device_id ?? "");

  const activeTargetPeer = selectedPeerId || peers[0]?.device_id || "";

  return (
    <div className="pl-collab-hub" data-testid="collaboration-hub" style={{ display: "grid", gap: 16 }}>
      {/* Section 1: Paired Peer Devices & Per-Peer ACL */}
      <Card style={{ padding: 16 }}>
        <h3 style={{ margin: "0 0 12px", fontSize: 15 }}>已配对协同设备与权限 (Per-Peer ACL)</h3>
        {peers.length === 0 ? (
          <p style={{ margin: 0, opacity: 0.7, fontSize: 13 }}>暂无已配对协同设备。</p>
        ) : (
          <div style={{ display: "grid", gap: 12 }}>
            {peers.map((peer) => (
              <div
                key={peer.device_id}
                data-testid={`peer-acl-card-${peer.device_id}`}
                style={{
                  border: "1px solid var(--pl-border, rgba(128,128,128,0.25))",
                  borderRadius: 10,
                  padding: 12,
                  display: "grid",
                  gap: 10,
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 8 }}>
                  <div>
                    <strong>{peer.display_name}</strong>{" "}
                    <span style={{ fontSize: 12, opacity: 0.75 }}>
                      ({peer.platform_os} · {peer.connected ? (peer.via_relay ? "Relay" : "在线") : "离线"})
                    </span>
                    {peer.telemetry && peer.telemetry.battery_percent <= 100 && (
                      <span style={{ marginLeft: 8, fontSize: 12 }}>
                        🔋 {peer.telemetry.battery_percent}%{peer.telemetry.is_charging ? " ⚡" : ""}
                      </span>
                    )}
                    {peer.telemetry && peer.telemetry.android_host_tier !== "none" && (
                      <span style={{ marginLeft: 8, fontSize: 12 }}>
                        [Android Host: {peer.telemetry.android_host_tier}]
                      </span>
                    )}
                  </div>
                  <Button
                    type="button"
                    onClick={() => onRingPeer(peer.device_id)}
                    disabled={!peer.connected}
                  >
                    响铃找设备
                  </Button>
                </div>

                <div style={{ display: "flex", flexWrap: "wrap", gap: 14, alignItems: "center", fontSize: 13 }}>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>剪贴板</span>
                    <Switch
                      checked={peer.acl.allow_clipboard}
                      aria-label={`clipboard-${peer.device_id}`}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, { ...peer.acl, allow_clipboard: e.currentTarget.checked })
                      }
                    />
                  </label>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>仅入内置流</span>
                    <Switch
                      checked={peer.acl.clipboard_in_app_only}
                      aria-label={`clipboard-in-app-only-${peer.device_id}`}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, {
                          ...peer.acl,
                          clipboard_in_app_only: e.currentTarget.checked,
                        })
                      }
                    />
                  </label>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>文件互传</span>
                    <Switch
                      checked={peer.acl.allow_file_share}
                      aria-label={`fileshare-${peer.device_id}`}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, { ...peer.acl, allow_file_share: e.currentTarget.checked })
                      }
                    />
                  </label>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>通知同步</span>
                    <Switch
                      checked={peer.acl.allow_notifications}
                      aria-label={`notifications-${peer.device_id}`}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, { ...peer.acl, allow_notifications: e.currentTarget.checked })
                      }
                    />
                  </label>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>媒体控制</span>
                    <Switch
                      checked={peer.acl.allow_media_control}
                      aria-label={`media-${peer.device_id}`}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, { ...peer.acl, allow_media_control: e.currentTarget.checked })
                      }
                    />
                  </label>
                  <label style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <span>入站远控策略</span>
                    <Select
                      aria-label={`remote-policy-${peer.device_id}`}
                      value={peer.acl.incoming_remote_control}
                      onChange={(e) =>
                        onUpdatePeerAcl(peer.device_id, {
                          ...peer.acl,
                          incoming_remote_control: e.currentTarget.value as IncomingRemotePolicyDto,
                        })
                      }
                    >
                      <option value="deny">禁止 (Deny)</option>
                      <option value="ask">每次确认 (Ask)</option>
                      <option value="unattended">无人值守 (Unattended)</option>
                    </Select>
                  </label>
                </div>
              </div>
            ))}
          </div>
        )}
      </Card>

      {/* Section 2: Clipboard V2 Stream (50-item history + image thumbnails) */}
      <Card style={{ padding: 16 }}>
        <h3 style={{ margin: "0 0 12px", fontSize: 15 }}>跨端剪贴板流（最近 50 条 · 敏感内容自动过滤）</h3>
        {clipboardItems.length === 0 ? (
          <p style={{ margin: 0, opacity: 0.7, fontSize: 13 }}>剪贴板流为空。</p>
        ) : (
          <div style={{ display: "grid", gap: 8 }}>
            {clipboardItems.slice(0, 20).map((item) => (
              <div
                key={item.item_id}
                data-testid={`clipboard-item-${item.item_id}`}
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 10,
                  padding: "8px 10px",
                  borderRadius: 8,
                  border: "1px solid var(--pl-border, rgba(128,128,128,0.2))",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: 10, minWidth: 0 }}>
                  {item.thumbnail_data_url && (
                    <img
                      src={item.thumbnail_data_url}
                      alt={item.preview_text}
                      style={{ width: 40, height: 40, objectFit: "cover", borderRadius: 4 }}
                    />
                  )}
                  <div style={{ minWidth: 0 }}>
                    <div style={{ fontSize: 12, opacity: 0.7 }}>
                      {item.origin_device_name} · {item.kind} · {Math.max(1, Math.round(item.byte_len / 1024))} KB
                    </div>
                    <div
                      style={{
                        fontSize: 13,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {item.preview_text}
                    </div>
                  </div>
                </div>
                <Button type="button" onClick={() => onSelectClipboardItem(item)}>
                  {item.local_blob_ready ? "复制" : "拉取原图/原文"}
                </Button>
              </div>
            ))}
          </div>
        )}
      </Card>

      {/* Section 3: Phone Notifications + Quick Reply + Deep-Link Remote */}
      <Card style={{ padding: 16 }}>
        <h3 style={{ margin: "0 0 12px", fontSize: 15 }}>跨端通知中心与远控直达</h3>
        {notifications.length === 0 ? (
          <p style={{ margin: 0, opacity: 0.7, fontSize: 13 }}>暂无同步通知。</p>
        ) : (
          <div style={{ display: "grid", gap: 10 }}>
            {notifications.map((n) => (
              <div
                key={`${n.from_device_id}:${n.notif_key}`}
                data-testid={`notif-item-${n.notif_key}`}
                style={{
                  padding: 10,
                  borderRadius: 8,
                  border: "1px solid var(--pl-border, rgba(128,128,128,0.2))",
                  display: "grid",
                  gap: 6,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <strong>
                    [{n.app_name}] {n.title}
                  </strong>
                  <div style={{ display: "flex", gap: 6 }}>
                    {n.has_content_intent && (
                      <Button
                        type="button"
                        onClick={() => onOpenNotificationRemote(n.from_device_id, n.notif_key, n.package_name)}
                      >
                        远控直达
                      </Button>
                    )}
                    <Button
                      type="button"
                      onClick={() => onDismissNotification(n.from_device_id, n.notif_key)}
                    >
                      清除
                    </Button>
                  </div>
                </div>
                <div style={{ fontSize: 13, opacity: 0.85 }}>{n.body}</div>
                {n.can_inline_reply && (
                  <div style={{ display: "flex", gap: 6 }}>
                    <Input
                      aria-label={`reply-input-${n.notif_key}`}
                      placeholder="快捷回复..."
                      value={replyDrafts[n.notif_key] ?? ""}
                      onChange={(e) =>
                        setReplyDrafts((prev) => ({ ...prev, [n.notif_key]: e.currentTarget.value }))
                      }
                    />
                    <Button
                      type="button"
                      onClick={() => {
                        const text = (replyDrafts[n.notif_key] ?? "").trim();
                        if (!text) return;
                        onReplyNotification(n.from_device_id, n.notif_key, n.reply_action_id ?? "reply-0", text);
                        setReplyDrafts((prev) => ({ ...prev, [n.notif_key]: "" }));
                      }}
                    >
                      发送回复
                    </Button>
                  </div>
                )}
              </div>
            ))}
          </div>
        )}
      </Card>

      {/* Section 4: Bidirectional Media Playback & URL Share */}
      <Card style={{ padding: 16, display: "grid", gap: 12 }}>
        <h3 style={{ margin: 0, fontSize: 15 }}>跨端媒体控制与链接推送</h3>
        {mediaStates.map((m) => (
          <div key={m.device_id} style={{ display: "grid", gap: 8 }}>
            <div style={{ fontSize: 13 }}>
              <strong>{m.title || "未播放"}</strong> — {m.artist} ({m.player_name} · {m.playback_state})
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <Button type="button" onClick={() => onMediaControl(m.device_id, "previous")}>
                上一曲
              </Button>
              <Button type="button" onClick={() => onMediaControl(m.device_id, "play_pause")}>
                {m.playback_state === "playing" ? "暂停" : "播放"}
              </Button>
              <Button type="button" onClick={() => onMediaControl(m.device_id, "next")}>
                下一曲
              </Button>
              <Slider
                aria-label={`volume-${m.device_id}`}
                min={0}
                max={100}
                value={m.volume_pct}
                onChange={(e) => onMediaControl(m.device_id, "set_volume", Number(e.currentTarget.value))}
              />
            </div>
          </div>
        ))}
        {onShareUrl && activeTargetPeer && (
          <div style={{ display: "flex", gap: 8, alignItems: "center" }}>
            {peers.length > 1 && (
              <Select
                aria-label="share-url-target"
                value={activeTargetPeer}
                onChange={(e) => setSelectedPeerId(e.currentTarget.value)}
              >
                {peers.map((p) => (
                  <option key={p.device_id} value={p.device_id}>
                    {p.display_name}
                  </option>
                ))}
              </Select>
            )}
            <Input
              aria-label="share-url-input"
              placeholder="输入 https:// 链接推送到对端..."
              value={shareUrlInput}
              onChange={(e) => setShareUrlInput(e.currentTarget.value)}
            />
            <Button
              type="button"
              onClick={() => {
                const url = shareUrlInput.trim();
                if (!url) return;
                onShareUrl(activeTargetPeer, url);
                setShareUrlInput("");
              }}
            >
              推送链接
            </Button>
          </div>
        )}
      </Card>
    </div>
  );
}
