import { useCallback, useEffect, useRef, useState } from "react";
import {
  parsePairUri,
  translateErrorToGuide,
  useToast,
  type ClientSettings,
  type HudDisplayMode,
  type HumanErrorGuide,
  type ParsedPairUri,
  type Locale,
  type ScenePresetId,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import {
  cancelNativeSession,
  focusNativeSession,
  launchNativeSession,
  listActiveSessions,
  listenSessionEvents,
  submitSessionPassword,
  submitSessionPin,
  type LauncherActiveSessionInfo,
} from "../tauriBridge";
import {
  canonicalHostSessionKey,
  normalizePlatformOs,
  parseHostAndPort,
  type NavPage,
} from "../utils/nav";

export interface PinChallengeState {
  sessionId?: string;
  hostName: string;
  fingerprint: string;
  unattendedPasswordAccepted?: boolean;
  error: string | null;
}

export interface PendingApprovalState {
  sessionId?: string;
  hostName: string;
  remainingSecs: number;
}

export interface UseSessionLifecycleOptions {
  locale: Locale;
  resolvedTheme: "dark" | "light";
  clientSettings: ClientSettings;
  hosts: UnifiedHostCardDto[];
  refreshHosts: () => Promise<void>;
  setPage: (p: NavPage) => void;
  setErrorGuide: (guide: HumanErrorGuide | null) => void;
  setQuickPairOpen: (open: boolean) => void;
  dispatchCollabPairUri: (parsed: ParsedPairUri) => boolean;
}

export function useSessionLifecycle({
  locale,
  resolvedTheme,
  clientSettings,
  hosts,
  refreshHosts,
  setPage,
  setErrorGuide,
  setQuickPairOpen,
  dispatchCollabPairUri,
}: UseSessionLifecycleOptions) {
  const toast = useToast();
  const zh = locale === "zh-CN";

  const [connectingKeys, setConnectingKeys] = useState<string[]>([]);
  const connectingKeysRef = useRef<Set<string>>(new Set());
  const sessionToHostKeyRef = useRef<Map<string, string>>(new Map());
  const activeSessionsRef = useRef<LauncherActiveSessionInfo[]>([]);
  const lastFailedTargetRef = useRef<UnifiedHostCardDto | null>(null);

  const [pinChallenge, setPinChallenge] = useState<PinChallengeState | null>(null);
  const pinChallengeRef = useRef(pinChallenge);
  pinChallengeRef.current = pinChallenge;
  const [pinAuthMode, setPinAuthMode] = useState<"pin" | "password">("pin");
  const [pinValue, setPinValue] = useState("");
  const [passwordValue, setPasswordValue] = useState("");
  const [pinBusy, setPinBusy] = useState(false);

  const [pendingApproval, setPendingApproval] = useState<PendingApprovalState | null>(null);
  const [activeSessions, setActiveSessions] = useState<LauncherActiveSessionInfo[]>([]);
  activeSessionsRef.current = activeSessions;
  const [keepLauncherOpen, setKeepLauncherOpen] = useState(false);

  const pendingApprovalActive = pendingApproval !== null;
  useEffect(() => {
    if (!pendingApprovalActive) return;
    const timer = window.setInterval(() => {
      setPendingApproval((prev) =>
        prev ? { ...prev, remainingSecs: Math.max(0, prev.remainingSecs - 1) } : null,
      );
    }, 1000);
    return () => window.clearInterval(timer);
  }, [pendingApprovalActive]);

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
      const ownsPin =
        !ev.session_id ||
        !pinChallengeRef.current?.sessionId ||
        pinChallengeRef.current.sessionId === ev.session_id;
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
        if (ownsPin) {
          setPinBusy(false);
          setPinChallenge(null);
        }
        setQuickPairOpen(false);
        setPendingApproval({
          sessionId: ev.session_id,
          hostName: ev.host_name ?? "PrismLink Host",
          remainingSecs: 30,
        });
      } else if (ev.ev === "approval_denied") {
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
      if (cancelled) fn();
      else cleanup = fn;
    });
    return () => {
      cancelled = true;
      cleanup();
    };
  }, [
    locale,
    clientSettings.ui.show_connection_warnings,
    refreshHosts,
    releaseConnectingBySession,
    setErrorGuide,
    setPage,
    setQuickPairOpen,
  ]);

  const hudDefaultMode: HudDisplayMode =
    clientSettings.ui.hud_default_mode === "hidden" ||
    clientSettings.ui.hud_default_mode === "status_dot" ||
    clientSettings.ui.hud_default_mode === "detailed_bar"
      ? clientSettings.ui.hud_default_mode
      : "micro_pill";

  const activePresetFallback: ScenePresetId =
    clientSettings.video.chroma === "yuv444" ? "sharp_office" : "fps_competitive";

  const handleConnectHost = useCallback(
    async (host: UnifiedHostCardDto, pinOverride?: string | null, appId?: string | null) => {
      if (!host.primaryTcpAddr) return;
      const realHostId = host.hostIdSynthetic ? null : host.hostId;
      const hostKey = canonicalHostSessionKey(realHostId, host.primaryTcpAddr);
      if (connectingKeysRef.current.has(hostKey)) return;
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
        lastFailedTargetRef.current = null;
        void listActiveSessions().then(setActiveSessions).catch(() => {});
      } catch (err) {
        unmarkConnectingKey(hostKey);
        lastFailedTargetRef.current = host;
        setErrorGuide(
          translateErrorToGuide(err instanceof Error ? err.message : String(err), locale, {
            hasWolMac: Boolean(host.wolMac),
          }),
        );
      }
    },
    [
      clientSettings,
      hudDefaultMode,
      keepLauncherOpen,
      locale,
      markConnectingKey,
      resolvedTheme,
      setErrorGuide,
      unmarkConnectingKey,
    ],
  );

  const handleQuickPairSubmit = useCallback(
    async (params: {
      quickInput: string;
      quickParsed: ParsedPairUri | null;
      quickUdpPort: string;
      quickPin: string;
      quickPassword: string;
    }) => {
      const raw = params.quickInput.trim();
      const parsed = params.quickParsed ?? parsePairUri(raw);
      if (parsed && dispatchCollabPairUri(parsed)) return;
      const pinToUse = params.quickPin.replace(/\D/g, "") || null;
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
            unattendedPassword: params.quickPassword.length > 0 ? params.quickPassword : null,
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
      const parsedUdp = Number(params.quickUdpPort);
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
          unattendedPassword: params.quickPassword.length > 0 ? params.quickPassword : null,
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
    },
    [
      activePresetFallback,
      clientSettings,
      dispatchCollabPairUri,
      hudDefaultMode,
      keepLauncherOpen,
      locale,
      markConnectingKey,
      resolvedTheme,
      setErrorGuide,
      setQuickPairOpen,
      unmarkConnectingKey,
    ],
  );

  const handleOpenRemotePeer = useCallback(
    (deviceId: string, preferredAddr?: string, platformOs?: string) => {
      const parsedAddr = preferredAddr ? parseHostAndPort(preferredAddr, 48989) : null;
      const expectedKey = canonicalHostSessionKey(deviceId, parsedAddr?.formatted ?? "");
      const existing = activeSessionsRef.current.find(
        (s) =>
          s.hostKey === expectedKey ||
          s.hostKey === deviceId ||
          (parsedAddr &&
            canonicalHostSessionKey(null, s.target) ===
              canonicalHostSessionKey(null, parsedAddr.formatted)),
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
      if (parsedAddr) {
        const transientHost: UnifiedHostCardDto = {
          hostId: deviceId,
          shortFingerprint: deviceId.slice(-8).toUpperCase(),
          displayName: parsedAddr.host,
          platformOs: normalizePlatformOs(platformOs),
          linkKind: "lan",
          primaryTcpAddr: parsedAddr.formatted,
          candidateAddrs: [parsedAddr.formatted],
          udpPort: 48990,
          online: true,
          paired: true,
          favorite: false,
          tags: [],
          notes: "",
        };
        void handleConnectHost(transientHost);
        return;
      }
      setPage("hosts");
      toast.pushToast({
        tone: "info",
        title: zh ? "请先在「我的设备」中扫描或添加该设备" : "Scan or add this device in My Devices",
      });
    },
    [handleConnectHost, hosts, setPage, toast, zh],
  );

  const handlePinSubmit = useCallback(
    async (sixDigits: string) => {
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
    },
    [pinChallenge?.sessionId],
  );

  const handlePasswordSubmit = useCallback(async () => {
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
  }, [passwordValue, pinChallenge?.sessionId]);

  const cancelPinChallenge = useCallback(() => {
    const sid = pinChallenge?.sessionId;
    setPinChallenge(null);
    releaseConnectingBySession(sid);
    void cancelNativeSession(sid).then(() =>
      listActiveSessions().then(setActiveSessions).catch(() => {}),
    );
  }, [pinChallenge?.sessionId, releaseConnectingBySession]);

  const cancelPendingApproval = useCallback(() => {
    const sid = pendingApproval?.sessionId;
    setPendingApproval(null);
    releaseConnectingBySession(sid);
    void cancelNativeSession(sid).then(() =>
      listActiveSessions().then(setActiveSessions).catch(() => {}),
    );
  }, [pendingApproval?.sessionId, releaseConnectingBySession]);

  const disconnectSession = useCallback(
    (sessionId: string) => {
      releaseConnectingBySession(sessionId);
      void cancelNativeSession(sessionId).then(() =>
        listActiveSessions().then(setActiveSessions).catch(() => {}),
      );
    },
    [releaseConnectingBySession],
  );

  return {
    connectingKeys,
    activeSessions,
    keepLauncherOpen,
    setKeepLauncherOpen,
    pinChallenge,
    setPinChallenge,
    pinAuthMode,
    setPinAuthMode,
    pinValue,
    setPinValue,
    passwordValue,
    setPasswordValue,
    pinBusy,
    pendingApproval,
    lastFailedTargetRef,
    handleConnectHost,
    handleQuickPairSubmit,
    handleOpenRemotePeer,
    handlePinSubmit,
    handlePasswordSubmit,
    cancelPinChallenge,
    cancelPendingApproval,
    disconnectSession,
    focusSession: (sid: string) => void focusNativeSession(sid),
  };
}
