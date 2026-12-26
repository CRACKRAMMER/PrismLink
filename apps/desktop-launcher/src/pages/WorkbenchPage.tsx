import React, { useMemo, useState } from "react";
import {
  ArrowUpDown,
  Check,
  Copy,
  KeyRound,
  Layers,
  LayoutGrid,
  List,
  Monitor,
  Plus,
  QrCode,
  RefreshCw,
  Search,
  ShieldCheck,
  SlidersHorizontal,
  Star,
} from "lucide-react";
import {
  Button,
  HostCard,
  Input,
  ProfileDropdown,
  Select,
  formatShortVideoBadge,
  parsePairUri,
  resolveEffectiveVideoTargets,
  usePrismUi,
  type AdminOverviewResponse,
  type ClientSettings,
  type LocalMonitorDto,
  type ParsedPairUri,
  type PinStatusSnapshot,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import { collectHostTags, filterAddressBook, type HostFilter, type HostSortMode } from "../addressBook";
import { daemonSuppressClipboardText, type LauncherActiveSessionInfo, type LocalHostServiceStatus } from "../tauriBridge";
import {
  canonicalHostSessionKey,
  hasAnyOverride,
  parseHostAndPort,
  type HostViewMode,
  type NavPage,
} from "../utils/nav";

export interface WorkbenchPageProps {
  zh: boolean;
  hosts: UnifiedHostCardDto[];
  refreshingHosts: boolean;
  search: string;
  setSearch: (v: string) => void;
  hostFilter: HostFilter;
  setHostFilter: (f: HostFilter) => void;
  sortMode: HostSortMode;
  setSortMode: (s: HostSortMode) => void;
  viewMode: HostViewMode;
  changeViewMode: (m: HostViewMode) => void;
  searchInputRef: React.RefObject<HTMLInputElement | null>;
  clientSettings: ClientSettings;
  persistClientSettings: (next: ClientSettings) => void;
  localMonitors: LocalMonitorDto[];
  keepLauncherOpen: boolean;
  setKeepLauncherOpen: React.Dispatch<React.SetStateAction<boolean>>;
  refreshHosts: () => Promise<void>;
  openQuickPair: () => void;
  onPasteRemotePairUri: (raw: string, parsed: ParsedPairUri) => void;
  dispatchCollabPairUri: (parsed: ParsedPairUri) => boolean;
  localHost: LocalHostServiceStatus;
  hostActionBusy: boolean;
  hostOverview: AdminOverviewResponse | null;
  hostPin: PinStatusSnapshot | null;
  hostPinBusy: boolean;
  onRefreshHostPin: () => Promise<void>;
  onOpenHostQr: () => void;
  onToggleLocalHost: (ev?: React.MouseEvent) => void;
  setPage: (p: NavPage) => void;
  connectingKeys: string[];
  activeSessions: LauncherActiveSessionInfo[];
  onConnectHost: (h: UnifiedHostCardDto, pin?: string | null, appId?: string | null) => void;
  onToggleFavorite: (h: UnifiedHostCardDto) => void;
  onConfigureHost: (h: UnifiedHostCardDto) => void;
  onWakeHost: (h: UnifiedHostCardDto) => void;
  onRemoveHost: (h: UnifiedHostCardDto) => void;
}

export const WorkbenchPage: React.FC<WorkbenchPageProps> = ({
  zh,
  hosts,
  refreshingHosts,
  search,
  setSearch,
  hostFilter,
  setHostFilter,
  sortMode,
  setSortMode,
  viewMode,
  changeViewMode,
  searchInputRef,
  clientSettings,
  persistClientSettings,
  localMonitors,
  keepLauncherOpen,
  setKeepLauncherOpen,
  refreshHosts,
  openQuickPair,
  onPasteRemotePairUri,
  dispatchCollabPairUri,
  localHost,
  hostActionBusy,
  hostOverview,
  hostPin,
  hostPinBusy,
  onRefreshHostPin,
  onOpenHostQr,
  onToggleLocalHost,
  setPage,
  connectingKeys,
  activeSessions,
  onConnectHost,
  onToggleFavorite,
  onConfigureHost,
  onWakeHost,
  onRemoveHost,
}) => {
  const { t } = usePrismUi();
  const [copiedBannerField, setCopiedBannerField] = useState<"id" | "pin" | null>(null);

  const activeProfile = useMemo(
    () => (clientSettings.profiles ?? []).find((p) => p.id === clientSettings.active_profile_id) ?? null,
    [clientSettings.profiles, clientSettings.active_profile_id],
  );
  const allTags = useMemo(() => collectHostTags(hosts), [hosts]);
  const filteredHosts = useMemo(
    () => filterAddressBook(hosts, hostFilter, search, sortMode),
    [hosts, search, hostFilter, sortMode],
  );
  const hasFilters = Boolean(search.trim()) || hostFilter !== "all";
  const noMatches = hosts.length > 0 && filteredHosts.length === 0;
  const onlineCount = hosts.filter((h) => h.online).length;
  const offlineCount = hosts.length - onlineCount;

  const copyBannerText = (field: "id" | "pin", text: string) => {
    if (!text) return;
    void (async () => {
      if (field === "pin") await daemonSuppressClipboardText(text);
      await navigator.clipboard?.writeText(text);
    })().catch(() => {});
    setCopiedBannerField(field);
    window.setTimeout(() => setCopiedBannerField((cur) => (cur === field ? null : cur)), 1600);
  };

  return (
    <div className="pl-main-pad pl-view-enter">
      <header
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px 16px",
        }}
      >
        <div style={{ display: "grid", gap: "5px" }}>
          <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: "10px" }}>
            <h1 style={{ margin: 0, fontSize: "21px", fontWeight: 700, letterSpacing: "-0.025em" }}>
              {t("hosts.title")}
            </h1>
            <div style={{ display: "inline-flex", alignItems: "center", gap: "6px" }}>
              <span
                className="tabular-nums"
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "5px",
                  padding: "2px 9px",
                  borderRadius: "999px",
                  background: onlineCount > 0 ? "var(--status-lan-soft)" : "var(--bg-elevated)",
                  color: onlineCount > 0 ? "var(--status-lan)" : "var(--text-muted)",
                  fontSize: "11.5px",
                  fontWeight: 600,
                }}
              >
                <span className="pl-status-radar" data-live={onlineCount > 0 ? "true" : "false"} aria-hidden="true" />
                {zh ? `${onlineCount} 台在线` : `${onlineCount} online`}
              </span>
              {offlineCount > 0 && (
                <span
                  className="tabular-nums"
                  style={{
                    padding: "2px 9px",
                    borderRadius: "999px",
                    background: "var(--bg-elevated)",
                    color: "var(--text-muted)",
                    fontSize: "11.5px",
                    fontWeight: 500,
                  }}
                >
                  {zh ? `${offlineCount} 台离线` : `${offlineCount} offline`}
                </span>
              )}
            </div>
          </div>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
          <ProfileDropdown settings={clientSettings} onChange={persistClientSettings} />
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={keepLauncherOpen}
            title={
              zh
                ? "开启后建立串流时保持启动器窗口常驻，方便同时连接多台主机"
                : "Keep launcher open when streaming to launch multiple concurrent sessions"
            }
            onClick={() => setKeepLauncherOpen((v) => !v)}
            style={{ fontSize: "12.5px" }}
          >
            <Layers size={14} aria-hidden="true" />
            <span>{zh ? "多会话常驻" : "Keep Open"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn"
            disabled={refreshingHosts}
            onClick={() => void refreshHosts()}
            aria-label={t("hosts.refresh")}
            title={t("hosts.refresh")}
          >
            <RefreshCw size={14} aria-hidden="true" />
            <span>{t("hosts.refresh")}</span>
          </Button>
          <Button type="button" className="pl-btn pl-btn-primary" onClick={openQuickPair}>
            <Plus size={14} aria-hidden="true" />
            <span>{t("hosts.add_pair")}</span>
          </Button>
        </div>
      </header>

      {/* Unified Workbench Banner: "This Device" Remote-Control Strip */}
      <section
        aria-label={zh ? "本机被控状态" : "This Device Remote Control"}
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "14px 18px",
          padding: "14px 18px",
          borderRadius: "var(--radius-lg)",
          border: localHost.running ? "1px solid rgb(16 185 129 / 0.34)" : "1px solid var(--border-subtle)",
          background: localHost.running
            ? "linear-gradient(135deg, var(--bg-surface) 0%, color-mix(in srgb, var(--status-lan) 7%, var(--bg-surface)) 100%)"
            : "var(--bg-surface)",
          boxShadow: "var(--shadow-card)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "12px", minInlineSize: 0, flex: "1 1 280px" }}>
          <div
            style={{
              inlineSize: "40px",
              blockSize: "40px",
              borderRadius: "var(--radius-md)",
              background: localHost.running ? "var(--status-lan-soft)" : "var(--bg-elevated)",
              border: `1px solid ${localHost.running ? "rgb(16 185 129 / 0.3)" : "var(--border-subtle)"}`,
              display: "grid",
              placeItems: "center",
              color: localHost.running ? "var(--status-lan)" : "var(--text-muted)",
              flexShrink: 0,
            }}
          >
            <ShieldCheck size={19} aria-hidden="true" />
          </div>

          <div style={{ display: "grid", gap: "4px", minInlineSize: 0 }}>
            <div style={{ display: "flex", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
              <span style={{ fontSize: "14px", fontWeight: 700, color: "var(--text-primary)" }}>
                {hostOverview?.host_name ?? (zh ? "本机设备" : "This Device")}
              </span>
              <span
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "5px",
                  padding: "2px 8px",
                  borderRadius: "999px",
                  fontSize: "11px",
                  fontWeight: 600,
                  background: localHost.running ? "var(--status-lan-soft)" : "var(--bg-elevated)",
                  color: localHost.running ? "var(--status-lan)" : "var(--text-muted)",
                }}
              >
                <span className="pl-status-radar" data-live={localHost.running ? "true" : "false"} aria-hidden="true" />
                {localHost.running
                  ? zh
                    ? "允许被控中"
                    : "Accepting Connections"
                  : zh
                    ? "仅主控模式（本机未开放）"
                    : "Controller Only (Host Off)"}
              </span>
              {localHost.running && (hostOverview?.active_sessions.length ?? 0) > 0 && (
                <span
                  className="tabular-nums"
                  style={{
                    padding: "2px 8px",
                    borderRadius: "999px",
                    fontSize: "11px",
                    fontWeight: 600,
                    background: "var(--accent-soft)",
                    color: "var(--accent-text)",
                  }}
                >
                  {zh
                    ? `${hostOverview?.active_sessions.length} 台设备已连入`
                    : `${hostOverview?.active_sessions.length} connected`}
                </span>
              )}
            </div>

            {localHost.running ? (
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  flexWrap: "wrap",
                  gap: "8px 12px",
                  fontSize: "12px",
                  color: "var(--text-secondary)",
                }}
              >
                {hostOverview?.short_fingerprint && (
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost font-mono"
                    onClick={() => copyBannerText("id", hostOverview.short_fingerprint)}
                    title={zh ? "点击复制本机指纹 ID" : "Copy device fingerprint"}
                    style={{
                      padding: "1px 7px",
                      minBlockSize: "22px",
                      fontSize: "11.5px",
                      border: "1px solid var(--border-subtle)",
                      background: "var(--bg-elevated)",
                      color: "var(--text-primary)",
                    }}
                  >
                    <span>ID {hostOverview.short_fingerprint}</span>
                    {copiedBannerField === "id" ? (
                      <Check size={11} style={{ color: "var(--status-lan)" }} aria-hidden="true" />
                    ) : (
                      <Copy size={11} aria-hidden="true" />
                    )}
                  </Button>
                )}
                <span className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                  {hostOverview?.local_addrs?.[0]
                    ? `${hostOverview.local_addrs[0]}:${hostOverview.tcp_port}`
                    : "TCP 48989"}
                  {hostOverview?.web_enabled ? ` · Web :${hostOverview.web_port}` : ""}
                </span>
              </div>
            ) : (
              <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                {zh
                  ? "本机被控默认关闭。开启后可通过远控配对码接入。跨端协同可独立使用。"
                  : "Remote access is off by default. Enable it for PIN pairing. Collaboration works independently."}
              </div>
            )}
          </div>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
          {localHost.running && (
            <>
              {hostPin?.active && hostPin.pin ? (
                <div
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: "6px",
                    padding: "3px 6px 3px 10px",
                    borderRadius: "var(--radius-md)",
                    border: "1px solid var(--border-subtle)",
                    background: "var(--bg-elevated)",
                  }}
                >
                  <KeyRound size={13} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                  <span
                    className="font-mono tabular-nums"
                    style={{ fontSize: "14px", fontWeight: 700, letterSpacing: "0.08em", color: "var(--text-primary)" }}
                  >
                    {`${hostPin.pin.slice(0, 3)} ${hostPin.pin.slice(3)}`}
                  </span>
                  <span className="font-mono tabular-nums" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                    {hostPin.remaining_secs}s
                  </span>
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    aria-label={zh ? "复制 6 位配对码" : "Copy 6-digit PIN"}
                    title={zh ? "复制配对码" : "Copy PIN"}
                    onClick={() => copyBannerText("pin", hostPin.pin ?? "")}
                    style={{ padding: "2px", minInlineSize: "24px", minBlockSize: "24px" }}
                  >
                    {copiedBannerField === "pin" ? (
                      <Check size={12} style={{ color: "var(--status-lan)" }} aria-hidden="true" />
                    ) : (
                      <Copy size={12} aria-hidden="true" />
                    )}
                  </Button>
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    disabled={hostPinBusy}
                    aria-label={zh ? "刷新配对码" : "Refresh PIN"}
                    title={zh ? "刷新配对码" : "Refresh PIN"}
                    onClick={() => void onRefreshHostPin()}
                    style={{ padding: "2px", minInlineSize: "24px", minBlockSize: "24px" }}
                  >
                    <RefreshCw size={12} aria-hidden="true" />
                  </Button>
                </div>
              ) : (
                <Button
                  type="button"
                  className="pl-btn"
                  disabled={hostPinBusy}
                  onClick={() => void onRefreshHostPin()}
                  style={{ fontSize: "12px" }}
                >
                  <KeyRound size={13} aria-hidden="true" />
                  <span>{zh ? "生成 6 位配对码" : "New 6-Digit PIN"}</span>
                </Button>
              )}

              <Button
                type="button"
                className="pl-btn"
                onClick={onOpenHostQr}
                style={{ fontSize: "12px" }}
              >
                <QrCode size={13} aria-hidden="true" />
                <span>{zh ? "二维码" : "QR"}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                onClick={() => setPage("this_device")}
                title={zh ? "进入本机安全与管理（信任设备、无人值守密码、SDDM 自动解锁）" : "Open Host & Security Console"}
                style={{ fontSize: "12px" }}
              >
                <SlidersHorizontal size={13} aria-hidden="true" />
                <span>{zh ? "安全与管理" : "Manage"}</span>
              </Button>
            </>
          )}

          <Button
            type="button"
            role="switch"
            aria-checked={localHost.running}
            disabled={hostActionBusy}
            onClick={(ev) => onToggleLocalHost(ev)}
            className={localHost.running ? "pl-btn pl-btn-primary" : "pl-btn"}
            style={{ fontSize: "12.5px", gap: "8px", paddingInline: "12px" }}
          >
            <span
              aria-hidden="true"
              style={{
                display: "inline-flex",
                alignItems: "center",
                inlineSize: "28px",
                blockSize: "16px",
                borderRadius: "999px",
                padding: "2px",
                background: localHost.running ? "rgb(255 255 255 / 0.28)" : "var(--border-strong)",
                transition: "background 150ms ease",
              }}
            >
              <span
                style={{
                  inlineSize: "12px",
                  blockSize: "12px",
                  borderRadius: "999px",
                  background: "#ffffff",
                  transform: localHost.running ? "translateX(12px)" : "translateX(0)",
                  transition: "transform 150ms ease",
                }}
              />
            </span>
            <span>
              {hostActionBusy
                ? zh
                  ? "切换中…"
                  : "Updating…"
                : localHost.running
                  ? zh
                    ? "允许被控"
                    : "Allow Control"
                  : zh
                    ? "开启被控"
                    : "Enable Host"}
            </span>
          </Button>
        </div>
      </section>

      {/* Search, Filter, Sort & View Toolbar */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "10px",
          padding: "10px 12px",
          borderRadius: "var(--radius-lg)",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-surface)",
          boxShadow: "var(--shadow-card)",
        }}
      >
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "10px", flex: "1 1 360px" }}>
          <div style={{ position: "relative", flex: "1 1 220px", maxInlineSize: "360px" }}>
            <Search
              size={14}
              aria-hidden="true"
              style={{
                position: "absolute",
                insetInlineStart: "11px",
                insetBlockStart: "50%",
                transform: "translateY(-50%)",
                color: "var(--text-muted)",
                pointerEvents: "none",
              }}
            />
            <Input
              ref={searchInputRef}
              aria-label={zh ? "搜索设备" : "Search devices"}
              type="search"
              className="pl-input"
              value={search}
              onChange={(ev) => {
                const v = ev.target.value;
                if (v.trim().startsWith("prismlink://pair?")) {
                  const parsed = parsePairUri(v);
                  if (parsed) {
                    if (dispatchCollabPairUri(parsed)) return;
                    onPasteRemotePairUri(v.trim(), parsed);
                    return;
                  }
                }
                setSearch(v);
              }}
              placeholder={t("hosts.search_placeholder")}
              style={{ paddingInlineStart: "33px", minBlockSize: "32px", fontSize: "12.5px" }}
            />
          </div>

          <div className="pl-segmented" role="group" aria-label={zh ? "主机筛选" : "Filter hosts"}>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={hostFilter === "all"}
              onClick={() => setHostFilter("all")}
            >
              <span>{zh ? `全部 (${hosts.length})` : `All (${hosts.length})`}</span>
            </Button>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={hostFilter === "favorites"}
              onClick={() => setHostFilter("favorites")}
            >
              <Star
                size={12}
                fill={hostFilter === "favorites" ? "var(--status-derp)" : "none"}
                style={{ color: hostFilter === "favorites" ? "var(--status-derp)" : "currentColor" }}
                aria-hidden="true"
              />
              <span>{zh ? "收藏" : "Favorites"}</span>
            </Button>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={hostFilter === "recent"}
              onClick={() => setHostFilter("recent")}
            >
              <span>{zh ? "最近" : "Recent"}</span>
            </Button>
          </div>

          {allTags.length > 0 && (
            <div style={{ display: "flex", flexWrap: "wrap", gap: "5px", alignItems: "center" }}>
              {allTags.map((tg) => {
                const key: HostFilter = `tag:${tg.toLowerCase()}`;
                const active = hostFilter === key;
                return (
                  <Button
                    key={key}
                    type="button"
                    className="pl-btn"
                    aria-pressed={active}
                    style={{ padding: "2px 9px", minBlockSize: "26px", fontSize: "11.5px", borderRadius: "999px" }}
                    onClick={() => setHostFilter(active ? "all" : key)}
                  >
                    #{tg}
                  </Button>
                );
              })}
            </div>
          )}
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: "8px", flexShrink: 0 }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: "5px" }}>
            <ArrowUpDown size={13} style={{ color: "var(--text-muted)" }} aria-hidden="true" />
            <Select
              className="pl-select"
              aria-label={zh ? "排序方式" : "Sort hosts"}
              value={sortMode}
              onChange={(ev) => setSortMode(ev.target.value as HostSortMode)}
              style={{ inlineSize: "auto", minBlockSize: "30px", fontSize: "12px", padding: "3px 26px 3px 9px" }}
            >
              <option value="smart">{zh ? "智能排序" : "Smart"}</option>
              <option value="rtt">{zh ? "最低延迟" : "Lowest RTT"}</option>
              <option value="recent">{zh ? "最近连接" : "Most Recent"}</option>
              <option value="name">{zh ? "名称 A–Z" : "Name A–Z"}</option>
            </Select>
          </label>

          <div className="pl-segmented" role="group" aria-label={zh ? "布局切换" : "View layout"}>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={viewMode === "grid"}
              aria-label={zh ? "网格视图" : "Grid view"}
              title={zh ? "网格视图" : "Grid view"}
              onClick={() => changeViewMode("grid")}
              style={{ padding: "3px 7px" }}
            >
              <LayoutGrid size={14} aria-hidden="true" />
            </Button>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={viewMode === "list"}
              aria-label={zh ? "列表视图" : "List view"}
              title={zh ? "列表视图" : "List view"}
              onClick={() => changeViewMode("list")}
              style={{ padding: "3px 7px" }}
            >
              <List size={14} aria-hidden="true" />
            </Button>
          </div>
        </div>
      </div>

      {filteredHosts.length === 0 ? (
        <div
          style={{
            display: "grid",
            placeItems: "center",
            gap: "12px",
            padding: "64px 24px",
            borderRadius: "var(--radius-xl)",
            border: "1px dashed var(--border-strong)",
            background: "var(--bg-surface)",
            textAlign: "center",
          }}
        >
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              inlineSize: "52px",
              blockSize: "52px",
              borderRadius: "14px",
              background: "var(--accent-soft)",
              color: "var(--accent-text)",
            }}
          >
            <Monitor size={24} aria-hidden="true" />
          </span>
          <div role="status" style={{ display: "grid", gap: "4px" }}>
            <div style={{ fontWeight: 600, fontSize: "15.5px" }}>
              {noMatches ? (zh ? "没有符合条件的设备" : "No devices match your filters") : t("hosts.empty_title")}
            </div>
            <div style={{ fontSize: "13px", color: "var(--text-secondary)", maxInlineSize: "430px" }}>
              {noMatches
                ? zh
                  ? "试试其他关键词，或清除筛选条件以查看全部设备。"
                  : "Try another search or clear the filters to see all devices."
                : t("hosts.empty_desc")}
            </div>
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", justifyContent: "center", marginTop: "4px" }}>
            {hasFilters && (
              <Button
                type="button"
                className="pl-btn"
                onClick={() => {
                  setSearch("");
                  setHostFilter("all");
                  searchInputRef.current?.focus();
                }}
              >
                {zh ? "清除筛选条件" : "Clear Filters"}
              </Button>
            )}
            {!noMatches && (
              <>
                <Button type="button" className="pl-btn" disabled={refreshingHosts} onClick={() => void refreshHosts()}>
                  <RefreshCw size={14} aria-hidden="true" />
                  <span>{zh ? "重新扫描发现" : "Rescan Network"}</span>
                </Button>
                <Button type="button" className="pl-btn pl-btn-primary" onClick={openQuickPair}>
                  <Plus size={14} aria-hidden="true" />
                  <span>{t("hosts.add_pair")}</span>
                </Button>
              </>
            )}
          </div>
        </div>
      ) : (
        <div className={viewMode === "list" ? "pl-host-list" : "pl-host-grid"}>
          {filteredHosts.map((host) => {
            const ov = clientSettings.host_overrides[host.hostId];
            const boundProfile = ov?.profile_id
              ? (clientSettings.profiles ?? []).find((p) => p.id === ov.profile_id) ?? null
              : null;
            const baseVid = boundProfile?.video ?? clientSettings.video;
            const eff = resolveEffectiveVideoTargets(baseVid, ov, localMonitors);
            const hasPerHostVideoOv = Boolean(
              ov?.width || ov?.fps || ov?.fps_mode || ov?.frame_rate_mode || ov?.chroma,
            );
            const cardBadge = boundProfile
              ? boundProfile.name
              : !hasPerHostVideoOv && activeProfile
                ? activeProfile.name
                : formatShortVideoBadge(eff.width, eff.height, eff.fps, eff.chroma, {
                    matchedDisplay: eff.matchedResolution,
                    constantFps: eff.constantFps,
                    zh,
                  });
            const cardHostKey = host.primaryTcpAddr
              ? canonicalHostSessionKey(host.hostIdSynthetic ? null : host.hostId, host.primaryTcpAddr)
              : null;
            const cardConnecting = Boolean(
              cardHostKey &&
                (connectingKeys.includes(cardHostKey) ||
                  activeSessions.some((s) => s.hostKey === cardHostKey && s.state === "connecting")),
            );
            return (
              <HostCard
                key={host.hostId}
                host={host}
                layout={viewMode}
                profileBadgeLabel={cardBadge}
                connecting={cardConnecting}
                hasOverride={hasAnyOverride(ov)}
                autoUnlockEnabled={Boolean(ov?.auto_unlock_on_connect)}
                onConnect={(h, appId) => onConnectHost(h, null, appId)}
                onToggleFavorite={onToggleFavorite}
                onConfigure={onConfigureHost}
                onWake={onWakeHost}
                onRemoveHost={onRemoveHost}
              />
            );
          })}
        </div>
      )}
    </div>
  );
};

export { parseHostAndPort };
