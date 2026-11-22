import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Headphones,
  Monitor,
  Play,
  Plus,
  RefreshCw,
  Search,
  Server,
  Settings,
  Square,
  X,
} from "lucide-react";
import {
  ClientSettingsView,
  ErrorGuideCard,
  HostAdminConsole,
  HostCard,
  HostOverrideDrawer,
  PinSixBox,
  PrismLinkLogo,
  ProfileDropdown,
  defaultClientSettings,
  formatShortVideoBadge,
  hasUrlLocaleOverride,
  hasUrlThemeOverride,
  parsePairUri,
  translateErrorToGuide,
  usePrismUi,
  type AdminTab,
  type ClientSettings,
  type ClientSettingsTab,
  type HostOverrideSettings,
  type HudDisplayMode,
  type HumanErrorGuide,
  type LocalAudioDevicesDto,
  type LocalCameraDto,
  type LocaleMode,
  type ParsedPairUri,
  type ScenePresetId,
  type ThemeMode,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import {
  type LocalHostServiceStatus,
  cancelNativeSession,
  createLocalHostAdminAdapter,
  exportClientSettings,
  getClientSettings,
  getLocalHostStatus,
  importClientSettings,
  launchNativeSession,
  listDiscoveredHosts,
  listLocalAudioDevices,
  listLocalCameras,
  listenSessionEvents,
  removeKnownHost,
  resetClientSettings,
  saveClientSettings,
  startLocalHostService,
  stopLocalHostService,
  submitSessionPin,
  updateKnownHost,
  wakeHostByMac,
} from "./tauriBridge";

type NavPage = "hosts" | "this_device" | "audio_input" | "settings";

function resolveInitialNav(): { page: NavPage; settingsTab: ClientSettingsTab; adminTab?: AdminTab } {
  if (typeof window === "undefined") {
    return { page: "hosts", settingsTab: "video" };
  }
  const h = window.location.hash.replace("#", "");
  if (h === "this_device") return { page: "this_device", settingsTab: "video" };
  if (h.startsWith("admin=")) {
    return {
      page: "this_device",
      settingsTab: "video",
      adminTab: h.slice("admin=".length) as AdminTab,
    };
  }
  if (h === "audio_input") return { page: "audio_input", settingsTab: "audio" };
  if (h === "settings") return { page: "settings", settingsTab: "video" };
  if (h.startsWith("settings=")) {
    return {
      page: "settings",
      settingsTab: h.slice("settings=".length) as ClientSettingsTab,
    };
  }
  return { page: "hosts", settingsTab: "video" };
}

function hasAnyOverride(ov?: HostOverrideSettings): boolean {
  if (!ov) return false;
  return Object.values(ov).some((v) => v !== null && v !== undefined);
}

export const App: React.FC = () => {
  const { locale, resolvedTheme, setThemeMode, setLocaleMode, t } = usePrismUi();

  const initialNav = useMemo(resolveInitialNav, []);
  const [page, setPage] = useState<NavPage>(initialNav.page);
  const [settingsTab, setSettingsTab] = useState<ClientSettingsTab>(initialNav.settingsTab);
  const [adminInitialTab] = useState<AdminTab | undefined>(initialNav.adminTab);

  const [hosts, setHosts] = useState<UnifiedHostCardDto[]>([]);
  const [search, setSearch] = useState("");
  const [clientSettings, setClientSettings] = useState<ClientSettings>(defaultClientSettings);
  const [audioDevices, setAudioDevices] = useState<LocalAudioDevicesDto>({ outputs: [], inputs: [] });
  const [cameras, setCameras] = useState<LocalCameraDto[]>([]);
  const [editingHost, setEditingHost] = useState<UnifiedHostCardDto | null>(null);

  const [connectingHostId, setConnectingHostId] = useState<string | null>(null);
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);
  const [localHost, setLocalHost] = useState<LocalHostServiceStatus>({
    running: false,
    adminPort: null,
    managedBy: "stopped",
  });
  const [hostActionBusy, setHostActionBusy] = useState(false);

  const pinDialogRef = useRef<HTMLDialogElement | null>(null);
  const quickPairDialogRef = useRef<HTMLDialogElement | null>(null);
  const searchInputRef = useRef<HTMLInputElement | null>(null);

  const [pinChallenge, setPinChallenge] = useState<{
    hostName: string;
    fingerprint: string;
    error: string | null;
  } | null>(null);
  const [pinValue, setPinValue] = useState("");
  const [pinBusy, setPinBusy] = useState(false);

  const [quickInput, setQuickInput] = useState("");
  const [quickUdpPort, setQuickUdpPort] = useState("48990");
  const [quickPin, setQuickPin] = useState("");
  const [quickParsed, setQuickParsed] = useState<ParsedPairUri | null>(null);

  const adminAdapter = useMemo(() => createLocalHostAdminAdapter(), []);

  const persistClientSettings = useCallback((next: ClientSettings) => {
    setClientSettings(next);
    void saveClientSettings(next).catch(() => {});
  }, []);

  const activeProfile = useMemo(
    () => (clientSettings.profiles ?? []).find((p) => p.id === clientSettings.active_profile_id) ?? null,
    [clientSettings.profiles, clientSettings.active_profile_id],
  );
  const activePresetFallback: ScenePresetId =
    clientSettings.video.chroma === "yuv444" ? "sharp_office" : "fps_competitive";

  const refreshHosts = useCallback(async () => {
    try {
      const items = await listDiscoveredHosts();
      setHosts(items);
    } catch (err) {
      setErrorGuide(translateErrorToGuide(String(err), locale));
    }
  }, [locale]);

  const refreshLocalHost = useCallback(async () => {
    try {
      setLocalHost(await getLocalHostStatus());
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    void getClientSettings()
      .then((loaded) => {
        setClientSettings(loaded);
        if (!hasUrlThemeOverride()) {
          const tVal = loaded.ui.theme;
          if (tVal === "system" || tVal === "dark" || tVal === "light") {
            setThemeMode(tVal as ThemeMode);
          }
        }
        if (!hasUrlLocaleOverride()) {
          const lVal = loaded.ui.locale;
          if (lVal === "system" || lVal === "zh-CN" || lVal === "en") {
            setLocaleMode(lVal as LocaleMode);
          }
        }
      })
      .catch(() => {});
    void listLocalAudioDevices().then(setAudioDevices).catch(() => {});
    void listLocalCameras().then(setCameras).catch(() => {});
    void refreshHosts();
    void refreshLocalHost();
    const localTimer = window.setInterval(() => {
      void refreshLocalHost();
    }, 4000);
    const hostsTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        void refreshHosts();
      }
    }, 8000);
    return () => {
      window.clearInterval(localTimer);
      window.clearInterval(hostsTimer);
    };
  }, [refreshHosts, refreshLocalHost, setThemeMode, setLocaleMode]);

  // Global Cmd/Ctrl+K shortcut for search / pasting pair links
  useEffect(() => {
    const onKey = (ev: KeyboardEvent) => {
      if ((ev.metaKey || ev.ctrlKey) && ev.key.toLowerCase() === "k") {
        ev.preventDefault();
        setPage("hosts");
        window.setTimeout(() => searchInputRef.current?.focus(), 20);
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);

  // Preview hash hooks for automated visual testing (`#modal=pin`, `#modal=error`, `#drawer=override`)
  useEffect(() => {
    const h = window.location.hash;
    if (h === "#modal=pin") {
      setPinChallenge({
        hostName: "Linux-Desktop",
        fingerprint: "7A4B-9C12",
        error: null,
      });
      window.setTimeout(() => {
        if (pinDialogRef.current && !pinDialogRef.current.open) {
          pinDialogRef.current.showModal();
        }
      }, 40);
    } else if (h === "#modal=error") {
      setErrorGuide(translateErrorToGuide("tailscale derp relay active", locale));
    } else if (h === "#drawer=override" && hosts.length > 0 && !editingHost) {
      setEditingHost(hosts[0]);
    }
  }, [locale, hosts, editingHost]);

  // Subscribe to JSON-Lines session events forwarded from Tauri Rust backend
  useEffect(() => {
    let cleanup = () => {};
    void listenSessionEvents((ev) => {
      if (ev.ev === "pin_required") {
        setPinBusy(false);
        setPinValue("");
        setPinChallenge({
          hostName: ev.host_name ?? "PrismLink Host",
          fingerprint: ev.fingerprint ?? "",
          error: null,
        });
        if (pinDialogRef.current && !pinDialogRef.current.open) {
          pinDialogRef.current.showModal();
        }
      } else if (ev.ev === "pin_rejected") {
        setPinBusy(false);
        setPinValue("");
        setPinChallenge((prev) => ({
          hostName: prev?.hostName ?? "PrismLink Host",
          fingerprint: prev?.fingerprint ?? "",
          error: ev.reason ?? "invalid_pin",
        }));
        if (pinDialogRef.current && !pinDialogRef.current.open) {
          pinDialogRef.current.showModal();
        }
      } else if (ev.ev === "handshake_accepted") {
        setPinBusy(false);
        setPinChallenge(null);
        pinDialogRef.current?.close();
        quickPairDialogRef.current?.close();
        setConnectingHostId(null);
        void refreshHosts();
        if (ev.link_profile?.toLowerCase().includes("derp") && clientSettings.ui.show_connection_warnings) {
          setErrorGuide(translateErrorToGuide("tailscale derp relay", locale));
        } else {
          setErrorGuide(null);
        }
      } else if (ev.ev === "error") {
        setPinBusy(false);
        setConnectingHostId(null);
        pinDialogRef.current?.close();
        setErrorGuide(translateErrorToGuide(ev.message ?? ev.code ?? "error", locale));
      } else if (ev.ev === "disconnected") {
        setPinBusy(false);
        setConnectingHostId(null);
        setPinChallenge(null);
        pinDialogRef.current?.close();
        void refreshHosts();
      }
    }).then((fn) => {
      cleanup = fn;
    });
    return () => cleanup();
  }, [locale, clientSettings.ui.show_connection_warnings, refreshHosts]);

  const hudDefaultMode: HudDisplayMode =
    clientSettings.ui.hud_default_mode === "hidden" ||
    clientSettings.ui.hud_default_mode === "status_dot" ||
    clientSettings.ui.hud_default_mode === "detailed_bar"
      ? clientSettings.ui.hud_default_mode
      : "micro_pill";

  const handleConnectHost = async (host: UnifiedHostCardDto, pinOverride?: string | null) => {
    if (!host.primaryTcpAddr) return;
    setConnectingHostId(host.hostId);
    setErrorGuide(null);
    const ov = clientSettings.host_overrides[host.hostId];
    const boundProfile = ov?.profile_id
      ? (clientSettings.profiles ?? []).find((p) => p.id === ov.profile_id) ?? null
      : null;
    const effChroma = ov?.chroma ?? boundProfile?.video.chroma ?? clientSettings.video.chroma;
    const effectivePreset: ScenePresetId =
      effChroma === "yuv444" ? "sharp_office" : "fps_competitive";
    try {
      await launchNativeSession({
        target: host.primaryTcpAddr,
        candidateAddrs: host.candidateAddrs,
        udpPort: host.udpPort,
        hostId: host.hostId,
        hostName: host.displayName,
        preset: effectivePreset,
        pin: pinOverride ?? null,
        theme: resolvedTheme,
        locale,
        hudMode: hudDefaultMode,
        settings: clientSettings,
      });
    } catch (err) {
      setConnectingHostId(null);
      setErrorGuide(
        translateErrorToGuide(err instanceof Error ? err.message : String(err), locale, {
          hasWolMac: Boolean(host.wolMac),
        }),
      );
    }
  };

  const handleQuickPairSubmit = async (overridePin?: string) => {
    const raw = quickInput.trim();
    const parsed = parsePairUri(raw);
    const pinToUse = (overridePin ?? quickPin).replace(/\D/g, "") || parsed?.pin || null;

    if (parsed) {
      if (parsed.expired) {
        setErrorGuide(translateErrorToGuide("invalid_pin expired", locale));
        return;
      }
      const primaryIp = parsed.addrs[0] ?? "127.0.0.1";
      const hostFmt = primaryIp.includes(":") ? `[${primaryIp}]` : primaryIp;
      setErrorGuide(null);
      quickPairDialogRef.current?.close();
      try {
        await launchNativeSession({
          target: `${hostFmt}:${parsed.tcpPort}`,
          candidateAddrs: parsed.addrs,
          udpPort: parsed.udpPort,
          hostId: parsed.hid,
          hostName: parsed.hostName ?? null,
          preset: activePresetFallback,
          pin: pinToUse,
          theme: resolvedTheme,
          locale,
          hudMode: hudDefaultMode,
          settings: clientSettings,
        });
      } catch (err) {
        setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
      }
      return;
    }

    if (!raw) return;
    const addr = raw.includes(":") ? raw : `${raw}:48989`;
    const parsedUdp = Number(quickUdpPort);
    const udpPort = Number.isInteger(parsedUdp) && parsedUdp >= 1 && parsedUdp <= 65535 ? parsedUdp : 48990;
    quickPairDialogRef.current?.close();
    try {
      await launchNativeSession({
        target: addr,
        candidateAddrs: [],
        udpPort,
        hostId: null,
        hostName: null,
        preset: activePresetFallback,
        pin: pinToUse,
        theme: resolvedTheme,
        locale,
        hudMode: hudDefaultMode,
        settings: clientSettings,
      });
    } catch (err) {
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    }
  };

  const handlePinSubmit = async (sixDigits: string) => {
    if (sixDigits.length !== 6) return;
    setPinBusy(true);
    try {
      await submitSessionPin(sixDigits);
    } catch (err) {
      setPinBusy(false);
      setPinChallenge((prev) =>
        prev ? { ...prev, error: err instanceof Error ? err.message : String(err) } : null,
      );
    }
  };

  const filteredHosts = useMemo(() => {
    const q = search.trim().toLowerCase();
    if (!q) return hosts;
    return hosts.filter(
      (h) =>
        h.displayName.toLowerCase().includes(q) ||
        h.shortFingerprint.toLowerCase().includes(q) ||
        (h.primaryTcpAddr ?? "").toLowerCase().includes(q),
    );
  }, [hosts, search]);

  const onlineCount = hosts.filter((h) => h.online).length;
  const offlineCount = hosts.length - onlineCount;
  const zh = locale === "zh-CN";

  const navItems: Array<{ id: NavPage; label: string; Icon: React.FC<{ size?: number }> }> = [
    { id: "hosts", label: t("nav.hosts"), Icon: Monitor },
    { id: "this_device", label: t("nav.this_device"), Icon: Server },
    { id: "audio_input", label: t("nav.audio_input"), Icon: Headphones },
    { id: "settings", label: t("nav.settings"), Icon: Settings },
  ];

  return (
    <div className="pl-app-shell">
      <aside className="pl-sidebar">
        <div className="pl-sidebar-top">
          <div style={{ display: "flex", alignItems: "center", gap: "10px", paddingInline: "8px" }}>
            <PrismLinkLogo size={28} />
            <div>
              <div style={{ fontWeight: 700, fontSize: "14.5px", letterSpacing: "-0.02em" }}>
                PrismLink
              </div>
              <div className="font-mono" style={{ fontSize: "10.5px", color: "var(--text-muted)" }}>
                v0.1.0
              </div>
            </div>
          </div>

          <nav aria-label="Primary navigation" className="pl-sidebar-nav">
            {navItems.map(({ id, label, Icon }) => {
              const active = page === id;
              return (
                <button
                  key={id}
                  type="button"
                  aria-current={active ? "page" : undefined}
                  onClick={() => {
                    if (id === "audio_input") {
                      setSettingsTab("audio");
                    } else if (id === "settings") {
                      setSettingsTab("video");
                    }
                    setPage(id);
                  }}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    gap: "10px",
                    inlineSize: "100%",
                    padding: "9px 10px",
                    borderRadius: "var(--radius-md)",
                    border: "1px solid transparent",
                    background: active ? "var(--accent-soft)" : "transparent",
                    borderColor: active ? "transparent" : "transparent",
                    color: active ? "var(--accent-text)" : "var(--text-secondary)",
                    fontWeight: active ? 600 : 500,
                    fontSize: "13px",
                    cursor: "pointer",
                    textAlign: "start",
                  }}
                >
                  <Icon size={16} />
                  <span>{label}</span>
                </button>
              );
            })}
          </nav>
        </div>

        <button
          type="button"
          className="pl-sidebar-footer"
          onClick={() => setPage("this_device")}
          style={{
            display: "grid",
            gap: "3px",
            padding: "10px 12px",
            borderRadius: "10px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-surface)",
            textAlign: "start",
            cursor: "pointer",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "7px", fontSize: "12px", fontWeight: 600 }}>
            <span
              aria-hidden="true"
              style={{
                inlineSize: "7px",
                blockSize: "7px",
                borderRadius: "50%",
                background: localHost.running ? "var(--status-lan)" : "var(--status-offline)",
              }}
            />
            <span style={{ color: "var(--text-primary)" }}>
              {localHost.running
                ? zh
                  ? "本机被控运行中"
                  : "Local Host Running"
                : zh
                  ? "本机被控未启动"
                  : "Local Host Stopped"}
            </span>
          </div>
          <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
            {localHost.running && localHost.adminPort
              ? `127.0.0.1:${localHost.adminPort}`
              : zh
                ? "点击进入管理"
                : "Click to manage"}
          </div>
        </button>
      </aside>

      <main style={{ display: "flex", flexDirection: "column", minInlineSize: 0 }}>
        {/* Page 1: Hosts — Minimalist 4-element Host Card Grid + Per-Host Override Drawer */}
        {page === "hosts" && (
          <div className="pl-main-pad">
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
                <h1 style={{ margin: 0, fontSize: "20px", fontWeight: 650, letterSpacing: "-0.02em" }}>
                  {t("hosts.title")}
                </h1>
                <p style={{ margin: "3px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
                  {t("hosts.online_count", { online: onlineCount, offline: offlineCount })}
                </p>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "10px" }}>
                <ProfileDropdown settings={clientSettings} onChange={persistClientSettings} />
                <button type="button" className="pl-btn" onClick={() => void refreshHosts()}>
                  <RefreshCw size={14} aria-hidden="true" />
                  <span>{t("hosts.refresh")}</span>
                </button>
                <button
                  type="button"
                  className="pl-btn pl-btn-primary"
                  onClick={() => {
                    setQuickInput("");
                    setQuickPin("");
                    setQuickParsed(null);
                    quickPairDialogRef.current?.showModal();
                  }}
                >
                  <Plus size={14} aria-hidden="true" />
                  <span>{t("hosts.add_pair")}</span>
                </button>
              </div>
            </header>

            <div style={{ position: "relative", maxInlineSize: "460px" }}>
              <Search
                size={15}
                aria-hidden="true"
                style={{
                  position: "absolute",
                  insetInlineStart: "12px",
                  insetBlockStart: "50%",
                  transform: "translateY(-50%)",
                  color: "var(--text-muted)",
                  pointerEvents: "none",
                }}
              />
              <input
                ref={searchInputRef}
                type="search"
                value={search}
                onChange={(ev) => {
                  const v = ev.target.value;
                  if (v.trim().startsWith("prismlink://pair?")) {
                    const parsed = parsePairUri(v);
                    if (parsed) {
                      setQuickInput(v.trim());
                      setQuickParsed(parsed);
                      setQuickPin(parsed.pin ?? "");
                      setSearch("");
                      quickPairDialogRef.current?.showModal();
                      return;
                    }
                  }
                  setSearch(v);
                }}
                placeholder={t("hosts.search_placeholder")}
                style={{
                  inlineSize: "100%",
                  padding: "9px 12px 9px 36px",
                  borderRadius: "10px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-surface)",
                  color: "var(--text-primary)",
                  fontSize: "13px",
                }}
              />
            </div>

            {errorGuide && (
              <ErrorGuideCard
                guide={errorGuide}
                onDismiss={() => setErrorGuide(null)}
                onPrimaryAction={(kind) => {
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
                    setErrorGuide(null);
                  } else if (kind === "open_health") {
                    setPage("this_device");
                    setErrorGuide(null);
                  } else if (kind === "open_pin") {
                    quickPairDialogRef.current?.showModal();
                  } else {
                    void refreshHosts();
                    setErrorGuide(null);
                  }
                }}
              />
            )}

            {filteredHosts.length === 0 ? (
              <div
                style={{
                  display: "grid",
                  placeItems: "center",
                  gap: "10px",
                  padding: "56px 24px",
                  borderRadius: "14px",
                  border: "1px dashed var(--border-strong)",
                  textAlign: "center",
                }}
              >
                <Monitor size={28} style={{ color: "var(--text-muted)" }} aria-hidden="true" />
                <div style={{ fontWeight: 600, fontSize: "15px" }}>{t("hosts.empty_title")}</div>
                <div style={{ fontSize: "13px", color: "var(--text-secondary)", maxInlineSize: "420px" }}>
                  {t("hosts.empty_desc")}
                </div>
              </div>
            ) : (
              <div
                style={{
                  display: "grid",
                  gridTemplateColumns: "repeat(auto-fill, minmax(290px, 1fr))",
                  gap: "16px",
                }}
              >
                {filteredHosts.map((host) => {
                  const ov = clientSettings.host_overrides[host.hostId];
                  const boundProfile = ov?.profile_id
                    ? (clientSettings.profiles ?? []).find((p) => p.id === ov.profile_id) ?? null
                    : null;
                  const baseVid = boundProfile?.video ?? clientSettings.video;
                  const effW = ov?.width ?? baseVid.width;
                  const effH = ov?.height ?? baseVid.height;
                  const effFps = ov?.fps ?? baseVid.fps;
                  const effChroma = ov?.chroma ?? baseVid.chroma;
                  const cardBadge = boundProfile
                    ? boundProfile.name
                    : !ov?.width && !ov?.fps && !ov?.chroma && activeProfile
                      ? activeProfile.name
                      : formatShortVideoBadge(effW, effH, effFps, effChroma);
                  return (
                    <HostCard
                      key={host.hostId}
                      host={host}
                      profileBadgeLabel={cardBadge}
                      connecting={connectingHostId === host.hostId}
                      hasOverride={hasAnyOverride(ov)}
                      onConnect={(h) => void handleConnectHost(h)}
                      onConfigure={(h) => setEditingHost(h)}
                      onWake={(h) => {
                        if (h.wolMac) void wakeHostByMac(h.wolMac);
                      }}
                    />
                  );
                })}
              </div>
            )}
          </div>
        )}

        {/* Page 2: This Device (Host Management Console) */}
        {page === "this_device" && (
          <div className="pl-main-pad">
            <section
              style={{
                display: "flex",
                flexWrap: "wrap",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
                padding: "16px 20px",
                borderRadius: "12px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-surface)",
                maxInlineSize: "1060px",
                inlineSize: "100%",
                marginInline: "auto",
              }}
            >
              <div>
                <div style={{ fontWeight: 650, fontSize: "15px" }}>
                  {zh ? "本机 PrismLink Host 服务" : "Local PrismLink Host Service"}
                </div>
                <div style={{ fontSize: "12.5px", color: "var(--text-secondary)", marginTop: "2px" }}>
                  {localHost.running
                    ? zh
                      ? `运行中（调度方式：${localHost.managedBy} · 管理端口 127.0.0.1:${localHost.adminPort}）`
                      : `Running (${localHost.managedBy} · 127.0.0.1:${localHost.adminPort})`
                    : zh
                      ? "未检测到正在运行的本机 Host 服务，可一键启动。"
                      : "Local PrismLink Host is currently stopped."}
                </div>
              </div>
              <div style={{ display: "flex", gap: "8px" }}>
                {localHost.running ? (
                  <button
                    type="button"
                    className="pl-btn pl-btn-danger"
                    disabled={hostActionBusy}
                    onClick={async () => {
                      setHostActionBusy(true);
                      try {
                        setLocalHost(await stopLocalHostService());
                      } finally {
                        setHostActionBusy(false);
                      }
                    }}
                  >
                    <Square size={13} aria-hidden="true" />
                    <span>{zh ? "停止本机服务" : "Stop Host"}</span>
                  </button>
                ) : (
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={hostActionBusy}
                    onClick={async () => {
                      setHostActionBusy(true);
                      try {
                        setLocalHost(await startLocalHostService());
                      } catch (err) {
                        setErrorGuide(
                          translateErrorToGuide(err instanceof Error ? err.message : String(err), locale),
                        );
                      } finally {
                        setHostActionBusy(false);
                      }
                    }}
                  >
                    <Play size={13} aria-hidden="true" />
                    <span>{zh ? "一键启动本机 Host" : "Start Local Host"}</span>
                  </button>
                )}
              </div>
            </section>

            {localHost.running && (
              <HostAdminConsole
                adapter={adminAdapter}
                initialTab={adminInitialTab}
                showHeader={false}
                onAdminPortRebound={() => {
                  window.setTimeout(() => void refreshLocalHost(), 250);
                }}
              />
            )}
          </div>
        )}

        {/* Page 3 & 4: Client Settings Center (Audio/Voice & Full Settings Tabs) */}
        {(page === "audio_input" || page === "settings") && (
          <div className="pl-main-pad">
            <ClientSettingsView
              key={`${page}-${settingsTab}`}
              settings={clientSettings}
              onChange={persistClientSettings}
              audioDevices={audioDevices}
              cameras={cameras}
              initialTab={page === "audio_input" ? "audio" : settingsTab}
              onExportJson={exportClientSettings}
              onImportJson={async (raw) => {
                const updated = await importClientSettings(raw);
                setClientSettings(updated);
              }}
              onResetDefault={async () => {
                const updated = await resetClientSettings();
                setClientSettings(updated);
              }}
            />
          </div>
        )}
      </main>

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
            address: patch.address,
            tcpPort: patch.tcpPort,
            udpPort: patch.udpPort,
            wolMac: patch.wolMac || null,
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

      {/* Native Modal <dialog> 1: Dynamic 6-Box PIN Challenge */}
      <dialog ref={pinDialogRef} className="pl-dialog" aria-labelledby="launcher-pin-title">
        <div style={{ display: "grid", gap: "16px", padding: "22px 24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <h2 id="launcher-pin-title" style={{ margin: 0, fontSize: "17px", fontWeight: 650 }}>
              {t("pin.title")}
            </h2>
            <button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={t("common.close")}
              onClick={() => {
                pinDialogRef.current?.close();
                setPinChallenge(null);
                void cancelNativeSession();
              }}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </button>
          </div>

          <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {pinChallenge
              ? `${pinChallenge.hostName} (${pinChallenge.fingerprint}) — ${t("pin.subtitle")}`
              : t("pin.subtitle")}
          </p>

          <PinSixBox
            value={pinValue}
            onChange={setPinValue}
            onComplete={(six) => void handlePinSubmit(six)}
            disabled={pinBusy}
            error={Boolean(pinChallenge?.error)}
          />

          {pinChallenge?.error && (
            <div style={{ fontSize: "12.5px", color: "var(--status-danger)" }}>
              {translateErrorToGuide(pinChallenge.error, locale).title}
            </div>
          )}

          <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
            <button
              type="button"
              className="pl-btn"
              onClick={() => {
                pinDialogRef.current?.close();
                setPinChallenge(null);
                void cancelNativeSession();
              }}
            >
              {t("pin.cancel")}
            </button>
            <button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={pinBusy || pinValue.length !== 6}
              onClick={() => void handlePinSubmit(pinValue)}
            >
              {pinBusy ? t("pin.verifying") : t("pin.submit")}
            </button>
          </div>
        </div>
      </dialog>

      {/* Native Modal <dialog> 2: Quick Pair */}
      <dialog ref={quickPairDialogRef} className="pl-dialog" aria-labelledby="quick-pair-title">
        <div style={{ display: "grid", gap: "16px", padding: "22px 24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <h2 id="quick-pair-title" style={{ margin: 0, fontSize: "17px", fontWeight: 650 }}>
              {t("hosts.add_pair")}
            </h2>
            <button
              type="button"
              className="pl-btn pl-btn-ghost"
              aria-label={t("common.close")}
              onClick={() => quickPairDialogRef.current?.close()}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </button>
          </div>

          <div style={{ display: "grid", gridTemplateColumns: "1fr 110px", gap: "10px" }}>
            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                {t("pin.paste_uri")}
              </span>
              <input
                type="text"
                className="pl-input font-mono"
                value={quickInput}
                onChange={(ev) => {
                  const v = ev.target.value;
                  setQuickInput(v);
                  const parsed = parsePairUri(v);
                  setQuickParsed(parsed);
                  if (parsed?.pin) setQuickPin(parsed.pin);
                  if (parsed?.udpPort) setQuickUdpPort(String(parsed.udpPort));
                }}
                placeholder="prismlink://pair?v=1&hid=... 或 192.168.1.100:48989"
              />
            </label>

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                {zh ? "UDP 端口" : "UDP Port"}
              </span>
              <input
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
                borderRadius: "9px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-sidebar)",
                fontSize: "12px",
                color: "var(--text-secondary)",
              }}
            >
              <strong>{quickParsed.hostName ?? "PrismLink Host"}</strong> ·{" "}
              <span className="font-mono">{quickParsed.addrs.join(", ") || "LAN"}</span>
            </div>
          )}

          <div style={{ display: "grid", gap: "8px" }}>
            <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
              {zh ? "6 位配对码（若设备已互信可留空）" : "6-Digit PIN (optional if already trusted)"}
            </span>
            <PinSixBox
              value={quickPin}
              onChange={setQuickPin}
              onPairUriPasted={(parsed) => {
                setQuickParsed(parsed);
                if (parsed.addrs[0]) setQuickInput(`${parsed.addrs[0]}:${parsed.tcpPort}`);
              }}
              autoFocus={false}
            />
          </div>

          <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
            <button
              type="button"
              className="pl-btn"
              onClick={() => quickPairDialogRef.current?.close()}
            >
              {t("pin.cancel")}
            </button>
            <button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={!quickInput.trim()}
              onClick={() => void handleQuickPairSubmit()}
            >
              {t("hosts.connect")}
            </button>
          </div>
        </div>
      </dialog>
    </div>
  );
};
