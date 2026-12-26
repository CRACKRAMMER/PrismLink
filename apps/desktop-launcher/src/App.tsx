import React, { Suspense, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Layers, Monitor, Server, Settings } from "lucide-react";
import {
  APP_UPDATE_BADGE_EVENT,
  TRIGGER_UPDATE_CHECK_EVENT,
  defaultClientSettings,
  hasUrlLocaleOverride,
  hasUrlThemeOverride,
  loadCachedUpdateResult,
  saveCachedUpdateResult,
  shouldRunAutoUpdateCheck,
  translateErrorToGuide,
  usePrismUi,
  useToast,
  type AdminTab,
  type ClientSettings,
  type ClipboardHotkeyStatus,
  type HumanErrorGuide,
  type LocalAudioDevicesDto,
  type LocalCameraDto,
  type LocalMonitorDto,
  type LocaleMode,
  type MacosAccessibilityDto,
  type ParsedPairUri,
  type ThemeMode,
  type UnifiedHostCardDto,
  type UnifiedSettingsCategory,
} from "@prismlink/ui";
import type { HostFilter, HostSortMode } from "./addressBook";
import { createSettingsQueue } from "./settingsQueue";
import {
  LAUNCHER_VERSION,
  checkAppUpdate,
  checkMacosAccessibility,
  createLocalHostAdminAdapter,
  daemonGetConfig,
  daemonPatchConfig,
  daemonSetLocalDeviceName,
  exportClientSettings,
  getAppVersion,
  getClientSettings,
  getClipboardHotkeyStatus,
  importClientSettings,
  listDiscoveredHosts,
  listLocalAudioDevices,
  listLocalCameras,
  listLocalMonitors,
  listenDaemonEvents,
  listenTrayActions,
  openExternalUrl,
  removeKnownHost,
  requestMacosAccessibility,
  resetClientSettings,
  resetMacosAccessibility,
  saveClientSettings,
  setTrayLocale,
  toggleClipboardPopup,
  updateKnownHost,
  wakeHostByMac,
  type DaemonConfigDto,
} from "./tauriBridge";
import { useCollaborationDaemon } from "./hooks/useCollaborationDaemon";
import { useLocalHost } from "./hooks/useLocalHost";
import { useSessionLifecycle } from "./hooks/useSessionLifecycle";
import { AppSidebar, type NavItemDef } from "./layout/AppSidebar";
import { GlobalSessionBar } from "./layout/GlobalSessionBar";
import { MobileBottomNav } from "./layout/MobileBottomNav";
import { PinChallengeModal } from "./modals/PinChallengeModal";
import { QuickPairModal } from "./modals/QuickPairModal";
import { WorkbenchPage } from "./pages/WorkbenchPage";
import {
  parseHostAndPort,
  readLocalPref,
  resolveInitialNav,
  type HostViewMode,
  type NavPage,
} from "./utils/nav";

const LazyThisDevicePage = React.lazy(() => import("./pages/ThisDevicePage"));
const LazySettingsPage = React.lazy(() => import("./pages/SettingsPage"));
const LazyCollaborationPanel = React.lazy(() => import("./components/DesktopCollaborationPanel"));
const LazyHostQrModal = React.lazy(() =>
  import("./modals/HostQrModal").then((m) => ({ default: m.HostQrModal })),
);
const LazyHostOverrideDrawer = React.lazy(() =>
  import("@prismlink/ui").then((m) => ({ default: m.HostOverrideDrawer })),
);

export const App: React.FC = () => {
  const { locale, localeMode, resolvedTheme, themeMode, setThemeMode, setLocaleMode, t } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";

  const initialNav = useMemo(resolveInitialNav, []);
  const [page, setPage] = useState<NavPage>(initialNav.page);
  const [settingsCategory, setSettingsCategory] = useState<UnifiedSettingsCategory>(initialNav.settingsCategory);
  const [updateRequest, setUpdateRequest] = useState<"show" | "check" | null>(null);
  const [adminInitialTab] = useState<AdminTab | undefined>(initialNav.adminTab);
  const [collabFocusDeviceId, setCollabFocusDeviceId] = useState<string | null>(null);
  const [pendingCollabUri, setPendingCollabUri] = useState<ParsedPairUri | null>(null);
  const [clipboardHotkeyStatus, setClipboardHotkeyStatus] = useState<ClipboardHotkeyStatus | null>(null);

  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(
    () => readLocalPref("prismlink-sidebar-collapsed", "0") === "1",
  );
  const [viewMode, setViewMode] = useState<HostViewMode>(() =>
    readLocalPref("prismlink-hosts-view", "grid") === "list" ? "list" : "grid",
  );
  const [sortMode, setSortMode] = useState<HostSortMode>("smart");
  const [dismissedConfigWarn, setDismissedConfigWarn] = useState(false);

  const [hosts, setHosts] = useState<UnifiedHostCardDto[]>([]);
  const [refreshingHosts, setRefreshingHosts] = useState(false);
  const [search, setSearch] = useState("");
  const [hostFilter, setHostFilter] = useState<HostFilter>("all");
  const [clientSettings, setClientSettings] = useState<ClientSettings>(defaultClientSettings);
  const [audioDevices, setAudioDevices] = useState<LocalAudioDevicesDto>({ outputs: [], inputs: [] });
  const [cameras, setCameras] = useState<LocalCameraDto[]>([]);
  const [localMonitors, setLocalMonitors] = useState<LocalMonitorDto[]>([]);
  const [appVersion, setAppVersion] = useState(LAUNCHER_VERSION);
  const [macosAccessibility, setMacosAccessibility] = useState<MacosAccessibilityDto | null>(null);
  const [editingHost, setEditingHost] = useState<UnifiedHostCardDto | null>(null);
  const [daemonConfig, setDaemonConfig] = useState<DaemonConfigDto | null>(null);
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);

  const [quickPairOpen, setQuickPairOpen] = useState(false);
  const [hostQrOpen, setHostQrOpen] = useState(false);
  const [quickInput, setQuickInput] = useState("");
  const [quickUdpPort, setQuickUdpPort] = useState("48990");
  const [quickPin, setQuickPin] = useState("");
  const [quickPassword, setQuickPassword] = useState("");
  const [quickParsed, setQuickParsed] = useState<ParsedPairUri | null>(null);

  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const focusSearchOnOpen = useRef(false);
  const mainScrollRef = useRef<HTMLElement | null>(null);
  const pageRef = useRef<NavPage>(page);
  const lastHostsJsonRef = useRef("");
  const refreshSeqRef = useRef(0);
  const autoDiscoverLanRef = useRef(clientSettings.ui.auto_discover_lan);
  autoDiscoverLanRef.current = clientSettings.ui.auto_discover_lan;
  const showSelfInHostListRef = useRef(clientSettings.ui.show_self_in_host_list ?? false);
  showSelfInHostListRef.current = clientSettings.ui.show_self_in_host_list ?? false;

  const [updateAvailableVer, setUpdateAvailableVer] = useState<string | null>(() => {
    const cached = loadCachedUpdateResult(appVersion);
    return cached?.has_update ? cached.latest_version ?? null : null;
  });

  const adminAdapter = useMemo(() => {
    const base = createLocalHostAdminAdapter();
    return {
      ...base,
      updateSettings: async (patch: Parameters<typeof base.updateSettings>[0]) => {
        const res = await base.updateSettings(patch);
        if (typeof patch.host_name === "string" && patch.host_name.trim()) {
          void daemonSetLocalDeviceName(patch.host_name.trim()).catch(() => {});
        }
        return res;
      },
    };
  }, []);

  const [settingsQueue] = useState(() => createSettingsQueue(saveClientSettings));
  const [failedSave, setFailedSave] = useState<{ settings: ClientSettings } | null>(null);
  const persistClientSettings = useCallback(
    (next: ClientSettings) => {
      setClientSettings(next);
      setDismissedConfigWarn(false);
      setFailedSave(null);
      void settingsQueue.save(next).catch(() => setFailedSave({ settings: next }));
    },
    [settingsQueue],
  );

  useEffect(() => {
    if (!failedSave || failedSave.settings !== clientSettings) return;
    const id = toast.pushToast({
      id: "launcher-settings-save-error",
      tone: "error",
      title: zh ? "主控配置保存失败" : "Could not save controller settings",
      message: zh ? "更改仍保留在当前窗口中，关闭前请重试保存。" : "Your changes are still in this window. Retry before closing it.",
      sticky: true,
      action: { label: zh ? "重试保存" : "Retry save", onClick: () => persistClientSettings(clientSettings) },
    });
    return () => toast.dismissToast(id);
  }, [clientSettings, failedSave, persistClientSettings, toast, zh]);

  const applyClientSettings = useCallback(
    (loaded: ClientSettings) => {
      setClientSettings(loaded);
      setFailedSave(null);
      setDismissedConfigWarn(false);
      const { theme, locale: uiLocale } = loaded.ui;
      if (!hasUrlThemeOverride() && (theme === "system" || theme === "dark" || theme === "light")) {
        setThemeMode(theme);
      }
      if (!hasUrlLocaleOverride() && (uiLocale === "system" || uiLocale === "zh-CN" || uiLocale === "en")) {
        setLocaleMode(uiLocale);
      }
    },
    [setThemeMode, setLocaleMode],
  );

  const refreshHosts = useCallback(
    async (overrideMdns?: boolean, overrideIncludeSelf?: boolean) => {
      const seq = ++refreshSeqRef.current;
      setRefreshingHosts(true);
      try {
        const enableMdns = overrideMdns ?? autoDiscoverLanRef.current;
        const includeSelf = overrideIncludeSelf ?? showSelfInHostListRef.current;
        const items = await listDiscoveredHosts(enableMdns, includeSelf);
        if (seq !== refreshSeqRef.current) return;
        const sig = JSON.stringify(items);
        if (sig !== lastHostsJsonRef.current) {
          lastHostsJsonRef.current = sig;
          setHosts(items);
        }
      } catch (err) {
        if (seq === refreshSeqRef.current) {
          setErrorGuide(translateErrorToGuide(String(err), locale));
        }
      } finally {
        if (seq === refreshSeqRef.current) setRefreshingHosts(false);
      }
    },
    [locale],
  );

  const localHostCtl = useLocalHost({
    locale,
    adminAdapter,
    clientSettings,
    persistClientSettings,
    setPage,
    setHostQrOpen,
    setErrorGuide,
  });

  const dispatchCollabPairUri = useCallback((parsed: ParsedPairUri): boolean => {
    if (parsed.scope !== "collab") return false;
    setPendingCollabUri(parsed);
    setQuickPairOpen(false);
    setSearch("");
    setPage("collaboration");
    return true;
  }, []);

  const sessionsCtl = useSessionLifecycle({
    locale,
    resolvedTheme,
    clientSettings,
    hosts,
    refreshHosts,
    setPage,
    setErrorGuide,
    setQuickPairOpen,
    dispatchCollabPairUri,
  });

  const visitCollaboration = useCallback(() => setPage("collaboration"), []);
  const collabDaemon = useCollaborationDaemon({
    zh,
    visible: page === "collaboration",
    onVisitCollaboration: visitCollaboration,
  });

  React.useLayoutEffect(() => {
    mainScrollRef.current?.scrollTo({ top: 0 });
  }, [page]);

  useEffect(() => {
    pageRef.current = page;
    if (page === "hosts" && focusSearchOnOpen.current) {
      focusSearchOnOpen.current = false;
      searchInputRef.current?.focus();
    }
    if (page === "settings") {
      void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
    } else if (page === "hosts") {
      void refreshHosts();
    }
  }, [page, refreshHosts]);

  useEffect(() => {
    void refreshHosts(undefined, clientSettings.ui.show_self_in_host_list ?? false);
  }, [clientSettings.ui.auto_discover_lan, clientSettings.ui.show_self_in_host_list, refreshHosts]);

  useEffect(() => {
    void daemonGetConfig().then(setDaemonConfig).catch(() => {});
    void getClipboardHotkeyStatus().then(setClipboardHotkeyStatus).catch(() => {});
    let active = true;
    let unlistenDaemonFn: (() => void) | null = null;
    void listenDaemonEvents((ev) => {
      if (active && ev.event === "config_reloaded") {
        void daemonGetConfig()
          .then((cfg) => {
            if (active) setDaemonConfig(cfg);
          })
          .catch(() => {});
      }
    }).then((fn) => {
      if (!active) fn();
      else unlistenDaemonFn = fn;
    });
    void settingsQueue
      .load(getClientSettings)
      .then((loaded) => {
        if (active && loaded) applyClientSettings(loaded);
      })
      .catch(() => {
        if (!active) return;
        toast.pushToast({
          id: "launcher-settings-load-error",
          tone: "warn",
          title:
            document.documentElement.lang === "zh-CN"
              ? "无法加载主控配置，当前使用默认设置"
              : "Could not load controller settings. Using defaults.",
        });
      });
    return () => {
      active = false;
      unlistenDaemonFn?.();
    };
  }, [applyClientSettings, settingsQueue, toast]);

  useEffect(() => {
    void listLocalAudioDevices().then(setAudioDevices).catch(() => {});
    void listLocalCameras().then(setCameras).catch(() => {});
    void listLocalMonitors().then(setLocalMonitors).catch(() => {});
    void getAppVersion()
      .then((ver) => {
        setAppVersion(ver);
        const cached = loadCachedUpdateResult(ver);
        setUpdateAvailableVer(cached?.has_update ? cached.latest_version ?? null : null);
      })
      .catch(() => {});
    if (shouldRunAutoUpdateCheck()) {
      void checkAppUpdate(false, "desktop")
        .then((res) => {
          if (res.status !== "error") saveCachedUpdateResult(res);
          setUpdateAvailableVer(res.has_update ? res.latest_version ?? null : null);
        })
        .catch(() => {});
    }
    const onUpdateBadge = (ev: Event) => {
      const detail = (ev as CustomEvent<{ hasUpdate?: boolean; latestVersion?: string }>).detail;
      setUpdateAvailableVer(detail?.hasUpdate ? detail.latestVersion ?? "" : null);
    };
    window.addEventListener(APP_UPDATE_BADGE_EVENT, onUpdateBadge);
    void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
    const onWinFocus = () => {
      void listLocalMonitors().then(setLocalMonitors).catch(() => {});
      void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
      if (pageRef.current === "hosts") void refreshHosts();
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
        if (pageRef.current === "hosts") void refreshHosts();
      }
    };
    window.addEventListener("focus", onWinFocus);
    document.addEventListener("visibilitychange", onVisibilityChange);
    const hostsTimer = window.setInterval(() => {
      if (document.visibilityState === "visible" && pageRef.current === "hosts") {
        void refreshHosts();
      }
    }, 20000);
    return () => {
      window.removeEventListener(APP_UPDATE_BADGE_EVENT, onUpdateBadge);
      window.removeEventListener("focus", onWinFocus);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.clearInterval(hostsTimer);
    };
  }, [refreshHosts]);

  const openSearch = useCallback(() => {
    if (searchInputRef.current) {
      searchInputRef.current.focus();
      return;
    }
    focusSearchOnOpen.current = true;
    setPage("hosts");
  }, []);

  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if (ev.defaultPrevented || ev.isComposing || ev.keyCode === 229) return;
      if (ev.ctrlKey === ev.metaKey || ev.altKey || ev.shiftKey || ev.key.toLowerCase() !== "k") return;
      if (document.querySelector('dialog[open], [role="dialog"]:not(dialog), [role="menu"]')) return;
      ev.preventDefault();
      openSearch();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [openSearch]);

  useEffect(() => {
    if (!import.meta.env.DEV) return;
    const h = window.location.hash;
    if (h === "#modal=pin") {
      sessionsCtl.setPinChallenge({ hostName: "Linux-Desktop", fingerprint: "7A4B-9C12", error: null });
    } else if (h === "#modal=error") {
      setErrorGuide(translateErrorToGuide("tailscale derp relay active", locale));
    } else if (h === "#drawer=override" && hosts.length > 0 && !editingHost) {
      setEditingHost(hosts[0]);
    }
  }, [locale, hosts, editingHost, sessionsCtl]);

  useEffect(() => {
    void setTrayLocale(locale).catch((error) => console.warn("Tray language update failed", error));
  }, [locale]);

  useEffect(() => {
    let cancelled = false;
    let cleanup = () => {};
    void listenTrayActions((action) => {
      if (cancelled) return;
      if (action === "toggle_host") {
        void localHostCtl.toggleLocalHostCore();
      } else if (action === "pin_qr") {
        setPage("hosts");
        void (async () => {
          if (!localHostCtl.localHost.running && !(await localHostCtl.toggleLocalHostCore(true))) return;
          await localHostCtl.handleRefreshHostPin();
          setHostQrOpen(true);
        })();
      }
    }).then((unlisten) => {
      if (cancelled) unlisten();
      else cleanup = unlisten;
    });
    return () => {
      cancelled = true;
      cleanup();
    };
  }, [localHostCtl]);

  const openQuickPair = useCallback(() => {
    setQuickInput("");
    setQuickUdpPort("48990");
    setQuickPin("");
    setQuickPassword("");
    setQuickParsed(null);
    setQuickPairOpen(true);
  }, []);

  const handleWakeHost = useCallback(
    (h: UnifiedHostCardDto) => {
      if (!h.wolMac) return;
      void wakeHostByMac(h.wolMac)
        .then(() => {
          toast.pushToast({
            id: `wol-ok-${h.hostId}`,
            tone: "success",
            title: zh ? "已发送局域网唤醒包 (WoL)" : "Wake-on-LAN packet sent",
            message: `${h.customAlias?.trim() || h.displayName} (${h.wolMac})`,
          });
        })
        .catch((err) => {
          toast.pushToast({
            id: `wol-err-${h.hostId}`,
            tone: "error",
            title: zh ? "WoL 唤醒失败" : "Wake-on-LAN failed",
            message: err instanceof Error ? err.message : String(err),
          });
        });
    },
    [toast, zh],
  );

  const toastPositionPref =
    clientSettings.notifications?.toast_position === "bottom_right" ? "bottom_right" : "top_right";
  const toastDurationPref =
    typeof clientSettings.notifications?.toast_duration_secs === "number"
      ? clientSettings.notifications.toast_duration_secs
      : 5;
  useEffect(() => {
    toast.configure({ position: toastPositionPref, durationSecs: toastDurationPref });
  }, [toast, toastDurationPref, toastPositionPref]);

  useEffect(() => {
    if (!errorGuide) return;
    toast.pushToast({
      id: "launcher-error-guide",
      guide: errorGuide,
      onGuidePrimaryAction: (kind) => {
        if (kind === "switch_saver") {
          persistClientSettings({
            ...clientSettings,
            video: { ...clientSettings.video, width: 1280, height: 720, fps: 60, bitrate_kbps: 12_000, chroma: "yuv420" },
          });
        } else if (kind === "open_health") {
          setPage("this_device");
        } else if (kind === "open_collaboration") {
          setPage("collaboration");
        } else if (kind === "open_pin") {
          openQuickPair();
        } else if (kind === "wol" && sessionsCtl.lastFailedTargetRef.current?.wolMac) {
          handleWakeHost(sessionsCtl.lastFailedTargetRef.current);
        } else if (kind === "retry" && sessionsCtl.lastFailedTargetRef.current) {
          void sessionsCtl.handleConnectHost(sessionsCtl.lastFailedTargetRef.current);
        } else {
          void refreshHosts();
        }
      },
    });
    setErrorGuide(null);
  }, [clientSettings, errorGuide, handleWakeHost, openQuickPair, persistClientSettings, refreshHosts, sessionsCtl, toast]);

  const lastConfigWarnRef = useRef<string | null>(null);
  const configWarningMsg = useMemo(() => {
    if (!clientSettings.ui.show_config_warnings || dismissedConfigWarn) return null;
    const v = clientSettings.video;
    if (v.chroma === "yuv444" && v.hdr10) {
      return zh
        ? "当前同时启用了 4:4:4 采样与 10-bit HDR：部分硬件编码器不支持 4:4:4 + HDR 组合，可能会自动回退至 4:2:0。"
        : "4:4:4 chroma and 10-bit HDR are both enabled: some hardware encoders may fall back to 4:2:0.";
    }
    if (v.bitrate_kbps > 150_000) {
      return zh
        ? `当前目标码率（${Math.round(v.bitrate_kbps / 1000)} Mbps）高于 150 Mbps LAN 建议上限，请确认两端有线万兆/2.5G 链路带宽充足。`
        : `Bitrate (${Math.round(v.bitrate_kbps / 1000)} Mbps) exceeds the 150 Mbps LAN recommendation; ensure sufficient wired bandwidth.`;
    }
    return null;
  }, [clientSettings.ui.show_config_warnings, clientSettings.video, dismissedConfigWarn, zh]);

  useEffect(() => {
    if (!configWarningMsg) {
      if (lastConfigWarnRef.current) {
        toast.dismissToast("launcher-config-warning");
        lastConfigWarnRef.current = null;
      }
      return;
    }
    if (lastConfigWarnRef.current === configWarningMsg) return;
    lastConfigWarnRef.current = configWarningMsg;
    toast.pushToast({
      id: "launcher-config-warning",
      tone: "warn",
      title: zh ? "画质配置提示" : "Stream Config Advisory",
      message: configWarningMsg,
      action: {
        label: zh ? "调整设置" : "Adjust",
        onClick: () => {
          setDismissedConfigWarn(true);
          setSettingsCategory("display");
          setPage("settings");
        },
      },
    });
  }, [configWarningMsg, toast, zh]);

  const onlineCount = hosts.filter((h) => h.online).length;
  const navItems: NavItemDef[] = [
    { id: "hosts", label: t("nav.hosts"), Icon: Monitor, badge: onlineCount > 0 ? String(onlineCount) : null },
    { id: "this_device", label: t("nav.this_device"), Icon: Server, badge: null },
    { id: "collaboration", label: zh ? "跨端协同" : "Collaboration", Icon: Layers, badge: null },
    { id: "settings", label: t("nav.settings"), Icon: Settings, badge: null },
  ];

  const toggleSidebar = () => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try { window.localStorage.setItem("prismlink-sidebar-collapsed", next ? "1" : "0"); } catch { /* ignore */ }
      return next;
    });
  };

  const changeViewMode = (mode: HostViewMode) => {
    setViewMode(mode);
    try { window.localStorage.setItem("prismlink-hosts-view", mode); } catch { /* ignore */ }
  };

  const cycleThemeQuick = () => {
    const order: ThemeMode[] = ["system", "dark", "light"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
    persistClientSettings({ ...clientSettings, ui: { ...clientSettings.ui, theme: next } });
  };

  const toggleLocaleQuick = () => {
    const next: LocaleMode = locale === "zh-CN" ? "en" : "zh-CN";
    setLocaleMode(next);
    persistClientSettings({ ...clientSettings, ui: { ...clientSettings.ui, locale: next } });
    if (localHostCtl.localHost.running) {
      void adminAdapter.updateSettings({ ui_language: next }).catch((e) => console.warn("Host language update failed", e));
    }
  };

  return (
    <div className="pl-app-shell" data-collapsed={sidebarCollapsed ? "true" : "false"}>
      <AppSidebar
        zh={zh}
        page={page}
        setPage={setPage}
        navItems={navItems}
        sidebarCollapsed={sidebarCollapsed}
        toggleSidebar={toggleSidebar}
        appVersion={appVersion}
        updateAvailableVer={updateAvailableVer}
        onClickVersion={() => {
          setSettingsCategory("general");
          setUpdateRequest(updateAvailableVer ? "show" : "check");
          setPage("settings");
        }}
        openSearch={openSearch}
        themeMode={themeMode}
        localeMode={localeMode}
        cycleThemeQuick={cycleThemeQuick}
        toggleLocaleQuick={toggleLocaleQuick}
        localHost={localHostCtl.localHost}
        hostActionBusy={localHostCtl.hostActionBusy}
        onToggleLocalHost={(ev) => {
          ev?.stopPropagation();
          void localHostCtl.toggleLocalHostCore();
        }}
      />

      <main ref={mainScrollRef} className="pl-main-scroll">
        <GlobalSessionBar
          zh={zh}
          pendingApproval={sessionsCtl.pendingApproval}
          activeSessions={sessionsCtl.activeSessions}
          onCancelPendingApproval={sessionsCtl.cancelPendingApproval}
          onFocusSession={sessionsCtl.focusSession}
          onDisconnectSession={sessionsCtl.disconnectSession}
        />

        {page === "hosts" && (
          <WorkbenchPage
            zh={zh}
            hosts={hosts}
            refreshingHosts={refreshingHosts}
            search={search}
            setSearch={setSearch}
            hostFilter={hostFilter}
            setHostFilter={setHostFilter}
            sortMode={sortMode}
            setSortMode={setSortMode}
            viewMode={viewMode}
            changeViewMode={changeViewMode}
            searchInputRef={searchInputRef}
            clientSettings={clientSettings}
            persistClientSettings={persistClientSettings}
            localMonitors={localMonitors}
            keepLauncherOpen={sessionsCtl.keepLauncherOpen}
            setKeepLauncherOpen={sessionsCtl.setKeepLauncherOpen}
            refreshHosts={refreshHosts}
            openQuickPair={openQuickPair}
            onPasteRemotePairUri={(raw, parsed) => {
              setQuickInput(raw);
              setQuickParsed(parsed);
              setQuickPin(parsed.pin ?? "");
              setQuickPassword("");
              setQuickUdpPort(String(parsed.udpPort));
              setSearch("");
              setQuickPairOpen(true);
            }}
            dispatchCollabPairUri={dispatchCollabPairUri}
            localHost={localHostCtl.localHost}
            hostActionBusy={localHostCtl.hostActionBusy}
            hostOverview={localHostCtl.hostOverview}
            hostPin={localHostCtl.hostPin}
            hostPinBusy={localHostCtl.hostPinBusy}
            onRefreshHostPin={localHostCtl.handleRefreshHostPin}
            onOpenHostQr={() => {
              if (!localHostCtl.hostPin?.active) void localHostCtl.handleRefreshHostPin();
              setHostQrOpen(true);
            }}
            onToggleLocalHost={(ev) => {
              ev?.stopPropagation();
              void localHostCtl.toggleLocalHostCore();
            }}
            setPage={setPage}
            connectingKeys={sessionsCtl.connectingKeys}
            activeSessions={sessionsCtl.activeSessions}
            onConnectHost={(h, pin, appId) => void sessionsCtl.handleConnectHost(h, pin, appId)}
            onToggleFavorite={(h) => {
              const parsed = h.primaryTcpAddr ? parseHostAndPort(h.primaryTcpAddr, 48989) : null;
              void updateKnownHost({
                hostId: h.hostId,
                displayName: h.displayName,
                customAlias: h.customAlias ?? undefined,
                tags: h.tags,
                favorite: !h.favorite,
                notes: h.notes,
                address: parsed?.host,
                tcpPort: parsed?.port,
                udpPort: parsed ? h.udpPort || 48990 : 0,
                wolMac: h.wolMac ?? null,
              })
                .then(setHosts)
                .catch((err) => setErrorGuide(translateErrorToGuide(String(err), locale)));
            }}
            onConfigureHost={setEditingHost}
            onWakeHost={handleWakeHost}
            onRemoveHost={(h) => {
              void removeKnownHost(h.hostId)
                .then((updated) => {
                  setHosts(updated);
                  if (clientSettings.host_overrides[h.hostId]) {
                    const nextMap = { ...clientSettings.host_overrides };
                    delete nextMap[h.hostId];
                    persistClientSettings({ ...clientSettings, host_overrides: nextMap });
                  }
                })
                .catch((err) => setErrorGuide(translateErrorToGuide(String(err), locale)));
            }}
          />
        )}

        <Suspense fallback={null}>
          {page === "this_device" && (
            <LazyThisDevicePage
              zh={zh}
              localHost={localHostCtl.localHost}
              hostOverview={localHostCtl.hostOverview}
              hostActionBusy={localHostCtl.hostActionBusy}
              hostAutostart={localHostCtl.hostAutostart}
              hostAutostartBusy={localHostCtl.hostAutostartBusy}
              hostAutostartSupported={localHostCtl.hostAutostartSupported}
              adminAdapter={adminAdapter}
              adminInitialTab={adminInitialTab}
              onToggleAutostart={() => void localHostCtl.handleToggleAutostart()}
              onToggleLocalHost={(ev) => {
                ev?.stopPropagation();
                void localHostCtl.toggleLocalHostCore();
              }}
              onOpenSettings={(cat) => {
                if (cat) setSettingsCategory(cat);
                setPage("settings");
              }}
              onOpenCollaboration={(deviceId) => {
                setCollabFocusDeviceId(deviceId ?? null);
                setPage("collaboration");
              }}
              onRefreshLocalHost={() => void localHostCtl.refreshLocalHost()}
            />
          )}

          {page === "collaboration" && (
            <LazyCollaborationPanel
              zh={zh}
              daemon={collabDaemon}
              discoveredHosts={hosts}
              focusDeviceId={collabFocusDeviceId}
              onClearFocusDevice={() => setCollabFocusDeviceId(null)}
              pendingPairUri={pendingCollabUri}
              onConsumePendingPairUri={() => setPendingCollabUri(null)}
              onOpenRemotePeer={sessionsCtl.handleOpenRemotePeer}
            />
          )}

          {page === "settings" && (
            <LazySettingsPage
              settings={clientSettings}
              onChange={persistClientSettings}
              audioDevices={audioDevices}
              cameras={cameras}
              localMonitors={localMonitors}
              onRefreshLocalMonitors={() => void listLocalMonitors().then(setLocalMonitors).catch(() => {})}
              macosAccessibility={macosAccessibility}
              onCheckMacosAccessibility={() => void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {})}
              onRequestMacosAccessibility={() => {
                void requestMacosAccessibility()
                  .then((res) => {
                    setMacosAccessibility(res);
                    if (!res.granted) {
                      window.setTimeout(() => void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {}), 3000);
                    }
                  })
                  .catch(() => {});
              }}
              onResetMacosAccessibility={() => {
                void resetMacosAccessibility()
                  .then((res) => {
                    setMacosAccessibility(res);
                    if (!res.granted) {
                      window.setTimeout(() => void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {}), 3000);
                    }
                  })
                  .catch(() => {});
              }}
              initialCategory={settingsCategory}
              onUpdatesReady={
                updateRequest
                  ? () => {
                      setUpdateRequest(null);
                      window.dispatchEvent(
                        new CustomEvent(TRIGGER_UPDATE_CHECK_EVENT, {
                          detail: { showStable: updateRequest === "show" },
                        }),
                      );
                    }
                  : undefined
              }
              localHostRunning={localHostCtl.localHost.running}
              localHostBusy={localHostCtl.hostActionBusy}
              onEnableLocalHost={() => void localHostCtl.toggleLocalHostCore(true)}
              onRestartLocalHost={localHostCtl.handleRestartLocalHost}
              hostAutostart={localHostCtl.hostAutostart}
              hostAutostartBusy={localHostCtl.hostAutostartBusy}
              onToggleHostAutostart={
                localHostCtl.hostAutostartSupported ? () => void localHostCtl.handleToggleAutostart() : undefined
              }
              adminAdapter={adminAdapter}
              onNavigateToTrustedDevices={() => setPage("this_device")}
              onOpenCollaboration={() => setPage("collaboration")}
              onAdminPortRebound={() => window.setTimeout(() => void localHostCtl.refreshLocalHost(), 250)}
              onExportClientJson={() => settingsQueue.run(exportClientSettings)}
              onImportClientJson={async (raw) => {
                const updated = await settingsQueue.load(() => importClientSettings(raw));
                if (updated) applyClientSettings(updated);
              }}
              onResetClientDefault={async () => {
                const updated = await settingsQueue.load(resetClientSettings);
                if (updated) applyClientSettings(updated);
              }}
              appVersion={appVersion}
              clipboardHotkey={daemonConfig?.clipboard_hotkey}
              clipboardHotkeyStatus={clipboardHotkeyStatus}
              onSaveClipboardHotkey={async (hotkey) => {
                const res = await daemonPatchConfig({ clipboard_hotkey: hotkey });
                setDaemonConfig(res.config);
                if (res.hotkey_status) {
                  setClipboardHotkeyStatus(res.hotkey_status);
                }
                if (!res.daemon_reloaded && res.daemon_reload_error) {
                  toast.pushToast({
                    tone: "warn",
                    title: zh ? "配置已保存，但协同后台未能热重载" : "Saved, but daemon hot-reload failed",
                    message: res.daemon_reload_error,
                  });
                }
                void getClipboardHotkeyStatus().then(setClipboardHotkeyStatus).catch(() => {});
                window.setTimeout(() => void getClipboardHotkeyStatus().then(setClipboardHotkeyStatus).catch(() => {}), 300);
              }}
              onOpenClipboardPopup={() => void toggleClipboardPopup()}
              onCheckAppUpdate={(includePre) => checkAppUpdate(includePre, "desktop")}
              onOpenExternalUrl={openExternalUrl}
            />
          )}
        </Suspense>
      </main>

      <MobileBottomNav zh={zh} page={page} setPage={setPage} navItems={navItems} />

      {editingHost && (
        <Suspense fallback={null}>
          <LazyHostOverrideDrawer
            host={editingHost}
            value={clientSettings.host_overrides[editingHost.hostId] ?? {}}
            profiles={clientSettings.profiles ?? []}
            onChange={(nextOv) => {
              persistClientSettings({
                ...clientSettings,
                host_overrides: { ...clientSettings.host_overrides, [editingHost.hostId]: nextOv },
              });
            }}
            onClear={() => {
              const nextMap = { ...clientSettings.host_overrides };
              delete nextMap[editingHost.hostId];
              persistClientSettings({ ...clientSettings, host_overrides: nextMap });
            }}
            onSaveConnection={async (patch) => {
              const updated = await updateKnownHost({
                hostId: patch.hostId,
                displayName: patch.displayName,
                customAlias: patch.customAlias,
                tags: patch.tags,
                favorite: patch.favorite,
                notes: patch.notes,
                address: patch.address,
                tcpPort: patch.tcpPort,
                udpPort: patch.udpPort,
                wolMac: patch.wolMac || null,
                preferredIp: patch.preferredIp,
              });
              setHosts(updated);
              const refreshed = updated.find((h) => h.hostId === patch.hostId) ?? null;
              if (refreshed) setEditingHost(refreshed);
            }}
            onRemoveHost={async (hostId) => {
              const updated = await removeKnownHost(hostId);
              setHosts(updated);
              if (clientSettings.host_overrides[hostId]) {
                const nextMap = { ...clientSettings.host_overrides };
                delete nextMap[hostId];
                persistClientSettings({ ...clientSettings, host_overrides: nextMap });
              }
              setEditingHost(null);
            }}
            onClose={() => setEditingHost(null)}
          />
        </Suspense>
      )}

      <PinChallengeModal
        zh={zh}
        pinChallenge={sessionsCtl.pinChallenge}
        pinAuthMode={sessionsCtl.pinAuthMode}
        setPinAuthMode={sessionsCtl.setPinAuthMode}
        pinValue={sessionsCtl.pinValue}
        setPinValue={sessionsCtl.setPinValue}
        passwordValue={sessionsCtl.passwordValue}
        setPasswordValue={sessionsCtl.setPasswordValue}
        pinBusy={sessionsCtl.pinBusy}
        onSubmitPin={(six) => void sessionsCtl.handlePinSubmit(six)}
        onSubmitPassword={() => void sessionsCtl.handlePasswordSubmit()}
        onCancel={sessionsCtl.cancelPinChallenge}
      />

      <QuickPairModal
        zh={zh}
        open={quickPairOpen}
        onClose={() => setQuickPairOpen(false)}
        quickInput={quickInput}
        setQuickInput={setQuickInput}
        quickUdpPort={quickUdpPort}
        setQuickUdpPort={setQuickUdpPort}
        quickPin={quickPin}
        setQuickPin={setQuickPin}
        quickPassword={quickPassword}
        setQuickPassword={setQuickPassword}
        quickParsed={quickParsed}
        setQuickParsed={setQuickParsed}
        dispatchCollabPairUri={dispatchCollabPairUri}
        onSubmit={() =>
          void sessionsCtl.handleQuickPairSubmit({
            quickInput,
            quickParsed,
            quickUdpPort,
            quickPin,
            quickPassword,
          })
        }
      />

      {hostQrOpen && (
        <Suspense fallback={null}>
          <LazyHostQrModal
            zh={zh}
            open={hostQrOpen}
            onClose={() => setHostQrOpen(false)}
            hostOverview={localHostCtl.hostOverview}
            hostPin={localHostCtl.hostPin}
            hostPinBusy={localHostCtl.hostPinBusy}
            onGenerate={() => void localHostCtl.handleRefreshHostPin()}
          />
        </Suspense>
      )}
    </div>
  );
};
