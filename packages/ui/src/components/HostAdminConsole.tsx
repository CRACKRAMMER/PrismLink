import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  FileUp,
  MessageSquare,
  Monitor,
  Network,
  RefreshCw,
  Shield,
  Terminal,
  Volume2,
} from "lucide-react";
import { Button, Switch } from "../controls";
import { usePrismUi } from "../i18n";
import type {
  ActiveSessionInfo,
  AdminHealthItem,
  AdminOverviewResponse,
  AuthorizedClient,
  AuthorizedClientPolicyPatch,
  ChatLogEntry,
  HostAdminAdapter,
  PendingApprovalInfo,
  PinStatusSnapshot,
  UnifiedSettingsCategory,
} from "../types";
import { AuditLogSection } from "./AuditLogSection";
import { QrPairingPanel } from "./QrPairingPanel";
import { RoomChatTab } from "./RoomChatTab";
import { useToast } from "./ToastViewport";
import { ActiveSessionsCard } from "./admin/ActiveSessionsCard";
import { ApprovalsBanner } from "./admin/ApprovalsBanner";
import { FilePushBar } from "./admin/FilePushBar";
import {
  AdminCaptureTab,
  AdminFullOpsSections,
  AdminNetworkTab,
  AdminPeripheralsTab,
} from "./admin/FullModeSettingsTabs";
import { HealthCheckTab } from "./admin/HealthCheckTab";
import { KpiStrip } from "./admin/KpiStrip";
import { TrustedDevicesCard } from "./admin/TrustedDevicesCard";
import { UnattendedPasswordBlock } from "./settings/host/SecurityPolicyForm";
import { SwitchRow } from "./settings/SettingsPrimitives";
import { useHostSettingsForm } from "./settings/useHostSettingsForm";

export type AdminTab = "pair" | "chat" | "network" | "capture" | "peripherals" | "ops" | "health";

export interface AdminRefreshTargets {
  pinStatus: boolean;
  overview: boolean;
  devices: boolean;
  approvals: boolean;
}

export function resolveAdminRefreshTargets(kinds: ReadonlySet<string>): AdminRefreshTargets {
  const full = kinds.size === 0 || kinds.has("full") || kinds.has("ready");
  return {
    pinStatus: full || kinds.has("pin_status") || kinds.has("overview"),
    overview: full || kinds.has("overview"),
    devices: full || kinds.has("overview") || kinds.has("devices"),
    approvals: full || kinds.has("approvals") || kinds.has("overview"),
  };
}

export function createAdminEventBatcher(
  onFlush: (kinds: Set<string>) => void,
  delayMs = 40,
) {
  const pendingKinds = new Set<string>();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let disposed = false;

  return {
    push(kind: string) {
      if (disposed || kind === "room_chat") return;
      pendingKinds.add(kind || "overview");
      if (timer !== undefined) return;
      timer = setTimeout(() => {
        timer = undefined;
        if (disposed) return;
        const batch = new Set(pendingKinds);
        pendingKinds.clear();
        onFlush(batch);
      }, delayMs);
    },
    dispose() {
      disposed = true;
      pendingKinds.clear();
      if (timer !== undefined) {
        clearTimeout(timer);
        timer = undefined;
      }
    },
  };
}

export interface HostAdminConsoleProps {
  adapter: HostAdminAdapter;
  initialTab?: AdminTab;
  showHeader?: boolean;
  /** `"ops"` shows focused live operations (pairing, sessions, per-device trust, audit, health) for the Desktop unified app; `"full"` retains all static settings tabs for standalone Web `/admin`. */
  mode?: "full" | "ops";
  onOpenSettings?: (category?: UnifiedSettingsCategory) => void;
  onOpenCollaboration?: (deviceId?: string) => void;
  onPickFile?: () => Promise<string | null>;
  onBeforeCopy?: (payload: string) => Promise<void> | void;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
}

export const HostAdminConsole: React.FC<HostAdminConsoleProps> = ({
  adapter,
  initialTab,
  showHeader = true,
  mode = "full",
  onOpenSettings,
  onOpenCollaboration,
  onPickFile,
  onBeforeCopy,
  onAdminPortRebound,
}) => {
  const { locale, t } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";
  const opsOnly = mode === "ops";

  const [tab, setTab] = useState<AdminTab>(() => {
    if (initialTab) {
      if (opsOnly && !["pair", "chat", "ops", "health"].includes(initialTab)) return "pair";
      return initialTab;
    }
    const h = typeof window !== "undefined" ? window.location.hash.replace("#", "") : "";
    if (h === "chat") return "chat";
    if (!opsOnly && (h === "network" || h === "ports")) return "network";
    if (!opsOnly && (h === "capture" || h === "media" || h === "settings")) return "capture";
    if (!opsOnly && (h === "peripherals" || h === "audio")) return "peripherals";
    if (h === "ops" || h === "audit" || h === "apps") return "ops";
    if (h === "health") return "health";
    return "pair";
  });

  const [overview, setOverview] = useState<AdminOverviewResponse | null>(null);
  const [pinStatus, setPinStatus] = useState<PinStatusSnapshot | null>(null);
  const [devices, setDevices] = useState<AuthorizedClient[]>([]);
  const [health, setHealth] = useState<AdminHealthItem[]>([]);
  const [auditRevision, refreshAudit] = React.useReducer((value: number) => value + 1, 0);
  const [approvals, setApprovals] = useState<PendingApprovalInfo[]>([]);
  const [roomChatDraft, setRoomChatDraft] = useState("");
  const [roomChatSending, setRoomChatSending] = useState(false);

  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copiedCmdId, setCopiedCmdId] = useState<string | null>(null);
  const [liveStatus, setLiveStatus] = useState("");

  const draftsInitializedRef = useRef(false);
  const lastAnnounceRef = useRef("");
  const lastPinJsonRef = useRef("");
  const lastOverviewJsonRef = useRef("");
  const tabList = useRef<HTMLDivElement>(null);
  const previousTab = useRef(tab);

  useEffect(() => {
    setConfirmReset(false);
    setConfirmRevokeId(null);
  }, [tab, adapter]);

  useEffect(() => {
    if (!confirmReset && !confirmRevokeId) return;
    const timer = window.setTimeout(() => {
      setConfirmReset(false);
      setConfirmRevokeId(null);
    }, 8000);
    return () => window.clearTimeout(timer);
  }, [confirmReset, confirmRevokeId]);

  const announce = useCallback(
    (msg: string) => {
      if (toast.hasProvider) {
        toast.pushToast({ id: "host-admin-status", tone: "info", message: msg });
        return;
      }
      let text = msg;
      if (text === lastAnnounceRef.current) text += "\u00A0";
      lastAnnounceRef.current = text;
      setLiveStatus(text);
      window.setTimeout(() => setLiveStatus(""), 3200);
    },
    [toast],
  );

  useEffect(() => {
    if (!toast.hasProvider || !errorMsg) return;
    toast.pushToast({
      id: "host-admin-error",
      tone: "error",
      title: zh ? "被控端操作提示" : "Host Console Alert",
      message: errorMsg,
    });
    setErrorMsg(null);
  }, [errorMsg, toast, zh]);

  const handleAdminPortRebound = useCallback(
    (newPort: number, bootstrapUrl?: string | null) => {
      announce(
        zh
          ? `/admin 端口已热切换至 127.0.0.1:${newPort}，正在跳转…`
          : `/admin rebound to 127.0.0.1:${newPort}, redirecting…`,
      );
      onAdminPortRebound?.(newPort, bootstrapUrl);
    },
    [announce, onAdminPortRebound, zh],
  );

  const form = useHostSettingsForm({
    adapter,
    overview,
    setOverview,
    onSuccess: announce,
    onError: setErrorMsg,
    onAfterPatch: async (patch) => {
      setErrorMsg(null);
      if (patch.enable_webrtc_gateway !== undefined || patch.tcp_port !== undefined) {
        setPinStatus(await adapter.getPinStatus().catch(() => pinStatus));
      }
      refreshAudit();
    },
    onAdminPortRebound: handleAdminPortRebound,
  });

  const { hydrateDrafts, busy, setBusy } = form;

  const refreshAll = useCallback(async () => {
    try {
      const [ov, pin, devs, hlth, apprs] = await Promise.all([
        adapter.getOverview(),
        adapter.getPinStatus(),
        adapter.listDevices(),
        adapter.getHealth(),
        adapter.listApprovals ? adapter.listApprovals().catch(() => []) : Promise.resolve([]),
      ]);
      setOverview(ov);
      setPinStatus(pin);
      setDevices(devs);
      setHealth(hlth);
      setApprovals(apprs);
      if (!draftsInitializedRef.current) {
        hydrateDrafts(ov);
        draftsInitializedRef.current = true;
      }
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, [adapter, hydrateDrafts]);

  useEffect(() => {
    let active = true;
    void refreshAll();
    const refreshLiveSlices = (kinds: Set<string>) => {
      if (!active) return;
      if (typeof document !== "undefined" && document.visibilityState !== "visible") return;
      const targets = resolveAdminRefreshTargets(kinds);
      if (targets.pinStatus) {
        void adapter
          .getPinStatus()
          .then((next) => {
            if (!active) return;
            const sig = JSON.stringify(next);
            if (sig !== lastPinJsonRef.current) {
              lastPinJsonRef.current = sig;
              setPinStatus(next);
            }
          })
          .catch(() => {});
      }
      if (targets.overview) {
        void adapter
          .getOverview()
          .then((next) => {
            if (!active) return;
            const sig = JSON.stringify(next);
            if (sig !== lastOverviewJsonRef.current) {
              lastOverviewJsonRef.current = sig;
              setOverview(next);
            }
          })
          .catch(() => {});
      }
      if (targets.devices) {
        void adapter
          .listDevices()
          .then((next) => {
            if (active) setDevices(next);
          })
          .catch(() => {});
      }
      if (targets.approvals && adapter.listApprovals) {
        void adapter
          .listApprovals()
          .then((next) => {
            if (active) setApprovals(next);
          })
          .catch(() => {});
      }
    };
    const batcher = createAdminEventBatcher((batch) => {
      refreshLiveSlices(batch);
    }, 40);
    const unsubscribe = adapter.subscribeEvents?.((kind) => {
      if (!active) return;
      batcher.push(kind);
    });
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        refreshLiveSlices(new Set(["full"]));
      }
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    const fallbackMs = adapter.subscribeEvents ? 15000 : 4000;
    const id = window.setInterval(() => refreshLiveSlices(new Set(["full"])), fallbackMs);
    return () => {
      active = false;
      batcher.dispose();
      window.clearInterval(id);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
      unsubscribe?.();
    };
  }, [adapter, refreshAll]);

  React.useLayoutEffect(() => {
    const list = tabList.current;
    const selected = list?.querySelector<HTMLElement>('[aria-selected="true"]');
    if (!list || !selected) return;
    if (previousTab.current !== tab) {
      previousTab.current = tab;
      const panel = list.nextElementSibling;
      if (panel instanceof HTMLElement && panel.getBoundingClientRect().top < list.getBoundingClientRect().bottom) {
        const inset = Number.parseFloat(getComputedStyle(list).insetBlockStart) || 0;
        panel.style.scrollMarginBlockStart = `${inset + list.offsetHeight + 12}px`;
        panel.scrollIntoView({ block: "start", inline: "nearest" });
        panel.style.removeProperty("scroll-margin-block-start");
      }
    }
    const { left, right } = list.getBoundingClientRect();
    const rect = selected.getBoundingClientRect();
    if (rect.left < left) list.scrollLeft += rect.left - left;
    else if (rect.right > right) list.scrollLeft += rect.right - right;
  }, [tab, locale, opsOnly]);

  const runAdminAction = async (action: () => Promise<void>) => {
    setBusy(true);
    try {
      await action();
      refreshAudit();
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleGeneratePin = async () => {
    setBusy(true);
    try {
      setPinStatus(await adapter.issuePin());
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const decide = (request: PendingApprovalInfo, choice: "control" | "view" | "reject") =>
    void runAdminAction(async () => {
      const { decided } = await adapter.decideApproval!(
        request.request_id,
        choice === "reject"
          ? { accepted: false, reason: "rejected_by_host" }
          : { accepted: true, view_only: choice === "view" },
      );
      setApprovals((prev) => prev.filter((item) => item.request_id !== request.request_id));
      if (!decided) throw new Error(zh ? "此请求已失效" : "This request is no longer pending");
      const name = request.client_name;
      if (choice === "reject") announce(zh ? `已拒绝 ${name}` : `Rejected ${name}`);
      else if (choice === "view") announce(zh ? `已允许 ${name} 仅观看` : `Approved ${name} (View-Only)`);
      else announce(zh ? `已允许 ${name} 控制` : `Approved ${name}`);
    });

  const handleRevoke = (clientId: string) => {
    if (confirmRevokeId !== clientId) {
      setConfirmRevokeId(clientId);
      return;
    }
    void runAdminAction(async () => {
      await adapter.revokeDevice(clientId);
      setConfirmRevokeId(null);
      setDevices(await adapter.listDevices());
    });
  };

  const handleDisconnectSession = (sessionId: string) =>
    void runAdminAction(async () => {
      await adapter.disconnectSession(sessionId);
      setOverview(await adapter.getOverview());
    });

  const handleGrantControl = (sess: ActiveSessionInfo) =>
    void runAdminAction(async () => {
      const granted = await adapter.grantControl!(sess.session_id);
      if (!granted) throw new Error(zh ? "未能移交控制权" : "Control transfer failed");
      setOverview(await adapter.getOverview());
      announce(zh ? `已将控制权移交给 ${sess.client_name}` : `Granted control to ${sess.client_name}`);
    });

  const handleUpdateDevicePolicy = (
    clientId: string,
    patch: AuthorizedClientPolicyPatch,
    successMsg: string,
  ) => {
    if (!adapter.updateDevicePolicy) return;
    void runAdminAction(async () => {
      const updated = await adapter.updateDevicePolicy!(clientId, patch);
      setDevices((prev) => prev.map((d) => (d.client_id === clientId ? updated : d)));
      setErrorMsg(null);
      announce(successMsg);
    });
  };

  const handleCopyCommand = (id: string, cmd: string) => {
    void navigator.clipboard
      .writeText(cmd)
      .then(() => {
        setCopiedCmdId(id);
        announce(t("admin.pin.copied"));
        window.setTimeout(() => setCopiedCmdId(null), 2000);
      })
      .catch(() => announce(t("common.copy_failed")));
  };

  const sessions = overview?.active_sessions ?? [];
  const handleSendRoomChat = async (): Promise<ChatLogEntry | null> => {
    const trimmed = roomChatDraft.trim();
    if (!trimmed || roomChatSending) return null;
    setRoomChatSending(true);
    try {
      let sent: ChatLogEntry;
      if (adapter.sendRoomChat) {
        sent = await adapter.sendRoomChat(trimmed);
      } else if (adapter.sendSessionChat && sessions.length > 0) {
        sent = await adapter.sendSessionChat(sessions[0].session_id, trimmed);
      } else {
        throw new Error(zh ? "当前管理通道不支持会议室聊天" : "Room chat is unavailable");
      }
      setRoomChatDraft("");
      setErrorMsg(null);
      return sent;
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
      return null;
    } finally {
      setRoomChatSending(false);
    }
  };

  const okCount = health.filter((h) => h.ok).length;
  const s = overview?.settings;
  const adminTabs: Array<{ id: AdminTab; label: string; Icon: React.FC<{ size?: number }> }> = opsOnly
    ? [
        { id: "pair", label: zh ? "配对与信任设备" : "Pairing & Trusted Devices", Icon: Shield },
        { id: "chat", label: zh ? "会议室聊天" : "Room Chat", Icon: MessageSquare },
        { id: "ops", label: zh ? "审计日志与传文件" : "Audit & File Push", Icon: Terminal },
        { id: "health", label: `${zh ? "环境体检" : "Health"} (${okCount}/${health.length})`, Icon: Activity },
      ]
    : [
        { id: "pair", label: zh ? "配对与设备" : "Pairing & Devices", Icon: Shield },
        { id: "chat", label: zh ? "会议室聊天" : "Room Chat", Icon: MessageSquare },
        { id: "network", label: zh ? "端口与网络" : "Ports & Network", Icon: Network },
        { id: "capture", label: zh ? "采集编码与隐私" : "Capture & Encoder", Icon: Monitor },
        { id: "peripherals", label: zh ? "音频外设与传输" : "Audio & Transfer", Icon: Volume2 },
        { id: "ops", label: zh ? "钩子与审计日志" : "Apps, Hooks & Audit", Icon: Terminal },
        { id: "health", label: `${zh ? "环境体检" : "Health"} (${okCount}/${health.length})`, Icon: Activity },
      ];

  const filePushBar = adapter.sendFileToSession ? (
    <FilePushBar
      zh={zh}
      adapter={adapter}
      sessions={sessions}
      fileTransferEnabled={s?.file_transfer_enabled !== false}
      busy={busy}
      setBusy={setBusy}
      onPickFile={onPickFile}
      onSuccess={(msg) => {
        setErrorMsg(null);
        announce(msg);
      }}
      onError={setErrorMsg}
    />
  ) : null;

  return (
    <div
      className="pl-view-enter pl-admin-console"
      style={{
        display: "grid",
        gridTemplateColumns: "minmax(0, 1fr)",
        gap: "18px",
        inlineSize: "100%",
        maxInlineSize: "1060px",
        marginInline: "auto",
      }}
    >
      {showHeader && (
        <header style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <div>
            <h1 style={{ margin: 0, fontSize: "20px", fontWeight: 700, letterSpacing: "-0.025em" }}>
              {t("admin.title")}
            </h1>
            <p style={{ margin: "4px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
              {overview
                ? `${overview.host_name} · ${overview.short_fingerprint} · TCP ${overview.tcp_port} / UDP ${overview.udp_port}`
                : t("admin.subtitle")}
            </p>
          </div>
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            {overview && (
              <span
                className="tabular-nums"
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "6px",
                  padding: "4px 11px",
                  borderRadius: "999px",
                  background: sessions.length > 0 ? "var(--status-lan-soft)" : "var(--bg-elevated)",
                  color: sessions.length > 0 ? "var(--status-lan)" : "var(--text-secondary)",
                  fontSize: "12px",
                  fontWeight: 600,
                }}
              >
                <span className="pl-status-radar" data-live={sessions.length > 0 ? "true" : "false"} aria-hidden="true" />
                {sessions.length > 0 ? `${sessions.length} ${zh ? "个活跃会话" : "active"}` : `127.0.0.1:${overview.admin_port}`}
              </span>
            )}
            <Button type="button" className="pl-btn" onClick={() => { refreshAudit(); void refreshAll(); }}>
              <RefreshCw size={14} aria-hidden="true" />
              <span>{t("hosts.refresh")}</span>
            </Button>
          </div>
        </header>
      )}

      {overview && (
        <KpiStrip
          zh={zh}
          overview={overview}
          health={health}
          copiedCmdId={copiedCmdId}
          onCopyCommand={handleCopyCommand}
          onInspectHealth={() => setTab("health")}
        />
      )}

      {!toast.hasProvider && errorMsg && (
        <div
          role="alert"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "10px",
            padding: "12px 14px",
            borderRadius: "10px",
            border: "1px solid var(--status-danger)",
            background: "var(--status-danger-soft)",
            color: "var(--status-danger)",
            fontSize: "13px",
          }}
        >
          <span>{errorMsg}</span>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={() => setErrorMsg(null)}
            style={{ color: "var(--status-danger)", padding: "2px 8px", minBlockSize: "24px" }}
          >
            {t("common.close")}
          </Button>
        </div>
      )}

      {adapter.decideApproval && (
        <ApprovalsBanner zh={zh} approvals={approvals} busy={busy} onDecide={decide} />
      )}

      <div ref={tabList} className="pl-tablist pl-tablist-sticky" role="tablist" aria-label={zh ? "主机管理模块" : "Host admin sections"}>
        {adminTabs.map(({ id, label, Icon }, index) => (
          <Button
            key={id}
            id={`admin-tab-${id}`}
            type="button"
            role="tab"
            className="pl-tab"
            aria-selected={tab === id}
            tabIndex={tab === id ? 0 : -1}
            onKeyDown={(ev) => {
              if (ev.altKey || ev.ctrlKey || ev.metaKey) return;
              const count = adminTabs.length;
              let next: number;
              switch (ev.key) {
                case "ArrowLeft": next = (index + count - 1) % count; break;
                case "ArrowRight": next = (index + 1) % count; break;
                case "Home": next = 0; break;
                case "End": next = count - 1; break;
                default: return;
              }
              ev.preventDefault();
              setTab(adminTabs[next].id);
              tabList.current?.querySelectorAll<HTMLElement>('[role="tab"]')[next]?.focus();
            }}
            onClick={() => {
              setTab(id);
              if (id === "ops" && tab === "ops") refreshAudit();
            }}
          >
            <Icon size={14} />
            <span>{label}</span>
          </Button>
        ))}
      </div>

      {tab === "pair" && (
        <div
          role="tabpanel"
          aria-labelledby="admin-tab-pair"
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 310px), 1fr))",
            gap: "16px",
            alignItems: "start",
          }}
        >
          <QrPairingPanel status={pinStatus} busy={busy} onGenerate={handleGeneratePin} onBeforeCopy={onBeforeCopy} />
          <div style={{ display: "grid", gap: "16px" }}>
            <ActiveSessionsCard
              zh={zh}
              sessions={sessions}
              busy={busy}
              canGrantControl={Boolean(adapter.grantControl)}
              onGrantControl={handleGrantControl}
              onDisconnect={handleDisconnectSession}
            />

            {!opsOnly && overview && adapter.setUnattendedPassword && (
              <section className="pl-section" style={{ display: "grid", gap: "10px" }}>
                <UnattendedPasswordBlock
                  zh={zh}
                  overview={overview}
                  adapter={adapter}
                  form={form}
                  setOverview={setOverview}
                  onSuccess={announce}
                  onError={setErrorMsg}
                />
                <div className="pl-row-divider">
                  <SwitchRow
                    label={zh ? "Web 连接需本机审批" : "Require approval for web sessions"}
                    hint={zh ? "弹出 30 秒倒计时通知，可选择完全控制、仅观看或拒绝" : "Prompts a 30s approval window (Accept / View-Only / Reject)"}
                    checked={Boolean(overview.settings.require_session_approval)}
                    disabled={busy}
                    onChange={(val) =>
                      void form.patchHost(
                        { require_session_approval: val },
                        zh ? "已更新连接审批策略" : "Updated approval policy",
                      )
                    }
                  />
                </div>
              </section>
            )}

            {!opsOnly && overview && (
              <section className="pl-section" style={{ display: "grid", gap: "12px" }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "14px" }}>
                  <div>
                    <div style={{ fontWeight: 600, fontSize: "13.5px" }}>{t("admin.whois.title")}</div>
                    <div style={{ fontSize: "12px", color: "var(--text-secondary)", marginTop: "3px" }}>
                      {t("admin.whois.desc")}
                    </div>
                  </div>
                  <Switch
                    className="pl-switch"
                    aria-label={t("admin.whois.title")}
                    checked={!overview.require_pin_always}
                    disabled={busy}
                    onChange={(ev) =>
                      void form.patchHost(
                        { require_pin_always: !ev.target.checked },
                        zh ? "已更新 WhoIs 互信策略" : "Updated WhoIs trust policy",
                      )
                    }
                  />
                </div>
                <div className="pl-row-divider" style={{ opacity: overview.require_pin_always ? 0.55 : 1 }}>
                  <SwitchRow
                    label={zh ? "将 Tailscale WhoIs 互信持久化写入本地信任库" : "Persist Tailscale WhoIs Trust to Local Store"}
                    hint={
                      zh
                        ? "默认关闭（推荐）：每次建连实时验证 Tailscale 节点归属，ACL 撤销后立即生效；带 ACL 标签的节点始终拒绝自动互信。"
                        : "Off by default (recommended): re-evaluates Tailscale ownership on every session so ACL revocations apply immediately. Tagged nodes are always rejected."
                    }
                    checked={Boolean(overview.settings.persist_tailscale_whois_trust)}
                    disabled={busy || overview.require_pin_always}
                    onChange={(val) =>
                      void form.patchHost(
                        { persist_tailscale_whois_trust: val },
                        zh ? "已更新 WhoIs 持久化策略" : "Updated WhoIs persistence policy",
                      )
                    }
                  />
                </div>
              </section>
            )}

            <TrustedDevicesCard
              zh={zh}
              devices={devices}
              busy={busy}
              opsOnly={opsOnly}
              confirmRevokeId={confirmRevokeId}
              canUpdatePolicy={Boolean(adapter.updateDevicePolicy)}
              onRevoke={handleRevoke}
              onUpdateDevicePolicy={handleUpdateDevicePolicy}
              onOpenSettings={onOpenSettings}
              onOpenCollaboration={onOpenCollaboration}
            />
          </div>
        </div>
      )}

      {tab === "chat" && (
        <div role="tabpanel" aria-labelledby="admin-tab-chat" style={{ display: "grid", gap: "14px" }}>
          <RoomChatTab
            adapter={adapter}
            hostName={overview?.host_name ?? ""}
            activeSessions={sessions}
            draft={roomChatDraft}
            sending={roomChatSending}
            onDraftChange={setRoomChatDraft}
            onSend={handleSendRoomChat}
            onNotify={announce}
            onError={setErrorMsg}
          />
        </div>
      )}

      {tab === "network" && overview && <AdminNetworkTab zh={zh} overview={overview} form={form} />}

      {tab === "capture" && overview && (
        <AdminCaptureTab
          zh={zh}
          overview={overview}
          health={health}
          form={form}
          copiedCmdId={copiedCmdId}
          onCopyCommand={handleCopyCommand}
          onJumpToPair={() => setTab("pair")}
        />
      )}

      {tab === "peripherals" && overview && (
        <AdminPeripheralsTab zh={zh} overview={overview} form={form} filePushSlot={filePushBar} />
      )}

      {tab === "ops" && overview && (
        <div role="tabpanel" aria-labelledby="admin-tab-ops" style={{ display: "grid", gap: "14px" }}>
          {opsOnly && filePushBar && (
            <section className="pl-section">
              <div style={{ display: "flex", alignItems: "center", gap: "7px", fontWeight: 600, fontSize: "13.5px" }}>
                <FileUp size={15} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                <span>{zh ? "主动推送本机文件至已连接主控端" : "Push Local File to Connected Client"}</span>
              </div>
              {filePushBar}
            </section>
          )}
          {!opsOnly && (
            <AdminFullOpsSections
              zh={zh}
              overview={overview}
              adapter={adapter}
              form={form}
              confirmReset={confirmReset}
              setConfirmReset={setConfirmReset}
              setOverview={setOverview}
              refreshAudit={refreshAudit}
              onSuccess={announce}
              onError={setErrorMsg}
            />
          )}
          <AuditLogSection adapter={adapter} revision={auditRevision} onRefresh={refreshAudit} />
        </div>
      )}

      {tab === "health" && (
        <HealthCheckTab
          health={health}
          mode={mode}
          adapter={adapter}
          copiedCmdId={copiedCmdId}
          onCopyCommand={handleCopyCommand}
          onRecheck={() => void refreshAll()}
          onNotify={announce}
          onError={setErrorMsg}
        />
      )}

      {!toast.hasProvider && (
        <span
          role="status"
          className="pl-live-toast"
          data-visible={liveStatus ? "true" : "false"}
          style={{
            position: "fixed",
            insetBlockEnd: "16px",
            insetInlineEnd: "20px",
            padding: "6px 12px",
            borderRadius: "8px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-hud-glass)",
            backdropFilter: "blur(10px)",
            fontSize: "12px",
            color: "var(--accent-primary)",
            zIndex: 40,
          }}
        >
          {liveStatus}
        </span>
      )}
    </div>
  );
};
