import { useEffect, useState } from "react";
import {
  Bell,
  Check,
  ChevronRight,
  FileUp,
  Laptop,
  Link2,
  Monitor,
  Pencil,
  RefreshCw,
  RotateCcw,
  Smartphone,
} from "lucide-react";
import { Button, Input, Select } from "../controls";
import { CollaborationMedia } from "./CollaborationMedia";
import { PeerPermissions } from "./PeerPermissions";
import {
  effectivePeerName,
  type MediaCommand,
  type PairedPeerDeviceDto,
  type PeerMediaStateDto,
  type PerPeerAclDto,
  type PlayerTarget,
} from "./collaborationTypes";
import { permits, shareableUrl } from "./collaborationPolicy";

export interface DeviceDetailViewProps {
  zh: boolean;
  peer: PairedPeerDeviceDto;
  enabled: boolean;
  busy?: boolean;
  mediaBusy?: boolean;
  sendingTo?: string | null;
  mediaStates: PeerMediaStateDto[];
  target?: PlayerTarget | null;
  onTargetChange?: (target: PlayerTarget) => void;
  onBack: () => void;
  onRenamePeer?: (deviceId: string, alias: string | null) => Promise<void> | void;
  onUpdatePeerAcl: (deviceId: string, acl: PerPeerAclDto) => void;
  onRevokePeer?: (deviceId: string) => Promise<void> | void;
  onRingPeer: (deviceId: string) => void;
  onReconnect?: (peer: PairedPeerDeviceDto) => void;
  onPairAgain?: (peer: PairedPeerDeviceDto) => void;
  onOpenRemotePeer?: (peer: PairedPeerDeviceDto) => void;
  onShareFile?: (deviceId: string) => void;
  onShareUrl?: (deviceId: string, url: string) => void;
  onShareText?: (deviceId: string, text: string) => void;
  onMediaControl: (deviceId: string, command: MediaCommand, value?: number, playerId?: string) => void;
}

function PlatformIcon({ os }: { os: string }) {
  const lower = (os || "").toLowerCase();
  if (lower.includes("android") || lower.includes("ios") || lower.includes("phone")) {
    return <Smartphone size={18} aria-hidden="true" />;
  }
  if (lower.includes("mac") || lower.includes("darwin")) {
    return <Laptop size={18} aria-hidden="true" />;
  }
  return <Monitor size={18} aria-hidden="true" />;
}

export function DeviceDetailView({
  zh,
  peer,
  enabled,
  busy = false,
  mediaBusy = false,
  sendingTo,
  mediaStates,
  target,
  onTargetChange,
  onBack,
  onRenamePeer,
  onUpdatePeerAcl,
  onRevokePeer,
  onRingPeer,
  onReconnect,
  onPairAgain,
  onOpenRemotePeer,
  onShareFile,
  onShareUrl,
  onShareText,
  onMediaControl,
}: DeviceDetailViewProps) {
  const effectiveName = effectivePeerName(peer);
  const hasAlias = Boolean(peer.custom_alias?.trim());
  const isMigratedLegacy = peer.trust_source === "migrated_v02_known_host";
  const [editingName, setEditingName] = useState(false);
  const [nameDraft, setNameDraft] = useState(peer.custom_alias?.trim() || peer.display_name || "");
  const [shareType, setShareType] = useState<"url" | "text">("url");
  const [shareContent, setShareContent] = useState("");

  useEffect(() => {
    setNameDraft(peer.custom_alias?.trim() || peer.display_name || "");
    setEditingName(false);
  }, [peer.device_id, peer.custom_alias, peer.display_name]);

  useEffect(() => {
    setShareContent("");
  }, [peer.device_id]);

  useEffect(() => {
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key !== "Escape") return;
      if (typeof document !== "undefined" && document.querySelector("dialog[open]")) return;
      const tag = (ev.target as HTMLElement | null)?.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") return;
      onBack();
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [onBack]);

  const peerMediaStates = mediaStates.filter((m) => m.device_id === peer.device_id);
  const canSendFile = enabled && peer.connected && permits(peer.acl, "files", "send", "file");
  const canSendUrl = enabled && peer.connected && permits(peer.acl, "files", "send", "url");
  const canSendText =
    enabled && peer.connected && Boolean(onShareText) && permits(peer.acl, "files", "send", "text");
  const validShare =
    shareType === "text"
      ? Boolean(shareContent.trim()) && new TextEncoder().encode(shareContent).length <= 65536
      : shareableUrl(shareContent);
  const canSubmitShare = shareType === "text" ? canSendText : canSendUrl;

  const commitRename = async () => {
    if (!onRenamePeer) return;
    const trimmed = nameDraft.trim();
    const nextAlias = !trimmed || trimmed === peer.display_name ? null : trimmed;
    await onRenamePeer(peer.device_id, nextAlias);
    setEditingName(false);
  };

  return (
    <div style={{ display: "grid", gap: "14px" }} data-testid={`device-detail-${peer.device_id}`}>
      {/* Clickable Breadcrumb Navigation */}
      <nav
        aria-label={zh ? "协同中心面包屑导航" : "Collaboration breadcrumb"}
        style={{
          display: "flex",
          alignItems: "center",
          gap: "6px",
          fontSize: "13px",
          color: "var(--text-secondary)",
        }}
      >
        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          style={{ padding: "4px 8px", minBlockSize: "28px", fontSize: "13px" }}
          onClick={onBack}
        >
          {zh ? "协同中心" : "Collaboration"}
        </Button>
        <ChevronRight size={14} aria-hidden="true" style={{ color: "var(--text-muted)" }} />
        <span style={{ fontWeight: 600, color: "var(--text-primary)" }}>{effectiveName}</span>
      </nav>

      {/* Section 1: Device Identity, Status, Diagnostics & Rename */}
      <section className="pl-section" style={{ display: "grid", gap: "12px" }}>
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "flex-start",
            justifyContent: "space-between",
            gap: "12px",
          }}
        >
          <div style={{ display: "flex", alignItems: "flex-start", gap: "12px", minInlineSize: 0, flex: 1 }}>
            <span className="pl-section-icon">
              <PlatformIcon os={peer.platform_os} />
            </span>
            <div style={{ minInlineSize: 0, flex: 1, display: "grid", gap: "4px" }}>
              {editingName && onRenamePeer ? (
                <form
                  style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}
                  onSubmit={(ev) => {
                    ev.preventDefault();
                    void commitRename();
                  }}
                >
                  <Input
                    className="pl-input"
                    aria-label={zh ? "设备显示名称" : "Device display name"}
                    value={nameDraft}
                    maxLength={64}
                    disabled={busy}
                    onChange={(ev) => setNameDraft(ev.currentTarget.value)}
                    placeholder={peer.display_name || peer.device_id}
                    style={{ maxInlineSize: "260px" }}
                  />
                  <Button type="submit" className="pl-btn pl-btn-primary" disabled={busy}>
                    <Check size={13} aria-hidden="true" />
                    <span>{zh ? "保存名称" : "Save"}</span>
                  </Button>
                  {hasAlias && (
                    <Button
                      type="button"
                      className="pl-btn"
                      disabled={busy}
                      onClick={() => {
                        void Promise.resolve(onRenamePeer(peer.device_id, null)).then(() => {
                          setEditingName(false);
                        });
                      }}
                    >
                      <RotateCcw size={13} aria-hidden="true" />
                      <span>{zh ? "恢复原名" : "Reset"}</span>
                    </Button>
                  )}
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    disabled={busy}
                    onClick={() => {
                      setNameDraft(peer.custom_alias?.trim() || peer.display_name || "");
                      setEditingName(false);
                    }}
                  >
                    {zh ? "取消" : "Cancel"}
                  </Button>
                </form>
              ) : (
                <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
                  <h3 className="pl-section-title" style={{ margin: 0 }}>
                    {effectiveName}
                  </h3>
                  {hasAlias && peer.display_name && peer.display_name !== effectiveName && (
                    <small style={{ color: "var(--text-muted)" }}>
                      ({zh ? "原名：" : "Original: "}
                      {peer.display_name})
                    </small>
                  )}
                  {onRenamePeer && (
                    <Button
                      type="button"
                      className="pl-btn pl-btn-ghost"
                      style={{ padding: "2px 7px", minBlockSize: "24px", fontSize: "11.5px" }}
                      disabled={busy}
                      onClick={() => setEditingName(true)}
                    >
                      <Pencil size={12} aria-hidden="true" />
                      <span>{zh ? "修改名称" : "Rename"}</span>
                    </Button>
                  )}
                </div>
              )}

              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "center", fontSize: "12px" }}>
                <span
                  style={{
                    padding: "1px 8px",
                    borderRadius: "999px",
                    fontWeight: 600,
                    background:
                      peer.connected && enabled
                        ? peer.via_relay
                          ? "var(--status-derp-soft)"
                          : "var(--status-lan-soft)"
                        : "var(--bg-elevated)",
                    color:
                      peer.connected && enabled
                        ? peer.via_relay
                          ? "var(--status-derp)"
                          : "var(--status-lan)"
                        : "var(--text-muted)",
                  }}
                >
                  {peer.connected && enabled
                    ? peer.via_relay
                      ? zh
                        ? "中继在线"
                        : "Online via Relay"
                      : zh
                        ? "在线"
                        : "Online"
                    : !enabled
                      ? zh
                        ? "协同已暂停"
                        : "Paused"
                      : zh
                        ? "离线"
                        : "Offline"}
                </span>
                <span style={{ color: "var(--text-secondary)" }}>{peer.platform_os}</span>
                {peer.connected && enabled && peer.telemetry && peer.acl.allow_telemetry && (
                  <span style={{ color: "var(--text-secondary)" }}>
                    {peer.telemetry.battery_percent <= 100 && `${peer.telemetry.battery_percent}%`}
                    {peer.telemetry.is_charging && (zh ? " 充电中" : " Charging")}
                    {peer.telemetry.android_host_tier !== "none" && ` · ${peer.telemetry.android_host_tier}`}
                  </span>
                )}
              </div>

              <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                ID: {peer.device_id}
                {peer.addresses && peer.addresses.length > 0 && (
                  <>
                    {" · "}
                    {peer.addresses.join(", ")}
                    {peer.tcp_port ? `:${peer.tcp_port}` : ""}
                  </>
                )}
              </div>
            </div>
          </div>

          <div className="pl-co-row">
            {onOpenRemotePeer && (peer.connected || (peer.addresses && peer.addresses.length > 0)) && (
              <Button
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() => onOpenRemotePeer(peer)}
              >
                <Monitor size={14} aria-hidden="true" />
                <span>{zh ? "发起远控" : "Remote Control"}</span>
              </Button>
            )}
            {enabled && peer.connected && peer.acl.allow_telemetry && (
              <Button className="pl-btn" disabled={busy} onClick={() => onRingPeer(peer.device_id)}>
                <Bell size={14} aria-hidden="true" />
                <span>{zh ? "响铃找设备" : "Ring device"}</span>
              </Button>
            )}
            {enabled && !peer.connected && !isMigratedLegacy && onReconnect && (
              <Button className="pl-btn pl-btn-primary" disabled={busy} onClick={() => onReconnect(peer)}>
                <RefreshCw size={14} aria-hidden="true" />
                <span>{zh ? "立即重连" : "Reconnect"}</span>
              </Button>
            )}
            {enabled && !peer.connected && onPairAgain && (
              <Button className="pl-btn" disabled={busy} onClick={() => onPairAgain(peer)}>
                {zh ? "重新配对" : "Pair again"}
              </Button>
            )}
          </div>
        </div>

        {!peer.connected && enabled && isMigratedLegacy && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: "9px",
              border: "1px solid var(--status-derp)",
              background: "var(--status-derp-soft)",
              color: "var(--status-derp)",
              fontSize: "12px",
            }}
          >
            {zh
              ? "此设备由旧版远控记录迁移，尚未建立双向协同证书；请点击「重新配对」输入对方协同码完成升级。"
              : "Migrated from a legacy remote-host entry without a collaboration certificate. Use Pair again with a collaboration PIN to enable sync."}
          </div>
        )}

        {!peer.connected && enabled && !isMigratedLegacy && peer.last_dial_error && (
          <div
            style={{
              padding: "8px 10px",
              borderRadius: "8px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-input)",
              fontSize: "12px",
              color: "var(--text-secondary)",
            }}
          >
            {zh ? "最近连接诊断：" : "Last dial diagnostic: "}
            <span className="font-mono">{peer.last_dial_error}</span>
          </div>
        )}
      </section>

      {/* Section 2: Per-Device Permissions (Connection Approval -> Everyday Collaboration -> Unpair) */}
      <section className="pl-section" data-testid={`peer-acl-card-${peer.device_id}`}>
        <PeerPermissions
          peer={peer}
          zh={zh}
          busy={busy}
          update={onUpdatePeerAcl}
          revoke={
            onRevokePeer
              ? async (id) => {
                  try {
                    await Promise.resolve(onRevokePeer(id));
                    onBack();
                  } catch {
                    /* keep user on detail page when unpair fails */
                  }
                }
              : undefined
          }
        />
      </section>

      {/* Section 3: Device Quick Actions (Files / Links / Text & Media) */}
      {enabled && peer.connected && (canSendFile || canSendUrl || canSendText || peerMediaStates.length > 0) && (
        <div style={{ display: "grid", gap: "14px" }}>
          {peerMediaStates.length > 0 && (
            <CollaborationMedia
              zh={zh}
              mediaBusy={mediaBusy}
              peers={[peer]}
              mediaStates={peerMediaStates}
              target={target}
              onTargetChange={onTargetChange}
              onMediaControl={onMediaControl}
            />
          )}

          {(canSendFile || canSendUrl || canSendText) && (
            <section className="pl-section">
              <div className="pl-section-head">
                <span className="pl-section-icon">
                  <FileUp size={16} />
                </span>
                <h3 className="pl-section-title">
                  {zh ? `快速发送至 ${effectiveName}` : `Quick send to ${effectiveName}`}
                </h3>
              </div>
              {onShareFile && canSendFile && (
                <div className="pl-co-row">
                  <Button
                    className="pl-btn"
                    disabled={Boolean(sendingTo)}
                    onClick={() => onShareFile(peer.device_id)}
                  >
                    <FileUp size={15} />
                    <span>{sendingTo ? (zh ? "传输中…" : "Sending…") : zh ? "选择并发送文件" : "Choose & send file"}</span>
                  </Button>
                </div>
              )}
              {(onShareUrl || onShareText) && (canSendUrl || canSendText) && (
                <form
                  className="pl-co-row"
                  onSubmit={(ev) => {
                    ev.preventDefault();
                    if (!validShare || !canSubmitShare) return;
                    if (shareType === "text") {
                      onShareText?.(peer.device_id, shareContent);
                    } else {
                      onShareUrl?.(peer.device_id, shareContent.trim());
                    }
                    setShareContent("");
                  }}
                >
                  {onShareText && onShareUrl && (
                    <Select
                      className="pl-select"
                      style={{ width: "auto" }}
                      aria-label={zh ? "内容类型" : "Share type"}
                      value={shareType}
                      onChange={(ev) => {
                        setShareType(ev.currentTarget.value === "text" ? "text" : "url");
                        setShareContent("");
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
                    value={shareContent}
                    disabled={!canSubmitShare}
                    onChange={(ev) => setShareContent(ev.currentTarget.value)}
                  />
                  <Button type="submit" className="pl-btn" disabled={!validShare || !canSubmitShare}>
                    <Link2 size={15} />
                    <span>
                      {shareType === "text"
                        ? zh
                          ? "发送文本"
                          : "Send text"
                        : zh
                          ? "推送链接"
                          : "Send link"}
                    </span>
                  </Button>
                </form>
              )}
            </section>
          )}
        </div>
      )}
    </div>
  );
}
