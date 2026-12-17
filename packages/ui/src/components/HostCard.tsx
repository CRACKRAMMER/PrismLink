import React, { useEffect, useRef, useState } from "react";
import {
  ArrowRight,
  Check,
  Clock,
  Copy,
  KeyRound,
  Laptop,
  Monitor,
  MoreHorizontal,
  Play,
  Power,
  ShieldCheck,
  SlidersHorizontal,
  Star,
  Terminal,
  Trash2,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import type { ClientPresetMode, HostOsKind, LinkBadgeKind, UnifiedHostCardDto } from "../types";
import { presetLabelKey } from "./PresetSelector";

export interface HostCardProps {
  host: UnifiedHostCardDto;
  layout?: "grid" | "list";
  activePreset?: ClientPresetMode;
  profileBadgeLabel?: string;
  connecting?: boolean;
  hasOverride?: boolean;
  autoUnlockEnabled?: boolean;
  onConnect: (host: UnifiedHostCardDto, appId?: string) => void;
  onToggleFavorite?: (host: UnifiedHostCardDto) => void;
  onWake?: (host: UnifiedHostCardDto) => void;
  onConfigure?: (host: UnifiedHostCardDto) => void;
  onRemoveHost?: (host: UnifiedHostCardDto) => void;
}

function osVisuals(os: HostOsKind, online: boolean): {
  bg: string;
  fg: string;
  border: string;
  Icon: React.FC<{ size?: number }>;
} {
  if (!online) {
    return {
      bg: "var(--status-offline-soft)",
      fg: "var(--text-muted)",
      border: "var(--border-subtle)",
      Icon: os === "linux" ? Terminal : os === "macos" ? Laptop : Monitor,
    };
  }
  switch (os) {
    case "linux":
      return {
        bg: "var(--status-lan-soft)",
        fg: "var(--status-lan)",
        border: "rgb(16 185 129 / 0.24)",
        Icon: Terminal,
      };
    case "macos":
      return {
        bg: "var(--accent-soft)",
        fg: "var(--accent-text)",
        border: "rgb(99 102 241 / 0.26)",
        Icon: Laptop,
      };
    case "windows":
      return {
        bg: "var(--status-p2p-soft)",
        fg: "var(--status-p2p)",
        border: "rgb(56 189 248 / 0.26)",
        Icon: Monitor,
      };
    default:
      return {
        bg: "var(--bg-elevated)",
        fg: "var(--text-primary)",
        border: "var(--border-subtle)",
        Icon: Monitor,
      };
  }
}

function badgeStyle(kind: LinkBadgeKind): { color: string; bg: string; dot: string; live: boolean } {
  switch (kind) {
    case "lan":
      return { color: "var(--status-lan)", bg: "var(--status-lan-soft)", dot: "var(--status-lan)", live: true };
    case "wan":
    case "tailscale_p2p":
    case "zerotier":
    case "relay_p2p":
      return { color: "var(--status-p2p)", bg: "var(--status-p2p-soft)", dot: "var(--status-p2p)", live: true };
    case "tailscale_derp":
    case "relay_tunnel":
    case "udp_restricted":
      return {
        color: "var(--status-derp)",
        bg: "var(--status-derp-soft)",
        dot: "var(--status-derp)",
        live: true,
      };
    case "offline":
      return {
        color: "var(--status-offline)",
        bg: "var(--status-offline-soft)",
        dot: "var(--status-offline)",
        live: false,
      };
  }
}

function formatRelativeTime(unixSecs: number | undefined, zh: boolean): string | null {
  if (!unixSecs || unixSecs <= 0) return null;
  const nowSecs = Math.floor(Date.now() / 1000);
  const diff = Math.max(0, nowSecs - unixSecs);
  if (diff < 90) return zh ? "刚刚" : "Just now";
  const mins = Math.floor(diff / 60);
  if (mins < 60) return zh ? `${mins} 分钟前` : `${mins}m ago`;
  const hrs = Math.floor(mins / 60);
  if (hrs < 24) return zh ? `${hrs} 小时前` : `${hrs}h ago`;
  const days = Math.floor(hrs / 24);
  if (days < 30) return zh ? `${days} 天前` : `${days}d ago`;
  const months = Math.floor(days / 30);
  return zh ? `${months} 个月前` : `${months}mo ago`;
}

/**
 * Precision 2-tier Host Card (Grid & List modes):
 * - Tier 1: Colored OS Avatar, Display Alias + Paired Shield, Monospace IP/Fingerprint + Copy, Favorite / Configure / Menu
 * - Tier 2: Semantic Radar Status Pill + RTT + Multi-Path Count + Tags + Quick-Launch Apps
 * - Footer: Effective Config Pill + Relative Last Connected + Primary Connect / Wake CTA
 */
export const HostCard: React.FC<HostCardProps> = ({
  host,
  layout = "grid",
  activePreset = "custom",
  profileBadgeLabel,
  connecting = false,
  hasOverride = false,
  autoUnlockEnabled = false,
  onConnect,
  onToggleFavorite,
  onWake,
  onConfigure,
  onRemoveHost,
}) => {
  const { locale, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const [copiedAddr, setCopiedAddr] = useState(false);
  const [menuOpen, setMenuOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!menuOpen) return;
    const onDocDown = (ev: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(ev.target as Node)) {
        setMenuOpen(false);
      }
    };
    const onKey = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setMenuOpen(false);
    };
    document.addEventListener("mousedown", onDocDown);
    window.addEventListener("keydown", onKey);
    return () => {
      document.removeEventListener("mousedown", onDocDown);
      window.removeEventListener("keydown", onKey);
    };
  }, [menuOpen]);

  const effectivePreset = host.presetOverride ?? activePreset;
  const st = badgeStyle(host.linkKind);
  const osSty = osVisuals(host.platformOs, host.online);
  const OsIcon = osSty.Icon;

  const badgeText = (() => {
    const rttSuffix =
      host.online && typeof host.rttMs === "number" && host.rttMs >= 0
        ? ` · ${host.rttMs < 1 ? host.rttMs.toFixed(1) : Math.round(host.rttMs)}ms`
        : "";
    switch (host.linkKind) {
      case "lan":
        return `${t("badge.lan")}${rttSuffix}`;
      case "wan":
        return `${t("badge.wan")}${rttSuffix}`;
      case "tailscale_p2p":
        return `${t("badge.p2p")}${rttSuffix}`;
      case "zerotier":
        return `${t("badge.zerotier")}${rttSuffix}`;
      case "relay_p2p":
        return `${t("badge.relay_p2p")}${rttSuffix}`;
      case "tailscale_derp":
        return `${t("badge.derp")}${host.derpRegion ? ` (${host.derpRegion})` : ""}${rttSuffix}`;
      case "relay_tunnel":
        return `${t("badge.relay_tunnel")}${rttSuffix}`;
      case "udp_restricted":
        return `${t("badge.udp_restricted")}${rttSuffix}`;
      case "offline":
        return host.wolMac ? t("badge.offline_wol") : t("badge.offline");
    }
  })();

  const canWake = !host.online && Boolean(host.wolMac) && Boolean(onWake);
  const displayName = host.customAlias?.trim() || host.displayName;
  const extraPaths = Math.max(0, (host.candidateAddrs?.length ?? 0) - 1);
  const lastConnText = formatRelativeTime(host.lastConnectedUnix, zh);
  const nonDesktopApps = (host.apps ?? []).filter((a) => a.id !== "desktop").slice(0, 3);
  const copyTarget = host.primaryTcpAddr ?? host.shortFingerprint;

  const handleCopy = (ev: React.MouseEvent) => {
    ev.stopPropagation();
    if (!copyTarget) return;
    void navigator.clipboard?.writeText(copyTarget).then(() => {
      setCopiedAddr(true);
      window.setTimeout(() => setCopiedAddr(false), 1600);
    });
  };

  const handleDoubleClick = (ev: React.MouseEvent) => {
    const target = ev.target as HTMLElement | null;
    if (target?.closest("button, a, input, select, [role='menu']")) return;
    if (host.primaryTcpAddr && !connecting) {
      onConnect(host);
    }
  };

  const renderPrimaryCta = () => {
    if (host.online) {
      return (
        <button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={connecting}
          onClick={() => onConnect(host)}
          style={{ padding: "5px 14px", fontSize: "12.5px" }}
        >
          <span>{connecting ? t("hosts.connecting") : t("hosts.connect")}</span>
          <ArrowRight size={14} aria-hidden="true" />
        </button>
      );
    }
    if (canWake) {
      return (
        <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
          <button
            type="button"
            className="pl-btn"
            onClick={() => onWake?.(host)}
            style={{ fontSize: "12.5px" }}
          >
            <Power size={13} aria-hidden="true" />
            <span>{t("hosts.wol")}</span>
          </button>
          {host.primaryTcpAddr && (
            <button
              type="button"
              className="pl-btn pl-btn-ghost"
              disabled={connecting}
              onClick={() => onConnect(host)}
              aria-label={zh ? "直接尝试连接" : "Try connecting directly"}
              title={zh ? "直接尝试连接此地址" : "Try connecting directly"}
              style={{ padding: "5px 8px" }}
            >
              <ArrowRight size={14} aria-hidden="true" />
            </button>
          )}
        </div>
      );
    }
    if (host.primaryTcpAddr) {
      return (
        <button
          type="button"
          className="pl-btn"
          disabled={connecting}
          onClick={() => onConnect(host)}
          title={host.primaryTcpAddr}
          style={{ fontSize: "12.5px" }}
        >
          <span>{connecting ? t("hosts.connecting") : zh ? "尝试连接" : "Try Connect"}</span>
          <ArrowRight size={14} aria-hidden="true" />
        </button>
      );
    }
    return (
      <button type="button" className="pl-btn" disabled style={{ fontSize: "12.5px" }}>
        <span>{t("badge.offline")}</span>
      </button>
    );
  };

  const renderActionButtons = () => (
    <div style={{ display: "flex", alignItems: "center", gap: "2px", flexShrink: 0, position: "relative" }} ref={menuRef}>
      {onToggleFavorite && (
        <button
          type="button"
          className="pl-btn pl-btn-ghost"
          aria-label={zh ? "收藏主机" : "Favorite host"}
          aria-pressed={Boolean(host.favorite)}
          title={zh ? (host.favorite ? "取消收藏" : "收藏置顶") : host.favorite ? "Unfavorite" : "Favorite"}
          onClick={() => onToggleFavorite(host)}
          style={{
            padding: "4px",
            minInlineSize: "28px",
            minBlockSize: "28px",
            color: host.favorite ? "var(--status-derp)" : "var(--text-muted)",
          }}
        >
          <Star size={14} fill={host.favorite ? "currentColor" : "none"} aria-hidden="true" />
        </button>
      )}
      {onConfigure && (
        <button
          type="button"
          className="pl-btn pl-btn-ghost"
          aria-label={zh ? `主机独立设置：${displayName}` : `Host overrides for ${displayName}`}
          title={zh ? "主机地址与独立覆写设置" : "Host Address & Per-Host Overrides"}
          onClick={() => onConfigure(host)}
          style={{
            position: "relative",
            padding: "4px",
            minInlineSize: "28px",
            minBlockSize: "28px",
          }}
        >
          <SlidersHorizontal size={14} aria-hidden="true" />
          {hasOverride && (
            <span
              aria-hidden="true"
              style={{
                position: "absolute",
                insetBlockStart: "4px",
                insetInlineEnd: "4px",
                inlineSize: "6px",
                blockSize: "6px",
                borderRadius: "50%",
                background: "var(--accent-primary)",
                boxShadow: "0 0 0 2px var(--bg-surface)",
              }}
            />
          )}
        </button>
      )}
      <button
        type="button"
        className="pl-btn pl-btn-ghost"
        aria-label={zh ? "更多主机操作" : "More host actions"}
        aria-expanded={menuOpen}
        aria-haspopup="menu"
        onClick={() => setMenuOpen((v) => !v)}
        style={{
          padding: "4px",
          minInlineSize: "28px",
          minBlockSize: "28px",
          color: "var(--text-muted)",
        }}
      >
        <MoreHorizontal size={15} aria-hidden="true" />
      </button>

      {menuOpen && (
        <div
          role="menu"
          style={{
            position: "absolute",
            insetBlockStart: "calc(100% + 4px)",
            insetInlineEnd: 0,
            zIndex: 30,
            minInlineSize: "172px",
            padding: "5px",
            borderRadius: "var(--radius-md)",
            border: "1px solid var(--border-strong)",
            background: "var(--bg-surface)",
            boxShadow: "var(--shadow-popover)",
            display: "grid",
            gap: "2px",
          }}
        >
          {copyTarget && (
            <button
              type="button"
              role="menuitem"
              className="pl-btn pl-btn-ghost"
              style={{ justifyContent: "flex-start", fontSize: "12px", minBlockSize: "28px", padding: "4px 9px" }}
              onClick={(ev) => {
                handleCopy(ev);
                setMenuOpen(false);
              }}
            >
              <Copy size={13} aria-hidden="true" />
              <span>{zh ? "复制主机地址" : "Copy Address"}</span>
            </button>
          )}
          {onConfigure && (
            <button
              type="button"
              role="menuitem"
              className="pl-btn pl-btn-ghost"
              style={{ justifyContent: "flex-start", fontSize: "12px", minBlockSize: "28px", padding: "4px 9px" }}
              onClick={() => {
                setMenuOpen(false);
                onConfigure(host);
              }}
            >
              <SlidersHorizontal size={13} aria-hidden="true" />
              <span>{zh ? "编辑与覆写设置" : "Edit & Overrides"}</span>
            </button>
          )}
          {host.wolMac && onWake && (
            <button
              type="button"
              role="menuitem"
              className="pl-btn pl-btn-ghost"
              style={{ justifyContent: "flex-start", fontSize: "12px", minBlockSize: "28px", padding: "4px 9px" }}
              onClick={() => {
                setMenuOpen(false);
                onWake(host);
              }}
            >
              <Power size={13} aria-hidden="true" />
              <span>{t("hosts.wol")}</span>
            </button>
          )}
          {onRemoveHost && host.paired && (
            <button
              type="button"
              role="menuitem"
              className="pl-btn pl-btn-ghost"
              style={{
                justifyContent: "flex-start",
                fontSize: "12px",
                minBlockSize: "28px",
                padding: "4px 9px",
                color: "var(--status-danger)",
              }}
              onClick={() => {
                setMenuOpen(false);
                onRemoveHost(host);
              }}
            >
              <Trash2 size={13} aria-hidden="true" />
              <span>{zh ? "忘记此主机" : "Forget Host"}</span>
            </button>
          )}
        </div>
      )}
    </div>
  );

  /* Compact single-row horizontal List layout */
  if (layout === "list") {
    return (
      <article
        className="pl-card"
        onDoubleClick={handleDoubleClick}
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px 16px",
          padding: "12px 16px",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "12px", minInlineSize: "200px", flex: "1 1 240px" }}>
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              inlineSize: "36px",
              blockSize: "36px",
              borderRadius: "10px",
              background: osSty.bg,
              border: `1px solid ${osSty.border}`,
              color: osSty.fg,
              flexShrink: 0,
            }}
          >
            <OsIcon size={17} />
          </span>
          <div style={{ minInlineSize: 0, display: "grid", gap: "2px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "6px", minInlineSize: 0 }}>
              <h3
                style={{
                  margin: 0,
                  fontSize: "14px",
                  fontWeight: 600,
                  color: host.online ? "var(--text-primary)" : "var(--text-secondary)",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                  letterSpacing: "-0.01em",
                }}
                title={host.notes ? `${displayName} — ${host.notes}` : displayName}
              >
                {displayName}
              </h3>
              {host.paired && (
                <span title={zh ? "已互信配对" : "Trusted & Paired"} style={{ display: "inline-flex", color: "var(--status-lan)", flexShrink: 0 }}>
                  <ShieldCheck size={13} aria-hidden="true" />
                </span>
              )}
            </div>
            <div
              className="font-mono"
              style={{
                display: "flex",
                alignItems: "center",
                gap: "6px",
                fontSize: "11px",
                color: "var(--text-muted)",
                overflow: "hidden",
                textOverflow: "ellipsis",
                whiteSpace: "nowrap",
              }}
            >
              <span>{host.primaryTcpAddr ?? (zh ? "离线" : "No address")}</span>
              {!host.hostIdSynthetic && host.shortFingerprint && (
                <>
                  <span aria-hidden="true">·</span>
                  <span>{host.shortFingerprint}</span>
                </>
              )}
            </div>
          </div>
        </div>

        <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
          <span
            className="tabular-nums"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: "3px 10px",
              borderRadius: "999px",
              background: st.bg,
              color: st.color,
              fontSize: "11.5px",
              fontWeight: 600,
            }}
          >
            <span className="pl-status-radar" data-live={st.live ? "true" : "false"} aria-hidden="true" />
            {badgeText}
          </span>
          <span
            className="font-mono"
            style={{
              display: "inline-block",
              padding: "3px 9px",
              borderRadius: "999px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-elevated)",
              color: "var(--text-secondary)",
              fontSize: "11px",
              fontWeight: 500,
              lineHeight: 1.35,
              maxInlineSize: "190px",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              verticalAlign: "middle",
            }}
            title={profileBadgeLabel ?? t(presetLabelKey(effectivePreset))}
          >
            {profileBadgeLabel ?? t(presetLabelKey(effectivePreset))}
          </span>
          {autoUnlockEnabled && (
            <span
              title={zh ? "已为此主机开启连入自动解锁（需被控端同步授权）" : "Auto-unlock requested for this host"}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "4px",
                padding: "2px 8px",
                borderRadius: "999px",
                background: "var(--status-lan-soft)",
                color: "var(--status-lan)",
                fontSize: "11px",
                fontWeight: 600,
              }}
            >
              <KeyRound size={11} aria-hidden="true" />
              <span>{zh ? "自动解锁" : "Auto-Unlock"}</span>
            </span>
          )}
          {renderActionButtons()}
          {renderPrimaryCta()}
        </div>
      </article>
    );
  }

  /* Flagship 2-Tier Grid Card */
  return (
    <article
      className="pl-card"
      onDoubleClick={handleDoubleClick}
      style={{
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        gap: "14px",
        padding: "16px 18px",
        minBlockSize: "162px",
      }}
    >
      {/* Top Tier: OS Avatar + Identity & Mono Metadata + Action Icons */}
      <div style={{ display: "grid", gap: "12px" }}>
        <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "10px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "11px", minInlineSize: 0, flex: 1 }}>
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                justifyContent: "center",
                inlineSize: "38px",
                blockSize: "38px",
                borderRadius: "10px",
                background: osSty.bg,
                border: `1px solid ${osSty.border}`,
                color: osSty.fg,
                flexShrink: 0,
              }}
            >
              <OsIcon size={18} />
            </span>

            <div style={{ minInlineSize: 0, display: "grid", gap: "2px", flex: 1 }}>
              <div style={{ display: "flex", alignItems: "center", gap: "6px", minInlineSize: 0 }}>
                <h3
                  style={{
                    margin: 0,
                    fontSize: "14.5px",
                    fontWeight: 600,
                    color: host.online ? "var(--text-primary)" : "var(--text-secondary)",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                    letterSpacing: "-0.015em",
                  }}
                  title={host.notes ? `${displayName} — ${host.notes}` : displayName}
                >
                  {displayName}
                </h3>
                {host.isLocalHost && (
                  <span
                    className="font-mono"
                    style={{
                      fontSize: "10px",
                      fontWeight: 600,
                      padding: "1px 6px",
                      borderRadius: "999px",
                      background: "var(--status-derp-soft)",
                      color: "var(--status-derp)",
                      flexShrink: 0,
                    }}
                    title={zh ? "当前在调试模式下显示的本机节点" : "Local machine shown in debug mode"}
                  >
                    {zh ? "本机调试" : "Local"}
                  </span>
                )}
                {host.paired && (
                  <span
                    title={zh ? "已通过 Ed25519 指纹互信配对" : "Trusted & Pinned (Ed25519)"}
                    style={{ display: "inline-flex", color: "var(--status-lan)", flexShrink: 0 }}
                  >
                    <ShieldCheck size={13} aria-hidden="true" />
                  </span>
                )}
              </div>

              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: "5px",
                  minInlineSize: 0,
                }}
              >
                <span
                  className="font-mono"
                  style={{
                    fontSize: "11px",
                    color: "var(--text-muted)",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {host.primaryTcpAddr ?? (zh ? "未探测到端点" : "No endpoint")}
                  {!host.hostIdSynthetic && host.shortFingerprint ? ` · ${host.shortFingerprint}` : ""}
                </span>
                {copyTarget && (
                  <button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    aria-label={zh ? "复制地址" : "Copy address"}
                    title={zh ? "复制地址" : "Copy address"}
                    onClick={handleCopy}
                    style={{
                      padding: "2px",
                      minInlineSize: "20px",
                      minBlockSize: "20px",
                      color: copiedAddr ? "var(--status-lan)" : "var(--text-muted)",
                      flexShrink: 0,
                    }}
                  >
                    {copiedAddr ? <Check size={11} aria-hidden="true" /> : <Copy size={11} aria-hidden="true" />}
                  </button>
                )}
              </div>
            </div>
          </div>

          {renderActionButtons()}
        </div>

        {host.notes && (
          <div
            style={{
              fontSize: "12px",
              color: "var(--text-secondary)",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
            title={host.notes}
          >
            {host.notes}
          </div>
        )}

        {/* Semantic Link Status Row + Multi-Path Indicator + Tags */}
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "6px" }}>
          <span
            className="tabular-nums"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: "3px 10px",
              borderRadius: "999px",
              background: st.bg,
              color: st.color,
              fontSize: "11.5px",
              fontWeight: 600,
            }}
          >
            <span className="pl-status-radar" data-live={st.live ? "true" : "false"} aria-hidden="true" />
            {badgeText}
          </span>

          {extraPaths > 0 && (
            <span
              className="font-mono"
              title={(host.candidateAddrs ?? []).join(", ")}
              style={{
                padding: "2px 8px",
                borderRadius: "999px",
                background: "var(--bg-elevated)",
                color: "var(--text-muted)",
                fontSize: "10.5px",
                fontWeight: 500,
              }}
            >
              +{extraPaths} {zh ? "路径" : extraPaths === 1 ? "path" : "paths"}
            </span>
          )}

          {autoUnlockEnabled && (
            <span
              title={zh ? "已为此主机开启连入自动解锁（需被控端同步授权本设备）" : "Auto-unlock requested on connect for this host"}
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "4px",
                padding: "2px 8px",
                borderRadius: "999px",
                background: "var(--status-lan-soft)",
                color: "var(--status-lan)",
                fontSize: "10.5px",
                fontWeight: 600,
              }}
            >
              <KeyRound size={10} aria-hidden="true" />
              <span>{zh ? "自动解锁" : "Auto-Unlock"}</span>
            </span>
          )}

          {(host.tags ?? []).slice(0, 3).map((tag) => (
            <span
              key={tag}
              style={{
                padding: "2px 8px",
                borderRadius: "999px",
                fontSize: "10.5px",
                background: "var(--accent-soft)",
                color: "var(--accent-text)",
                fontWeight: 500,
              }}
            >
              #{tag}
            </span>
          ))}
        </div>

        {/* Quick-Launch Apps Row */}
        {host.online && nonDesktopApps.length > 0 && (
          <div style={{ display: "flex", flexWrap: "wrap", gap: "5px" }}>
            {nonDesktopApps.map((app) => (
              <button
                key={app.id}
                type="button"
                className="pl-btn"
                disabled={connecting}
                onClick={() => onConnect(host, app.id)}
                style={{
                  padding: "2px 9px",
                  minBlockSize: "24px",
                  fontSize: "11px",
                  background: "var(--bg-elevated)",
                  borderColor: "var(--border-subtle)",
                }}
              >
                <Play size={10} fill="currentColor" aria-hidden="true" />
                <span>{app.name}</span>
              </button>
            ))}
          </div>
        )}
      </div>

      {/* Footer Divider Bar: Effective Profile / Video Pill + Last Connected + Primary CTA */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "10px",
          paddingBlockStart: "12px",
          borderBlockStart: "1px solid var(--border-subtle)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "8px", minInlineSize: 0 }}>
          <span
            className="font-mono"
            style={{
              display: "inline-block",
              padding: "3px 9px",
              borderRadius: "999px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-elevated)",
              color: "var(--text-secondary)",
              fontSize: "11px",
              fontWeight: 500,
              lineHeight: 1.35,
              minInlineSize: 0,
              maxInlineSize: "160px",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
            }}
            title={profileBadgeLabel ?? t(presetLabelKey(effectivePreset))}
          >
            {profileBadgeLabel ?? t(presetLabelKey(effectivePreset))}
          </span>
          {lastConnText && (
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "3px",
                fontSize: "11px",
                color: "var(--text-muted)",
                whiteSpace: "nowrap",
              }}
              title={zh ? "最近连接时间" : "Last connected"}
            >
              <Clock size={11} aria-hidden="true" />
              <span>{lastConnText}</span>
            </span>
          )}
        </div>

        {renderPrimaryCta()}
      </div>
    </article>
  );
};
