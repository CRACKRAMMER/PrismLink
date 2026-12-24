import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowUpDown,
  Check,
  Copy,
  Globe,
  KeyRound,
  Layers,
  LayoutGrid,
  List,
  Monitor,
  Moon,
  PanelLeftClose,
  PanelLeftOpen,
  Play,
  Plus,
  QrCode,
  RefreshCw,
  Search,
  Server,
  Settings,
  ShieldCheck,
  SlidersHorizontal,
  Square,
  Star,
  Sun,
  SunMoon,
  X,
} from "lucide-react";
import {
  Button,
  Modal,
  Input,
  Select,
  HostAdminConsole,
  HostCard,
  HostOverrideDrawer,
  PinSixBox,
  PrismLinkLogo,
  ProfileDropdown,
  QrPairingPanel,
  APP_UPDATE_BADGE_EVENT,
  TRIGGER_UPDATE_CHECK_EVENT,
  UnifiedSettingsCenter,
  defaultClientSettings,
  formatShortVideoBadge,
  hasUrlLocaleOverride,
  hasUrlThemeOverride,
  loadCachedUpdateResult,
  parsePairUri,
  resolveEffectiveVideoTargets,
  saveCachedUpdateResult,
  shouldRunAutoUpdateCheck,
  translateErrorToGuide,
  usePrismUi,
  useToast,
  type AdminOverviewResponse,
  type AdminTab,
  type ClientSettings,
  type HostOverrideSettings,
  type HudDisplayMode,
  type HumanErrorGuide,
  type LocalAudioDevicesDto,
  type LocalCameraDto,
  type LocalMonitorDto,
  type LocaleMode,
  type MacosAccessibilityDto,
  type ParsedPairUri,
  type PinStatusSnapshot,
  type ScenePresetId,
  type ThemeMode,
  type UnifiedHostCardDto,
  type UnifiedSettingsCategory,
} from "@prismlink/ui";
import { collectHostTags, filterAddressBook, type HostFilter, type HostSortMode } from "./addressBook";
import { AndroidHostHelper } from "./components/AndroidHostHelper";
import { DesktopCollaborationPanel } from "./components/DesktopCollaborationPanel";
import { createSettingsQueue } from "./settingsQueue";
import {
  LAUNCHER_VERSION,
  type LauncherActiveSessionInfo,
  type LocalHostServiceStatus,
  cancelNativeSession,
  checkAppUpdate,
  checkMacosAccessibility,
  createLocalHostAdminAdapter,
  daemonPickFile,
  daemonSuppressClipboardText,
  exportClientSettings,
  focusNativeSession,
  getAppVersion,
  getClientSettings,
  getHostAutostart,
  getLocalHostStatus,
  importClientSettings,
  launchNativeSession,
  listActiveSessions,
  listDiscoveredHosts,
  listLocalAudioDevices,
  listLocalCameras,
  listLocalMonitors,
  listenSessionEvents,
  listenHostAccess,
  listenTrayActions,
  openExternalUrl,
  setTrayLocale,
  removeKnownHost,
  requestMacosAccessibility,
  resetClientSettings,
  resetMacosAccessibility,
  saveClientSettings,
  setHostAutostart as setHostAutostartService,
  startLocalHostService,
  stopLocalHostService,
  submitSessionPassword,
  submitSessionPin,
  updateKnownHost,
  wakeHostByMac,
} from "./tauriBridge";

type NavPage = "hosts" | "this_device" | "collaboration" | "settings";
type HostViewMode = "grid" | "list";

function mapLegacySettingsCategory(raw: string): UnifiedSettingsCategory {
  if (raw === "video" || raw === "display") return "display";
  if (raw === "audio" || raw === "camera") return "audio";
  if (raw === "input" || raw === "hotkeys") return "input";
  if (raw === "collab") return "collab";
  if (raw === "network" || raw === "security") return "network";
  return "general";
}

function resolveInitialNav(): {
  page: NavPage;
  settingsCategory: UnifiedSettingsCategory;
  adminTab?: AdminTab;
} {
  if (typeof window === "undefined") {
    return { page: "hosts", settingsCategory: "general" };
  }
  const h = window.location.hash.replace("#", "");
  if (h === "this_device") return { page: "this_device", settingsCategory: "general" };
  if (h === "collaboration" || h === "sync") return { page: "collaboration", settingsCategory: "general" };
  if (h.startsWith("admin=")) {
    return {
      page: "this_device",
      settingsCategory: "general",
      adminTab: h.slice("admin=".length) as AdminTab,
    };
  }
  if (h === "audio_input") return { page: "settings", settingsCategory: "audio" };
  if (h === "settings") return { page: "settings", settingsCategory: "general" };
  if (h.startsWith("settings=")) {
    return {
      page: "settings",
      settingsCategory: mapLegacySettingsCategory(h.slice("settings=".length)),
    };
  }
  return { page: "hosts", settingsCategory: "general" };
}

function hasAnyOverride(ov?: HostOverrideSettings): boolean {
  if (!ov) return false;
  return Object.values(ov).some((v) => v !== null && v !== undefined);
}

/** IPv6-safe parser for `host:port`, `[ipv6]:port`, bare IPv6, or bare IPv4/hostname. */
function parseHostAndPort(
  raw: string,
  defaultPort = 48989,
): { host: string; port: number; formatted: string } | null {
  const s = raw.trim();
  if (!s) return null;
  if (s.startsWith("[")) {
    const closeIdx = s.indexOf("]");
    if (closeIdx <= 1) return null;
    const host = s.slice(1, closeIdx);
    const rest = s.slice(closeIdx + 1);
    if (rest.startsWith(":")) {
      const p = Number(rest.slice(1));
      const port = Number.isInteger(p) && p >= 1 && p <= 65535 ? p : defaultPort;
      return { host, port, formatted: `[${host}]:${port}` };
    }
    return { host, port: defaultPort, formatted: `[${host}]:${defaultPort}` };
  }
  const firstColon = s.indexOf(":");
  const lastColon = s.lastIndexOf(":");
  if (firstColon !== -1 && firstColon !== lastColon) {
    return { host: s, port: defaultPort, formatted: `[${s}]:${defaultPort}` };
  }
  if (lastColon > 0) {
    const host = s.slice(0, lastColon);
    const p = Number(s.slice(lastColon + 1));
    const port = Number.isInteger(p) && p >= 1 && p <= 65535 ? p : defaultPort;
    return { host, port, formatted: `${host}:${port}` };
  }
  return { host: s, port: defaultPort, formatted: `${s}:${defaultPort}` };
}

function readLocalPref(key: string, fallback: string): string {
  if (typeof window === "undefined") return fallback;
  try {
    return window.localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

export const App: React.FC = () => {
  const { locale, localeMode, resolvedTheme, themeMode, setThemeMode, setLocaleMode, t } = usePrismUi();
  const toast = useToast();

  const initialNav = useMemo(resolveInitialNav, []);
  const [page, setPage] = useState<NavPage>(initialNav.page);
  const [settingsCategory, setSettingsCategory] = useState<UnifiedSettingsCategory>(
    initialNav.settingsCategory,
  );
  const [updateRequest, setUpdateRequest] = useState<"show" | "check" | null>(null);
  const [adminInitialTab] = useState<AdminTab | undefined>(initialNav.adminTab);
  const [collabFocusDeviceId, setCollabFocusDeviceId] = useState<string | null>(null);

  const [sidebarCollapsed, setSidebarCollapsed] = useState<boolean>(
    () => readLocalPref("prismlink-sidebar-collapsed", "0") === "1",
  );
  const [viewMode, setViewMode] = useState<HostViewMode>(() => {
    const saved = readLocalPref("prismlink-hosts-view", "grid");
    return saved === "list" ? "list" : "grid";
  });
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

  const [connectingKeys, setConnectingKeys] = useState<string[]>([]);
  const connectingKeysRef = useRef<Set<string>>(new Set());
  const sessionToHostKeyRef = useRef<Map<string, string>>(new Map());
  const activeSessionsRef = useRef<LauncherActiveSessionInfo[]>([]);
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);
  const [localHost, setLocalHost] = useState<LocalHostServiceStatus>({
    running: false,
    adminPort: null,
    managedBy: "stopped",
  });
  const [hostActionBusy, setHostActionBusy] = useState(false);
  const [hostOverview, setHostOverview] = useState<AdminOverviewResponse | null>(null);
  const [hostPin, setHostPin] = useState<PinStatusSnapshot | null>(null);
  const [hostPinBusy, setHostPinBusy] = useState(false);
  const [hostAutostart, setHostAutostart] = useState(false);
  const [hostAutostartBusy, setHostAutostartBusy] = useState(false);
  const [copiedBannerField, setCopiedBannerField] = useState<"id" | "pin" | null>(null);

  const [quickPairOpen, setQuickPairOpen] = useState(false);
  const [hostQrOpen, setHostQrOpen] = useState(false);
  const searchInputRef = useRef<HTMLInputElement | null>(null);
  const focusSearchOnOpen = useRef(false);
  const mainScrollRef = useRef<HTMLElement | null>(null);
  const pageRef = useRef<NavPage>(page);
  const lastHostsJsonRef = useRef("");
  const lastLocalHostJsonRef = useRef("");
  const refreshSeqRef = useRef(0);
  const autoDiscoverLanRef = useRef(clientSettings.ui.auto_discover_lan);
  autoDiscoverLanRef.current = clientSettings.ui.auto_discover_lan;
  const [updateAvailableVer, setUpdateAvailableVer] = useState<string | null>(() => {
    const cached = loadCachedUpdateResult(appVersion);
    return cached?.has_update ? cached.latest_version ?? null : null;
  });

  const [pinChallenge, setPinChallenge] = useState<{
    sessionId?: string;
    hostName: string;
    fingerprint: string;
    unattendedPasswordAccepted?: boolean;
    error: string | null;
  } | null>(null);
  const pinChallengeRef = useRef(pinChallenge);
  pinChallengeRef.current = pinChallenge;
  const [pinAuthMode, setPinAuthMode] = useState<"pin" | "password">("pin");
  const [pinValue, setPinValue] = useState("");
  const [passwordValue, setPasswordValue] = useState("");
  const [pinBusy, setPinBusy] = useState(false);
  const [pendingApproval, setPendingApproval] = useState<{
    sessionId?: string;
    hostName: string;
  } | null>(null);
  const [activeSessions, setActiveSessions] = useState<LauncherActiveSessionInfo[]>([]);
  activeSessionsRef.current = activeSessions;
  const [keepLauncherOpen, setKeepLauncherOpen] = useState(false);

  const canonicalHostSessionKey = useCallback(
    (hostId: string | null | undefined, target: string): string => {
      const hid = hostId?.trim();
      if (hid) return `id:${hid.toLowerCase()}`;
      return `target:${target.trim().toLowerCase()}`;
    },
    [],
  );

  const markConnectingKey = useCallback((key: string) => {
    connectingKeysRef.current.add(key);
    setConnectingKeys(Array.from(connectingKeysRef.current));
  }, []);

  const unmarkConnectingKey = useCallback((key: string) => {
    if (connectingKeysRef.current.delete(key)) {
      setConnectingKeys(Array.from(connectingKeysRef.current));
    }
  }, []);

  const releaseConnectingBySession = useCallback((sessionId?: string) => {
    if (sessionId) {
      const key = sessionToHostKeyRef.current.get(sessionId);
      sessionToHostKeyRef.current.delete(sessionId);
      if (key) {
        connectingKeysRef.current.delete(key);
        setConnectingKeys(Array.from(connectingKeysRef.current));
      }
    } else if (connectingKeysRef.current.size > 0) {
      connectingKeysRef.current.clear();
      sessionToHostKeyRef.current.clear();
      setConnectingKeys([]);
    }
  }, []);

  const [quickInput, setQuickInput] = useState("");
  const [quickUdpPort, setQuickUdpPort] = useState("48990");
  const [quickPin, setQuickPin] = useState("");
  const [quickPassword, setQuickPassword] = useState("");
  const [quickParsed, setQuickParsed] = useState<ParsedPairUri | null>(null);

  const adminAdapter = useMemo(() => createLocalHostAdminAdapter(), []);

  const [settingsQueue] = useState(() => createSettingsQueue(saveClientSettings));
  const [failedSave, setFailedSave] = useState<{ settings: ClientSettings } | null>(null);
  const persistClientSettings = useCallback((next: ClientSettings) => {
    setClientSettings(next);
    setDismissedConfigWarn(false);
    setFailedSave(null);
    void settingsQueue.save(next).catch(() => setFailedSave({ settings: next }));
  }, [settingsQueue]);

  useEffect(() => {
    if (!failedSave || failedSave.settings !== clientSettings) return;
    const zh = locale === "zh-CN";
    const id = toast.pushToast({
      id: "launcher-settings-save-error",
      tone: "error",
      title: zh ? "主控配置保存失败" : "Could not save controller settings",
      message: zh ? "更改仍保留在当前窗口中，关闭前请重试保存。" : "Your changes are still in this window. Retry before closing it.",
      sticky: true,
      action: {
        label: zh ? "重试保存" : "Retry save",
        onClick: () => persistClientSettings(clientSettings),
      },
    });
    return () => toast.dismissToast(id);
  }, [clientSettings, failedSave, locale, persistClientSettings, toast]);

  const applyClientSettings = useCallback((loaded: ClientSettings) => {
    setClientSettings(loaded);
    setFailedSave(null);
    setDismissedConfigWarn(false);
    const { theme, locale } = loaded.ui;
    if (!hasUrlThemeOverride() && (theme === "system" || theme === "dark" || theme === "light")) {
      setThemeMode(theme);
    }
    if (!hasUrlLocaleOverride() && (locale === "system" || locale === "zh-CN" || locale === "en")) {
      setLocaleMode(locale);
    }
  }, [setThemeMode, setLocaleMode]);

  const toggleSidebar = () => {
    setSidebarCollapsed((prev) => {
      const next = !prev;
      try {
        window.localStorage.setItem("prismlink-sidebar-collapsed", next ? "1" : "0");
      } catch {
        // ignore
      }
      return next;
    });
  };

  const changeViewMode = (mode: HostViewMode) => {
    setViewMode(mode);
    try {
      window.localStorage.setItem("prismlink-hosts-view", mode);
    } catch {
      // ignore
    }
  };

  const activeProfile = useMemo(
    () => (clientSettings.profiles ?? []).find((p) => p.id === clientSettings.active_profile_id) ?? null,
    [clientSettings.profiles, clientSettings.active_profile_id],
  );
  const activePresetFallback: ScenePresetId =
    clientSettings.video.chroma === "yuv444" ? "sharp_office" : "fps_competitive";

  const showSelfInHostListRef = useRef<boolean>(false);
  showSelfInHostListRef.current = clientSettings.ui.show_self_in_host_list ?? false;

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
        if (seq === refreshSeqRef.current) {
          setRefreshingHosts(false);
        }
      }
    },
    [locale],
  );

  // Reset the page before child effects scroll to a requested settings card.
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

  const refreshLocalHostSnapshot = useCallback(async () => {
    try {
      const [ov, pin] = await Promise.all([
        adminAdapter.getOverview(),
        adminAdapter.getPinStatus(),
      ]);
      setHostOverview(ov);
      setHostPin(pin);
    } catch {
      // ignore transient admin startup window
    }
  }, [adminAdapter]);

  const refreshLocalHost = useCallback(async () => {
    try {
      const next = await getLocalHostStatus();
      const sig = JSON.stringify(next);
      if (sig !== lastLocalHostJsonRef.current) {
        lastLocalHostJsonRef.current = sig;
        setLocalHost(next);
      }
      if (next.running) {
        void refreshLocalHostSnapshot();
      } else {
        setHostOverview(null);
        setHostPin(null);
      }
    } catch {
      // ignore
    }
  }, [refreshLocalHostSnapshot]);

  // The native observer stays awake in the tray. This action only opens
  // the relevant UI. The host operator explicitly issues each one-time PIN.
  useEffect(() => {
    const zh = locale === "zh-CN";
    let active = true;
    const subscription = listenHostAccess(({ kind, name, address, remaining_secs }) => {
      if (!active) return;
      const pair = kind === "pair";
      const approve = kind === "approve";
      // A native dialog makes the toast viewport inert. Once the PIN has
      // led to a request, let the host operator act on the approval toast.
      if (approve) setHostQrOpen(false);
      const hint = pair
        ? zh ? "核对设备后，可生成一次性远控配对码。" : "Verify the device before issuing a one-time remote PIN."
        : approve ? (zh ? "请及时审批" : "Review now") + " · " + remaining_secs + "s" : "";
      void refreshLocalHost();
      toast.pushToast({
        id: "host-access-" + kind,
        tone: approve ? "warn" : "info",
        title: pair
          ? zh ? "收到远控配对请求" : "Remote pairing requested"
          : approve
            ? zh ? "远控连接等待审批" : "Remote access requested"
            : zh ? "设备已接入本机" : "Remote session connected",
        message: [address, name, hint].filter(Boolean).join(" · "),
        action: {
          label: pair
            ? zh ? "查看配对" : "View pairing"
            : approve ? zh ? "前往审批" : "Review" : zh ? "查看会话" : "View sessions",
          onClick: () => {
            void refreshLocalHost();
            setPage(pair ? "hosts" : "this_device");
            setHostQrOpen(pair);
          },
        },
      });
    });
    return () => {
      active = false;
      void subscription.then((unlisten) => unlisten());
    };
  }, [refreshLocalHost, toast, locale]);

  const handleRefreshHostPin = useCallback(async () => {
    setHostPinBusy(true);
    try {
      const fresh = await adminAdapter.issuePin();
      setHostPin(fresh);
    } catch (err) {
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    } finally {
      setHostPinBusy(false);
    }
  }, [adminAdapter, locale]);

  const hostPinCountdownActive = Boolean(localHost.running && hostPin?.active && hostPin.remaining_secs > 0);
  // Tick active pairing PIN countdown smoothly every second on the workbench card.
  useEffect(() => {
    if (!hostPinCountdownActive) {
      return;
    }
    const timer = window.setInterval(() => {
      setHostPin((prev) => {
        if (!prev || !prev.active) return prev;
        const nextSecs = Math.max(0, prev.remaining_secs - 1);
        return {
          ...prev,
          remaining_secs: nextSecs,
          active: nextSecs > 0,
        };
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [hostPinCountdownActive]);

  useEffect(() => {
    void getHostAutostart().then(setHostAutostart).catch(() => {});
  }, []);

  useEffect(() => {
    let active = true;
    void settingsQueue.load(getClientSettings)
      .then((loaded) => {
        if (!active || !loaded) return;
        applyClientSettings(loaded);
      })
      .catch(() => {
        if (!active) return;
        toast.pushToast({
          id: "launcher-settings-load-error",
          tone: "warn",
          title: document.documentElement.lang === "zh-CN"
            ? "无法加载主控配置，当前使用默认设置"
            : "Could not load controller settings. Using defaults.",
        });
      });
    return () => { active = false; };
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
    // Silent background 24h GitHub Releases update check
    if (shouldRunAutoUpdateCheck()) {
      void checkAppUpdate(false, "desktop")
        .then((res) => {
          if (res.status !== "error") {
            saveCachedUpdateResult(res);
          }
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
    void refreshLocalHost();
    const onWinFocus = () => {
      void listLocalMonitors().then(setLocalMonitors).catch(() => {});
      void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
      if (pageRef.current === "hosts") {
        void refreshHosts();
      }
    };
    const onVisibilityChange = () => {
      if (document.visibilityState === "visible") {
        void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
        if (pageRef.current === "hosts") {
          void refreshHosts();
        }
      }
    };
    window.addEventListener("focus", onWinFocus);
    document.addEventListener("visibilitychange", onVisibilityChange);
    const localTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        void refreshLocalHost();
      }
    }, 4000);
    const hostsTimer = window.setInterval(() => {
      if (document.visibilityState === "visible" && pageRef.current === "hosts") {
        void refreshHosts();
      }
    }, 8000);
    return () => {
      window.removeEventListener(APP_UPDATE_BADGE_EVENT, onUpdateBadge);
      window.removeEventListener("focus", onWinFocus);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.clearInterval(localTimer);
      window.clearInterval(hostsTimer);
    };
  }, [refreshHosts, refreshLocalHost]);

  const openSearch = useCallback(() => {
    if (searchInputRef.current) {
      searchInputRef.current.focus();
      return;
    }
    focusSearchOnOpen.current = true;
    setPage("hosts");
  }, []);

  // Let dialogs, menus, shortcut recorders and IMEs keep their own keyboard input.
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

  // Preview hash hooks for automated visual testing (dev builds only)
  useEffect(() => {
    if (!import.meta.env.DEV) return;
    const h = window.location.hash;
    if (h === "#modal=pin") {
      setPinChallenge({
        hostName: "Linux-Desktop",
        fingerprint: "7A4B-9C12",
        error: null,
      });
    } else if (h === "#modal=error") {
      setErrorGuide(translateErrorToGuide("tailscale derp relay active", locale));
    } else if (h === "#drawer=override" && hosts.length > 0 && !editingHost) {
      setEditingHost(hosts[0]);
    }
  }, [locale, hosts, editingHost]);

  // Subscribe to JSON-Lines session events forwarded from Tauri Rust backend
  useEffect(() => {
    let cancelled = false;
    let cleanup = () => {};
    void listActiveSessions()
      .then((list) => {
        if (!cancelled) setActiveSessions(list);
      })
      .catch(() => {});
    void listenSessionEvents((ev) => {
      if (cancelled) return;
      if (ev.ev === "pin_required") {
        setPinBusy(false);
        setPendingApproval(null);
        setPinValue("");
        setPasswordValue("");
        setPinAuthMode("pin");
        setPinChallenge({
          sessionId: ev.session_id,
          hostName: ev.host_name ?? "PrismLink Host",
          fingerprint: ev.fingerprint ?? "",
          unattendedPasswordAccepted: Boolean(ev.unattended_password_accepted),
          error: null,
        });
      } else if (ev.ev === "pin_rejected") {
        setPinBusy(false);
        setPendingApproval(null);
        setPinValue("");
        setPasswordValue("");
        setPinChallenge((prev) => ({
          sessionId: ev.session_id ?? prev?.sessionId,
          hostName: prev?.hostName ?? "PrismLink Host",
          fingerprint: prev?.fingerprint ?? "",
          unattendedPasswordAccepted: prev?.unattendedPasswordAccepted,
          error: ev.reason ?? "invalid_pin",
        }));
      } else if (ev.ev === "pending_approval") {
        const ownsPin =
          !ev.session_id ||
          !pinChallengeRef.current?.sessionId ||
          pinChallengeRef.current.sessionId === ev.session_id;
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setQuickPairOpen(false);
        setPendingApproval({
          sessionId: ev.session_id,
          hostName: ev.host_name ?? "PrismLink Host",
        });
      } else if (ev.ev === "approval_denied") {
        const ownsPin =
          !ev.session_id ||
          !pinChallengeRef.current?.sessionId ||
          pinChallengeRef.current.sessionId === ev.session_id;
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setPendingApproval((prev) =>
          prev && ev.session_id && prev.sessionId !== ev.session_id ? prev : null,
        );
        releaseConnectingBySession(ev.session_id);
        if (ev.session_id) {
          setActiveSessions((prev) => prev.filter((s) => s.sessionId !== ev.session_id));
        }
        setErrorGuide(translateErrorToGuide(`approval_denied ${ev.reason ?? ""}`, locale));
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } else if (ev.ev === "handshake_accepted") {
        const ownsPin =
          !ev.session_id ||
          !pinChallengeRef.current?.sessionId ||
          pinChallengeRef.current.sessionId === ev.session_id;
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setPendingApproval((prev) =>
          prev && ev.session_id && prev.sessionId !== ev.session_id ? prev : null,
        );
        setQuickPairOpen(false);
        releaseConnectingBySession(ev.session_id);
        void refreshHosts();
        void listActiveSessions().then(setActiveSessions).catch(() => {});
        if (ev.link_profile?.toLowerCase().includes("derp") && clientSettings.ui.show_connection_warnings) {
          setErrorGuide(translateErrorToGuide("tailscale derp relay", locale));
        } else {
          setErrorGuide(null);
        }
      } else if (ev.ev === "show_launcher") {
        setPage("hosts");
        void listActiveSessions().then(setActiveSessions).catch(() => {});
        void refreshHosts();
      } else if (ev.ev === "reconnecting") {
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } else if (ev.ev === "reconnected") {
        setErrorGuide(null);
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } else if (ev.ev === "error") {
        const ownsPin =
          !ev.session_id ||
          !pinChallengeRef.current?.sessionId ||
          pinChallengeRef.current.sessionId === ev.session_id;
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setPendingApproval((prev) =>
          prev && ev.session_id && prev.sessionId !== ev.session_id ? prev : null,
        );
        releaseConnectingBySession(ev.session_id);
        if (ev.session_id) {
          setActiveSessions((prev) => prev.filter((s) => s.sessionId !== ev.session_id));
        }
        setErrorGuide(translateErrorToGuide(ev.message ?? ev.code ?? "error", locale));
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } else if (ev.ev === "disconnected") {
        const ownsPin =
          !ev.session_id ||
          !pinChallengeRef.current?.sessionId ||
          pinChallengeRef.current.sessionId === ev.session_id;
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setPendingApproval((prev) =>
          prev && ev.session_id && prev.sessionId !== ev.session_id ? prev : null,
        );
        releaseConnectingBySession(ev.session_id);
        if (ev.session_id) {
          setActiveSessions((prev) => prev.filter((s) => s.sessionId !== ev.session_id));
        }
        if (ev.reason === "host_shutting_down" || ev.reason === "host_stopped") {
          setErrorGuide({
            code: ev.reason,
            severity: "warn",
            title:
              ev.reason === "host_shutting_down"
                ? locale === "zh-CN"
                  ? "远程主机正在关机，已自动断开"
                  : "Remote Host Shutting Down — Disconnected"
                : locale === "zh-CN"
                  ? "远程主机服务已停止，已自动断开"
                  : "Remote Host Service Stopped — Disconnected",
            summary:
              ev.reason === "host_shutting_down"
                ? locale === "zh-CN"
                  ? "被控主机在关机/休眠前主动发送了优雅断开通知，已跳过自动重试并刷新设备列表。"
                  : "The remote host sent a graceful power-off notice; automatic retries were skipped."
                : locale === "zh-CN"
                  ? "被控主机的 PrismLink 服务已停止运行。"
                  : "The PrismLink Host service on the remote device was stopped.",
            fixSteps: [],
          });
        }
        void refreshHosts();
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      }
    }).then((fn) => {
      if (cancelled) {
        fn();
      } else {
        cleanup = fn;
      }
    });
    return () => {
      cancelled = true;
      cleanup();
    };
  }, [locale, clientSettings.ui.show_connection_warnings, refreshHosts, releaseConnectingBySession]);

  const hudDefaultMode: HudDisplayMode =
    clientSettings.ui.hud_default_mode === "hidden" ||
    clientSettings.ui.hud_default_mode === "status_dot" ||
    clientSettings.ui.hud_default_mode === "detailed_bar"
      ? clientSettings.ui.hud_default_mode
      : "micro_pill";

  const handleConnectHost = async (
    host: UnifiedHostCardDto,
    pinOverride?: string | null,
    appId?: string | null,
  ) => {
    if (!host.primaryTcpAddr) return;
    const realHostId = host.hostIdSynthetic ? null : host.hostId;
    const hostKey = canonicalHostSessionKey(realHostId, host.primaryTcpAddr);
    if (connectingKeysRef.current.has(hostKey)) {
      return;
    }
    const existing = activeSessionsRef.current.find(
      (s) =>
        s.hostKey === hostKey ||
        canonicalHostSessionKey(null, s.target) === canonicalHostSessionKey(null, host.primaryTcpAddr!),
    );
    if (existing) {
      setErrorGuide(
        translateErrorToGuide(
          existing.state === "connecting" ? "session_already_connecting" : "session_already_active",
          locale,
        ),
      );
      return;
    }
    markConnectingKey(hostKey);
    setErrorGuide(null);
    const ov = clientSettings.host_overrides[host.hostId];
    const boundProfile = ov?.profile_id
      ? (clientSettings.profiles ?? []).find((p) => p.id === ov.profile_id) ?? null
      : null;
    const effChroma = ov?.chroma ?? boundProfile?.video.chroma ?? clientSettings.video.chroma;
    const effectivePreset: ScenePresetId = effChroma === "yuv444" ? "sharp_office" : "fps_competitive";
    try {
      const candidateAddrs =
        host.endpoints && host.endpoints.length > 0
          ? host.endpoints.map((ep) =>
              `${ep.ip.includes(":") && !ep.ip.startsWith("[") ? `[${ep.ip}]` : ep.ip}:${ep.tcpPort}`,
            )
          : host.candidateAddrs;
      const sid = await launchNativeSession({
        target: host.primaryTcpAddr,
        candidateAddrs,
        preferredIp: host.preferredIp ?? null,
        udpPort: host.udpPort,
        hostId: realHostId,
        hostName: host.customAlias?.trim() || host.displayName,
        preset: effectivePreset,
        pin: pinOverride ?? null,
        appId: appId ?? null,
        theme: resolvedTheme,
        locale,
        hudMode: hudDefaultMode,
        keepLauncherOpen: keepLauncherOpen || activeSessionsRef.current.length > 0,
        settings: clientSettings,
      });
      sessionToHostKeyRef.current.set(sid, hostKey);
      void listActiveSessions().then(setActiveSessions).catch(() => {});
    } catch (err) {
      unmarkConnectingKey(hostKey);
      setErrorGuide(
        translateErrorToGuide(err instanceof Error ? err.message : String(err), locale, {
          hasWolMac: Boolean(host.wolMac),
        }),
      );
    }
  };

  const handleQuickPairSubmit = async (overridePin?: string) => {
    const raw = quickInput.trim();
    const parsed = quickParsed ?? parsePairUri(raw);
    const pinToUse = (overridePin ?? quickPin).replace(/\D/g, "") || null;
    if (pinToUse && pinToUse.length !== 6) return;

    if (parsed) {
      if (parsed.expired || (parsed.expiresUnixSecs !== undefined && Math.floor(Date.now() / 1000) > parsed.expiresUnixSecs)) {
        setErrorGuide(translateErrorToGuide("invalid_pin expired", locale));
        return;
      }
      const primaryIp = parsed.addrs[0] ?? "127.0.0.1";
      const hostFmt = primaryIp.includes(":") ? `[${primaryIp}]` : primaryIp;
      const targetAddr = `${hostFmt}:${parsed.tcpPort}`;
      const hostKey = canonicalHostSessionKey(parsed.hid, targetAddr);
      if (connectingKeysRef.current.has(hostKey)) return;
      const existing = activeSessionsRef.current.find(
        (s) => s.hostKey === hostKey || s.target.toLowerCase() === targetAddr.toLowerCase(),
      );
      if (existing) {
        setQuickPairOpen(false);
        setErrorGuide(
          translateErrorToGuide(
            existing.state === "connecting" ? "session_already_connecting" : "session_already_active",
            locale,
          ),
        );
        return;
      }
      markConnectingKey(hostKey);
      setErrorGuide(null);
      setQuickPairOpen(false);
      try {
        const sid = await launchNativeSession({
          target: targetAddr,
          candidateAddrs: parsed.addrs,
          udpPort: parsed.udpPort,
          hostId: parsed.hid,
          hostName: parsed.hostName ?? null,
          preset: activePresetFallback,
          pin: pinToUse,
          unattendedPassword: quickPassword.length > 0 ? quickPassword : null,
          theme: resolvedTheme,
          locale,
          hudMode: hudDefaultMode,
          keepLauncherOpen: keepLauncherOpen || activeSessionsRef.current.length > 0,
          settings: clientSettings,
        });
        sessionToHostKeyRef.current.set(sid, hostKey);
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } catch (err) {
        unmarkConnectingKey(hostKey);
        setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
      }
      return;
    }

    if (!raw) return;
    const parsedAddr = parseHostAndPort(raw, 48989);
    if (!parsedAddr) return;
    const addr = parsedAddr.formatted;
    const hostKey = canonicalHostSessionKey(null, addr);
    if (connectingKeysRef.current.has(hostKey)) return;
    const existing = activeSessionsRef.current.find(
      (s) => s.hostKey === hostKey || s.target.toLowerCase() === addr.toLowerCase(),
    );
    if (existing) {
      setQuickPairOpen(false);
      setErrorGuide(
        translateErrorToGuide(
          existing.state === "connecting" ? "session_already_connecting" : "session_already_active",
          locale,
        ),
      );
      return;
    }
    markConnectingKey(hostKey);
    const parsedUdp = Number(quickUdpPort);
    const udpPort = Number.isInteger(parsedUdp) && parsedUdp >= 1 && parsedUdp <= 65535 ? parsedUdp : 48990;
    setQuickPairOpen(false);
    try {
      const sid = await launchNativeSession({
        target: addr,
        candidateAddrs: [],
        udpPort,
        hostId: null,
        hostName: null,
        preset: activePresetFallback,
        pin: pinToUse,
        unattendedPassword: quickPassword.length > 0 ? quickPassword : null,
        theme: resolvedTheme,
        locale,
        hudMode: hudDefaultMode,
        keepLauncherOpen: keepLauncherOpen || activeSessionsRef.current.length > 0,
        settings: clientSettings,
      });
      sessionToHostKeyRef.current.set(sid, hostKey);
      void listActiveSessions().then(setActiveSessions).catch(() => {});
    } catch (err) {
      unmarkConnectingKey(hostKey);
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    }
  };

  const handleOpenRemotePeer = (deviceId: string, preferredAddr?: string) => {
    const existing = activeSessionsRef.current.find(
      (s) => s.hostKey === deviceId || (preferredAddr && s.target.includes(preferredAddr)),
    );
    if (existing) {
      void focusNativeSession(existing.sessionId).catch(() => {});
      return;
    }
    const matched = hosts.find((h) => h.hostId === deviceId);
    if (matched) {
      void handleConnectHost(matched);
      return;
    }
    if (preferredAddr) {
      const parsed = parseHostAndPort(preferredAddr, 48989);
      if (parsed) {
        const transientHost: UnifiedHostCardDto = {
          hostId: deviceId,
          shortFingerprint: deviceId.slice(-8).toUpperCase(),
          displayName: parsed.host,
          platformOs: "android",
          linkKind: "lan",
          primaryTcpAddr: parsed.formatted,
          candidateAddrs: [parsed.formatted],
          udpPort: 48989,
          online: true,
          paired: true,
          favorite: false,
          tags: [],
          notes: "",
        };
        void handleConnectHost(transientHost);
        return;
      }
    }
    setPage("hosts");
    toast.pushToast({
      tone: "info",
      title: zh ? "请先在「我的设备」中扫描或添加该设备" : "Scan or add this device in My Devices",
    });
  };

  const handlePinSubmit = async (sixDigits: string) => {
    if (sixDigits.length !== 6) return;
    setPinBusy(true);
    try {
      await submitSessionPin(sixDigits, pinChallenge?.sessionId);
    } catch (err) {
      setPinBusy(false);
      setPinChallenge((prev) =>
        prev ? { ...prev, error: err instanceof Error ? err.message : String(err) } : null,
      );
    }
  };

  const handlePasswordSubmit = async () => {
    if (!passwordValue) return;
    setPinBusy(true);
    try {
      await submitSessionPassword(passwordValue, pinChallenge?.sessionId);
    } catch (err) {
      setPinBusy(false);
      setPinChallenge((prev) =>
        prev ? { ...prev, error: err instanceof Error ? err.message : String(err) } : null,
      );
    }
  };

  const allTags = useMemo(() => collectHostTags(hosts), [hosts]);
  const filteredHosts = useMemo(
    () => filterAddressBook(hosts, hostFilter, search, sortMode),
    [hosts, search, hostFilter, sortMode],
  );
  const hasFilters = Boolean(search.trim()) || hostFilter !== "all";
  const noMatches = hosts.length > 0 && filteredHosts.length === 0;

  const onlineCount = hosts.filter((h) => h.online).length;
  const offlineCount = hosts.length - onlineCount;
  const zh = locale === "zh-CN";
  const hostAutostartSupported = hostOverview?.platform_os
    ? hostOverview.platform_os === "linux"
    : typeof navigator !== "undefined" &&
      /linux/i.test(`${navigator.platform ?? ""} ${navigator.userAgent ?? ""}`) &&
      !/android/i.test(navigator.userAgent ?? "");

  const pinTitle = pinAuthMode === "password"
    ? zh ? "输入无人值守访问密码" : "Enter Unattended Password"
    : t("pin.title");
  const qrTitle = zh ? "扫码或输入配对码连接本机" : "Scan QR or Enter PIN to Connect";

  const cancelPinChallenge = () => {
    const sid = pinChallenge?.sessionId;
    setPinChallenge(null);
    releaseConnectingBySession(sid);
    void cancelNativeSession(sid).then(() =>
      listActiveSessions().then(setActiveSessions).catch(() => {}),
    );
  };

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

  const navItems: Array<{
    id: NavPage;
    label: string;
    Icon: React.FC<{ size?: number }>;
    badge?: string | null;
  }> = [
    {
      id: "hosts",
      label: t("nav.hosts"),
      Icon: Monitor,
      badge: onlineCount > 0 ? String(onlineCount) : null,
    },
    {
      id: "this_device",
      label: t("nav.this_device"),
      Icon: Server,
      badge: null,
    },
    {
      id: "collaboration",
      label: zh ? "跨端协同" : "Collaboration",
      Icon: Layers,
      badge: null,
    },
    {
      id: "settings",
      label: t("nav.settings"),
      Icon: Settings,
      badge: null,
    },
  ];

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
    if (localHost.running) {
      void adminAdapter.updateSettings({ ui_language: next })
        .catch((error) => console.warn("Host language update failed", error));
    }
  };

  const toggleLocalHostCore = useCallback(
    async (forceEnable?: boolean) => {
      setHostActionBusy(true);
      try {
        const wantEnable = forceEnable ?? !localHost.running;
        const nextStatus = wantEnable
          ? await startLocalHostService()
          : await stopLocalHostService();
        lastLocalHostJsonRef.current = JSON.stringify(nextStatus);
        setLocalHost(nextStatus);
        persistClientSettings({
          ...clientSettings,
          ui: { ...clientSettings.ui, allow_remote_control: nextStatus.running },
        });
        if (nextStatus.running) {
          const [ov, pin] = await Promise.all([
            adminAdapter.getOverview().catch(() => null),
            adminAdapter.getPinStatus().catch(() => null),
          ]);
          if (ov) setHostOverview(ov);
          setHostPin(pin);
        } else {
          setHostOverview(null);
          setHostPin(null);
        }
        return nextStatus.running;
      } catch (err) {
        setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
        return false;
      } finally {
        setHostActionBusy(false);
      }
    },
    [adminAdapter, clientSettings, localHost.running, locale, persistClientSettings],
  );

  const handleToggleLocalHost = async (ev?: React.MouseEvent) => {
    ev?.stopPropagation();
    await toggleLocalHostCore();
  };

  const handleToggleAutostart = async () => {
    setHostAutostartBusy(true);
    try {
      const updated = await setHostAutostartService(!hostAutostart);
      setHostAutostart(updated);
    } catch (err) {
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    } finally {
      setHostAutostartBusy(false);
    }
  };

  const copyBannerText = (field: "id" | "pin", text: string) => {
    if (!text) return;
    void (async () => {
      if (field === "pin") {
        await daemonSuppressClipboardText(text);
      }
      await navigator.clipboard?.writeText(text);
    })().catch(() => {});
    setCopiedBannerField(field);
    window.setTimeout(() => setCopiedBannerField((cur) => (cur === field ? null : cur)), 1600);
  };

  useEffect(() => {
    void setTrayLocale(locale).catch((error) => console.warn("Tray language update failed", error));
  }, [locale]);

  // Wire unified system tray menu actions ("toggle_host" and "pin_qr").
  useEffect(() => {
    let cancelled = false;
    let cleanup = () => {};
    void listenTrayActions((action) => {
      if (cancelled) return;
      if (action === "toggle_host") {
        void toggleLocalHostCore();
      } else if (action === "pin_qr") {
        setPage("hosts");
        void (async () => {
          if (!localHost.running && !(await toggleLocalHostCore(true))) return;
          await handleRefreshHostPin();
          setHostQrOpen(true);
        })();
      }
    }).then((unlisten) => {
      if (cancelled) {
        unlisten();
      } else {
        cleanup = unlisten;
      }
    });
    return () => {
      cancelled = true;
      cleanup();
    };
  }, [handleRefreshHostPin, localHost.running, toggleLocalHostCore]);

  const lastConfigWarnRef = useRef<string | null>(null);
  const openQuickPair = useCallback(() => {
    setQuickInput("");
    setQuickUdpPort("48990");
    setQuickPin("");
    setQuickPassword("");
    setQuickParsed(null);
    setQuickPairOpen(true);
  }, []);

  // Sync user's persisted floating-toast preferences (`top_right` / `bottom_right` + duration)
  // into the global ToastViewport whenever client settings load or change.
  const toastPositionPref =
    clientSettings.notifications?.toast_position === "bottom_right" ? "bottom_right" : "top_right";
  const toastDurationPref =
    typeof clientSettings.notifications?.toast_duration_secs === "number"
      ? clientSettings.notifications.toast_duration_secs
      : 5;
  useEffect(() => {
    toast.configure({
      position: toastPositionPref,
      durationSecs: toastDurationPref,
    });
  }, [toast, toastDurationPref, toastPositionPref]);

  // Route connection/action errors into floating corner toasts instead of pushing main content down.
  useEffect(() => {
    if (!errorGuide) return;
    toast.pushToast({
      id: "launcher-error-guide",
      guide: errorGuide,
      onGuidePrimaryAction: (kind) => {
        if (kind === "switch_saver") {
          persistClientSettings({
            ...clientSettings,
            video: {
              ...clientSettings.video,
              width: 1280,
              height: 720,
              fps: 60,
              bitrate_kbps: 12_000,
              chroma: "yuv420",
            },
          });
        } else if (kind === "open_health") {
          setPage("this_device");
        } else if (kind === "open_collaboration") {
          setPage("collaboration");
        } else if (kind === "open_pin") {
          openQuickPair();
        } else {
          void refreshHosts();
        }
      },
    });
    setErrorGuide(null);
  }, [clientSettings, errorGuide, openQuickPair, persistClientSettings, refreshHosts, toast]);

  // Route non-blocking video/bitrate configuration hints into a floating warn toast.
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

  return (
    <div className="pl-app-shell" data-collapsed={sidebarCollapsed ? "true" : "false"}>
      {/* Left Navigation Sidebar (Collapses cleanly to 66px icon rail, becomes top header on <=720px) */}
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
                    onClick={() => {
                      setSettingsCategory("general");
                      setUpdateRequest(updateAvailableVer ? "show" : "check");
                      setPage("settings");
                    }}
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

          {/* Quick Search / Pair Shortcut */}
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
              <kbd className="pl-kbd">{/Mac/.test(navigator.platform) ? "⌘K" : "Ctrl+K"}</kbd>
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

          {/* Compact mobile-only header controls */}
          <div style={{ display: "none" }} className="pl-mobile-top-actions" />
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

          {/* Local Host Dock Card */}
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
                    <span
                      style={{
                        color: "var(--text-primary)",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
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
                onClick={(ev) => void handleToggleLocalHost(ev)}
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

      {/* Main Independent Scrollable Viewport */}
      <main ref={mainScrollRef} className="pl-main-scroll">
        {/* Page 1: Hosts — Precision Command Bar + Unified Filter/Sort/View Toolbar + 2-Tier Host Cards */}
        {page === "hosts" && (
          <div className="pl-main-pad pl-view-enter">
            {/* Top Precision Header Bar */}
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

            {/* Unified Workbench Banner: "This Device" Remote-Control Control Strip */}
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
                border: localHost.running
                  ? "1px solid rgb(16 185 129 / 0.34)"
                  : "1px solid var(--border-subtle)",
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
                      <span
                        className="pl-status-radar"
                        data-live={localHost.running ? "true" : "false"}
                        aria-hidden="true"
                      />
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
                          onClick={() => void handleRefreshHostPin()}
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
                        onClick={() => void handleRefreshHostPin()}
                        style={{ fontSize: "12px" }}
                      >
                        <KeyRound size={13} aria-hidden="true" />
                        <span>{zh ? "生成 6 位配对码" : "New 6-Digit PIN"}</span>
                      </Button>
                    )}

                    <Button
                      type="button"
                      className="pl-btn"
                      onClick={() => {
                        if (!hostPin?.active) {
                          void handleRefreshHostPin();
                        }
                        setHostQrOpen(true);
                      }}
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
                  onClick={(ev) => void handleToggleLocalHost(ev)}
                  className={localHost.running ? "pl-btn pl-btn-primary" : "pl-btn"}
                  style={{
                    fontSize: "12.5px",
                    gap: "8px",
                    paddingInline: "12px",
                  }}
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

            {pendingApproval && (
              <div
                role="status"
                style={{
                  display: "flex",
                  flexWrap: "wrap",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: "10px",
                  padding: "12px 16px",
                  borderRadius: "var(--radius-md)",
                  border: "1px solid var(--status-derp)",
                  background: "var(--status-derp-soft)",
                  color: "var(--text-primary)",
                }}
              >
                <div style={{ fontSize: "13px" }}>
                  <strong>{pendingApproval.hostName}</strong> —{" "}
                  {zh
                    ? "正在等待被控端操作者审批本次接入请求（30 秒内）…"
                    : "Waiting for host operator to approve this connection (30s)…"}
                </div>
                <Button
                  type="button"
                  className="pl-btn"
                  onClick={() => {
                    const sid = pendingApproval.sessionId;
                    setPendingApproval(null);
                    releaseConnectingBySession(sid);
                    void cancelNativeSession(sid).then(() =>
                      listActiveSessions().then(setActiveSessions).catch(() => {}),
                    );
                  }}
                >
                  {t("pin.cancel")}
                </Button>
              </div>
            )}

            {activeSessions.length > 0 && (
              <div
                style={{
                  display: "flex",
                  flexWrap: "wrap",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: "8px",
                  padding: "10px 14px",
                  borderRadius: "var(--radius-md)",
                  border: "1px solid rgb(16 185 129 / 0.28)",
                  background: "var(--bg-surface)",
                  fontSize: "12.5px",
                }}
              >
                <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
                  <span className="pl-status-radar" data-live="true" style={{ color: "var(--status-lan)" }} aria-hidden="true" />
                  <span style={{ fontWeight: 600 }}>
                    {zh
                      ? `活动远控会话 (${activeSessions.length})`
                      : `Active Sessions (${activeSessions.length})`}
                  </span>
                  {activeSessions.map((s) => (
                    <span
                      key={s.sessionId}
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        gap: "6px",
                        padding: "3px 9px",
                        borderRadius: "999px",
                        border: "1px solid var(--border-subtle)",
                        background: "var(--bg-elevated)",
                        fontSize: "12px",
                      }}
                    >
                      <Button
                        type="button"
                        onClick={() => void focusNativeSession(s.sessionId)}
                        title={zh ? `点击切换回「${s.hostName}」远控窗口` : `Focus ${s.hostName} stream window`}
                        style={{
                          border: "none",
                          background: "transparent",
                          padding: 0,
                          color: "inherit",
                          font: "inherit",
                          fontWeight: 540,
                          cursor: "pointer",
                        }}
                      >
                        {s.hostName}
                      </Button>
                      {s.state === "connecting" && (
                        <span style={{ fontSize: "10.5px", color: "var(--status-derp)", fontWeight: 600 }}>
                          {zh ? "连接中…" : "Connecting…"}
                        </span>
                      )}
                      <Button
                        type="button"
                        className="pl-btn pl-btn-ghost"
                        aria-label={zh ? `断开 ${s.hostName}` : `Disconnect ${s.hostName}`}
                        style={{ padding: "0 2px", minInlineSize: "18px", minBlockSize: "18px" }}
                        onClick={() => {
                          releaseConnectingBySession(s.sessionId);
                          void cancelNativeSession(s.sessionId).then(() =>
                            listActiveSessions().then(setActiveSessions).catch(() => {}),
                          );
                        }}
                      >
                        <X size={11} aria-hidden="true" />
                      </Button>
                    </span>
                  ))}
                </div>
              </div>
            )}

            {/* Unified Single-Row Search, Filter, Sort & Grid/List Toolbar */}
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
                          setQuickInput(v.trim());
                          setQuickParsed(parsed);
                          setQuickPin(parsed.pin ?? "");
                          setQuickPassword("");
                          setQuickUdpPort(String(parsed.udpPort));
                          setSearch("");
                          setQuickPairOpen(true);
                          return;
                        }
                      }
                      setSearch(v);
                    }}
                    placeholder={t("hosts.search_placeholder")}
                    style={{
                      paddingInlineStart: "33px",
                      minBlockSize: "32px",
                      fontSize: "12.5px",
                    }}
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

              {/* Sort & View Switcher */}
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
                      onConnect={(h, appId) => void handleConnectHost(h, null, appId)}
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
                      onConfigure={(h) => setEditingHost(h)}
                      onWake={(h) => {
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
                      }}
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
                  );
                })}
              </div>
            )}
            <AndroidHostHelper zh={zh} />
          </div>
        )}

        {/* Page 2: This Device (Local Host Hero Control + Full-Width Host Admin Console) */}
        {page === "this_device" && (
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
                    onClick={() => void handleToggleAutostart()}
                    title={
                      zh
                        ? "控制 systemd --user prismlink.service 开机自动启动本机被控服务"
                        : "Enable or disable systemd --user prismlink.service autostart on login"
                    }
                    style={{ fontSize: "12.5px" }}
                  >
                    <span>{zh ? "开机自动被控" : "Autostart Host"}</span>
                    <span
                      className="font-mono"
                      style={{
                        fontSize: "11px",
                        color: hostAutostart ? "var(--status-lan)" : "var(--text-muted)",
                      }}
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
                    onClick={(ev) => void handleToggleLocalHost(ev)}
                  >
                    <Square size={12} fill="currentColor" aria-hidden="true" />
                    <span>{zh ? "停止本机服务" : "Stop Host"}</span>
                  </Button>
                ) : (
                  <Button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={hostActionBusy}
                    onClick={(ev) => void handleToggleLocalHost(ev)}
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
                onOpenSettings={(cat) => {
                  if (cat) setSettingsCategory(cat);
                  setPage("settings");
                }}
                onOpenCollaboration={(deviceId) => {
                  setCollabFocusDeviceId(deviceId ?? null);
                  setPage("collaboration");
                }}
                onPickFile={daemonPickFile}
                onAdminPortRebound={() => {
                  window.setTimeout(() => void refreshLocalHost(), 250);
                }}
              />
            )}
          </div>
        )}

        {/* Keep the approval listener active independently of the page and the local host. */}
        <DesktopCollaborationPanel
          zh={zh}
          visible={page === "collaboration"}
          navigate={setPage}
          discoveredHosts={hosts}
          focusDeviceId={collabFocusDeviceId}
          onOpenRemotePeer={handleOpenRemotePeer}
        />

        {/* Page 4: Unified Settings Center */}
        {page === "settings" && (
          <div className="pl-main-pad pl-view-enter">
            <UnifiedSettingsCenter
              settings={clientSettings}
              onChange={persistClientSettings}
              audioDevices={audioDevices}
              cameras={cameras}
              localMonitors={localMonitors}
              onRefreshLocalMonitors={() => {
                void listLocalMonitors().then(setLocalMonitors).catch(() => {});
              }}
              macosAccessibility={macosAccessibility}
              onCheckMacosAccessibility={() => {
                void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
              }}
              onRequestMacosAccessibility={() => {
                void requestMacosAccessibility()
                  .then((res) => {
                    setMacosAccessibility(res);
                    if (!res.granted) {
                      window.setTimeout(() => {
                        void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
                      }, 3000);
                    }
                  })
                  .catch(() => {});
              }}
              onResetMacosAccessibility={() => {
                void resetMacosAccessibility()
                  .then((res) => {
                    setMacosAccessibility(res);
                    if (!res.granted) {
                      window.setTimeout(() => {
                        void checkMacosAccessibility().then(setMacosAccessibility).catch(() => {});
                      }, 3000);
                    }
                  })
                  .catch(() => {});
              }}
              initialCategory={settingsCategory}
              onUpdatesReady={updateRequest ? () => {
                setUpdateRequest(null);
                window.dispatchEvent(new CustomEvent(TRIGGER_UPDATE_CHECK_EVENT, {
                  detail: { showStable: updateRequest === "show" },
                }));
              } : undefined}
              localHostRunning={localHost.running}
              localHostBusy={hostActionBusy}
              onEnableLocalHost={() => void toggleLocalHostCore(true)}
              hostAutostart={hostAutostart}
              hostAutostartBusy={hostAutostartBusy}
              onToggleHostAutostart={hostAutostartSupported ? () => void handleToggleAutostart() : undefined}
              adminAdapter={adminAdapter}
              onNavigateToTrustedDevices={() => setPage("this_device")}
              onAdminPortRebound={() => {
                window.setTimeout(() => void refreshLocalHost(), 250);
              }}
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
              onCheckAppUpdate={(includePre) => checkAppUpdate(includePre, "desktop")}
              onOpenExternalUrl={openExternalUrl}
            />
          </div>
        )}
      </main>

      {/* Compact Mobile Bottom Navigation Bar (<= 720px) */}
      <nav aria-label={zh ? "移动底部导航" : "Mobile navigation"} className="pl-mobile-bottom-nav">
        {navItems.map(({ id, label, Icon }) => {
          const active = page === id;
          return (
            <Button
              key={id}
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-current={active ? "page" : undefined}
              onClick={() => setPage(id)}
              style={{
                flexDirection: "column",
                gap: "3px",
                padding: "6px 4px",
                fontSize: "11px",
                fontWeight: active ? 600 : 500,
                color: active ? "var(--accent-text)" : "var(--text-muted)",
                background: active ? "var(--accent-soft)" : "transparent",
              }}
            >
              <Icon size={17} />
              <span>{label}</span>
            </Button>
          );
        })}
      </nav>

      {/* Per-Host Override & Endpoint Management Slide-Over Drawer (Native <dialog>) */}
      <HostOverrideDrawer
        host={editingHost}
        value={editingHost ? clientSettings.host_overrides[editingHost.hostId] ?? {} : {}}
        profiles={clientSettings.profiles ?? []}
        onChange={(nextOv) => {
          if (!editingHost) return;
          persistClientSettings({
            ...clientSettings,
            host_overrides: {
              ...clientSettings.host_overrides,
              [editingHost.hostId]: nextOv,
            },
          });
        }}
        onClear={() => {
          if (!editingHost) return;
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

      {/* Native Modal <dialog> 1: Dynamic 6-Box PIN / Unattended Password Challenge */}
      <Modal open={pinChallenge !== null} onClose={cancelPinChallenge} label={pinTitle}>
        <div style={{ display: "grid", gap: "16px", padding: "22px 24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
              <span className="pl-section-icon">
                <KeyRound size={15} aria-hidden="true" />
              </span>
              <h2 id="launcher-pin-title" style={{ margin: 0, fontSize: "16.5px", fontWeight: 600 }}>
                {pinTitle}
              </h2>
            </div>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={t("common.close")}
              onClick={cancelPinChallenge}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </Button>
          </div>

          <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {pinChallenge
              ? `${pinChallenge.hostName} (${pinChallenge.fingerprint}) — ${
                  pinAuthMode === "password"
                    ? zh
                      ? "使用主机配置的固定访问密码（Argon2id 验证）"
                      : "Authenticate with the host's configured unattended password"
                    : t("pin.subtitle")
                }`
              : t("pin.subtitle")}
          </p>

          {pinChallenge?.unattendedPasswordAccepted && (
            <div className="pl-segmented" style={{ inlineSize: "100%" }}>
              <Button
                type="button"
                className="pl-segmented-btn"
                aria-pressed={pinAuthMode === "pin"}
                style={{ flex: 1 }}
                onClick={() => setPinAuthMode("pin")}
              >
                {zh ? "6 位一次性配对码" : "6-Digit PIN"}
              </Button>
              <Button
                type="button"
                className="pl-segmented-btn"
                aria-pressed={pinAuthMode === "password"}
                style={{ flex: 1 }}
                onClick={() => setPinAuthMode("password")}
              >
                {zh ? "无人值守密码" : "Unattended Password"}
              </Button>
            </div>
          )}

          {pinAuthMode === "pin" ? (
            <PinSixBox
              value={pinValue}
              onChange={setPinValue}
              onComplete={(six) => void handlePinSubmit(six)}
              disabled={pinBusy}
              error={Boolean(pinChallenge?.error)}
            />
          ) : (
            <Input
              type="password"
              visibilityToggle={false}
              nativeAppearance
              className="pl-input"
              value={passwordValue}
              disabled={pinBusy}
              placeholder={zh ? "输入无人值守密码…" : "Enter unattended password…"}
              onChange={(ev) => setPasswordValue(ev.target.value)}
              onKeyDown={(ev) => {
                if (ev.key === "Enter" && passwordValue.length > 0 && !pinBusy) {
                  void handlePasswordSubmit();
                }
              }}
            />
          )}

          {pinChallenge?.error && (
            <div style={{ fontSize: "12.5px", color: "var(--status-danger)" }}>
              {translateErrorToGuide(pinChallenge.error, locale).title}
            </div>
          )}

          <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
            <Button
              type="button"
              className="pl-btn"
              onClick={cancelPinChallenge}
            >
              {t("pin.cancel")}
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={
                pinBusy ||
                (pinAuthMode === "pin" ? pinValue.length !== 6 : passwordValue.length === 0)
              }
              onClick={() =>
                void (pinAuthMode === "pin" ? handlePinSubmit(pinValue) : handlePasswordSubmit())
              }
            >
              {pinBusy ? t("pin.verifying") : t("pin.submit")}
            </Button>
          </div>
        </div>
      </Modal>

      {/* Native Modal <dialog> 2: Quick Pair */}
      <Modal open={quickPairOpen} onClose={() => setQuickPairOpen(false)} label={t("hosts.add_pair")}>
        <div style={{ display: "grid", gap: "16px", padding: "22px 24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
              <span className="pl-section-icon">
                <Plus size={15} aria-hidden="true" />
              </span>
              <h2 id="quick-pair-title" style={{ margin: 0, fontSize: "16.5px", fontWeight: 600 }}>
                {t("hosts.add_pair")}
              </h2>
            </div>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={t("common.close")}
              onClick={() => setQuickPairOpen(false)}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </Button>
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 104px", gap: "10px" }}>
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                {t("pin.paste_uri")}
              </span>
              <Input
                type="text"
                className="pl-input font-mono"
                value={quickInput}
                onChange={(ev) => {
                  const v = ev.target.value;
                  setQuickInput(v);
                  const parsed = parsePairUri(v);
                  setQuickParsed(parsed);
                  setQuickPin(parsed?.pin ?? "");
                  setQuickPassword("");
                  if (parsed?.udpPort) setQuickUdpPort(String(parsed.udpPort));
                }}
                placeholder={
                  zh
                    ? "prismlink://pair?v=1&hid=... 或 192.168.1.100:48989"
                    : "prismlink://pair?v=1&hid=... or 192.168.1.100:48989"
                }
              />
            </label>

            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                {zh ? "UDP 端口" : "UDP Port"}
              </span>
              <Input
                type="number"
                className="pl-input font-mono"
                min={1}
                max={65535}
                value={quickUdpPort}
                onChange={(ev) => setQuickUdpPort(ev.target.value)}
                placeholder="48990"
              />
            </label>
          </div>

          {quickParsed && (
            <div
              style={{
                padding: "10px 12px",
                borderRadius: "var(--radius-md)",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-elevated)",
                fontSize: "12px",
                color: "var(--text-secondary)",
              }}
            >
              <strong>{quickParsed.hostName ?? "PrismLink Host"}</strong> ·{" "}
              <span className="font-mono">{quickParsed.addrs.join(", ") || "LAN"}</span>
            </div>
          )}

          <details key={quickParsed ? "uri" : "manual"} open={!!quickParsed?.pin}>
            <summary style={{ cursor: "pointer", fontSize: "13px" }}>
              {zh ? "填写配对码或访问密码（可选）" : "Enter a PIN or password (optional)"}
            </summary>
            <div style={{ display: "grid", gap: "12px", marginTop: "10px" }}>
              <div style={{ display: "grid", gap: "7px" }}>
                <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                  {zh ? "远控配对码" : "Remote access PIN"}
                </span>
                <PinSixBox
                  value={quickPin}
                  onChange={(value) => {
                    setQuickPin(value);
                    if (value) setQuickPassword("");
                  }}
                  onPairUriPasted={(parsed) => {
                    setQuickParsed(parsed);
                    setQuickPin(parsed.pin ?? "");
                    setQuickPassword("");
                    setQuickUdpPort(String(parsed.udpPort));
                    if (!parsed.addrs.length) setQuickInput("");
                    else setQuickInput(`${parsed.addrs[0]}:${parsed.tcpPort}`);
                  }}
                  autoFocus={false}
                />
              </div>

              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                  {zh ? "无人值守密码（可选，与 6 位 PIN 二选一）" : "Unattended Password (optional alternative to PIN)"}
                </span>
                <Input
                  type="password"
                  visibilityToggle={false}
                  nativeAppearance
                  className="pl-input"
                  value={quickPassword}
                  onChange={(ev) => {
                    setQuickPassword(ev.target.value);
                    if (ev.target.value) setQuickPin("");
                  }}
                  placeholder={zh ? "若主机配置了固定密码可直接输入…" : "Optional host unattended password…"}
                />
              </label>
            </div>
          </details>
          <small style={{ color: "var(--text-secondary)" }}>
            {zh
              ? "已配对的设备可直接连接。首次连接或解除配对后，按对方提示完成验证。"
              : "Connect directly to paired devices. Complete verification if prompted for a new or revoked pairing."}
          </small>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
            <Button type="button" className="pl-btn" onClick={() => setQuickPairOpen(false)}>
              {t("pin.cancel")}
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={!quickInput.trim() || (quickPin.length > 0 && quickPin.length !== 6)}
              onClick={() => void handleQuickPairSubmit()}
            >
              {t("hosts.connect")}
            </Button>
          </div>
        </div>
      </Modal>

      {/* Native <dialog> for Workbench QR Pairing & 6-Digit PIN */}
      <Modal
        open={hostQrOpen}
        onClose={() => setHostQrOpen(false)}
        label={qrTitle}
        dismissOutside={false}
        style={{ inlineSize: "min(460px, calc(100vw - 2rem))" }}
      >
        <div style={{ padding: "20px", display: "grid", gap: "14px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
            <div>
              <h2 style={{ margin: 0, fontSize: "16px", fontWeight: 700 }}>
                {qrTitle}
              </h2>
              <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                {hostOverview?.host_name ?? "PrismLink"}
                {hostOverview?.short_fingerprint ? ` · ID ${hostOverview.short_fingerprint}` : ""}
              </div>
            </div>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={t("common.close")}
              onClick={() => setHostQrOpen(false)}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </Button>
          </div>

          <QrPairingPanel
            status={hostPin}
            busy={hostPinBusy}
            onGenerate={() => void handleRefreshHostPin()}
            onBeforeCopy={daemonSuppressClipboardText}
          />
        </div>
      </Modal>
    </div>
  );
};
