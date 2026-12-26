import React from "react";
import { Play, Server, Square } from "lucide-react";
import {
  Button,
  HostAdminConsole,
  type AdminOverviewResponse,
  type AdminTab,
  type HostAdminAdapter,
  type UnifiedSettingsCategory,
} from "@prismlink/ui";
import {
  daemonPickFile,
  daemonSuppressClipboardText,
  type LocalHostServiceStatus,
} from "../tauriBridge";
import type { NavPage } from "../utils/nav";

export interface ThisDevicePageProps {
  zh: boolean;
  localHost: LocalHostServiceStatus;
  hostOverview: AdminOverviewResponse | null;
  hostActionBusy: boolean;
  hostAutostart: boolean;
  hostAutostartBusy: boolean;
  hostAutostartSupported: boolean;
  adminAdapter: HostAdminAdapter;
  adminInitialTab?: AdminTab;
  onToggleAutostart: () => void;
  onToggleLocalHost: (ev?: React.MouseEvent) => void;
  onOpenSettings: (cat?: UnifiedSettingsCategory) => void;
  onOpenCollaboration: (deviceId?: string) => void;
  onRefreshLocalHost: () => void;
  setPage?: (p: NavPage) => void;
}

export const ThisDevicePage: React.FC<ThisDevicePageProps> = ({
  zh,
  localHost,
  hostOverview,
  hostActionBusy,
  hostAutostart,
  hostAutostartBusy,
  hostAutostartSupported,
  adminAdapter,
  adminInitialTab,
  onToggleAutostart,
  onToggleLocalHost,
  onOpenSettings,
  onOpenCollaboration,
  onRefreshLocalHost,
}) => (
  <div className="pl-main-pad pl-view-enter">
    <section
      className="pl-section"
      style={{
        display: "flex",
        flexWrap: "wrap",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "14px",
        padding: "18px 22px",
        maxInlineSize: "1060px",
        inlineSize: "100%",
        marginInline: "auto",
        borderColor: localHost.running ? "rgb(16 185 129 / 0.28)" : "var(--border-subtle)",
      }}
    >
      <div style={{ display: "flex", alignItems: "center", gap: "14px", minInlineSize: 0 }}>
        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            justifyContent: "center",
            inlineSize: "42px",
            blockSize: "42px",
            borderRadius: "12px",
            background: localHost.running ? "var(--status-lan-soft)" : "var(--bg-elevated)",
            color: localHost.running ? "var(--status-lan)" : "var(--text-muted)",
            flexShrink: 0,
          }}
        >
          <Server size={20} aria-hidden="true" />
        </span>
        <div style={{ display: "grid", gap: "3px", minInlineSize: 0 }}>
          <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
            <h1 style={{ margin: 0, fontWeight: 700, fontSize: "16.5px", letterSpacing: "-0.02em" }}>
              {zh ? "本机 PrismLink Host 被控服务" : "Local PrismLink Host Service"}
            </h1>
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "5px",
                padding: "2px 9px",
                borderRadius: "999px",
                fontSize: "11.5px",
                fontWeight: 600,
                background: localHost.running ? "var(--status-lan-soft)" : "var(--status-offline-soft)",
                color: localHost.running ? "var(--status-lan)" : "var(--status-offline)",
              }}
            >
              <span className="pl-status-radar" data-live={localHost.running ? "true" : "false"} aria-hidden="true" />
              {localHost.running ? (zh ? "运行中" : "Running") : zh ? "已停止" : "Stopped"}
            </span>
          </div>
          <div className="font-mono" style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {localHost.running
              ? zh
                ? `调度方式：${localHost.managedBy} · 本地管理 API 127.0.0.1:${localHost.adminPort}`
                : `Mode: ${localHost.managedBy} · Local Admin API 127.0.0.1:${localHost.adminPort}`
              : zh
                ? "启动后允许局域网、Tailscale 或自建中继客户端连接控制本机。"
                : "Start the local daemon to accept incoming LAN, Tailscale, or relay sessions."}
          </div>
        </div>
      </div>

      <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
        {hostAutostartSupported && (
          <Button
            type="button"
            className="pl-btn"
            role="switch"
            aria-checked={hostAutostart}
            disabled={hostAutostartBusy}
            onClick={onToggleAutostart}
            title={
              hostOverview?.platform_os === "macos"
                ? zh
                  ? "控制 macOS LaunchAgent 登录时自动启动本机被控服务"
                  : "Enable or disable macOS LaunchAgent autostart on login"
                : hostOverview?.platform_os === "windows"
                  ? zh
                    ? "控制 Windows 登录启动项自动启动本机被控服务"
                    : "Enable or disable Windows login autostart for Local Host"
                  : zh
                    ? "控制 systemd --user prismlink.service 开机自动启动本机被控服务"
                    : "Enable or disable systemd --user prismlink.service autostart on login"
            }
            style={{ fontSize: "12.5px" }}
          >
            <span>{zh ? "开机自动被控" : "Autostart Host"}</span>
            <span
              className="font-mono"
              style={{ fontSize: "11px", color: hostAutostart ? "var(--status-lan)" : "var(--text-muted)" }}
            >
              {hostAutostart ? (zh ? "已开" : "ON") : zh ? "关闭" : "OFF"}
            </span>
          </Button>
        )}
        {localHost.running ? (
          <Button
            type="button"
            className="pl-btn pl-btn-danger"
            disabled={hostActionBusy}
            onClick={(ev) => onToggleLocalHost(ev)}
          >
            <Square size={12} fill="currentColor" aria-hidden="true" />
            <span>{zh ? "停止本机服务" : "Stop Host"}</span>
          </Button>
        ) : (
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={hostActionBusy}
            onClick={(ev) => onToggleLocalHost(ev)}
          >
            <Play size={13} fill="currentColor" aria-hidden="true" />
            <span>{zh ? "开启本机被控" : "Enable Local Host"}</span>
          </Button>
        )}
      </div>
    </section>

    {localHost.running && (
      <HostAdminConsole
        adapter={adminAdapter}
        initialTab={adminInitialTab}
        showHeader={false}
        mode="ops"
        onOpenSettings={onOpenSettings}
        onOpenCollaboration={onOpenCollaboration}
        onPickFile={daemonPickFile}
        onBeforeCopy={daemonSuppressClipboardText}
        onAdminPortRebound={() => {
          window.setTimeout(() => onRefreshLocalHost(), 250);
        }}
      />
    )}
  </div>
);

export default ThisDevicePage;
