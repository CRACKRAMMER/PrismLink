import React, { useCallback, useEffect, useRef, useState } from "react";
import { KeyRound, RefreshCw, Smartphone, Wifi } from "lucide-react";
import {
  Button,
  CollaborationHub,
  Input,
  useToast,
  type ClipboardHistoryItemDto,
  type PairedPeerDeviceDto,
  type PeerMediaStateDto,
  type PerPeerAclDto,
  type SyncedNotificationDto,
} from "@prismlink/ui";
import {
  adbDetectUsbDevices,
  adbDiscoverWireless,
  adbPairWireless,
  daemonGetStatus,
  daemonIssuePin,
  daemonListPairedDevices,
  daemonPluginAction,
  daemonRingPeer,
  daemonUpdatePeerAcl,
} from "../tauriBridge";

export interface DesktopCollaborationPanelProps {
  zh: boolean;
}

interface DiscoveredAdbEndpoint {
  instance_name: string;
  addrs: string[];
}

interface RawClipboardHistoryItem {
  item_id?: string;
  origin_device_id?: string;
  origin_device_name?: string;
  created_at_ms?: number;
  kind?: string;
  mime_type?: string;
  byte_len?: number;
  preview_text?: string;
  inline_text?: string | null;
  thumbnail_bytes?: number[];
  thumbnail_mime?: string;
  thumbnail_data_url?: string | null;
  local_blob_ready?: boolean;
}

interface RawNotificationAction {
  action_id?: string;
  supports_inline_reply?: boolean;
}

interface RawSyncedNotification {
  from_device_id?: string;
  notif_key?: string;
  package_name?: string;
  app_name?: string;
  title?: string;
  body?: string;
  post_time_ms?: number;
  has_content_intent?: boolean;
  actions?: RawNotificationAction[];
  can_inline_reply?: boolean;
  reply_action_id?: string;
}

const ALLOWED_THUMBNAIL_MIMES = new Set(["image/webp", "image/png", "image/jpeg"]);

function bytesToSafeDataUrl(bytes?: number[], mime?: string): string | null {
  if (!Array.isArray(bytes) || bytes.length === 0 || bytes.length > 65_536) {
    return null;
  }
  const safeMime = mime && ALLOWED_THUMBNAIL_MIMES.has(mime.toLowerCase()) ? mime.toLowerCase() : null;
  if (!safeMime) {
    return null;
  }
  let binary = "";
  for (let i = 0; i < bytes.length; i += 1) {
    binary += String.fromCharCode(bytes[i] & 0xff);
  }
  try {
    return `data:${safeMime};base64,${window.btoa(binary)}`;
  } catch {
    return null;
  }
}

function normalizeClipboardKind(kind?: string): "text" | "image" | "rich_text" {
  const lower = (kind ?? "").toLowerCase();
  if (lower === "image") return "image";
  if (lower === "rich_text" || lower === "richtext") return "rich_text";
  return "text";
}

function mapClipboardItems(raw: unknown): ClipboardHistoryItemDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as RawClipboardHistoryItem[]).map((item) => ({
    item_id: item.item_id ?? "",
    origin_device_id: item.origin_device_id ?? "",
    origin_device_name: item.origin_device_name ?? "",
    created_at_ms: Number(item.created_at_ms ?? 0),
    kind: normalizeClipboardKind(item.kind),
    mime_type: item.mime_type ?? "text/plain",
    byte_len: Number(item.byte_len ?? 0),
    preview_text: item.preview_text ?? "",
    inline_text: item.inline_text ?? null,
    thumbnail_data_url: item.thumbnail_data_url ?? bytesToSafeDataUrl(item.thumbnail_bytes, item.thumbnail_mime),
    local_blob_ready: Boolean(item.local_blob_ready),
  }));
}

function mapNotifications(raw: unknown): SyncedNotificationDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as RawSyncedNotification[]).map((n) => {
    const replyAction = Array.isArray(n.actions)
      ? n.actions.find((a) => Boolean(a?.supports_inline_reply && a?.action_id))
      : undefined;
    return {
      from_device_id: n.from_device_id ?? "",
      notif_key: n.notif_key ?? "",
      package_name: n.package_name ?? "",
      app_name: n.app_name ?? "",
      title: n.title ?? "",
      body: n.body ?? "",
      post_time_ms: Number(n.post_time_ms ?? 0),
      has_content_intent: Boolean(n.has_content_intent),
      can_inline_reply: Boolean(n.can_inline_reply ?? replyAction),
      reply_action_id: n.reply_action_id ?? replyAction?.action_id,
    };
  });
}

function mapMediaStates(raw: unknown): PeerMediaStateDto[] {
  if (!Array.isArray(raw)) return [];
  return (raw as Partial<PeerMediaStateDto>[]).map((m) => ({
    device_id: m.device_id ?? "",
    player_name: m.player_name ?? "",
    title: m.title ?? "",
    artist: m.artist ?? "",
    album: m.album ?? "",
    playback_state: m.playback_state ?? "stopped",
    position_ms: Number(m.position_ms ?? 0),
    duration_ms: Number(m.duration_ms ?? 0),
    volume_pct: Number(m.volume_pct ?? 50),
    muted: Boolean(m.muted),
  }));
}

export const DesktopCollaborationPanel: React.FC<DesktopCollaborationPanelProps> = ({ zh }) => {
  const { pushToast } = useToast();
  const [loading, setLoading] = useState(false);
  const [daemonStatus, setDaemonStatus] = useState<Record<string, unknown> | null>(null);
  const [daemonError, setDaemonError] = useState<string | null>(null);
  const [pairingPin, setPairingPin] = useState<string | null>(null);

  const [peers, setPeers] = useState<PairedPeerDeviceDto[]>([]);
  const [clipboardItems, setClipboardItems] = useState<ClipboardHistoryItemDto[]>([]);
  const [notifications, setNotifications] = useState<SyncedNotificationDto[]>([]);
  const [mediaStates, setMediaStates] = useState<PeerMediaStateDto[]>([]);

  const [adbBusy, setAdbBusy] = useState(false);
  const [adbPairingList, setAdbPairingList] = useState<DiscoveredAdbEndpoint[]>([]);
  const [adbConnectList, setAdbConnectList] = useState<DiscoveredAdbEndpoint[]>([]);
  const [usbDevices, setUsbDevices] = useState<string[]>([]);
  const [adbHost, setAdbHost] = useState("");
  const [adbPort, setAdbPort] = useState("");
  const [adbCode, setAdbCode] = useState("");

  const mountedRef = useRef(true);
  const inFlightRef = useRef(false);
  const reqIdRef = useRef(0);
  const pinTimerRef = useRef<number | null>(null);

  const refreshAll = useCallback(async () => {
    if (inFlightRef.current || !mountedRef.current) return;
    inFlightRef.current = true;
    const reqId = ++reqIdRef.current;
    setLoading(true);
    try {
      // Probe daemon reachability FIRST so a cold-start spawn occurs at most once
      // instead of queuing 4 parallel spawns under the backend spawn lock.
      const status = await daemonGetStatus();
      if (!mountedRef.current || reqId !== reqIdRef.current) return;

      const [rawPeers, rawClips, rawNotifs, rawMedia] = await Promise.all([
        daemonListPairedDevices().catch(() => []),
        daemonPluginAction("core.clipboard", "list").catch(() => []),
        daemonPluginAction("core.notification", "list").catch(() => []),
        daemonPluginAction("core.media", "list").catch(() => []),
      ]);
      if (!mountedRef.current || reqId !== reqIdRef.current) return;

      setDaemonStatus(status);
      setDaemonError(null);
      setPeers(
        (rawPeers ?? []).map((entry) => ({
          device_id: entry.record.device_id,
          display_name: entry.record.display_name,
          platform_os: entry.record.platform_os,
          connected: entry.connected,
          via_relay: entry.via_relay,
          revoked: entry.record.revoked,
          acl: entry.record.acl,
          telemetry: entry.telemetry ?? null,
        })),
      );
      setClipboardItems(mapClipboardItems(rawClips));
      setNotifications(mapNotifications(rawNotifs));
      setMediaStates(mapMediaStates(rawMedia));
    } catch (err) {
      if (!mountedRef.current || reqId !== reqIdRef.current) return;
      setDaemonError(err instanceof Error ? err.message : String(err));
    } finally {
      inFlightRef.current = false;
      if (mountedRef.current && reqId === reqIdRef.current) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    mountedRef.current = true;
    let pollTimer: number | null = null;
    const scheduleNext = () => {
      if (!mountedRef.current) return;
      pollTimer = window.setTimeout(async () => {
        await refreshAll();
        scheduleNext();
      }, 6000);
    };
    void refreshAll().finally(scheduleNext);
    return () => {
      mountedRef.current = false;
      if (pollTimer !== null) {
        window.clearTimeout(pollTimer);
      }
      if (pinTimerRef.current !== null) {
        window.clearTimeout(pinTimerRef.current);
        pinTimerRef.current = null;
      }
    };
  }, [refreshAll]);

  const reportActionError = useCallback(
    (titleZh: string, titleEn: string, err: unknown) => {
      pushToast({
        tone: "error",
        title: zh ? titleZh : titleEn,
        message: err instanceof Error ? err.message : String(err),
      });
    },
    [pushToast, zh],
  );

  const handleIssuePin = async () => {
    try {
      const res = await daemonIssuePin();
      const pin = typeof res?.pin === "string" ? res.pin : "";
      if (pin) {
        if (!mountedRef.current) return;
        setPairingPin(pin);
        if (pinTimerRef.current !== null) {
          window.clearTimeout(pinTimerRef.current);
        }
        pinTimerRef.current = window.setTimeout(() => {
          if (mountedRef.current) {
            setPairingPin(null);
          }
          pinTimerRef.current = null;
        }, 60_000);
        pushToast({
          tone: "success",
          title: zh ? `协同配对码：${pin}` : `Sync Pairing PIN: ${pin}`,
          message: zh ? "60 秒内有效，可供其它设备配对常驻协同总线。" : "Valid for 60s for persistent collaboration pairing.",
        });
      }
    } catch (err) {
      reportActionError("生成协同配对码失败", "Failed to issue sync PIN", err);
    }
  };

  const handleUpdateAcl = async (deviceId: string, acl: PerPeerAclDto) => {
    setPeers((prev) => prev.map((p) => (p.device_id === deviceId ? { ...p, acl } : p)));
    try {
      await daemonUpdatePeerAcl(deviceId, acl);
    } catch (err) {
      reportActionError("更新设备权限失败", "Failed to update peer ACL", err);
      void refreshAll();
    }
  };

  const handleRingPeer = async (deviceId: string) => {
    try {
      await daemonRingPeer(deviceId, 10, false);
      pushToast({
        tone: "info",
        title: zh ? "已发送查找设备响铃指令" : "Sent Find-Device ring signal",
      });
    } catch (err) {
      reportActionError("发送响铃失败", "Ring request failed", err);
    }
  };

  const handleSelectClipboard = async (item: ClipboardHistoryItemDto) => {
    try {
      if (item.inline_text) {
        await navigator.clipboard.writeText(item.inline_text);
        pushToast({
          tone: "success",
          title: zh ? "已写回本机剪贴板" : "Copied to clipboard",
        });
      } else {
        await daemonPluginAction("core.clipboard", "fetch_blob", {
          device_id: item.origin_device_id,
          item_id: item.item_id,
          apply_to_os: true,
        });
        pushToast({
          tone: "success",
          title: zh ? "已按需拉取原载荷" : "Fetched clipboard payload",
        });
      }
    } catch (err) {
      reportActionError("剪贴板写回失败", "Clipboard fetch failed", err);
    }
  };

  const handleSelectAdbEndpoint = (addr: string) => {
    const idx = addr.lastIndexOf(":");
    if (idx <= 0) return;
    setAdbHost(addr.slice(0, idx).replace(/^\[|\]$/g, ""));
    setAdbPort(addr.slice(idx + 1));
  };

  const handleDiscoverAdb = async () => {
    setAdbBusy(true);
    try {
      const [wireless, usb] = await Promise.all([
        adbDiscoverWireless(2000),
        adbDetectUsbDevices().catch(() => []),
      ]);
      if (!mountedRef.current) return;
      setAdbPairingList(wireless.pairing ?? []);
      setAdbConnectList(wireless.connect ?? []);
      setUsbDevices(usb ?? []);
      pushToast({
        tone: "info",
        title: zh
          ? `发现 ${(wireless.pairing ?? []).length} 个配对端点 / ${(wireless.connect ?? []).length} 个连接端点`
          : `Found ${(wireless.pairing ?? []).length} pairing / ${(wireless.connect ?? []).length} connect ADB endpoints`,
      });
    } catch (err) {
      reportActionError("扫描无线 ADB 失败", "Wireless ADB discovery failed", err);
    } finally {
      if (mountedRef.current) {
        setAdbBusy(false);
      }
    }
  };

  const handlePairAdb = async () => {
    const portNum = Number.parseInt(adbPort, 10);
    if (!adbHost.trim() || !Number.isFinite(portNum) || portNum < 1 || portNum > 65535 || adbCode.trim().length !== 6) {
      pushToast({
        tone: "warn",
        title: zh ? "请填写有效的手机局域网 IP、配对端口和 6 位配对码" : "Enter valid LAN host IP, port, and 6-digit pairing code",
      });
      return;
    }
    setAdbBusy(true);
    try {
      const res = await adbPairWireless(adbHost.trim(), portNum, adbCode.trim());
      if (!mountedRef.current) return;
      setAdbCode("");
      pushToast({
        tone: "success",
        title: zh ? "无线 ADB 配对成功" : "Wireless ADB paired",
        message: res.peer_device_guid ? `GUID: ${res.peer_device_guid}` : undefined,
      });
    } catch (err) {
      reportActionError("无线 ADB 配对失败", "Wireless ADB pairing failed", err);
    } finally {
      if (mountedRef.current) {
        setAdbBusy(false);
      }
    }
  };

  const deviceId = typeof daemonStatus?.device_id === "string" ? daemonStatus.device_id : "";

  return (
    <div className="pl-main-pad pl-view-enter" style={{ display: "grid", gap: "16px" }}>
      <section
        className="pl-section"
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
          padding: "16px 20px",
        }}
      >
        <div style={{ display: "grid", gap: "4px" }}>
          <h2 style={{ margin: 0, fontSize: "17px", fontWeight: 650 }}>
            {zh ? "跨端常驻协同中枢 (PrismLink 2.0)" : "Persistent Cross-Device Sync"}
          </h2>
          <span style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {daemonError
              ? (zh ? `后台常驻服务未就绪：${daemonError}` : `Daemon unavailable: ${daemonError}`)
              : deviceId
                ? (zh
                  ? `常驻控制面已就绪 · 节点 ${deviceId.slice(0, 12)} · 零媒体/GPU 占用`
                  : `Control plane active · Node ${deviceId.slice(0, 12)} · Idle zero GPU`)
                : (zh ? "正在连接用户态后台协同服务…" : "Connecting to user-session peer daemon…")}
          </span>
          {pairingPin && (
            <span style={{ fontSize: "13px", fontFamily: "monospace", color: "var(--accent)", fontWeight: 600 }}>
              {zh ? `当前 6 位协同配对码：${pairingPin}（60 秒有效）` : `Active Sync PIN: ${pairingPin} (60s)`}
            </span>
          )}
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <Button type="button" className="pl-btn pl-btn-secondary" onClick={() => void handleIssuePin()}>
            <KeyRound size={14} aria-hidden="true" />
            <span>{zh ? "生成协同 PIN" : "Issue Sync PIN"}</span>
          </Button>
          <Button type="button" className="pl-btn pl-btn-secondary" disabled={loading} onClick={() => void refreshAll()}>
            <RefreshCw size={14} aria-hidden="true" />
            <span>{zh ? "刷新" : "Refresh"}</span>
          </Button>
        </div>
      </section>

      <CollaborationHub
        peers={peers}
        clipboardItems={clipboardItems}
        notifications={notifications}
        mediaStates={mediaStates}
        onUpdatePeerAcl={(id, acl) => void handleUpdateAcl(id, acl)}
        onRingPeer={(id) => void handleRingPeer(id)}
        onSelectClipboardItem={(item) => void handleSelectClipboard(item)}
        onDismissNotification={(peerId, notifKey) => {
          void daemonPluginAction("core.notification", "dismiss", {
            device_id: peerId,
            notif_key: notifKey,
          })
            .then(() => refreshAll())
            .catch((err) => reportActionError("清除通知失败", "Failed to dismiss notification", err));
        }}
        onReplyNotification={(peerId, notifKey, actionId, replyText) => {
          void daemonPluginAction("core.notification", "reply", {
            device_id: peerId,
            notif_key: notifKey,
            action_id: actionId,
            reply_text: replyText,
          })
            .then(() => {
              pushToast({
                tone: "success",
                title: zh ? "快捷回复已发送" : "Notification reply sent",
              });
            })
            .catch((err) => reportActionError("快捷回复失败", "Failed to send reply", err));
        }}
        onOpenNotificationRemote={(peerId, notifKey, packageName) => {
          void daemonPluginAction("core.notification", "open_remote", {
            device_id: peerId,
            notif_key: notifKey,
            package_name: packageName,
          }).catch((err) => reportActionError("直达手机远控失败", "Failed to open notification remotely", err));
        }}
        onMediaControl={(peerId, command, value) => {
          const payload: Record<string, unknown> = {
            device_id: peerId,
            command,
          };
          if (command === "seek" && typeof value === "number") {
            payload.position_ms = Math.max(0, Math.round(value));
          } else if (command === "set_volume" && typeof value === "number") {
            payload.volume_pct = Math.max(0, Math.min(100, Math.round(value)));
          }
          void daemonPluginAction("core.media", "control", payload)
            .then(() => refreshAll())
            .catch((err) => reportActionError("媒体控制指令失败", "Media control failed", err));
        }}
        onShareUrl={(peerId, url) => {
          void daemonPluginAction("core.fileshare", "share_url", {
            device_id: peerId,
            is_url: true,
            content: url,
            title: url,
            auto_open: true,
          })
            .then(() => {
              pushToast({
                tone: "success",
                title: zh ? "已推送链接到对端设备" : "Shared URL to peer",
              });
            })
            .catch((err) => reportActionError("推送链接失败", "Failed to share URL", err));
        }}
      />

      {/* Built-in Zero-Dependency LAN Wireless ADB Helper for Android Host */}
      <section className="pl-section" style={{ padding: "16px 20px", display: "grid", gap: "12px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Smartphone size={16} aria-hidden="true" />
            <h3 style={{ margin: 0, fontSize: "15px", fontWeight: 600 }}>
              {zh ? "Android 无线 ADB 配对助手（免安装 platform-tools）" : "Android Wireless ADB Helper (Zero platform-tools)"}
            </h3>
          </div>
          <Button type="button" className="pl-btn pl-btn-secondary" disabled={adbBusy} onClick={() => void handleDiscoverAdb()}>
            <Wifi size={14} aria-hidden="true" />
            <span>{zh ? "扫描局域网无线调试" : "Scan LAN Wireless ADB"}</span>
          </Button>
        </div>

        <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-secondary)" }}>
          {zh
            ? "在 Android 手机 PrismLink 的「被控」页开启被控后，手机会通过局域网 mDNS 自动出现在左侧「我的设备」中。如需从电脑辅助配对手机无线调试，请核对手机 IP 后点击下方发现的配对端点或手动填写。"
            : "Once Android Host is enabled in the Android app's Host tab, your phone automatically appears in My Devices via LAN mDNS. Verify your phone's LAN IP before selecting a discovered pairing endpoint below."}
        </p>

        {(adbPairingList.length > 0 || adbConnectList.length > 0 || usbDevices.length > 0) && (
          <div style={{ display: "grid", gap: "6px", fontSize: "12px", fontFamily: "monospace" }}>
            {adbPairingList.map((s) => (
              <div key={`p:${s.instance_name}`} style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}>
                <span>[Pairing] {s.instance_name}:</span>
                {s.addrs.map((addr) => (
                  <Button
                    key={`pbtn:${s.instance_name}:${addr}`}
                    type="button"
                    className="pl-btn pl-btn-secondary"
                    style={{ padding: "2px 8px", fontSize: "11.5px" }}
                    onClick={() => handleSelectAdbEndpoint(addr)}
                  >
                    {addr}
                  </Button>
                ))}
              </div>
            ))}
            {adbConnectList.map((s) => (
              <div key={`c:${s.instance_name}`}>
                [Connect] {s.instance_name}: {s.addrs.join(", ")}
              </div>
            ))}
            {usbDevices.length > 0 && <div>[USB ADB] {usbDevices.join(", ")}</div>}
          </div>
        )}

        <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "center" }}>
          <Input
            value={adbHost}
            onChange={(e) => setAdbHost(e.currentTarget.value)}
            placeholder={zh ? "手机局域网 IP (如 192.168.1.50)" : "Phone LAN IP"}
            style={{ minWidth: "180px", flex: 1 }}
          />
          <Input
            value={adbPort}
            onChange={(e) => setAdbPort(e.currentTarget.value.replace(/\D/g, "").slice(0, 5))}
            placeholder={zh ? "配对端口" : "Pair Port"}
            style={{ width: "110px" }}
          />
          <Input
            value={adbCode}
            onChange={(e) => setAdbCode(e.currentTarget.value.replace(/\D/g, "").slice(0, 6))}
            placeholder={zh ? "6 位配对码" : "6-Digit Code"}
            style={{ width: "120px" }}
          />
          <Button type="button" className="pl-btn pl-btn-primary" disabled={adbBusy} onClick={() => void handlePairAdb()}>
            {zh ? "无线配对" : "Pair"}
          </Button>
        </div>
      </section>
    </div>
  );
};
