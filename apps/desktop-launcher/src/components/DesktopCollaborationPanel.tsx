import { useEffect, useState } from "react";
import { Check, Clipboard, MonitorSmartphone, Pencil, Plus, RefreshCw, X } from "lucide-react";
import {
  Button,
  CollaborationHub,
  Input,
  Switch,
  effectivePeerName,
  useToast,
  type PairedPeerDeviceDto,
  type ParsedPairUri,
  type PerPeerAclDto,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import {
  daemonPluginAction,
  daemonReconnectAll,
  daemonRenamePeer,
  daemonResolveApproval,
  daemonRevokePeer,
  daemonRingPeer,
  daemonSetLocalDeviceName,
  daemonSuppressClipboardText,
  daemonUpdatePeerAcl,
  isTauriRuntime,
  toggleClipboardPopup,
} from "../tauriBridge";
import { collaborationFailure, joinTarget, type JoinTarget } from "../collaboration";
import type { CollaborationDaemonState } from "../hooks/useCollaborationDaemon";
import { CollaborationPairingDialog } from "../modals/CollaborationPairingDialog";

export interface DesktopCollaborationPanelProps {
  zh: boolean;
  daemon: CollaborationDaemonState;
  discoveredHosts?: UnifiedHostCardDto[];
  focusDeviceId?: string | null;
  onClearFocusDevice?: () => void;
  pendingPairUri?: ParsedPairUri | null;
  onConsumePendingPairUri?: () => void;
  onOpenRemotePeer?: (deviceId: string, preferredAddr?: string, platformOs?: string) => void;
}

export function DesktopCollaborationPanel({
  zh,
  daemon,
  discoveredHosts = [],
  focusDeviceId = null,
  onClearFocusDevice,
  pendingPairUri = null,
  onConsumePendingPairUri,
  onOpenRemotePeer,
}: DesktopCollaborationPanelProps) {
  const { pushToast } = useToast();
  const [joining, setJoining] = useState<JoinTarget | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [editingLocalName, setEditingLocalName] = useState(false);
  const [localNameDraft, setLocalNameDraft] = useState("");

  const {
    status,
    error,
    peers,
    clips,
    notifications,
    players,
    target,
    setTarget,
    received,
    files,
    approvals,
    busy,
    mediaBusy,
    sendingTo,
    failed,
    refresh,
    act,
    save,
    toggle,
    runMedia,
    control,
    shareFile,
    copyItem,
  } = daemon;

  const enabled = !!status?.collaboration_enabled;

  useEffect(() => {
    if (!enabled) setJoining(null);
  }, [enabled]);

  useEffect(() => {
    if (!pendingPairUri) return;
    setJoining({
      mode: "pair",
      id: "",
      name: pendingPairUri.hostName ?? "",
      host: pendingPairUri.addrs[0] ?? "",
      port: String(pendingPairUri.tcpPort || 48990),
      pin: pendingPairUri.pin,
      expectedId: pendingPairUri.hid,
    });
    if (status && !status.collaboration_enabled) {
      pushToast({
        tone: "info",
        title: zh ? "请先开启协同以完成配对" : "Enable collaboration to finish pairing",
        message: zh
          ? "已载入协同配对信息，打开上方「启用协同」开关即可连接。"
          : "Pairing link loaded. Turn on Enable collaboration above to connect.",
      });
    }
    onConsumePendingPairUri?.();
  }, [pendingPairUri, onConsumePendingPairUri, status, pushToast, zh]);

  const showJoin = (p: PairedPeerDeviceDto, pairAgain: boolean) => {
    setJoining(joinTarget(p, pairAgain));
    document.querySelector(".pl-co")?.scrollIntoView({ block: "start" });
  };

  const peerName = (id: string) => {
    const found = peers.find((p) => p.device_id === id);
    return found ? effectivePeerName(found) : id;
  };

  const approvalButtons = (resolve: (accepted: boolean) => Promise<unknown>) => (
    <div className="pl-co-row">
      <Button className="pl-btn" disabled={busy} onClick={() => void save(() => resolve(false))}>
        {zh ? "拒绝" : "Decline"}
      </Button>
      <Button className="pl-btn pl-btn-primary" disabled={busy} onClick={() => void save(() => resolve(true))}>
        {zh ? "允许本次" : "Allow once"}
      </Button>
    </div>
  );

  return (
    <div className="pl-main-pad pl-view-enter pl-co">
      <section className="pl-section">
        <div className="pl-co-row">
          <span className="pl-section-icon">
            <MonitorSmartphone size={19} />
          </span>
          <div className="pl-co-grow">
            <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
              <h2 style={{ margin: 0 }}>{zh ? "协同中心" : "Collaboration"}</h2>
              {status?.device_name && !editingLocalName && (
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  style={{ padding: "2px 8px", minBlockSize: "24px", fontSize: "12px" }}
                  disabled={busy || !isTauriRuntime()}
                  onClick={() => {
                    setLocalNameDraft(status.device_name || "");
                    setEditingLocalName(true);
                  }}
                >
                  <Pencil size={12} aria-hidden="true" />
                  <span>{status.device_name}</span>
                </Button>
              )}
              {editingLocalName && (
                <form
                  style={{ display: "flex", alignItems: "center", gap: "6px" }}
                  onSubmit={(ev) => {
                    ev.preventDefault();
                    const trimmed = localNameDraft.trim();
                    if (!trimmed) return;
                    void save(
                      async () => {
                        await daemonSetLocalDeviceName(trimmed);
                        setEditingLocalName(false);
                      },
                      zh ? "已更新本机名称" : "Updated local device name",
                    );
                  }}
                >
                  <Input
                    className="pl-input"
                    aria-label={zh ? "本机协同名称" : "Local device name"}
                    value={localNameDraft}
                    maxLength={64}
                    disabled={busy}
                    onChange={(ev) => setLocalNameDraft(ev.currentTarget.value)}
                    style={{ maxInlineSize: "200px", padding: "3px 8px", fontSize: "12.5px" }}
                  />
                  <Button
                    type="submit"
                    className="pl-btn pl-btn-primary"
                    aria-label={zh ? "保存本机名称" : "Save local device name"}
                    disabled={busy || !localNameDraft.trim()}
                  >
                    <Check size={12} aria-hidden="true" />
                  </Button>
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    aria-label={zh ? "取消编辑名称" : "Cancel renaming"}
                    disabled={busy}
                    onClick={() => setEditingLocalName(false)}
                  >
                    <X size={12} aria-hidden="true" />
                  </Button>
                </form>
              )}
            </div>
            <small role="status">
              {error ||
                (!status
                  ? zh
                    ? "正在连接…"
                    : "Connecting…"
                  : enabled
                    ? zh
                      ? `已连接 ${status.connected_peer_count} 台设备 · 与本机被控分别启停`
                      : `${status.connected_peer_count} connected · Independent of remote access`
                    : zh
                      ? "协同已暂停。打开「启用协同」恢复连接，远控设置保持不变。"
                      : "Enable collaboration to reconnect. Remote access settings are unchanged.")}
            </small>
            {failed.length > 0 && (
              <small role="status">{(zh ? "暂时不可用 · " : "Unavailable · ") + failed.join(" / ")}</small>
            )}
          </div>
          <label className="pl-co-row">
            {zh ? "启用协同" : "Enable collaboration"}
            <Switch
              className="pl-switch"
              checked={enabled}
              disabled={busy || !status || !isTauriRuntime()}
              onChange={() => void toggle()}
            />
          </label>
          <Button
            type="button"
            className="pl-btn"
            disabled={!isTauriRuntime()}
            onClick={() => void toggleClipboardPopup()}
          >
            <Clipboard size={14} aria-hidden="true" />
            <span>{zh ? "剪贴板" : "Clipboard"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn"
            aria-label={error || failed.length ? (zh ? "重试连接" : "Retry") : zh ? "刷新并重连" : "Refresh & Reconnect"}
            disabled={refreshing}
            onClick={() => {
              setRefreshing(true);
              void (async () => {
                if (enabled && isTauriRuntime()) {
                  await daemonReconnectAll().catch(() => {});
                }
                await refresh();
              })().finally(() => setRefreshing(false));
            }}
          >
            <RefreshCw size={14} />
            <span>
              {error || failed.length > 0
                ? zh
                  ? "重试连接"
                  : "Retry"
                : zh
                  ? "刷新重连"
                  : "Refresh"}
            </span>
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={!enabled || busy || !!error}
            onClick={() => setJoining({ mode: "pair", id: "", name: "", host: "", port: "48990" })}
          >
            <Plus size={15} />
            {zh ? "添加设备" : "Add device"}
          </Button>
        </div>
      </section>

      {joining && enabled && (
        <CollaborationPairingDialog
          localPort={status?.listen_addr?.split(":").at(-1) || "48990"}
          localDeviceId={status?.device_id}
          localDeviceName={status?.device_name}
          discoveredHosts={discoveredHosts}
          key={`${joining.mode}:${joining.id}:${joining.expectedId ?? ""}:${joining.pin ?? ""}`}
          peers={peers}
          initial={joining}
          zh={zh}
          close={() => setJoining((old) => (old === joining ? null : old))}
          refresh={refresh}
        />
      )}

      {(files.length > 0 || approvals.length > 0) && (
        <section className="pl-section">
          <h3 className="pl-section-title">{zh ? "待确认请求" : "Pending requests"}</h3>
          {files.map((f) => (
            <div className="pl-co-row" key={f.device_id + ":" + f.transfer_id}>
              <div className="pl-co-grow">
                <bdi>{f.filename}</bdi>
                <small>
                  {peerName(f.device_id)} · {f.total_bytes.toLocaleString()} {zh ? "字节" : "bytes"}
                </small>
              </div>
              {approvalButtons((accepted) =>
                daemonPluginAction("core.fileshare", "resolve", {
                  device_id: f.device_id,
                  transfer_id: f.transfer_id,
                  accepted,
                }),
              )}
            </div>
          ))}
          {approvals.map((a) => (
            <div className="pl-co-row" key={a.request_id}>
              <div className="pl-co-grow">
                <bdi>{a.peer_name}</bdi>
                <small>
                  {zh ? "请求远控本机" : "Requests remote access"} · {a.remaining_secs}s
                </small>
              </div>
              {approvalButtons(async (approved) => {
                if (!(await daemonResolveApproval(a.request_id, approved)).resolved) {
                  throw new Error(zh ? "请求已过期" : "Request expired");
                }
              })}
            </div>
          ))}
        </section>
      )}

      {enabled && received.length > 0 && (
        <section className="pl-section">
          <h3 className="pl-section-title">{zh ? "收到的链接和文本" : "Received links & text"}</h3>
          <div className="pl-co-scroll">
            {received.map((s) => (
              <div className="pl-co-row" key={s.id}>
                <div className="pl-co-grow">
                  <small>{peerName(s.device_id)}</small>
                  <bdi className="pl-co-share">{s.content}</bdi>
                </div>
                {s.is_url && (
                  <Button
                    className="pl-btn"
                    onClick={() =>
                      void act(
                        () => daemonPluginAction("core.fileshare", "open_received", { id: s.id }),
                        zh ? "打开链接失败" : "Could not open link",
                      )
                    }
                  >
                    {zh ? "在浏览器中打开" : "Open in browser"}
                  </Button>
                )}
                <Button
                  className="pl-btn"
                  onClick={() =>
                    void act(
                      async () => {
                        await daemonSuppressClipboardText(s.content);
                        await navigator.clipboard.writeText(s.content);
                      },
                      zh ? "复制失败" : "Could not copy",
                      zh ? "已复制" : "Copied",
                    )
                  }
                >
                  {zh ? "复制" : "Copy"}
                </Button>
                <Button
                  className="pl-btn"
                  onClick={() =>
                    void act(
                      () => daemonPluginAction("core.fileshare", "dismiss_received", { id: s.id }),
                      zh ? "清除失败" : "Could not dismiss",
                    )
                  }
                >
                  {zh ? "清除" : "Dismiss"}
                </Button>
              </div>
            ))}
          </div>
        </section>
      )}

      {status && !error && (
        <CollaborationHub
          zh={zh}
          localDeviceId={status.device_id}
          busy={busy}
          peers={peers}
          focusDeviceId={focusDeviceId}
          onClearFocusDevice={onClearFocusDevice}
          enabled={enabled}
          mediaBusy={mediaBusy}
          mediaStates={players}
          target={target}
          onTargetChange={setTarget}
          sendingTo={sendingTo}
          clipboardItems={clips}
          notifications={notifications}
          onReconnect={(p) => showJoin(p, false)}
          onPairAgain={(p) => showJoin(p, true)}
          onOpenRemotePeer={(p) => onOpenRemotePeer?.(p.device_id, p.addresses?.[0], p.platform_os)}
          onRenamePeer={(id, alias) =>
            save(
              () => daemonRenamePeer(id, alias),
              alias
                ? zh
                  ? "已更新设备显示名称"
                  : "Updated device name"
                : zh
                  ? "已恢复设备原名"
                  : "Restored original name",
            )
          }
          onOpenClipboardPopup={() => void toggleClipboardPopup()}
          onUpdatePeerAcl={(id: string, acl: PerPeerAclDto) => void save(() => daemonUpdatePeerAcl(id, acl))}
          onRevokePeer={(id) => void save(() => daemonRevokePeer(id), zh ? "已解除配对" : "Device unpaired")}
          onRingPeer={(id) =>
            void act(
              () => daemonRingPeer(id, 10, false),
              zh ? "响铃失败" : "Failed to ring",
              zh ? "已发送响铃请求" : "Ring requested",
            )
          }
          onSelectClipboardItem={(item) => void copyItem(item)}
          onDismissNotification={(id, key) =>
            void act(
              () => daemonPluginAction("core.notification", "dismiss", { device_id: id, notif_key: key }),
              zh ? "清除通知失败" : "Failed to dismiss notification",
            )
          }
          onReplyNotification={(id, key, actionId, text) =>
            void act(
              () =>
                daemonPluginAction("core.notification", "reply", {
                  device_id: id,
                  notif_key: key,
                  action_id: actionId,
                  reply_text: text,
                }),
              zh ? "回复失败" : "Reply failed",
              zh ? "已发送回复请求" : "Reply requested",
            )
          }
          onOpenNotificationRemote={(deviceId, notifKey, packageName) => {
            void (async () => {
              try {
                await daemonPluginAction("core.notification", "open_remote", {
                  device_id: deviceId,
                  notif_key: notifKey,
                  package_name: packageName,
                  prefer_virtual_display: true,
                });
              } catch (e) {
                const msg = String(e).toLowerCase();
                if (msg.includes("deny") || msg.includes("denied") || msg.includes("block") || msg.includes("禁止")) {
                  pushToast({
                    tone: "error",
                    title: zh ? "对端已禁止远控接入" : "Remote control denied by peer",
                    message: zh
                      ? "对方设备的连接审批策略为「禁止」，无法拉起远控窗口。请先在对方设备上允许远控。"
                      : "The peer's remote control policy is set to Deny. Update permissions on the peer device first.",
                  });
                  return;
                }
                if (msg.includes("permission") || msg.includes("acl") || msg.includes("unattended")) {
                  pushToast({
                    tone: "info",
                    title: zh ? "正在拉起远控会话" : "Opening remote session",
                    message: zh
                      ? "对方远控策略为「每次询问」，已为您建立远控连接，请在手机确认后进入应用。"
                      : "Peer requires remote approval; opening remote session so you can approve on the phone.",
                  });
                } else {
                  pushToast({
                    tone: "warn",
                    title: zh ? "应用直达未完成，正在打开远控" : "App deep-link unavailable; opening remote",
                    message: collaborationFailure(e, zh).message,
                  });
                }
              }
              const peer = peers.find((p) => p.device_id === deviceId);
              onOpenRemotePeer?.(deviceId, peer?.addresses?.[0], peer?.platform_os);
            })();
          }}
          onMediaControl={(device_id, cmd, value, player_id) => {
            if (player_id) void control(() => runMedia({ device_id, player_id }, cmd, value));
          }}
          onShareFile={(id) => void shareFile(id)}
          onShareText={(id, content) =>
            void act(
              () =>
                daemonPluginAction("core.fileshare", "share_url", {
                  device_id: id,
                  is_url: false,
                  content,
                  title: "",
                  auto_open: false,
                }),
              zh ? "文本发送失败" : "Failed to share text",
              zh ? "已发出文本分享请求" : "Text sharing requested",
            )
          }
          onShareUrl={(id, url) =>
            void act(
              () =>
                daemonPluginAction("core.fileshare", "share_url", {
                  device_id: id,
                  is_url: true,
                  content: url,
                  title: url,
                  auto_open: false,
                }),
              zh ? "链接发送失败" : "Failed to share link",
              zh ? "已发出链接分享请求" : "Link sharing requested",
            )
          }
        />
      )}
    </div>
  );
}

export default DesktopCollaborationPanel;
