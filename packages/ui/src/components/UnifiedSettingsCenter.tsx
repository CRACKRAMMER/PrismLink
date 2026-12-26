import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Check,
  Clipboard,
  Gamepad2,
  Headphones,
  Monitor,
  Search,
  Settings,
  Shield,
  X,
} from "lucide-react";
import { Button, Input } from "../controls";
import { usePrismUi } from "../i18n";
import type {
  AdminHealthItem,
  AdminOverviewResponse,
  AppUpdateCheckResult,
  ClientSettings,
  ClipboardHotkeyStatus,
  HostAdminAdapter,
  LocalAudioDevicesDto,
  LocalCameraDto,
  LocalMonitorDto,
  MacosAccessibilityDto,
  UnifiedSettingsCategory,
} from "../types";
import { useToast } from "./ToastViewport";
import { CARD_INDEX } from "./settings/settingsSearchIndex";
import { useHostSettingsForm } from "./settings/useHostSettingsForm";
import { AudioSection } from "./settings/sections/AudioSection";
import { CollabSection } from "./settings/sections/CollabSection";
import { DisplaySection } from "./settings/sections/DisplaySection";
import { GeneralSection } from "./settings/sections/GeneralSection";
import { InputSection } from "./settings/sections/InputSection";
import { NetworkSection } from "./settings/sections/NetworkSection";

export interface UnifiedSettingsCenterProps {
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  audioDevices: LocalAudioDevicesDto;
  cameras: LocalCameraDto[];
  localMonitors?: LocalMonitorDto[];
  onRefreshLocalMonitors?: () => void;
  macosAccessibility?: MacosAccessibilityDto | null;
  onCheckMacosAccessibility?: () => void;
  onRequestMacosAccessibility?: () => void;
  onResetMacosAccessibility?: () => void;
  initialCategory?: UnifiedSettingsCategory;
  localHostRunning: boolean;
  localHostBusy?: boolean;
  onEnableLocalHost?: () => void;
  onRestartLocalHost?: () => Promise<void> | void;
  hostAutostart?: boolean;
  hostAutostartBusy?: boolean;
  onToggleHostAutostart?: () => void;
  adminAdapter: HostAdminAdapter;
  onNavigateToTrustedDevices?: () => void;
  onOpenCollaboration?: () => void;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
  onExportClientJson?: () => Promise<string>;
  onImportClientJson?: (raw: string) => Promise<void>;
  onResetClientDefault?: () => Promise<void>;
  appVersion?: string;
  clipboardHotkey?: string;
  clipboardHotkeyStatus?: ClipboardHotkeyStatus | null;
  onSaveClipboardHotkey?: (hotkey: string) => Promise<void> | void;
  onOpenClipboardPopup?: () => void;
  onUpdatesReady?: () => void;
  onCheckAppUpdate?: (includePrerelease: boolean) => Promise<AppUpdateCheckResult>;
  onOpenExternalUrl?: (url: string) => Promise<void> | void;
}

export const UnifiedSettingsCenter: React.FC<UnifiedSettingsCenterProps> = ({
  settings,
  onChange,
  audioDevices,
  cameras,
  localMonitors = [],
  onRefreshLocalMonitors,
  macosAccessibility = null,
  onCheckMacosAccessibility,
  onRequestMacosAccessibility,
  onResetMacosAccessibility,
  initialCategory = "general",
  localHostRunning,
  localHostBusy = false,
  onEnableLocalHost,
  onRestartLocalHost,
  hostAutostart = false,
  hostAutostartBusy = false,
  onToggleHostAutostart,
  adminAdapter,
  onNavigateToTrustedDevices,
  onOpenCollaboration,
  onAdminPortRebound,
  onExportClientJson,
  onImportClientJson,
  onResetClientDefault,
  appVersion,
  clipboardHotkey,
  clipboardHotkeyStatus = null,
  onSaveClipboardHotkey,
  onOpenClipboardPopup,
  onUpdatesReady,
  onCheckAppUpdate,
  onOpenExternalUrl,
}) => {
  const { locale, localeMode, themeMode, setThemeMode, setLocaleMode } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";

  const [category, setCategory] = useState<UnifiedSettingsCategory>(initialCategory);
  const [searchQuery, setSearchQuery] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [hostOverview, setHostOverview] = useState<AdminOverviewResponse | null>(null);
  const [hostHealth, setHostHealth] = useState<AdminHealthItem[]>([]);

  const searchRef = useRef<HTMLInputElement | null>(null);
  const updatesRef = useRef<HTMLElement>(null);
  const requestedTop = useRef<number | null>(null);

  useEffect(() => {
    setCategory(initialCategory);
  }, [initialCategory]);

  useEffect(() => {
    if (!toast.hasProvider || !errorMsg) return;
    toast.pushToast({
      id: "unified-settings-error",
      tone: "error",
      title: zh ? "设置操作失败" : "Settings Error",
      message: errorMsg,
    });
    setErrorMsg(null);
  }, [errorMsg, toast, zh]);

  const flash = useCallback(
    (msg: string) => {
      if (toast.hasProvider) {
        toast.pushToast({
          id: "unified-settings-status",
          tone: "success",
          message: msg,
        });
        return;
      }
      setStatusMsg(msg);
      window.setTimeout(() => setStatusMsg(null), 2600);
    },
    [toast],
  );

  const revealUpdateResult = useCallback(() => {
    const card = updatesRef.current;
    const top = requestedTop.current;
    requestedTop.current = null;
    // A slow response must not pull the user back after they scroll or move focus.
    if (!card || top === null || document.activeElement !== card) return;
    const rect = card.getBoundingClientRect();
    if (Math.abs(rect.top - top) > 1 || rect.bottom <= window.innerHeight) return;
    card.scrollIntoView({ block: rect.height > window.innerHeight ? "start" : "nearest" });
  }, []);

  useEffect(() => {
    if (!onUpdatesReady) return;
    if (category !== "general" || searchQuery) {
      setCategory("general");
      setSearchQuery("");
      return;
    }
    if (!updatesRef.current) return;
    updatesRef.current.focus({ preventScroll: true });
    const card = updatesRef.current;
    card.scrollIntoView({ block: card.offsetHeight > window.innerHeight ? "start" : "center" });
    requestedTop.current = card.getBoundingClientRect().top;
    onUpdatesReady();
  }, [category, searchQuery, onUpdatesReady]);

  const hostForm = useHostSettingsForm({
    adapter: adminAdapter,
    overview: hostOverview,
    setOverview: setHostOverview,
    enabled: localHostRunning,
    onSuccess: flash,
    onError: setErrorMsg,
    onAfterPatch: () => setErrorMsg(null),
    onAdminPortRebound,
  });

  const { hydrateDrafts } = hostForm;
  const loadHostOverview = useCallback(async () => {
    if (!localHostRunning) {
      setHostOverview(null);
      setHostHealth([]);
      return;
    }
    try {
      const [ov, hlth] = await Promise.all([
        adminAdapter.getOverview(),
        adminAdapter.getHealth().catch(() => []),
      ]);
      setHostOverview(ov);
      setHostHealth(hlth);
      hydrateDrafts(ov);
      setErrorMsg(null);
    } catch {
      // transient daemon startup window
    }
  }, [adminAdapter, hydrateDrafts, localHostRunning]);

  useEffect(() => {
    void loadHostOverview();
  }, [loadHostOverview]);

  // Client partial updaters
  const patchVideo = (p: Partial<ClientSettings["video"]>) =>
    onChange({ ...settings, video: { ...settings.video, ...p, preset: "custom" } });
  const patchAudio = (p: Partial<ClientSettings["audio"]>) =>
    onChange({ ...settings, audio: { ...settings.audio, ...p } });
  const patchCamera = (p: Partial<ClientSettings["camera"]>) =>
    onChange({ ...settings, camera: { ...settings.camera, ...p } });
  const patchInput = (p: Partial<ClientSettings["input"]>) =>
    onChange({ ...settings, input: { ...settings.input, ...p } });
  const patchClipboard = (p: Partial<ClientSettings["clipboard"]>) =>
    onChange({ ...settings, clipboard: { ...settings.clipboard, ...p } });
  const patchFile = (p: Partial<ClientSettings["file_transfer"]>) =>
    onChange({ ...settings, file_transfer: { ...settings.file_transfer, ...p } });
  const patchSession = (p: Partial<ClientSettings["session"]>) =>
    onChange({ ...settings, session: { ...settings.session, ...p } });
  const patchUi = (p: Partial<ClientSettings["ui"]>) =>
    onChange({ ...settings, ui: { ...settings.ui, ...p } });
  const patchNotifications = (p: Partial<NonNullable<ClientSettings["notifications"]>>) =>
    onChange({
      ...settings,
      notifications: {
        enabled: true,
        notify_chat: true,
        notify_file_transfer: true,
        notify_disconnect: true,
        toast_position: "top_right",
        toast_duration_secs: 5,
        ...(settings.notifications ?? {}),
        ...p,
      },
    });

  // Search filtering across all 6 categories
  const normQuery = searchQuery.trim().toLowerCase();
  const isSearching = normQuery.length > 0;

  const matchedCards = useMemo(() => {
    if (!isSearching) return null;
    const tokens = normQuery.split(/\s+/).filter(Boolean);
    const set = new Set<string>();
    for (const c of CARD_INDEX) {
      const hay = c.keywords.toLowerCase();
      if (tokens.every((tok) => hay.includes(tok))) {
        set.add(c.id);
      }
    }
    return set;
  }, [isSearching, normQuery]);

  const showCard = (id: string, cat: UnifiedSettingsCategory): boolean =>
    isSearching ? Boolean(matchedCards?.has(id)) : category === cat;

  const countByCategory = useMemo(() => {
    if (!matchedCards) return null;
    const counts: Record<UnifiedSettingsCategory, number> = {
      general: 0,
      display: 0,
      audio: 0,
      input: 0,
      collab: 0,
      network: 0,
    };
    for (const c of CARD_INDEX) {
      if (matchedCards.has(c.id)) counts[c.category] += 1;
    }
    return counts;
  }, [matchedCards]);

  const totalMatches = matchedCards ? matchedCards.size : 0;

  const navItems: Array<{
    id: UnifiedSettingsCategory;
    label: string;
    Icon: React.FC<{ size?: number }>;
  }> = [
    { id: "general", label: zh ? "常规与通知" : "General & Alerts", Icon: Settings },
    { id: "display", label: zh ? "画面与编码" : "Display & Video", Icon: Monitor },
    { id: "audio", label: zh ? "音频与摄像头" : "Audio & Camera", Icon: Headphones },
    { id: "input", label: zh ? "操控与快捷键" : "Input & Hotkeys", Icon: Gamepad2 },
    { id: "collab", label: zh ? "协作与传输" : "Clipboard & Files", Icon: Clipboard },
    { id: "network", label: zh ? "网络、安全与进阶" : "Network & Security", Icon: Shield },
  ];

  return (
    <div style={{ display: "grid", gap: "16px", maxInlineSize: "1080px", inlineSize: "100%", marginInline: "auto" }}>
      <header
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
        }}
      >
        <div>
          <h1 style={{ margin: 0, fontSize: "21px", fontWeight: 700, letterSpacing: "-0.025em" }}>
            {zh ? "设置中心" : "Settings"}
          </h1>
          <p style={{ margin: "3px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {zh
              ? "统一管理主控观看体验与本机被控参数（各区块已标注即时生效 / 下次连接生效 / 需点击保存）。"
              : "Unified configuration for controller preferences and local host settings (apply timing is shown per section)."}
          </p>
        </div>
        {!toast.hasProvider && statusMsg && (
          <span
            role="status"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: "4px 11px",
              borderRadius: "999px",
              background: "var(--status-lan-soft)",
              color: "var(--status-lan)",
              fontSize: "12px",
              fontWeight: 600,
            }}
          >
            <Check size={13} aria-hidden="true" />
            <span>{statusMsg}</span>
          </span>
        )}
      </header>

      {!toast.hasProvider && errorMsg && (
        <div
          role="alert"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "10px",
            padding: "10px 14px",
            borderRadius: "var(--radius-md)",
            border: "1px solid var(--status-danger)",
            background: "var(--status-danger-soft)",
            color: "var(--status-danger)",
            fontSize: "12.5px",
          }}
        >
          <span>{errorMsg}</span>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={() => setErrorMsg(null)}
            style={{ color: "var(--status-danger)", padding: "2px 8px", minBlockSize: "24px" }}
          >
            <X size={13} aria-hidden="true" />
          </Button>
        </div>
      )}

      <div className="pl-settings-shell">
        <aside className="pl-settings-rail">
          <div className="pl-search-box">
            <Search size={14} className="pl-search-icon" aria-hidden="true" />
            <Input
              ref={searchRef}
              type="search"
              className="pl-input"
              value={searchQuery}
              onChange={(ev) => setSearchQuery(ev.target.value)}
              placeholder={zh ? "搜索设置项…" : "Search settings…"}
              aria-label={zh ? "搜索设置项" : "Search settings"}
            />
            {isSearching && (
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={zh ? "清空搜索" : "Clear search"}
                onClick={() => setSearchQuery("")}
                style={{
                  position: "absolute",
                  insetInlineEnd: "4px",
                  padding: "2px",
                  minInlineSize: "24px",
                  minBlockSize: "24px",
                }}
              >
                <X size={13} aria-hidden="true" />
              </Button>
            )}
          </div>

          <nav aria-label={zh ? "设置分类" : "Settings categories"} className="pl-settings-nav">
            {navItems.map(({ id, label, Icon }) => {
              const active = !isSearching && category === id;
              const matchCount = countByCategory ? countByCategory[id] : null;
              return (
                <Button
                  key={id}
                  type="button"
                  className="pl-settings-nav-btn"
                  aria-current={active ? "true" : undefined}
                  onClick={() => {
                    setSearchQuery("");
                    setCategory(id);
                  }}
                >
                  <span style={{ display: "inline-flex", alignItems: "center", gap: "9px", minInlineSize: 0 }}>
                    <Icon size={15} />
                    <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {label}
                    </span>
                  </span>
                  {matchCount !== null && matchCount > 0 && (
                    <span
                      className="font-mono"
                      style={{
                        padding: "1px 6px",
                        borderRadius: "999px",
                        fontSize: "10.5px",
                        fontWeight: 600,
                        background: "var(--accent-soft)",
                        color: "var(--accent-text)",
                      }}
                    >
                      {matchCount}
                    </span>
                  )}
                </Button>
              );
            })}
          </nav>
        </aside>

        <div className="pl-settings-content">
          {isSearching && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "10px",
                fontSize: "12.5px",
                color: "var(--text-secondary)",
                paddingInline: "2px",
              }}
            >
              <span>
                {totalMatches > 0
                  ? zh
                    ? `找到 ${totalMatches} 个匹配设置区块（已自动展开相关高级项）`
                    : `Found ${totalMatches} matching settings sections`
                  : zh
                    ? `没有找到与 “${searchQuery.trim()}” 相关的设置项`
                    : `No settings match “${searchQuery.trim()}”`}
              </span>
              <Button type="button" className="pl-btn pl-btn-ghost" onClick={() => setSearchQuery("")}>
                {zh ? "清除搜索" : "Clear"}
              </Button>
            </div>
          )}

          <GeneralSection
            zh={zh}
            themeMode={themeMode}
            localeMode={localeMode}
            setThemeMode={setThemeMode}
            setLocaleMode={setLocaleMode}
            settings={settings}
            onChange={onChange}
            patchUi={patchUi}
            patchSession={patchSession}
            patchNotifications={patchNotifications}
            showCard={showCard}
            localHostRunning={localHostRunning}
            hostOverview={hostOverview}
            setHostOverview={setHostOverview}
            hostForm={hostForm}
            adminAdapter={adminAdapter}
            hostAutostart={hostAutostart}
            hostAutostartBusy={hostAutostartBusy}
            onToggleHostAutostart={onToggleHostAutostart}
            onExportClientJson={onExportClientJson}
            onImportClientJson={onImportClientJson}
            onResetClientDefault={onResetClientDefault}
            appVersion={appVersion}
            onCheckAppUpdate={onCheckAppUpdate}
            onOpenExternalUrl={onOpenExternalUrl}
            updatesRef={updatesRef}
            revealUpdateResult={revealUpdateResult}
            resetSignal={`${category}:${searchQuery}`}
            flash={flash}
            onError={setErrorMsg}
          />

          <DisplaySection
            zh={zh}
            isSearching={isSearching}
            settings={settings}
            onChange={onChange}
            patchVideo={patchVideo}
            localMonitors={localMonitors}
            onRefreshLocalMonitors={onRefreshLocalMonitors}
            showCard={showCard}
            localHostRunning={localHostRunning}
            localHostBusy={localHostBusy}
            onEnableLocalHost={onEnableLocalHost}
            onRestartLocalHost={onRestartLocalHost}
            hostOverview={hostOverview}
            hostForm={hostForm}
          />

          <AudioSection
            zh={zh}
            settings={settings}
            audioDevices={audioDevices}
            cameras={cameras}
            patchAudio={patchAudio}
            patchCamera={patchCamera}
            showCard={showCard}
            localHostRunning={localHostRunning}
            localHostBusy={localHostBusy}
            onEnableLocalHost={onEnableLocalHost}
            hostOverview={hostOverview}
            hostForm={hostForm}
          />

          <InputSection
            zh={zh}
            isSearching={isSearching}
            settings={settings}
            onChange={onChange}
            patchInput={patchInput}
            macosAccessibility={macosAccessibility}
            onCheckMacosAccessibility={onCheckMacosAccessibility}
            onRequestMacosAccessibility={onRequestMacosAccessibility}
            onResetMacosAccessibility={onResetMacosAccessibility}
            showCard={showCard}
            localHostRunning={localHostRunning}
            localHostBusy={localHostBusy}
            onEnableLocalHost={onEnableLocalHost}
            hostOverview={hostOverview}
            hostForm={hostForm}
          />

          <CollabSection
            zh={zh}
            settings={settings}
            patchClipboard={patchClipboard}
            patchFile={patchFile}
            showCard={showCard}
            localHostRunning={localHostRunning}
            hostOverview={hostOverview}
            hostForm={hostForm}
            clipboardHotkey={clipboardHotkey}
            clipboardHotkeyStatus={clipboardHotkeyStatus}
            onSaveClipboardHotkey={onSaveClipboardHotkey}
            onOpenClipboardPopup={onOpenClipboardPopup}
            onOpenCollaboration={onOpenCollaboration}
            flash={flash}
            onError={setErrorMsg}
          />

          <NetworkSection
            zh={zh}
            isSearching={isSearching}
            settings={settings}
            patchUi={patchUi}
            patchSession={patchSession}
            showCard={showCard}
            localHostRunning={localHostRunning}
            localHostBusy={localHostBusy}
            onEnableLocalHost={onEnableLocalHost}
            onRestartLocalHost={onRestartLocalHost}
            onNavigateToTrustedDevices={onNavigateToTrustedDevices}
            hostOverview={hostOverview}
            setHostOverview={setHostOverview}
            hostHealth={hostHealth}
            hostForm={hostForm}
            adminAdapter={adminAdapter}
            flash={flash}
            onError={setErrorMsg}
          />
        </div>
      </div>
    </div>
  );
};
