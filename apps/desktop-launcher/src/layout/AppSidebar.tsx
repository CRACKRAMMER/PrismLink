import React from "react";
import {
  Globe,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Search,
  Square,
  Sun,
  SunMoon,
} from "lucide-react";
import {
  Button,
  PrismLinkLogo,
  usePrismUi,
  type LocaleMode,
  type ThemeMode,
} from "@prismlink/ui";
import type { LocalHostServiceStatus } from "../tauriBridge";
import { isMacOs, type NavPage } from "../utils/nav";

export interface NavItemDef {
  id: NavPage;
  label: string;
  Icon: React.FC<{ size?: number }>;
  badge?: string | null;
}

export interface AppSidebarProps {
  zh: boolean;
  page: NavPage;
  setPage: (p: NavPage) => void;
  navItems: NavItemDef[];
  sidebarCollapsed: boolean;
  toggleSidebar: () => void;
  appVersion: string;
  updateAvailableVer: string | null;
  onClickVersion: () => void;
  openSearch: () => void;
  themeMode: ThemeMode;
  localeMode: LocaleMode;
  cycleThemeQuick: () => void;
  toggleLocaleQuick: () => void;
  localHost: LocalHostServiceStatus;
  hostActionBusy: boolean;
  onToggleLocalHost: (ev?: React.MouseEvent) => void;
}

export const AppSidebar: React.FC<AppSidebarProps> = ({
  zh,
  page,
  setPage,
  navItems,
  sidebarCollapsed,
  toggleSidebar,
  appVersion,
  updateAvailableVer,
  onClickVersion,
  openSearch,
  themeMode,
  localeMode,
  cycleThemeQuick,
  toggleLocaleQuick,
  localHost,
  hostActionBusy,
  onToggleLocalHost,
}) => {
  const { t } = usePrismUi();
  return (
    <aside className="pl-sidebar">
      <div className="pl-sidebar-top">
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: sidebarCollapsed ? "center" : "space-between",
            gap: "8px",
            paddingInline: sidebarCollapsed ? "0" : "6px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "10px", minInlineSize: 0 }}>
            <PrismLinkLogo size={28} />
            {!sidebarCollapsed && (
              <div style={{ minInlineSize: 0 }}>
                <div style={{ fontWeight: 700, fontSize: "14.5px", letterSpacing: "-0.025em", lineHeight: 1.15 }}>
                  PrismLink
                </div>
                <Button
                  type="button"
                  className="font-mono"
                  title={
                    updateAvailableVer
                      ? zh
                        ? `发现新版本 v${updateAvailableVer}，点击查看更新`
                        : `Update v${updateAvailableVer} available — click to view`
                      : zh
                        ? "点击检查软件更新"
                        : "Click to check for updates"
                  }
                  onClick={onClickVersion}
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: "5px",
                    padding: 0,
                    border: "none",
                    background: "transparent",
                    cursor: "pointer",
                    fontSize: "10.5px",
                    color: updateAvailableVer ? "var(--accent-text)" : "var(--text-muted)",
                  }}
                >
                  <span>v{appVersion}</span>
                  {updateAvailableVer !== null && (
                    <span
                      aria-label={zh ? "有新版本可用" : "Update available"}
                      style={{
                        inlineSize: "6px",
                        blockSize: "6px",
                        borderRadius: "50%",
                        background: "var(--accent-primary)",
                        boxShadow: "0 0 0 2px var(--accent-soft)",
                      }}
                    />
                  )}
                </Button>
              </div>
            )}
          </div>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost pl-sidebar-collapse-btn"
            onClick={toggleSidebar}
            aria-label={sidebarCollapsed ? (zh ? "展开侧边栏" : "Expand sidebar") : zh ? "收起侧边栏" : "Collapse sidebar"}
            title={sidebarCollapsed ? (zh ? "展开侧边栏" : "Expand sidebar") : zh ? "收起侧边栏" : "Collapse sidebar"}
            style={{
              padding: "4px",
              minInlineSize: "26px",
              minBlockSize: "26px",
              display: sidebarCollapsed ? "none" : "inline-flex",
            }}
          >
            <PanelLeftClose size={15} aria-hidden="true" />
          </Button>
        </div>

        {sidebarCollapsed && (
          <Button
            type="button"
            className="pl-btn pl-btn-ghost pl-sidebar-collapse-btn"
            onClick={toggleSidebar}
            aria-label={zh ? "展开侧边栏" : "Expand sidebar"}
            title={zh ? "展开侧边栏" : "Expand sidebar"}
            style={{ padding: "5px", inlineSize: "100%", minBlockSize: "30px" }}
          >
            <PanelLeftOpen size={15} aria-hidden="true" />
          </Button>
        )}

        {!sidebarCollapsed && (
          <Button
            type="button"
            className="pl-sidebar-quicksearch"
            onClick={openSearch}
            aria-keyshortcuts="Control+k Meta+k"
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "8px",
              inlineSize: "100%",
              padding: "7px 10px",
              borderRadius: "var(--radius-md)",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-input)",
              color: "var(--text-muted)",
              fontSize: "12px",
              cursor: "pointer",
            }}
          >
            <span style={{ display: "inline-flex", alignItems: "center", gap: "7px" }}>
              <Search size={13} aria-hidden="true" />
              <span>{zh ? "搜索或配对…" : "Search or pair…"}</span>
            </span>
            <kbd className="pl-kbd">{isMacOs() ? "⌘K" : "Ctrl+K"}</kbd>
          </Button>
        )}

        <nav aria-label={zh ? "主导航" : "Primary navigation"} className="pl-sidebar-nav">
          {navItems.map(({ id, label, Icon, badge }) => {
            const active = page === id;
            return (
              <Button
                key={id}
                type="button"
                className="pl-nav-btn"
                aria-current={active ? "page" : undefined}
                title={sidebarCollapsed ? label : undefined}
                onClick={() => setPage(id)}
                style={{
                  justifyContent: sidebarCollapsed ? "center" : "space-between",
                  padding: sidebarCollapsed ? "9px" : "8px 11px",
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: "10px", minInlineSize: 0 }}>
                  <Icon size={16} />
                  {!sidebarCollapsed && <span>{label}</span>}
                </span>
                {!sidebarCollapsed && badge && (
                  <span
                    className="font-mono"
                    style={{
                      padding: "1px 7px",
                      borderRadius: "999px",
                      fontSize: "11px",
                      fontWeight: 600,
                      background: active ? "var(--accent-primary)" : "var(--bg-elevated)",
                      color: active ? "var(--accent-fg)" : "var(--text-secondary)",
                    }}
                  >
                    {badge}
                  </span>
                )}
                {!sidebarCollapsed && id === "this_device" && localHost.running && (
                  <span
                    className="pl-status-radar"
                    data-live="true"
                    style={{ color: "var(--status-lan)" }}
                    aria-hidden="true"
                  />
                )}
              </Button>
            );
          })}
        </nav>

        <div className="pl-mobile-top-actions">
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={openSearch}
            aria-label={zh ? "搜索或配对" : "Search or pair"}
            style={{ padding: "5px", minInlineSize: "30px", minBlockSize: "30px" }}
          >
            <Search size={14} aria-hidden="true" />
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={cycleThemeQuick}
            aria-label={t("theme.label")}
            style={{ padding: "5px", minInlineSize: "30px", minBlockSize: "30px" }}
          >
            {themeMode === "system" ? (
              <SunMoon size={14} aria-hidden="true" />
            ) : themeMode === "dark" ? (
              <Moon size={14} aria-hidden="true" />
            ) : (
              <Sun size={14} aria-hidden="true" />
            )}
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={toggleLocaleQuick}
            aria-label={t("lang.label")}
            style={{ padding: "5px", minInlineSize: "30px", minBlockSize: "30px" }}
          >
            <Globe size={14} aria-hidden="true" />
          </Button>
        </div>
      </div>

      <div className="pl-sidebar-footer" style={{ display: "grid", gap: "8px" }}>
        <div
          style={{
            display: "flex",
            flexDirection: sidebarCollapsed ? "column" : "row",
            gap: "6px",
          }}
        >
          <Button
            type="button"
            className="pl-btn"
            onClick={cycleThemeQuick}
            aria-label={t("theme.label")}
            title={t("theme.label")}
            style={{ flex: 1, fontSize: "11.5px", padding: "5px 8px", minBlockSize: "30px" }}
          >
            {themeMode === "system" ? (
              <SunMoon size={13} aria-hidden="true" />
            ) : themeMode === "dark" ? (
              <Moon size={13} aria-hidden="true" />
            ) : (
              <Sun size={13} aria-hidden="true" />
            )}
            {!sidebarCollapsed && (
              <span>
                {themeMode === "system"
                  ? t("theme.system")
                  : themeMode === "dark"
                    ? t("theme.dark")
                    : t("theme.light")}
              </span>
            )}
          </Button>
          <Button
            type="button"
            className="pl-btn"
            onClick={toggleLocaleQuick}
            aria-label={t("lang.label")}
            title={t("lang.label")}
            style={{ fontSize: "11.5px", padding: "5px 8px", minBlockSize: "30px" }}
          >
            <Globe size={13} aria-hidden="true" />
            {!sidebarCollapsed && (
              <span>{localeMode === "system" ? (zh ? "中/EN" : "EN/中") : zh ? "中文" : "EN"}</span>
            )}
          </Button>
        </div>

        <div
          style={{
            display: "flex",
            alignItems: "center",
            borderRadius: "var(--radius-md)",
            border: `1px solid ${localHost.running ? "rgb(16 185 129 / 0.25)" : "var(--border-subtle)"}`,
            background: "var(--bg-surface)",
          }}
        >
          <Button
            type="button"
            onClick={() => setPage("this_device")}
            title={
              localHost.running
                ? zh
                  ? "本机被控运行中 — 点击管理"
                  : "Local Host Running — Click to manage"
                : zh
                  ? "本机被控未启动 — 点击管理"
                  : "Local Host Stopped — Click to manage"
            }
            style={{
              display: "grid",
              justifyItems: sidebarCollapsed ? "center" : "stretch",
              gap: "2px",
              flex: 1,
              minInlineSize: 0,
              padding: sidebarCollapsed ? "9px 6px" : "10px 11px",
              borderRadius: "inherit",
              border: 0,
              background: "transparent",
              cursor: "pointer",
              font: "inherit",
              color: "inherit",
              textAlign: "start",
            }}
          >
            {sidebarCollapsed ? (
              <span
                className="pl-status-radar"
                data-live={localHost.running ? "true" : "false"}
                style={{ color: localHost.running ? "var(--status-lan)" : "var(--status-offline)" }}
                aria-hidden="true"
              />
            ) : (
              <>
                <span style={{ display: "flex", alignItems: "center", gap: "7px", fontSize: "12px", fontWeight: 600 }}>
                  <span
                    className="pl-status-radar"
                    data-live={localHost.running ? "true" : "false"}
                    style={{ color: localHost.running ? "var(--status-lan)" : "var(--status-offline)" }}
                    aria-hidden="true"
                  />
                  <span style={{ color: "var(--text-primary)", overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {localHost.running
                      ? zh
                        ? "本机被控运行中"
                        : "Host Running"
                      : zh
                        ? "本机被控未启动"
                        : "Host Stopped"}
                  </span>
                </span>
                <span className="font-mono" style={{ fontSize: "10.5px", color: "var(--text-muted)" }}>
                  {localHost.running && localHost.adminPort
                    ? `127.0.0.1:${localHost.adminPort}`
                    : zh
                      ? "点击进入管理"
                      : "Click to manage"}
                </span>
              </>
            )}
          </Button>
          {!sidebarCollapsed && (
            <Button
              type="button"
              className={localHost.running ? "pl-btn pl-btn-danger" : "pl-btn pl-btn-ghost"}
              disabled={hostActionBusy}
              aria-label={localHost.running ? (zh ? "停止本机服务" : "Stop Local Host") : zh ? "启动本机服务" : "Start Local Host"}
              title={localHost.running ? (zh ? "停止本机服务" : "Stop Local Host") : zh ? "启动本机服务" : "Start Local Host"}
              onClick={(ev) => onToggleLocalHost(ev)}
              style={{ marginInlineEnd: "11px", padding: "4px", minInlineSize: "26px", minBlockSize: "26px", flexShrink: 0 }}
            >
              {localHost.running ? (
                <Square size={11} fill="currentColor" aria-hidden="true" />
              ) : (
                <Play size={12} fill="currentColor" aria-hidden="true" />
              )}
            </Button>
          )}
        </div>
      </div>
    </aside>
  );
};
