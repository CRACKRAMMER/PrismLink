import { useEffect, useState } from "react";
import {
  Bell,
  ChevronDown,
  ChevronRight,
  Clipboard,
  ExternalLink,
  FileUp,
  Laptop,
  Link2,
  Monitor,
  MonitorSmartphone,
  Smartphone,
} from "lucide-react";
import { Button, Input, Select } from "../controls";
import { CollaborationMedia } from "./CollaborationMedia";
import { DeviceDetailView } from "./DeviceDetailView";
import { effectivePeerName, type CollaborationHubProps } from "./collaborationTypes";
import { permits, shareableUrl } from "./collaborationPolicy";

export * from "./collaborationTypes";
export { DeviceDetailView } from "./DeviceDetailView";
export { mediaAllowed, mediaFailure, selectPlayer } from "./collaborationPolicy";

function PeerPlatformIcon({ os }: { os: string }) {
  const lower = (os || "").toLowerCase();
  if (lower.includes("android") || lower.includes("ios") || lower.includes("phone")) {
    return <Smartphone size={16} aria-hidden="true" />;
  }
  if (lower.includes("mac") || lower.includes("darwin")) {
    return <Laptop size={16} aria-hidden="true" />;
  }
  return <Monitor size={16} aria-hidden="true" />;
}

export function CollaborationHub(props: CollaborationHubProps) {
  const {
    zh = true,
    localDeviceId,
    busy,
    enabled = true,
    peers,
    notifications,
    clipboardItems,
    onUpdatePeerAcl,
    onRenamePeer,
    onRingPeer,
    onSelectClipboardItem,
    onOpenClipboardPopup,
    onOpenRemotePeer,
    onClearFocusDevice,
    onReplyNotification,
    onDismissNotification,
    onOpenNotificationRemote,
    onShareFile,
    onShareUrl,
    onShareText,
    onRevokePeer,
    onReconnect,
    onPairAgain,
    sendingTo,
  } = props;

  const [selectedDeviceId, setSelectedDeviceId] = useState<string | null>(props.focusDeviceId ?? null);
  useEffect(() => {
    if (props.focusDeviceId) {
      setSelectedDeviceId(props.focusDeviceId);
    }
  }, [props.focusDeviceId]);

  // Pin a draft to a device so a reconnect can never redirect it to another peer.
  const [shareUrl, setShareUrl] = useState("");
  const [shareType, setShareType] = useState<"url" | "text">("url");
  const [target, setTarget] = useState("");
  const [reply, setReply] = useState<Record<string, string>>({});
  const revoked = onPairAgain ? peers.filter((p) => p.revoked) : [];
  const paired = peers.filter((p) => !p.revoked);
  const selectedPeer = selectedDeviceId ? paired.find((p) => p.device_id === selectedDeviceId) : undefined;

  if (selectedPeer) {
    return (
      <div data-testid="collaboration-hub">
        <DeviceDetailView
          zh={zh}
          peer={selectedPeer}
          enabled={enabled}
          busy={busy}
          mediaBusy={props.mediaBusy}
          sendingTo={sendingTo}
          mediaStates={props.mediaStates}
          target={props.target}
          onTargetChange={props.onTargetChange}
          onBack={() => {
            setSelectedDeviceId(null);
            onClearFocusDevice?.();
          }}
          onRenamePeer={onRenamePeer}
          onUpdatePeerAcl={onUpdatePeerAcl}
          onRevokePeer={onRevokePeer}
          onRingPeer={onRingPeer}
          onReconnect={onReconnect}
          onPairAgain={onPairAgain}
          onOpenRemotePeer={onOpenRemotePeer}
          onShareFile={onShareFile}
          onShareUrl={onShareUrl}
          onShareText={onShareText}
          onMediaControl={props.onMediaControl}
        />
      </div>
    );
  }

  const online = enabled ? paired.filter((p) => p.connected) : [];
  const allowed = online.filter(
    (p) =>
      permits(p.acl, "files", "send", "file") ||
      permits(p.acl, "files", "send", "url") ||
      (onShareText && permits(p.acl, "files", "send", "text")),
  );
  const recipient = target
    ? allowed.find((p) => p.device_id === target)
    : allowed.length === 1
      ? allowed[0]
      : undefined;
  const shareContent = shareType === "text" ? onShareText : onShareUrl;
  const validShare =
    shareType === "text"
      ? !!shareUrl.trim() && new TextEncoder().encode(shareUrl).length <= 65536
      : shareableUrl(shareUrl);
  const canShare = recipient && permits(recipient.acl, "files", "send", shareType);
  const incoming = notifications.filter((n) =>
    online.some(
      (p) =>
        p.device_id === n.from_device_id &&
        permits(p.acl, "notifications", "receive", "post") &&
        !p.acl.rules?.["notifications.block." + n.package_name],
    ),
  );
  const clips = clipboardItems.filter(
    (item) =>
      item.origin_device_id === "local" ||
      (Boolean(localDeviceId) && item.origin_device_id === localDeviceId) ||
      paired.some(
        (p) =>
          p.device_id === item.origin_device_id &&
          permits(p.acl, "clipboard", "receive", item.kind === "image" ? "image" : "text"),
      ),
  );

  return (
    <div className="pl-co-grid" data-testid="collaboration-hub">
      <section className="pl-section pl-co-devices">
        <div className="pl-section-head">
          <span className="pl-section-icon">
            <MonitorSmartphone size={16} />
          </span>
          <h3 className="pl-section-title">{zh ? "设备与权限" : "Devices & permissions"}</h3>
          <small>
            {online.length} / {paired.length} {zh ? "在线" : "online"}
          </small>
        </div>
        {!paired.length && (
          <small>
            {enabled
              ? zh
                ? "使用设备配对码添加新设备，无需开启本机被控。"
                : "Pair a device using its PIN. Remote access can remain off."
              : zh
                ? "启用协同后可添加设备。"
                : "Enable collaboration to add devices."}
          </small>
        )}
        {revoked.length > 0 && (
          <details className="pl-co-device">
            <summary>
              <span className="pl-co-grow">
                <b>
                  {zh ? "已解除配对" : "Unpaired devices"} ({revoked.length})
                </b>
                <small>
                  {enabled
                    ? zh
                      ? "使用新的协同配对码恢复连接"
                      : "Use a fresh collaboration PIN to reconnect"
                    : zh
                      ? "启用协同后可重新配对"
                      : "Enable collaboration to pair again"}
                </small>
              </span>
              <ChevronDown size={16} />
            </summary>
            {revoked.map((p) => (
              <div key={p.device_id} className="pl-co-row">
                <div className="pl-co-grow">
                  <bdi>{effectivePeerName(p)}</bdi>
                  <small>
                    <bdi>{p.device_id}</bdi>
                  </small>
                </div>
                <Button className="pl-btn" disabled={busy || !enabled} onClick={() => onPairAgain?.(p)}>
                  {zh ? "重新配对" : "Pair again"}
                </Button>
              </div>
            ))}
          </details>
        )}
        {paired.map((p) => {
          const title = effectivePeerName(p);
          const hasAlias = Boolean(p.custom_alias?.trim() && p.display_name && p.custom_alias.trim() !== p.display_name);
          const isMigratedLegacy = p.trust_source === "migrated_v02_known_host";
          return (
            <div
              key={p.device_id}
              data-testid={`peer-acl-card-${p.device_id}`}
              className="pl-co-device"
              style={{
                padding: "12px 14px",
                display: "grid",
                gap: "8px",
              }}
            >
              <div className="pl-row-between">
                <button
                  type="button"
                  className="pl-peer-card-trigger"
                  onClick={() => setSelectedDeviceId(p.device_id)}
                >
                  <span className="pl-section-icon">
                    <PeerPlatformIcon os={p.platform_os} />
                  </span>
                  <div className="pl-co-grow" style={{ minInlineSize: 0 }}>
                    <div className="pl-row" style={{ gap: "6px" }}>
                      <b style={{ fontSize: "13.5px" }}>{title}</b>
                      {hasAlias && (
                        <small className="pl-text-muted">({p.display_name})</small>
                      )}
                      {p.acl.migration_review && (
                        <small className="pl-co-review">{zh ? "升级后待检查" : "Review after upgrade"}</small>
                      )}
                    </div>
                    <small style={{ display: "block" }} className="pl-text-secondary">
                      {p.platform_os} ·{" "}
                      {p.connected && enabled
                        ? p.via_relay
                          ? zh
                            ? "中继"
                            : "Relay"
                          : zh
                            ? "在线"
                            : "Online"
                        : !enabled
                          ? zh
                            ? "已暂停"
                            : "Paused"
                          : isMigratedLegacy
                            ? zh
                              ? "离线 · 需重新配对"
                              : "Offline · Pair again required"
                            : zh
                              ? "离线"
                              : "Offline"}
                      {p.connected && enabled && p.telemetry && p.acl.allow_telemetry && (
                        <>
                          {p.telemetry.battery_percent <= 100 && " · " + p.telemetry.battery_percent + "%"}
                          {p.telemetry.is_charging && (zh ? " 充电中" : " Charging")}
                          {p.telemetry.android_host_tier !== "none" && " · " + p.telemetry.android_host_tier}
                        </>
                      )}
                      {!p.connected && enabled && !isMigratedLegacy && p.last_dial_error && (
                        <> · {p.last_dial_error}</>
                      )}
                    </small>
                  </div>
                </button>
                <div className="pl-co-row" style={{ gap: "6px" }}>
                  {enabled && p.connected && p.acl.allow_telemetry && (
                    <Button
                      className="pl-btn"
                      disabled={busy}
                      onClick={() => onRingPeer(p.device_id)}
                    >
                      {zh ? "响铃找设备" : "Ring device"}
                    </Button>
                  )}
                  {enabled && !p.connected && !isMigratedLegacy && onReconnect && (
                    <Button
                      className="pl-btn"
                      disabled={busy}
                      onClick={() => onReconnect(p)}
                    >
                      {zh ? "重新连接" : "Reconnect"}
                    </Button>
                  )}
                  {enabled && !p.connected && onPairAgain && (
                    <Button
                      className="pl-btn pl-btn-ghost"
                      disabled={busy}
                      onClick={() => onPairAgain(p)}
                    >
                      {zh ? "重新配对" : "Pair again"}
                    </Button>
                  )}
                  <Button
                    type="button"
                    className="pl-btn"
                    onClick={() => setSelectedDeviceId(p.device_id)}
                  >
                    <span>{zh ? "管理" : "Manage"}</span>
                    <ChevronRight size={14} aria-hidden="true" />
                  </Button>
                </div>
              </div>
            </div>
          );
        })}
      </section>
      {enabled && (
        <div className="pl-co-workspace">
          <CollaborationMedia {...props} />
          <section className="pl-section">
            <div className="pl-section-head">
              <span className="pl-section-icon">
                <FileUp size={16} />
              </span>
              <h3 className="pl-section-title">{zh ? "发送到设备" : "Send to device"}</h3>
            </div>
            {allowed.length ? (
              <>
                <div className="pl-co-row">
                  <Select
                    className="pl-select pl-co-grow"
                    aria-label={zh ? "接收设备" : "Recipient"}
                    value={recipient?.device_id ?? ""}
                    onChange={(e) => {
                      setTarget(e.currentTarget.value);
                      setShareUrl("");
                    }}
                  >
                    {!recipient && (
                      <option value="" disabled>
                        {zh ? "选择设备" : "Select device"}
                      </option>
                    )}
                    {allowed.map((p) => (
                      <option value={p.device_id} key={p.device_id}>
                        {effectivePeerName(p)}
                      </option>
                    ))}
                  </Select>
                  {onShareFile && (
                    <Button
                      className="pl-btn"
                      disabled={!recipient || !!sendingTo || !permits(recipient.acl, "files", "send", "file")}
                      onClick={() => recipient && onShareFile(recipient.device_id)}
                    >
                      <FileUp size={15} />
                      {sendingTo ? (zh ? "传输中…" : "Sending…") : zh ? "选择文件" : "Choose file"}
                    </Button>
                  )}
                </div>
                {onShareUrl && (
                  <form
                    className="pl-co-row"
                    onSubmit={(e) => {
                      e.preventDefault();
                      if (shareContent && recipient && validShare && canShare) {
                        shareContent(recipient.device_id, shareType === "text" ? shareUrl : shareUrl.trim());
                        setShareUrl("");
                      }
                    }}
                  >
                    {onShareText && (
                      <Select
                        className="pl-select"
                        style={{ width: "auto" }}
                        aria-label={zh ? "内容类型" : "Share type"}
                        value={shareType}
                        onChange={(e) => {
                          setShareType(e.currentTarget.value === "text" ? "text" : "url");
                          setShareUrl("");
                        }}
                      >
                        <option value="url">{zh ? "链接" : "Link"}</option>
                        <option value="text">{zh ? "文本" : "Text"}</option>
                      </Select>
                    )}
                    <Input
                      className="pl-input pl-co-grow"
                      aria-label={zh ? "分享内容" : "Share content"}
                      placeholder={shareType === "text" ? (zh ? "输入要发送的文本" : "Enter text") : "https://"}
                      value={shareUrl}
                      disabled={!canShare}
                      onChange={(e) => {
                        if (recipient) setTarget(recipient.device_id);
                        setShareUrl(e.currentTarget.value);
                      }}
                    />
                    <Button type="submit" className="pl-btn" disabled={!validShare || !canShare}>
                      <Link2 size={15} />
                      {shareType === "text" ? (zh ? "发送文本" : "Send text") : zh ? "推送链接" : "Send link"}
                    </Button>
                  </form>
                )}
              </>
            ) : (
              <small>
                {zh ? "暂无允许接收文件或链接的在线设备。" : "No online devices available for sharing."}
              </small>
            )}
          </section>
          <section className="pl-section">
            <div className="pl-section-head">
              <span className="pl-section-icon">
                <Clipboard size={16} />
              </span>
              <h3 className="pl-section-title">{zh ? "剪贴板历史" : "Clipboard history"}</h3>
              <small>{clips.length} / 50</small>
              {onOpenClipboardPopup && (
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  style={{ marginInlineStart: "auto", padding: "3px 8px", minBlockSize: "26px", fontSize: "12px" }}
                  onClick={onOpenClipboardPopup}
                >
                  <ExternalLink size={13} aria-hidden="true" />
                  <span>{zh ? "独立浮窗" : "Pop out"}</span>
                </Button>
              )}
            </div>
            {!clips.length && (
              <small>
                {zh
                  ? "剪贴板默认全局开启，本地与已授权设备复制的文本/图片会实时记录于此，敏感内容自动过滤。"
                  : "Clipboard sync is enabled by default. Text and images copied locally or on trusted peers appear here; sensitive secrets are filtered."}
              </small>
            )}
            <div className="pl-co-scroll">
              {clips.slice(0, 50).map((item) => (
                <div
                  className="pl-co-row"
                  key={item.origin_device_id + ":" + item.item_id}
                  data-testid={`clipboard-item-${item.item_id}`}
                >
                  {item.thumbnail_data_url && <img className="pl-co-art" alt="" src={item.thumbnail_data_url} />}
                  <div className="pl-co-grow">
                    <small>
                      {item.origin_device_name} · {Math.max(1, Math.round(item.byte_len / 1024))} KB
                    </small>
                    <div className="pl-co-preview">{item.preview_text}</div>
                  </div>
                  <Button className="pl-btn" onClick={() => onSelectClipboardItem(item)}>
                    {item.local_blob_ready ? (zh ? "复制" : "Copy") : zh ? "拉取原图/原文" : "Fetch original"}
                  </Button>
                </div>
              ))}
            </div>
          </section>
          <section className="pl-section">
            <div className="pl-section-head">
              <span className="pl-section-icon">
                <Bell size={16} />
              </span>
              <h3 className="pl-section-title">{zh ? "通知中心" : "Notifications"}</h3>
            </div>
            {!incoming.length && (
              <small>
                {zh ? "暂无同步通知。通知同步需按设备开启。" : "No notifications. Enable sync per device."}
              </small>
            )}
            {incoming.map((n) => {
              const key = n.from_device_id + ":" + n.notif_key;
              const p = online.find((peer) => peer.device_id === n.from_device_id)!;
              return (
                <div className="pl-co-inbox" key={key} data-testid={`notif-item-${n.notif_key}`}>
                  <small>
                    {effectivePeerName(p)} · {n.app_name}
                  </small>
                  <b>{n.title}</b>
                  <p>
                    {p.acl.rules?.["notifications.hide_body"] ? (zh ? "已隐藏正文" : "Contents hidden") : n.body}
                  </p>
                  <div className="pl-co-row">
                    {n.package_name && (
                      <Button
                        className="pl-btn pl-btn-ghost"
                        disabled={busy}
                        onClick={() =>
                          onUpdatePeerAcl(p.device_id, {
                            ...p.acl,
                            rules: { ...p.acl.rules, ["notifications.block." + n.package_name]: true },
                          })
                        }
                      >
                        {zh ? "屏蔽此应用" : "Block app"}
                      </Button>
                    )}
                    {onOpenNotificationRemote && n.has_content_intent && (
                      <Button
                        className="pl-btn"
                        onClick={() => onOpenNotificationRemote(n.from_device_id, n.notif_key, n.package_name)}
                      >
                        {zh ? "远控直达" : "Open remotely"}
                      </Button>
                    )}
                    <Button
                      className="pl-btn"
                      disabled={!permits(p.acl, "notifications", "send", "dismiss")}
                      onClick={() => onDismissNotification(n.from_device_id, n.notif_key)}
                    >
                      {zh ? "清除" : "Dismiss"}
                    </Button>
                  </div>
                  {n.can_inline_reply && n.reply_action_id && permits(p.acl, "notifications", "send", "reply") && (
                    <form
                      className="pl-co-row"
                      onSubmit={(e) => {
                        e.preventDefault();
                        const text = reply[key]?.trim();
                        if (!text) return;
                        onReplyNotification(n.from_device_id, n.notif_key, n.reply_action_id!, text);
                        setReply((prev) => ({ ...prev, [key]: "" }));
                      }}
                    >
                      <Input
                        className="pl-input pl-co-grow"
                        value={reply[key] ?? ""}
                        aria-label={zh ? "快捷回复" : "Quick reply"}
                        onChange={(e) => {
                          const text = e.currentTarget.value;
                          setReply((prev) => ({ ...prev, [key]: text }));
                        }}
                      />
                      <Button className="pl-btn" type="submit" disabled={!reply[key]?.trim()}>
                        {zh ? "发送回复" : "Send reply"}
                      </Button>
                    </form>
                  )}
                </div>
              );
            })}
          </section>
        </div>
      )}
    </div>
  );
}
