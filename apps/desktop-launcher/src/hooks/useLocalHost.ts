import { useCallback, useEffect, useRef, useState } from "react";
import {
  translateErrorToGuide,
  useToast,
  type AdminOverviewResponse,
  type ClientSettings,
  type HostAdminAdapter,
  type HumanErrorGuide,
  type PinStatusSnapshot,
  type Locale,
} from "@prismlink/ui";
import {
  getHostAutostart,
  getLocalHostStatus,
  listenHostAccess,
  listenHostEvents,
  setHostAutostart as setHostAutostartService,
  startLocalHostService,
  stopLocalHostService,
  type LocalHostServiceStatus,
} from "../tauriBridge";
import type { NavPage } from "../utils/nav";

export interface UseLocalHostOptions {
  locale: Locale;
  adminAdapter: HostAdminAdapter;
  clientSettings: ClientSettings;
  persistClientSettings: (next: ClientSettings) => void;
  setPage: (p: NavPage) => void;
  setHostQrOpen: (open: boolean) => void;
  setErrorGuide: (guide: HumanErrorGuide | null) => void;
}

export function useLocalHost({
  locale,
  adminAdapter,
  clientSettings,
  persistClientSettings,
  setPage,
  setHostQrOpen,
  setErrorGuide,
}: UseLocalHostOptions) {
  const toast = useToast();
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
  const lastLocalHostJsonRef = useRef("");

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
      if (!next || typeof next.running !== "boolean") return;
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

  useEffect(() => {
    void getHostAutostart().then(setHostAutostart).catch(() => {});
  }, []);

  useEffect(() => {
    void refreshLocalHost();
    let hostEventTimer = 0;
    const unlistenHostEvents = listenHostEvents((kind) => {
      if (kind === "room_chat") return;
      if (document.visibilityState !== "visible") return;
      window.clearTimeout(hostEventTimer);
      hostEventTimer = window.setTimeout(() => {
        void refreshLocalHost();
      }, 40);
    });
    const localTimer = window.setInterval(() => {
      if (document.visibilityState === "visible") {
        void refreshLocalHost();
      }
    }, 20000);
    return () => {
      window.clearTimeout(hostEventTimer);
      window.clearInterval(localTimer);
      void unlistenHostEvents.then((fn) => fn());
    };
  }, [refreshLocalHost]);

  // The native observer stays awake in the tray. This action only opens
  // the relevant UI. The host operator explicitly issues each one-time PIN.
  useEffect(() => {
    const zh = locale === "zh-CN";
    let active = true;
    const subscription = listenHostAccess(({ kind, name, address, remaining_secs }) => {
      if (!active) return;
      const pair = kind === "pair";
      const approve = kind === "approve";
      if (approve) setHostQrOpen(false);
      const hint = pair
        ? zh
          ? "核对设备后，可生成一次性远控配对码。"
          : "Verify the device before issuing a one-time remote PIN."
        : approve
          ? (zh ? "请及时审批" : "Review now") + " · " + remaining_secs + "s"
          : "";
      void refreshLocalHost();
      toast.pushToast({
        id: "host-access-" + kind,
        tone: approve ? "warn" : "info",
        title: pair
          ? zh
            ? "收到远控配对请求"
            : "Remote pairing requested"
          : approve
            ? zh
              ? "远控连接等待审批"
              : "Remote access requested"
            : zh
              ? "设备已接入本机"
              : "Remote session connected",
        message: [address, name, hint].filter(Boolean).join(" · "),
        action: {
          label: pair
            ? zh
              ? "查看配对"
              : "View pairing"
            : approve
              ? zh
                ? "前往审批"
                : "Review"
              : zh
                ? "查看会话"
                : "View sessions",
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
  }, [refreshLocalHost, toast, locale, setHostQrOpen, setPage]);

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
  }, [adminAdapter, locale, setErrorGuide]);

  const hostPinCountdownActive = Boolean(localHost.running && hostPin?.active && hostPin.remaining_secs > 0);
  useEffect(() => {
    if (!hostPinCountdownActive) return;
    const timer = window.setInterval(() => {
      setHostPin((prev) => {
        if (!prev || !prev.active) return prev;
        const nextSecs = Math.max(0, prev.remaining_secs - 1);
        return { ...prev, remaining_secs: nextSecs, active: nextSecs > 0 };
      });
    }, 1000);
    return () => window.clearInterval(timer);
  }, [hostPinCountdownActive]);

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
    [adminAdapter, clientSettings, localHost.running, locale, persistClientSettings, setErrorGuide],
  );

  const handleRestartLocalHost = useCallback(async () => {
    setHostActionBusy(true);
    try {
      await stopLocalHostService();
      const nextStatus = await startLocalHostService();
      lastLocalHostJsonRef.current = JSON.stringify(nextStatus);
      setLocalHost(nextStatus);
      if (nextStatus.running) {
        const [ov, pin] = await Promise.all([
          adminAdapter.getOverview().catch(() => null),
          adminAdapter.getPinStatus().catch(() => null),
        ]);
        if (ov) setHostOverview(ov);
        setHostPin(pin);
      }
      toast.pushToast({
        tone: "success",
        title: locale === "zh-CN" ? "已重启本机被控服务" : "Local Host service restarted",
      });
    } catch (err) {
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    } finally {
      setHostActionBusy(false);
    }
  }, [adminAdapter, locale, setErrorGuide, toast]);

  const handleToggleAutostart = useCallback(async () => {
    setHostAutostartBusy(true);
    try {
      const updated = await setHostAutostartService(!hostAutostart);
      setHostAutostart(updated);
    } catch (err) {
      setErrorGuide(translateErrorToGuide(err instanceof Error ? err.message : String(err), locale));
    } finally {
      setHostAutostartBusy(false);
    }
  }, [hostAutostart, locale, setErrorGuide]);

  const hostAutostartSupported = hostOverview?.platform_os
    ? ["linux", "windows", "macos"].includes(hostOverview.platform_os)
    : typeof navigator === "undefined" || !/android/i.test(navigator.userAgent ?? "");

  return {
    localHost,
    hostActionBusy,
    hostOverview,
    hostPin,
    hostPinBusy,
    hostAutostart,
    hostAutostartBusy,
    hostAutostartSupported,
    refreshLocalHost,
    handleRefreshHostPin,
    toggleLocalHostCore,
    handleRestartLocalHost,
    handleToggleAutostart,
  };
}
