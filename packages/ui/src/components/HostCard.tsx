import React from "react";
import { ArrowRight, Laptop, Monitor, Power, SlidersHorizontal, Terminal } from "lucide-react";
import { usePrismUi } from "../i18n";
import type { ClientPresetMode, HostOsKind, LinkBadgeKind, UnifiedHostCardDto } from "../types";
import { presetLabelKey } from "./PresetSelector";

export interface HostCardProps {
  host: UnifiedHostCardDto;
  activePreset?: ClientPresetMode;
  profileBadgeLabel?: string;
  connecting?: boolean;
  hasOverride?: boolean;
  onConnect: (host: UnifiedHostCardDto) => void;
  onWake?: (host: UnifiedHostCardDto) => void;
  onConfigure?: (host: UnifiedHostCardDto) => void;
}

const OsIcon: React.FC<{ os: HostOsKind }> = ({ os }) => {
  switch (os) {
    case "linux":
      return <Terminal size={16} aria-hidden="true" />;
    case "macos":
      return <Laptop size={16} aria-hidden="true" />;
    default:
      return <Monitor size={16} aria-hidden="true" />;
  }
};

function badgeStyle(kind: LinkBadgeKind): { color: string; bg: string; dot: string } {
  switch (kind) {
    case "lan":
      return { color: "var(--status-lan)", bg: "var(--status-lan-soft)", dot: "var(--status-lan)" };
    case "tailscale_p2p":
      return { color: "var(--status-p2p)", bg: "var(--status-p2p-soft)", dot: "var(--status-p2p)" };
    case "tailscale_derp":
      return {
        color: "var(--status-derp)",
        bg: "var(--status-derp-soft)",
        dot: "var(--status-derp)",
      };
    case "offline":
      return {
        color: "var(--status-offline)",
        bg: "var(--status-offline-soft)",
        dot: "var(--status-offline)",
      };
  }
}

/**
 * Minimalist 4-element Host Card (Parsec / Linear aesthetic):
 * 1. Host Name + OS Vector Icon
 * 2. Semantic Link Badge (LAN Green / Tailscale P2P Blue / DERP Amber / Offline Gray)
 * 3. Active Scene Preset Pill
 * 4. Single Primary CTA (Connect / Wake-on-LAN)
 */
export const HostCard: React.FC<HostCardProps> = ({
  host,
  activePreset = "custom",
  profileBadgeLabel,
  connecting = false,
  hasOverride = false,
  onConnect,
  onWake,
  onConfigure,
}) => {
  const { locale, t } = usePrismUi();
  const effectivePreset = host.presetOverride ?? activePreset;
  const st = badgeStyle(host.linkKind);

  const badgeText = (() => {
    const rttSuffix =
      host.online && typeof host.rttMs === "number" && host.rttMs >= 0
        ? ` · ${host.rttMs < 1 ? host.rttMs.toFixed(1) : Math.round(host.rttMs)}ms`
        : "";
    switch (host.linkKind) {
      case "lan":
        return `${t("badge.lan")}${rttSuffix}`;
      case "tailscale_p2p":
        return `${t("badge.p2p")}${rttSuffix}`;
      case "tailscale_derp":
        return `${t("badge.derp")}${host.derpRegion ? ` (${host.derpRegion})` : ""}${rttSuffix}`;
      case "offline":
        return host.wolMac ? t("badge.offline_wol") : t("badge.offline");
    }
  })();

  const canWake = !host.online && Boolean(host.wolMac) && Boolean(onWake);

  return (
    <article
      className="pl-card"
      style={{
        display: "flex",
        flexDirection: "column",
        justifyContent: "space-between",
        gap: "18px",
        padding: "18px 20px",
        borderRadius: "var(--radius-lg)",
        border: "1px solid var(--border-subtle)",
        background: "var(--bg-surface)",
        boxShadow: "var(--shadow-card)",
        minBlockSize: "136px",
      }}
    >
      {/* Top row: Element 1 (Host Name + OS Icon) & Element 2 (Semantic Link Badge) */}
      <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
        <div
          style={{
            display: "flex",
            alignItems: "center",
            gap: "10px",
            minInlineSize: 0,
          }}
        >
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              inlineSize: "32px",
              blockSize: "32px",
              borderRadius: "8px",
              background: "var(--bg-sidebar)",
              border: "1px solid var(--border-subtle)",
              color: host.online ? "var(--text-primary)" : "var(--text-muted)",
              flexShrink: 0,
            }}
          >
            <OsIcon os={host.platformOs} />
          </span>
          <h3
            style={{
              margin: 0,
              fontSize: "15px",
              fontWeight: 600,
              color: host.online ? "var(--text-primary)" : "var(--text-secondary)",
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              letterSpacing: "-0.01em",
              flex: 1,
            }}
            title={host.displayName}
          >
            {host.displayName}
          </h3>
          {onConfigure && (
            <button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={locale === "zh-CN" ? `主机独立设置：${host.displayName}` : `Host overrides for ${host.displayName}`}
              title={locale === "zh-CN" ? "主机独立覆写设置" : "Per-Host Settings Override"}
              onClick={() => onConfigure(host)}
              style={{
                position: "relative",
                padding: "4px",
                minInlineSize: "28px",
                minBlockSize: "28px",
                flexShrink: 0,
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
                  }}
                />
              )}
            </button>
          )}
        </div>

        <div>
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
              fontWeight: 550,
            }}
          >
            <span
              aria-hidden="true"
              style={{
                inlineSize: "6px",
                blockSize: "6px",
                borderRadius: "50%",
                background: st.dot,
              }}
            />
            {badgeText}
          </span>
        </div>
      </div>

      {/* Bottom row: Element 3 (Active Scene Preset Tag) & Element 4 (Primary CTA) */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
        }}
      >
        <span
          className="font-mono"
          style={{
            display: "inline-flex",
            alignItems: "center",
            padding: "4px 10px",
            borderRadius: "999px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-sidebar)",
            color: "var(--text-secondary)",
            fontSize: "11.5px",
            fontWeight: 500,
            maxInlineSize: "180px",
            overflow: "hidden",
            textOverflow: "ellipsis",
            whiteSpace: "nowrap",
          }}
        >
          {profileBadgeLabel ?? t(presetLabelKey(effectivePreset))}
        </span>

        {host.online ? (
          <button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={connecting}
            onClick={() => onConnect(host)}
          >
            <span>{connecting ? t("hosts.connecting") : t("hosts.connect")}</span>
            <ArrowRight size={14} aria-hidden="true" />
          </button>
        ) : canWake ? (
          <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
            <button
              type="button"
              className="pl-btn"
              onClick={() => onWake?.(host)}
            >
              <Power size={14} aria-hidden="true" />
              <span>{t("hosts.wol")}</span>
            </button>
            {host.primaryTcpAddr && (
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                disabled={connecting}
                onClick={() => onConnect(host)}
                title={locale === "zh-CN" ? "直接尝试连接此地址" : "Try connecting directly"}
              >
                <ArrowRight size={14} aria-hidden="true" />
              </button>
            )}
          </div>
        ) : host.primaryTcpAddr ? (
          <button
            type="button"
            className="pl-btn"
            disabled={connecting}
            onClick={() => onConnect(host)}
            title={host.primaryTcpAddr}
          >
            <span>{connecting ? t("hosts.connecting") : locale === "zh-CN" ? "尝试连接" : "Try Connect"}</span>
            <ArrowRight size={14} aria-hidden="true" />
          </button>
        ) : (
          <button type="button" className="pl-btn" disabled>
            <span>{t("badge.offline")}</span>
          </button>
        )}
      </div>
    </article>
  );
};
