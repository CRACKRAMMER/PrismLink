import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Activity,
  Camera,
  Check,
  CheckCircle2,
  Clipboard,
  Copy,
  Download,
  FileUp,
  Globe,
  HardDrive,
  KeyRound,
  Monitor,
  Network,
  Plus,
  PowerOff,
  RefreshCw,
  RotateCcw,
  Send,
  Settings,
  Shield,
  Terminal,
  Trash2,
  TriangleAlert,
  Upload,
  Volume2,
  X,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import type {
  AdminHealthItem,
  AdminOverviewResponse,
  AdminSettingsPatch,
  AuditLogEntry,
  AuthorizedClient,
  AuthorizedClientPolicyPatch,
  ChatLogEntry,
  ForcedEncoder,
  HostAdminAdapter,
  HostAppConfig,
  PendingApprovalInfo,
  PinStatusSnapshot,
  SessionPermissionsDto,
  SwEncoderPreset,
  SwRateControl,
  UnifiedSettingsCategory,
} from "../types";
import { AppUpdateCard } from "./AppUpdateCard";
import { QrPairingPanel } from "./QrPairingPanel";
import { useToast } from "./ToastViewport";

export type AdminTab = "pair" | "network" | "capture" | "peripherals" | "ops" | "health";

export interface HostAdminConsoleProps {
  adapter: HostAdminAdapter;
  initialTab?: AdminTab;
  showHeader?: boolean;
  /** `"ops"` shows focused live operations (pairing, sessions, per-device trust, audit, health) for the Desktop unified app; `"full"` retains all static settings tabs for standalone Web `/admin`. */
  mode?: "full" | "ops";
  onOpenSettings?: (category?: UnifiedSettingsCategory) => void;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
}

export const HostAdminConsole: React.FC<HostAdminConsoleProps> = ({
  adapter,
  initialTab,
  showHeader = true,
  mode = "full",
  onOpenSettings,
  onAdminPortRebound,
}) => {
  const { locale, t } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";
  const opsOnly = mode === "ops";

  const [tab, setTab] = useState<AdminTab>(() => {
    if (initialTab) {
      if (opsOnly && !["pair", "ops", "health"].includes(initialTab)) return "pair";
      return initialTab;
    }
    const h = typeof window !== "undefined" ? window.location.hash.replace("#", "") : "";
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
  const [auditLog, setAuditLog] = useState<AuditLogEntry[]>([]);
  const [approvals, setApprovals] = useState<PendingApprovalInfo[]>([]);
  const [unattendedPwDraft, setUnattendedPwDraft] = useState("");
  const [fileBrowserRootDraft, setFileBrowserRootDraft] = useState("");
  const [openChatSessionId, setOpenChatSessionId] = useState<string | null>(null);
  const [sessionChats, setSessionChats] = useState<Record<string, ChatLogEntry[]>>({});
  const [chatReplyDraft, setChatReplyDraft] = useState("");

  // Drafts for multi-field explicit save groups (ports, host name, hooks, send file)
  const [hostNameDraft, setHostNameDraft] = useState("");
  const [bindIpDraft, setBindIpDraft] = useState("0.0.0.0");
  const [tcpPortDraft, setTcpPortDraft] = useState("48989");
  const [udpPortDraft, setUdpPortDraft] = useState("48990");
  const [webPortDraft, setWebPortDraft] = useState("48991");
  const [adminPortDraft, setAdminPortDraft] = useState("48992");
  const [tlsCertDraft, setTlsCertDraft] = useState("");
  const [tlsKeyDraft, setTlsKeyDraft] = useState("");
  const [relayServerDraft, setRelayServerDraft] = useState("");
  const [relayKeyDraft, setRelayKeyDraft] = useState("");
  const [fileSaveDirDraft, setFileSaveDirDraft] = useState("");
  const [sendFilePath, setSendFilePath] = useState("");
  const [sendFileSessionId, setSendFileSessionId] = useState("");
  const [prepCmdDraft, setPrepCmdDraft] = useState("");
  const [undoCmdDraft, setUndoCmdDraft] = useState("");
  const [appsDraft, setAppsDraft] = useState<HostAppConfig[]>([]);
  const draftsInitializedRef = useRef(false);

  const [bitrateMbpsDraft, setBitrateMbpsDraft] = useState<number>(80);
  const [fecMinParityDraft, setFecMinParityDraft] = useState<string>("10");
  const [swThreadsDraft, setSwThreadsDraft] = useState<string>("0");
  const [swVbvMsDraft, setSwVbvMsDraft] = useState<string>("40");
  const [swCrfDraft, setSwCrfDraft] = useState<string>("23");
  const [fileRateLimitDraft, setFileRateLimitDraft] = useState<string>("25");

  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copiedCmdId, setCopiedCmdId] = useState<string | null>(null);
  const [liveStatus, setLiveStatus] = useState("");
  const lastAnnounceRef = useRef("");
  const lastPinJsonRef = useRef("");
  const lastOverviewJsonRef = useRef("");
  const importInputRef = useRef<HTMLInputElement | null>(null);

  const announce = useCallback(
    (msg: string) => {
      if (toast.hasProvider) {
        toast.pushToast({
          id: "host-admin-status",
          tone: "info",
          message: msg,
        });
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

  const hydrateDrafts = useCallback((ov: AdminOverviewResponse) => {
    setHostNameDraft(ov.settings.host_name);
    setBindIpDraft(ov.settings.bind_ip);
    setTcpPortDraft(String(ov.settings.tcp_port));
    setUdpPortDraft(String(ov.settings.udp_port));
    setWebPortDraft(String(ov.settings.web_port));
    setAdminPortDraft(String(ov.settings.admin_port));
    setTlsCertDraft(ov.settings.web_tls_cert ?? "");
    setTlsKeyDraft(ov.settings.web_tls_key ?? "");
    setRelayServerDraft(ov.settings.relay_server ?? "");
    setRelayKeyDraft("");
    setFileSaveDirDraft(ov.settings.file_save_dir);
    setFileBrowserRootDraft(ov.settings.file_browser_root ?? "");
    setPrepCmdDraft(ov.settings.global_prep_cmd ?? "");
    setUndoCmdDraft(ov.settings.global_undo_cmd ?? "");
    setAppsDraft(ov.settings.apps ?? []);
    setBitrateMbpsDraft(Math.max(5, Math.min(200, Math.round(ov.settings.max_bitrate_kbps / 1000))));
    setFecMinParityDraft(String(ov.settings.fec_min_parity_percent));
    setSwThreadsDraft(String(ov.settings.sw_threads));
    setSwVbvMsDraft(String(ov.settings.sw_vbv_ms));
    setSwCrfDraft(String(ov.settings.sw_crf));
    setFileRateLimitDraft(String(ov.settings.file_rate_limit_mbps));
    draftsInitializedRef.current = true;
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const [ov, pin, devs, hlth, logs, apprs] = await Promise.all([
        adapter.getOverview(),
        adapter.getPinStatus(),
        adapter.listDevices(),
        adapter.getHealth(),
        adapter.getAuditLog ? adapter.getAuditLog().catch(() => []) : Promise.resolve([]),
        adapter.listApprovals ? adapter.listApprovals().catch(() => []) : Promise.resolve([]),
      ]);
      setOverview(ov);
      setPinStatus(pin);
      setDevices(devs);
      setHealth(hlth);
      setAuditLog(logs);
      setApprovals(apprs);
      if (!draftsInitializedRef.current) {
        hydrateDrafts(ov);
      }
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, [adapter, hydrateDrafts]);

  useEffect(() => {
    void refreshAll();
    const id = window.setInterval(() => {
      if (typeof document !== "undefined" && document.visibilityState !== "visible") {
        return;
      }
      void adapter
        .getPinStatus()
        .then((next) => {
          const sig = JSON.stringify(next);
          if (sig !== lastPinJsonRef.current) {
            lastPinJsonRef.current = sig;
            setPinStatus(next);
          }
        })
        .catch(() => {});
      void adapter
        .getOverview()
        .then((next) => {
          const sig = JSON.stringify(next);
          if (sig !== lastOverviewJsonRef.current) {
            lastOverviewJsonRef.current = sig;
            setOverview(next);
          }
        })
        .catch(() => {});
      if (adapter.listApprovals) {
        void adapter.listApprovals().then(setApprovals).catch(() => {});
      }
    }, 1500);
    return () => window.clearInterval(id);
  }, [adapter, refreshAll]);

  const handleGeneratePin = async () => {
    setBusy(true);
    try {
      const next = await adapter.issuePin();
      setPinStatus(next);
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRevoke = async (clientId: string) => {
    if (confirmRevokeId !== clientId) {
      setConfirmRevokeId(clientId);
      return;
    }
    setBusy(true);
    try {
      await adapter.revokeDevice(clientId);
      setConfirmRevokeId(null);
      setDevices(await adapter.listDevices());
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleDisconnectSession = async (sessionId: string) => {
    setBusy(true);
    try {
      await adapter.disconnectSession(sessionId);
      setOverview(await adapter.getOverview());
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handlePatch = async (patch: AdminSettingsPatch, successMsg?: string) => {
    setBusy(true);
    try {
      const next = await adapter.updateSettings(patch);
      setOverview(next);
      // Sync only fields actually modified by this patch so unrelated dirty form drafts stay intact
      if (patch.host_name !== undefined) setHostNameDraft(next.settings.host_name);
      if (patch.bind_ip !== undefined) setBindIpDraft(next.settings.bind_ip);
      if (patch.tcp_port !== undefined) setTcpPortDraft(String(next.settings.tcp_port));
      if (patch.udp_port !== undefined) setUdpPortDraft(String(next.settings.udp_port));
      if (patch.web_port !== undefined) setWebPortDraft(String(next.settings.web_port));
      if (patch.admin_port !== undefined) setAdminPortDraft(String(next.settings.admin_port));
      if (patch.web_tls_cert !== undefined) setTlsCertDraft(next.settings.web_tls_cert ?? "");
      if (patch.web_tls_key !== undefined) setTlsKeyDraft(next.settings.web_tls_key ?? "");
      if (patch.relay_server !== undefined) setRelayServerDraft(next.settings.relay_server ?? "");
      if (patch.relay_key !== undefined) setRelayKeyDraft("");
      if (patch.file_save_dir !== undefined) setFileSaveDirDraft(next.settings.file_save_dir);
      if (patch.file_browser_root !== undefined) setFileBrowserRootDraft(next.settings.file_browser_root ?? "");
      if (patch.global_prep_cmd !== undefined) setPrepCmdDraft(next.settings.global_prep_cmd ?? "");
      if (patch.global_undo_cmd !== undefined) setUndoCmdDraft(next.settings.global_undo_cmd ?? "");
      if (patch.apps !== undefined) setAppsDraft(next.settings.apps ?? []);
      if (patch.max_bitrate_kbps !== undefined) {
        setBitrateMbpsDraft(Math.max(5, Math.min(200, Math.round(next.settings.max_bitrate_kbps / 1000))));
      }
      if (patch.fec_min_parity_percent !== undefined) {
        setFecMinParityDraft(String(next.settings.fec_min_parity_percent));
      }
      if (patch.sw_threads !== undefined) setSwThreadsDraft(String(next.settings.sw_threads));
      if (patch.sw_vbv_ms !== undefined) setSwVbvMsDraft(String(next.settings.sw_vbv_ms));
      if (patch.sw_crf !== undefined) setSwCrfDraft(String(next.settings.sw_crf));
      if (patch.file_rate_limit_mbps !== undefined) {
        setFileRateLimitDraft(String(next.settings.file_rate_limit_mbps));
      }
      setErrorMsg(null);
      if (patch.enable_webrtc_gateway !== undefined || patch.tcp_port !== undefined) {
        setPinStatus(await adapter.getPinStatus().catch(() => pinStatus));
      }
      if (adapter.getAuditLog) {
        void adapter.getAuditLog().then(setAuditLog).catch(() => {});
      }
      if (next.rebound_admin_port) {
        announce(
          zh
            ? `/admin 端口已热切换至 127.0.0.1:${next.rebound_admin_port}，正在跳转…`
            : `/admin rebound to 127.0.0.1:${next.rebound_admin_port}, redirecting…`,
        );
        if (onAdminPortRebound) {
          onAdminPortRebound(next.rebound_admin_port, next.rebound_bootstrap_url);
        }
      } else if (successMsg) {
        announce(successMsg);
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleUpdateDevicePolicy = async (
    clientId: string,
    patch: AuthorizedClientPolicyPatch,
    successMsg: string,
  ) => {
    if (!adapter.updateDevicePolicy) return;
    setBusy(true);
    try {
      const updated = await adapter.updateDevicePolicy(clientId, patch);
      setDevices((prev) => prev.map((d) => (d.client_id === clientId ? updated : d)));
      setErrorMsg(null);
      announce(successMsg);
      if (adapter.getAuditLog) {
        void adapter.getAuditLog().then(setAuditLog).catch(() => {});
      }
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleCopyCommand = async (id: string, cmd: string) => {
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedCmdId(id);
      announce(t("admin.pin.copied"));
      window.setTimeout(() => setCopiedCmdId(null), 2000);
    } catch {
      announce(t("common.copy_failed"));
    }
  };

  const okCount = health.filter((h) => h.ok).length;
  const s = overview?.settings;

  const adminTabs: Array<{ id: AdminTab; label: string; Icon: React.FC<{ size?: number }> }> = opsOnly
    ? [
        { id: "pair", label: zh ? "配对与信任设备" : "Pairing & Trusted Devices", Icon: Shield },
        { id: "ops", label: zh ? "审计日志与传文件" : "Audit & File Push", Icon: Terminal },
        {
          id: "health",
          label: `${zh ? "环境体检" : "Health"} (${okCount}/${health.length})`,
          Icon: Activity,
        },
      ]
    : [
        { id: "pair", label: zh ? "配对与设备" : "Pairing & Devices", Icon: Shield },
        { id: "network", label: zh ? "端口与网络" : "Ports & Network", Icon: Network },
        { id: "capture", label: zh ? "采集编码与隐私" : "Capture & Encoder", Icon: Monitor },
        { id: "peripherals", label: zh ? "音频外设与传输" : "Audio & Transfer", Icon: Volume2 },
        { id: "ops", label: zh ? "钩子与审计日志" : "Apps, Hooks & Audit", Icon: Terminal },
        {
          id: "health",
          label: `${zh ? "环境体检" : "Health"} (${okCount}/${health.length})`,
          Icon: Activity,
        },
      ];

  return (
    <div
      className="pl-view-enter"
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
                  background:
                    overview.active_sessions.length > 0
                      ? "var(--status-lan-soft)"
                      : "var(--bg-elevated)",
                  color:
                    overview.active_sessions.length > 0
                      ? "var(--status-lan)"
                      : "var(--text-secondary)",
                  fontSize: "12px",
                  fontWeight: 600,
                }}
              >
                <span
                  className="pl-status-radar"
                  data-live={overview.active_sessions.length > 0 ? "true" : "false"}
                  aria-hidden="true"
                />
                {overview.active_sessions.length > 0
                  ? `${overview.active_sessions.length} ${zh ? "个活跃会话" : "active"}`
                  : `127.0.0.1:${overview.admin_port}`}
              </span>
            )}
            <button type="button" className="pl-btn" onClick={() => void refreshAll()}>
              <RefreshCw size={14} aria-hidden="true" />
              <span>{t("hosts.refresh")}</span>
            </button>
          </div>
        </header>
      )}

      {/* Compact Host Hardware, Network & Health KPI Strip */}
      {overview && (
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(210px, 1fr))",
            gap: "10px",
          }}
        >
          <div className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
            <div style={{ fontSize: "11px", fontWeight: 600, color: "var(--text-muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
              {zh ? "设备身份指纹 (Ed25519)" : "Host Identity (Ed25519)"}
            </div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
              <span className="font-mono" style={{ fontSize: "13.5px", fontWeight: 600, color: "var(--text-primary)" }}>
                {overview.short_fingerprint}
              </span>
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                style={{ padding: "2px 6px", minBlockSize: "24px", fontSize: "11px" }}
                onClick={() => void handleCopyCommand("host-fp", overview.host_id)}
              >
                {copiedCmdId === "host-fp" ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
                <span>{copiedCmdId === "host-fp" ? (zh ? "已复制" : "Copied") : (zh ? "复制 ID" : "Copy ID")}</span>
              </button>
            </div>
          </div>

          <div className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
            <div style={{ fontSize: "11px", fontWeight: 600, color: "var(--text-muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
              {zh ? "硬件编码与显示" : "Hardware Codecs & Displays"}
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "5px" }}>
              {(overview.hardware_codecs.length > 0 ? overview.hardware_codecs : ["SW"]).map((c) => (
                <span
                  key={c}
                  className="font-mono"
                  style={{
                    padding: "2px 7px",
                    borderRadius: "999px",
                    background: "var(--accent-soft)",
                    color: "var(--accent-text)",
                    fontSize: "11px",
                    fontWeight: 600,
                  }}
                >
                  {c.toUpperCase()}
                </span>
              ))}
              <span className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>
                · {overview.displays.length} {zh ? "显示器" : overview.displays.length === 1 ? "Display" : "Displays"}
              </span>
            </div>
          </div>

          <div className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
            <div style={{ fontSize: "11px", fontWeight: 600, color: "var(--text-muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
              {zh ? "接入地址与 Web 端" : "Reachable Endpoints"}
            </div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "6px", minInlineSize: 0 }}>
              <span
                className="font-mono"
                style={{
                  fontSize: "12px",
                  color: "var(--text-primary)",
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
                title={[...overview.local_addrs, overview.tailscale_ip, overview.web_url].filter(Boolean).join(" · ")}
              >
                {overview.local_addrs[0] ?? overview.tailscale_ip ?? `127.0.0.1:${overview.tcp_port}`}
              </span>
              {overview.web_url && (
                <button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  style={{ padding: "2px 6px", minBlockSize: "24px", fontSize: "11px", flexShrink: 0 }}
                  onClick={() => void handleCopyCommand("web-url", overview.web_url!)}
                >
                  {copiedCmdId === "web-url" ? <Check size={12} aria-hidden="true" /> : <Globe size={12} aria-hidden="true" />}
                  <span>Web</span>
                </button>
              )}
            </div>
          </div>

          <div className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
            <div style={{ fontSize: "11px", fontWeight: 600, color: "var(--text-muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
              {zh ? "环境健康度" : "Host Health"}
            </div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
              <span
                className="font-mono"
                style={{
                  fontSize: "13.5px",
                  fontWeight: 600,
                  color: okCount === health.length && health.length > 0 ? "var(--status-lan)" : "var(--status-derp)",
                }}
              >
                {okCount}/{health.length} {zh ? "通过" : "OK"}
              </span>
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                style={{ padding: "2px 7px", minBlockSize: "24px", fontSize: "11px" }}
                onClick={() => setTab("health")}
              >
                {zh ? "查看体检" : "Inspect"}
              </button>
            </div>
          </div>
        </div>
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
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={() => setErrorMsg(null)}
            style={{ color: "var(--status-danger)", padding: "2px 8px", minBlockSize: "24px" }}
          >
            {t("common.close")}
          </button>
        </div>
      )}

      {/* Global Pending Connection Approvals Banner (visible across ALL admin tabs) */}
      {approvals.length > 0 && adapter.decideApproval && (
        <section
          className="pl-section"
          style={{ borderColor: "var(--status-derp)", background: "var(--status-derp-soft)" }}
        >
          <h3 className="pl-section-title" style={{ color: "var(--status-derp)" }}>
            {zh ? `待审批接入请求 (${approvals.length})` : `Pending Connection Approvals (${approvals.length})`}
          </h3>
          <div style={{ display: "grid", gap: "8px" }}>
            {approvals.map((ap) => (
              <div
                key={ap.request_id}
                style={{
                  display: "flex",
                  flexWrap: "wrap",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: "8px",
                  padding: "10px 12px",
                  borderRadius: "9px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-surface)",
                }}
              >
                <div>
                  <div style={{ fontWeight: 600, fontSize: "13px" }}>{ap.client_name}</div>
                  <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                    {ap.peer_addr} · {ap.remaining_secs}s
                  </div>
                </div>
                <div style={{ display: "flex", gap: "6px", flexWrap: "wrap" }}>
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={busy}
                    onClick={async () => {
                      await adapter.decideApproval!(ap.request_id, { accepted: true, view_only: false });
                      setApprovals((prev) => prev.filter((x) => x.request_id !== ap.request_id));
                      announce(zh ? `已允许 ${ap.client_name} 控制` : `Approved ${ap.client_name}`);
                    }}
                  >
                    {zh ? "允许完全控制" : "Accept"}
                  </button>
                  <button
                    type="button"
                    className="pl-btn"
                    disabled={busy}
                    onClick={async () => {
                      await adapter.decideApproval!(ap.request_id, { accepted: true, view_only: true });
                      setApprovals((prev) => prev.filter((x) => x.request_id !== ap.request_id));
                      announce(zh ? `已允许 ${ap.client_name} 仅观看` : `Approved ${ap.client_name} (View-Only)`);
                    }}
                  >
                    {zh ? "仅观看" : "View-Only"}
                  </button>
                  <button
                    type="button"
                    className="pl-btn pl-btn-danger"
                    disabled={busy}
                    onClick={async () => {
                      await adapter.decideApproval!(ap.request_id, { accepted: false, reason: "rejected_by_host" });
                      setApprovals((prev) => prev.filter((x) => x.request_id !== ap.request_id));
                      announce(zh ? `已拒绝 ${ap.client_name}` : `Rejected ${ap.client_name}`);
                    }}
                  >
                    {zh ? "拒绝" : "Reject"}
                  </button>
                </div>
              </div>
            ))}
          </div>
        </section>
      )}

      {/* Single-row scrollable WAI-ARIA sticky Tablist */}
      <div className="pl-tablist pl-tablist-sticky" role="tablist" aria-label={zh ? "主机管理模块" : "Host admin sections"}>
        {adminTabs.map(({ id, label, Icon }) => (
          <button
            key={id}
            id={`admin-tab-${id}`}
            type="button"
            role="tab"
            className="pl-tab"
            aria-selected={tab === id}
            onClick={(ev) => {
              setTab(id);
              ev.currentTarget.scrollIntoView({ block: "nearest", inline: "nearest" });
              if (id === "ops" && adapter.getAuditLog) {
                void adapter.getAuditLog().then(setAuditLog).catch(() => {});
              }
            }}
          >
            <Icon size={14} />
            <span>{label}</span>
          </button>
        ))}
      </div>

      {/* Tab 1: Pairing, Active Sessions & Trusted Devices */}
      {tab === "pair" && (
        <div
          role="tabpanel"
          aria-labelledby="admin-tab-pair"
          style={{
            display: "grid",
            gridTemplateColumns: "repeat(auto-fit, minmax(310px, 1fr))",
            gap: "16px",
            alignItems: "start",
          }}
        >
          <QrPairingPanel status={pinStatus} busy={busy} onGenerate={handleGeneratePin} />

          <div style={{ display: "grid", gap: "16px" }}>
            <section className="pl-section">
              <h3 className="pl-section-title">{t("admin.sessions.heading")}</h3>
              {overview && overview.active_sessions.length > 0 ? (
                <div style={{ display: "grid", gap: "8px" }}>
                  {overview.active_sessions.map((sess) => {
                    const perms: SessionPermissionsDto = sess.permissions ?? {
                      allow_keyboard_mouse: true,
                      allow_gamepad: true,
                      allow_clipboard: true,
                      allow_file_transfer: true,
                      allow_remote_power: false,
                      view_only: false,
                    };
                    const permChips: Array<[keyof SessionPermissionsDto, string]> = [
                      ["view_only", zh ? "仅观看" : "View-Only"],
                      ["allow_keyboard_mouse", zh ? "键鼠" : "KBM"],
                      ["allow_gamepad", zh ? "手柄" : "Pad"],
                      ["allow_clipboard", zh ? "剪贴板" : "Clip"],
                      ["allow_file_transfer", zh ? "文件" : "Files"],
                      ["allow_remote_power", zh ? "电源" : "Power"],
                    ];
                    return (
                      <div
                        key={sess.session_id}
                        style={{
                          display: "grid",
                          gap: "8px",
                          padding: "10px 12px",
                          borderRadius: "9px",
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-input)",
                        }}
                      >
                        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
                          <div>
                            <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                              <span style={{ fontWeight: 600, fontSize: "13px" }}>{sess.client_name}</span>
                              <span
                                className="font-mono"
                                style={{
                                  padding: "1px 6px",
                                  borderRadius: "999px",
                                  fontSize: "10.5px",
                                  fontWeight: 600,
                                  background:
                                    sess.transport === "webrtc-str0m"
                                      ? "var(--status-p2p-soft)"
                                      : "var(--accent-soft)",
                                  color:
                                    sess.transport === "webrtc-str0m"
                                      ? "var(--status-p2p)"
                                      : "var(--accent-text)",
                                }}
                              >
                                {sess.transport === "webrtc-str0m" ? "WebRTC" : "Native"}
                              </span>
                              {sess.is_controller !== undefined && (
                                <span
                                  style={{
                                    padding: "1px 7px",
                                    borderRadius: "999px",
                                    fontSize: "10.5px",
                                    fontWeight: 620,
                                    background: sess.is_controller
                                      ? "var(--status-lan-soft)"
                                      : "var(--status-derp-soft)",
                                    color: sess.is_controller
                                      ? "var(--status-lan)"
                                      : "var(--status-derp)",
                                  }}
                                >
                                  {sess.is_controller
                                    ? zh
                                      ? "主控端"
                                      : "Controller"
                                    : zh
                                      ? "观看中"
                                      : "Observer"}
                                </span>
                              )}
                            </div>
                            <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                              {sess.link_profile} · {sess.peer_addr}
                            </div>
                          </div>
                          <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                            {!sess.is_controller && adapter.grantControl && (
                              <button
                                type="button"
                                className="pl-btn pl-btn-primary"
                                disabled={busy}
                                onClick={async () => {
                                  setBusy(true);
                                  try {
                                    await adapter.grantControl!(sess.session_id);
                                    setOverview(await adapter.getOverview());
                                    announce(
                                      zh
                                        ? `已将控制权移交给 ${sess.client_name}`
                                        : `Granted control to ${sess.client_name}`,
                                    );
                                  } catch (err) {
                                    announce(err instanceof Error ? err.message : String(err));
                                  } finally {
                                    setBusy(false);
                                  }
                                }}
                              >
                                <Check size={13} aria-hidden="true" />
                                <span>{zh ? "设为控端" : "Grant Control"}</span>
                              </button>
                            )}
                            <button
                              type="button"
                              className="pl-btn pl-btn-danger"
                              disabled={busy}
                              onClick={() => void handleDisconnectSession(sess.session_id)}
                            >
                              <PowerOff size={13} aria-hidden="true" />
                              <span>{t("admin.sessions.disconnect")}</span>
                            </button>
                          </div>
                        </div>
                        {adapter.updateSessionPermissions && (
                          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                            {permChips.map(([key, label]) => {
                              const active = Boolean(perms[key]);
                              return (
                                <button
                                  key={key}
                                  type="button"
                                  className="pl-btn"
                                  disabled={busy}
                                  aria-pressed={active}
                                  style={{
                                    padding: "2px 8px",
                                    fontSize: "11px",
                                    minBlockSize: "24px",
                                    borderColor: active ? "var(--accent-primary)" : "var(--border-subtle)",
                                    color: active ? "var(--accent-text)" : "var(--text-muted)",
                                  }}
                                  onClick={async () => {
                                    const nextVal = !active;
                                    await adapter.updateSessionPermissions!(sess.session_id, {
                                      [key]: nextVal,
                                    });
                                    setOverview(await adapter.getOverview());
                                    announce(zh ? `已实时更新会话权限` : `Updated session permissions`);
                                  }}
                                >
                                  {active ? (
                                    <Check size={11} aria-hidden="true" />
                                  ) : (
                                    <X size={11} aria-hidden="true" />
                                  )}
                                  <span>{label}</span>
                                </button>
                              );
                            })}
                            {adapter.listSessionChat && adapter.sendSessionChat && (
                              <button
                                type="button"
                                className="pl-btn"
                                style={{
                                  padding: "2px 8px",
                                  fontSize: "11px",
                                  minBlockSize: "24px",
                                  borderColor:
                                    openChatSessionId === sess.session_id
                                      ? "var(--accent-primary)"
                                      : "var(--border-subtle)",
                                }}
                                onClick={async () => {
                                  if (openChatSessionId === sess.session_id) {
                                    setOpenChatSessionId(null);
                                  } else {
                                    setOpenChatSessionId(sess.session_id);
                                    const msgs = await adapter.listSessionChat!(sess.session_id).catch(() => []);
                                    setSessionChats((prev) => ({ ...prev, [sess.session_id]: msgs }));
                                  }
                                }}
                              >
                                {zh ? "聊天" : "Chat"}
                              </button>
                            )}
                          </div>
                        )}
                        {openChatSessionId === sess.session_id && adapter.sendSessionChat && (
                          <div
                            style={{
                              display: "grid",
                              gap: "6px",
                              padding: "8px",
                              borderRadius: "7px",
                              background: "var(--bg-surface)",
                              border: "1px solid var(--border-subtle)",
                            }}
                          >
                            <div
                              style={{
                                maxBlockSize: "120px",
                                overflowY: "auto",
                                display: "grid",
                                gap: "4px",
                                fontSize: "11.5px",
                              }}
                            >
                              {(sessionChats[sess.session_id] ?? []).length === 0 ? (
                                <span style={{ color: "var(--text-muted)" }}>
                                  {zh ? "暂无会话消息" : "No chat messages yet"}
                                </span>
                              ) : (
                                (sessionChats[sess.session_id] ?? []).map((m) => (
                                  <div key={m.message_id}>
                                    <strong style={{ color: m.from_host ? "var(--accent-text)" : "var(--text-primary)" }}>
                                      {m.sender_name}:
                                    </strong>{" "}
                                    <span>{m.text}</span>
                                  </div>
                                ))
                              )}
                            </div>
                            <div style={{ display: "flex", gap: "6px" }}>
                              <input
                                className="pl-input"
                                style={{ flex: 1, fontSize: "12px", padding: "4px 8px" }}
                                value={chatReplyDraft}
                                onChange={(e) => setChatReplyDraft(e.target.value)}
                                placeholder={zh ? "回复客户端消息…" : "Reply to client…"}
                                onKeyDown={async (e) => {
                                  if (e.key === "Enter" && chatReplyDraft.trim()) {
                                    const msg = await adapter.sendSessionChat!(sess.session_id, chatReplyDraft.trim());
                                    setChatReplyDraft("");
                                    setSessionChats((prev) => ({
                                      ...prev,
                                      [sess.session_id]: [...(prev[sess.session_id] ?? []), msg],
                                    }));
                                  }
                                }}
                              />
                              <button
                                type="button"
                                className="pl-btn"
                                style={{ padding: "4px 10px", fontSize: "11.5px" }}
                                onClick={async () => {
                                  if (!chatReplyDraft.trim()) return;
                                  const msg = await adapter.sendSessionChat!(sess.session_id, chatReplyDraft.trim());
                                  setChatReplyDraft("");
                                  setSessionChats((prev) => ({
                                    ...prev,
                                    [sess.session_id]: [...(prev[sess.session_id] ?? []), msg],
                                  }));
                                }}
                              >
                                {zh ? "发送" : "Send"}
                              </button>
                            </div>
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              ) : (
                <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                  {t("admin.sessions.none")}
                </div>
              )}
            </section>

            {!opsOnly && overview && adapter.setUnattendedPassword && (() => {
              const unattendedPwConfigured = Boolean(
                overview.unattended_password_configured ?? overview.settings.unattended_password_configured,
              );
              return (
              <section className="pl-section" style={{ display: "grid", gap: "10px" }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
                  <div>
                    <div style={{ fontWeight: 600, fontSize: "13.5px" }}>
                      {zh ? "固定无人值守密码（Argon2id）" : "Fixed Unattended Password (Argon2id)"}
                    </div>
                    <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                      {unattendedPwConfigured
                        ? zh
                          ? "已配置固定访问密码（仅保存 Argon2id 哈希，永不明文回显）"
                          : "Configured (stored strictly as Argon2id PHC hash; never echoed)"
                        : zh
                          ? "未配置。设置 ≥ 8 位密码后，已授权或远程设备可免一次性 PIN 无人值守接入。"
                          : "Not set. Set an 8+ char password to allow unattended access without a 6-digit PIN."}
                    </div>
                  </div>
                  <span
                    className="font-mono"
                    style={{
                      fontSize: "11px",
                      padding: "2px 8px",
                      borderRadius: "999px",
                      background: unattendedPwConfigured
                        ? "var(--status-lan-soft)"
                        : "var(--bg-sidebar)",
                      color: unattendedPwConfigured
                        ? "var(--status-lan)"
                        : "var(--text-muted)",
                    }}
                  >
                    {unattendedPwConfigured
                      ? zh ? "已启用" : "Active"
                      : zh ? "未设置" : "Off"}
                  </span>
                </div>
                <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
                  <input
                    type="password"
                    className="pl-input font-mono"
                    style={{ flex: "1 1 180px" }}
                    placeholder={zh ? "输入新无人值守密码（至少 8 位）" : "New password (min 8 chars)"}
                    value={unattendedPwDraft}
                    onChange={(ev) => setUnattendedPwDraft(ev.target.value)}
                  />
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={busy || unattendedPwDraft.length < 8}
                    onClick={async () => {
                      setBusy(true);
                      try {
                        await adapter.setUnattendedPassword!(unattendedPwDraft);
                        setUnattendedPwDraft("");
                        setOverview(await adapter.getOverview());
                        announce(zh ? "已更新固定无人值守密码" : "Unattended password updated");
                      } catch (err) {
                        setErrorMsg(err instanceof Error ? err.message : String(err));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    {zh ? "保存密码" : "Set Password"}
                  </button>
                  {unattendedPwConfigured && (
                    <button
                      type="button"
                      className="pl-btn pl-btn-danger"
                      disabled={busy}
                      onClick={async () => {
                        setBusy(true);
                        try {
                          await adapter.setUnattendedPassword!(null);
                          setOverview(await adapter.getOverview());
                          announce(zh ? "已清除固定无人值守密码" : "Unattended password cleared");
                        } catch (err) {
                          setErrorMsg(err instanceof Error ? err.message : String(err));
                        } finally {
                          setBusy(false);
                        }
                      }}
                    >
                      {zh ? "清除" : "Clear"}
                    </button>
                  )}
                </div>

                <div
                  style={{
                    display: "grid",
                    gap: "8px",
                    paddingBlockStart: "8px",
                    borderBlockStart: "1px solid var(--border-subtle)",
                  }}
                >
                  <label className="pl-switch-row" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                    <div>
                      <div style={{ fontWeight: 560, fontSize: "13px" }}>
                        {zh ? "有人值守时需本机手动审批连接" : "Require Host Approval on Incoming Sessions"}
                      </div>
                      <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                        {zh ? "弹出 30 秒倒计时通知，可选择完全控制、仅观看或拒绝" : "Prompts a 30s approval window (Accept / View-Only / Reject)"}
                      </div>
                    </div>
                    <input
                      type="checkbox"
                      role="switch"
                      className="pl-switch"
                      checked={Boolean(overview.settings.require_session_approval)}
                      disabled={busy}
                      onChange={(ev) =>
                        void handlePatch(
                          { require_session_approval: ev.target.checked },
                          zh ? "已更新连接审批策略" : "Updated approval policy",
                        )
                      }
                    />
                  </label>
                  <label
                    className="pl-switch-row"
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: "12px",
                      opacity: overview.settings.require_session_approval ? 1 : 0.55,
                    }}
                  >
                    <span style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
                      {zh ? "已配对信任设备免审批直连" : "Skip Approval for Previously Paired Devices"}
                    </span>
                    <input
                      type="checkbox"
                      role="switch"
                      className="pl-switch"
                      checked={overview.settings.skip_approval_for_paired ?? true}
                      disabled={busy || !overview.settings.require_session_approval}
                      onChange={(ev) =>
                        void handlePatch({ skip_approval_for_paired: ev.target.checked })
                      }
                    />
                  </label>
                </div>
              </section>
              );
            })()}

            {!opsOnly && overview && (
              <section className="pl-section" style={{ display: "grid", gap: "12px" }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "14px" }}>
                  <div>
                    <div style={{ fontWeight: 600, fontSize: "13.5px" }}>{t("admin.whois.title")}</div>
                    <div style={{ fontSize: "12px", color: "var(--text-secondary)", marginTop: "3px" }}>
                      {t("admin.whois.desc")}
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    role="switch"
                    className="pl-switch"
                    aria-label={t("admin.whois.title")}
                    checked={!overview.require_pin_always}
                    disabled={busy}
                    onChange={(ev) =>
                      void handlePatch(
                        { require_pin_always: !ev.target.checked },
                        zh ? "已更新 WhoIs 互信策略" : "Updated WhoIs trust policy",
                      )
                    }
                  />
                </div>
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: "14px",
                    paddingBlockStart: "10px",
                    borderBlockStart: "1px solid var(--border-subtle)",
                    opacity: overview.require_pin_always ? 0.55 : 1,
                  }}
                >
                  <div>
                    <div style={{ fontWeight: 560, fontSize: "13px" }}>
                      {zh
                        ? "将 Tailscale WhoIs 互信持久化写入本地信任库"
                        : "Persist Tailscale WhoIs Trust to Local Store"}
                    </div>
                    <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                      {zh
                        ? "默认关闭（推荐）：每次建连实时验证 Tailscale 节点归属，ACL 撤销后立即生效；带 ACL 标签的节点始终拒绝自动互信。"
                        : "Off by default (recommended): re-evaluates Tailscale ownership on every session so ACL revocations apply immediately. Tagged nodes are always rejected."}
                    </div>
                  </div>
                  <input
                    type="checkbox"
                    role="switch"
                    className="pl-switch"
                    aria-label={
                      zh
                        ? "将 Tailscale WhoIs 互信持久化写入本地信任库"
                        : "Persist Tailscale WhoIs Trust to Local Store"
                    }
                    checked={Boolean(overview.settings.persist_tailscale_whois_trust)}
                    disabled={busy || overview.require_pin_always}
                    onChange={(ev) =>
                      void handlePatch(
                        { persist_tailscale_whois_trust: ev.target.checked },
                        zh ? "已更新 WhoIs 持久化策略" : "Updated WhoIs persistence policy",
                      )
                    }
                  />
                </div>
              </section>
            )}

            <section className="pl-section">
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", flexWrap: "wrap" }}>
                <div>
                  <h3 className="pl-section-title">
                    {t("admin.devices.heading")} ({devices.length})
                  </h3>
                  <p style={{ margin: "3px 0 0", fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {zh
                      ? "按单台信任设备独立控制「连入自动解锁（SDDM/锁屏）」与「免审批」权限；自动解锁需主控端为本机同时开启。"
                      : "Grant per-device Auto-Unlock (SDDM / lock screen) and skip-approval permissions independently. Auto-Unlock requires mutual opt-in on the client."}
                  </p>
                </div>
                {opsOnly && onOpenSettings && (
                  <button
                    type="button"
                    className="pl-btn"
                    style={{ fontSize: "12px" }}
                    onClick={() => onOpenSettings("network")}
                  >
                    <Settings size={13} aria-hidden="true" />
                    <span>{zh ? "安全与被控设置" : "Host Settings"}</span>
                  </button>
                )}
              </div>
              {devices.length === 0 ? (
                <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                  {t("admin.devices.empty")}
                </div>
              ) : (
                <div style={{ display: "grid", gap: "10px" }}>
                  {devices.map((d) => {
                    const confirming = confirmRevokeId === d.client_id;
                    const allowUnlock = Boolean(d.allow_auto_unlock);
                    const skipApproval = d.skip_approval ?? true;
                    return (
                      <div key={d.client_id} className="pl-device-card">
                        <div
                          style={{
                            display: "flex",
                            alignItems: "flex-start",
                            justifyContent: "space-between",
                            gap: "12px",
                          }}
                        >
                          <div style={{ minInlineSize: 0, flex: 1 }}>
                            <div style={{ display: "flex", alignItems: "center", gap: "6px", flexWrap: "wrap" }}>
                              <span style={{ fontWeight: 600, fontSize: "13.5px" }}>
                                {d.client_name || d.client_id}
                              </span>
                              <span className="pl-role-badge">{d.trust_source}</span>
                              {allowUnlock && (
                                <span
                                  className="pl-role-badge"
                                  data-role="host"
                                  style={{ gap: "4px" }}
                                >
                                  <KeyRound size={10} aria-hidden="true" />
                                  <span>{zh ? "可自动解锁" : "Auto-Unlock"}</span>
                                </span>
                              )}
                            </div>
                            <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)", marginTop: "2px" }}>
                              {d.client_id.slice(0, 22)}…
                            </div>
                          </div>
                          <button
                            type="button"
                            className={confirming ? "pl-btn pl-btn-danger" : "pl-btn"}
                            disabled={busy}
                            onClick={() => void handleRevoke(d.client_id)}
                            style={{ fontSize: "12px", flexShrink: 0 }}
                          >
                            <Trash2 size={13} aria-hidden="true" />
                            <span>
                              {confirming ? t("admin.devices.confirm_revoke") : t("admin.devices.revoke")}
                            </span>
                          </button>
                        </div>

                        {adapter.updateDevicePolicy && (
                          <div
                            style={{
                              display: "grid",
                              gap: "8px",
                              paddingBlockStart: "8px",
                              borderBlockStart: "1px solid var(--border-subtle)",
                            }}
                          >
                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: "12px",
                                cursor: "pointer",
                              }}
                            >
                              <div>
                                <div style={{ fontSize: "12.5px", fontWeight: 540 }}>
                                  {zh ? "允许此设备连入时自动解锁（SDDM / 锁屏）" : "Allow Auto-Unlock (SDDM / Lock Screen)"}
                                </div>
                                <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                                  {zh
                                    ? "默认关闭；仅此设备在主控端也开启自动解锁时触发"
                                    : "Off by default; triggers only when this client also requests auto-unlock"}
                                </div>
                              </div>
                              <input
                                type="checkbox"
                                role="switch"
                                className="pl-switch"
                                checked={allowUnlock}
                                disabled={busy}
                                onChange={(ev) =>
                                  void handleUpdateDevicePolicy(
                                    d.client_id,
                                    { allow_auto_unlock: ev.target.checked },
                                    ev.target.checked
                                      ? zh
                                        ? `已允许 ${d.client_name} 连入自动解锁`
                                        : `Enabled Auto-Unlock for ${d.client_name}`
                                      : zh
                                        ? `已关闭 ${d.client_name} 自动解锁`
                                        : `Disabled Auto-Unlock for ${d.client_name}`,
                                  )
                                }
                              />
                            </label>

                            <label
                              style={{
                                display: "flex",
                                alignItems: "center",
                                justifyContent: "space-between",
                                gap: "12px",
                                cursor: "pointer",
                              }}
                            >
                              <div>
                                <div style={{ fontSize: "12.5px", fontWeight: 540 }}>
                                  {zh ? "免连接审批直连" : "Skip Connection Approval Prompt"}
                                </div>
                                <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                                  {zh
                                    ? "开启「有人值守连接审批」时，允许此设备跳过 30 秒弹窗"
                                    : "Bypasses the 30s approval prompt when Host approval is enabled"}
                                </div>
                              </div>
                              <input
                                type="checkbox"
                                role="switch"
                                className="pl-switch"
                                checked={skipApproval}
                                disabled={busy}
                                onChange={(ev) =>
                                  void handleUpdateDevicePolicy(
                                    d.client_id,
                                    { skip_approval: ev.target.checked },
                                    zh
                                      ? `已更新 ${d.client_name} 免审批权限`
                                      : `Updated approval bypass for ${d.client_name}`,
                                  )
                                }
                              />
                            </label>
                          </div>
                        )}
                      </div>
                    );
                  })}
                </div>
              )}
            </section>
          </div>
        </div>
      )}

      {/* Tab 2: Ports & Network (Custom 4 Ports + Rollback + FEC/MTU/WebRTC) */}
      {tab === "network" && overview && s && (
        <div role="tabpanel" aria-labelledby="admin-tab-network" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <div>
              <h3 className="pl-section-title">
                {zh ? "服务端口与监听地址" : "Service Ports & Bind IP"}
              </h3>
              <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
                {zh
                  ? "监听 IP 仅作用于主服务 TCP/UDP 与 Web 门户；/admin 永久锁定在 127.0.0.1。支持热切换与端口冲突自动回滚。"
                  : "Bind IP applies only to TCP/UDP & Web portal. /admin stays locked to 127.0.0.1. Conflicts return 409 without dropping existing listeners."}
              </p>
            </div>

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "主服务绑定 IP" : "Service Bind IP"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  value={bindIpDraft}
                  onChange={(ev) => setBindIpDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "信令 TCP 端口" : "Signaling TCP Port"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={1024}
                  max={65535}
                  value={tcpPortDraft}
                  onChange={(ev) => setTcpPortDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "数据面 UDP 端口" : "Media UDP Port"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={1024}
                  max={65535}
                  value={udpPortDraft}
                  onChange={(ev) => setUdpPortDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "Web 精简远控端口" : "Web Portal Port"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={1024}
                  max={65535}
                  value={webPortDraft}
                  onChange={(ev) => setWebPortDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "/admin 本机管理端口" : "/admin Loopback Port"}
                </span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={1024}
                  max={65535}
                  value={adminPortDraft}
                  onChange={(ev) => setAdminPortDraft(ev.target.value)}
                />
              </label>
            </div>

            <div style={{ display: "flex", justifyContent: "flex-end" }}>
              <button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() =>
                  void handlePatch(
                    {
                      bind_ip: bindIpDraft.trim(),
                      tcp_port: Number(tcpPortDraft),
                      udp_port: Number(udpPortDraft),
                      web_port: Number(webPortDraft),
                      admin_port: Number(adminPortDraft),
                    },
                    zh ? "端口已热切换并持久化至 host.toml" : "Ports rebound & saved to host.toml",
                  )
                }
              >
                {zh ? "应用端口并热切换监听" : "Apply & Live-Rebind Ports"}
              </button>
            </div>
          </section>

          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "发现、WebRTC 门户与 TLS 证书" : "Discovery, Web Portal & TLS"}</h3>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div>
                <div style={{ fontWeight: 560, fontSize: "13px" }}>{zh ? "局域网 mDNS 广播发现" : "LAN mDNS Broadcast Discovery"}</div>
                <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                  {zh ? "自动广播最新主机名与自定义 TCP/UDP 端口" : "Broadcasts updated host name & custom TCP/UDP ports"}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.enable_mdns}
                disabled={busy}
                onChange={(ev) => void handlePatch({ enable_mdns: ev.target.checked })}
              />
            </label>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div>
                <div style={{ fontWeight: 560, fontSize: "13px" }}>{zh ? "Tailscale LocalAPI 节点发现" : "Tailscale LocalAPI Discovery"}</div>
                <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                  {overview.tailscale_ip
                    ? `Tailscale IP: ${overview.tailscale_ip} (${overview.tailscale_state})`
                    : overview.tailscale_state}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.enable_tailscale_discovery}
                disabled={busy}
                onChange={(ev) => void handlePatch({ enable_tailscale_discovery: ev.target.checked })}
              />
            </label>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div style={{ display: "flex", alignItems: "flex-start", gap: "10px" }}>
                <Globe size={16} style={{ color: "var(--accent-primary)", marginTop: "2px" }} aria-hidden="true" />
                <div>
                  <div style={{ fontWeight: 560, fontSize: "13px" }}>{t("admin.media.web_title")}</div>
                  <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                    {overview.web_url ? overview.web_url : t("admin.media.web_desc")}
                  </div>
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={overview.web_enabled}
                disabled={busy}
                onChange={(ev) => void handlePatch({ enable_webrtc_gateway: ev.target.checked })}
              />
            </label>

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "Web HTTPS 证书路径" : "Web TLS Cert Path"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="/path/to/tailscale.crt"
                  value={tlsCertDraft}
                  onChange={(ev) => setTlsCertDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "Web HTTPS 私钥路径" : "Web TLS Key Path"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="/path/to/tailscale.key"
                  value={tlsKeyDraft}
                  onChange={(ev) => setTlsKeyDraft(ev.target.value)}
                />
              </label>
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end" }}>
                <button
                type="button"
                className="pl-btn"
                disabled={busy}
                onClick={() =>
                  void handlePatch(
                    {
                      web_tls_cert: tlsCertDraft.trim() || null,
                      web_tls_key: tlsKeyDraft.trim() || null,
                    },
                    zh ? "已更新 Web TLS 配置" : "Updated Web TLS paths",
                  )
                }
              >
                {zh ? "保存 TLS 路径" : "Save TLS Paths"}
              </button>
            </div>

            <div
              className="pl-grid-2"
              style={{ paddingBlockStart: "10px", borderBlockStart: "1px solid var(--border-subtle)" }}
            >
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "自建中继 / 打洞服务器 (prismlink-relay)" : "Self-Hosted Relay / Rendezvous Server"}
                </span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="relay.example.com:48995"
                  value={relayServerDraft}
                  onChange={(ev) => setRelayServerDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "中继鉴权密钥 (可选)" : "Relay Auth Key (Optional)"}{" "}
                  {overview.relay_key_configured ? (zh ? "· 已配置" : "· Configured") : ""}
                </span>
                <input
                  type="password"
                  className="pl-input font-mono"
                  placeholder={
                    overview.relay_key_configured
                      ? zh
                        ? "••••••••（留空则保持原密钥）"
                        : "•••••••• (leave blank to keep)"
                      : zh
                        ? "HMAC 共享密钥"
                        : "HMAC shared key"
                  }
                  value={relayKeyDraft}
                  onChange={(ev) => setRelayKeyDraft(ev.target.value)}
                />
              </label>
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
              {overview.relay_key_configured && (
                <button
                  type="button"
                  className="pl-btn"
                  disabled={busy}
                  onClick={() =>
                    void handlePatch(
                      { relay_key: "" },
                      zh ? "已清除中继鉴权密钥" : "Cleared relay auth key",
                    )
                  }
                >
                  {zh ? "清除密钥" : "Clear Key"}
                </button>
              )}
              <button
                type="button"
                className="pl-btn"
                disabled={busy}
                onClick={() => {
                  const patch: AdminSettingsPatch = {
                    relay_server: relayServerDraft.trim() || null,
                  };
                  if (relayKeyDraft.trim()) {
                    patch.relay_key = relayKeyDraft.trim();
                  }
                  void handlePatch(
                    patch,
                    zh ? "已保存自建中继配置" : "Saved self-hosted relay settings",
                  );
                }}
              >
                {zh ? "保存中继配置" : "Save Relay Config"}
              </button>
            </div>
          </section>

          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "码率上限、RS-FEC 与链路档位覆盖" : "Bitrate Ceiling, RS-FEC & Link Profile"}</h3>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? `全局最高码率上限 (${bitrateMbpsDraft} Mbps)` : `Max Bitrate Ceiling (${bitrateMbpsDraft} Mbps)`}
                </span>
                <input
                  type="range"
                  className="pl-range"
                  min={5}
                  max={200}
                  value={bitrateMbpsDraft}
                  style={
                    {
                      "--range-val": bitrateMbpsDraft,
                      "--range-min": 5,
                      "--range-max": 200,
                    } as React.CSSProperties
                  }
                  onChange={(ev) => setBitrateMbpsDraft(Number(ev.target.value))}
                  onPointerUp={() => void handlePatch({ max_bitrate_kbps: bitrateMbpsDraft * 1000 })}
                  onKeyUp={() => void handlePatch({ max_bitrate_kbps: bitrateMbpsDraft * 1000 })}
                  onBlur={() => {
                    if (bitrateMbpsDraft * 1000 !== s.max_bitrate_kbps) {
                      void handlePatch({ max_bitrate_kbps: bitrateMbpsDraft * 1000 });
                    }
                  }}
                />
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "链路档位覆盖" : "Link Profile Override"}</span>
                <select
                  className="pl-select"
                  value={s.link_profile_override}
                  onChange={(ev) => void handlePatch({ link_profile_override: ev.target.value })}
                >
                  <option value="auto">{zh ? "自动选路" : "Auto"}</option>
                  <option value="lan">{zh ? "LAN 直连 · 1420B" : "LAN Direct · 1420B"}</option>
                  <option value="tailscale_p2p">{zh ? "Tailscale P2P · 1180B" : "Tailscale P2P · 1180B"}</option>
                  <option value="relay_p2p">{zh ? "Relay P2P 打洞 · 1180B" : "Relay P2P · 1180B"}</option>
                  <option value="tailscale_derp">{zh ? "DERP 应急 · 1150B" : "DERP Safe · 1150B"}</option>
                  <option value="relay_tunnel">{zh ? "自建中继隧道 · 1150B" : "Relay Tunnel · 1150B"}</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "RS-FEC 冗余策略" : "RS-FEC Mode"}</span>
                <select
                  className="pl-select"
                  value={s.fec_mode}
                  onChange={(ev) => void handlePatch({ fec_mode: ev.target.value })}
                >
                  <option value="auto">{zh ? "动态自适应" : "Auto Adaptive"}</option>
                  <option value="manual">{zh ? "手动最低冗余比例" : "Manual Minimum Parity"}</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "最低 RS-FEC 冗余 (%)" : "Min FEC Parity (%)"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={0}
                  max={50}
                  disabled={s.fec_mode !== "manual"}
                  value={fecMinParityDraft}
                  onChange={(ev) => setFecMinParityDraft(ev.target.value)}
                  onBlur={() => {
                    const clamped = Math.min(50, Math.max(0, Math.round(Number(fecMinParityDraft) || 0)));
                    setFecMinParityDraft(String(clamped));
                    if (clamped !== s.fec_min_parity_percent) {
                      void handlePatch({ fec_min_parity_percent: clamped });
                    }
                  }}
                />
              </label>
            </div>
          </section>
        </div>
      )}

      {/* Tab 3: Capture, Encoder (No-GPU VM SW First-Class) & Privacy */}
      {tab === "capture" && overview && s && (
        <div role="tabpanel" aria-labelledby="admin-tab-capture" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "本机名称、显示器与虚拟屏" : "Host Identity, Display & Virtual Output"}</h3>
            <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
              <label style={{ display: "grid", gap: "6px", flex: "1 1 240px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{t("admin.media.host_name")}</span>
                <input
                  type="text"
                  className="pl-input"
                  value={hostNameDraft}
                  onChange={(ev) => setHostNameDraft(ev.target.value)}
                />
              </label>
              <button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() => void handlePatch({ host_name: hostNameDraft }, zh ? "已保存主机名称" : "Host name saved")}
              >
                {t("admin.media.save_name")}
              </button>
            </div>

            <div className="pl-grid-2">
              {overview.platform_os === "linux" && (
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "Wayland 采集后端" : "Wayland Capture Backend"}</span>
                  <select
                    className="pl-select"
                    value={s.wayland_backend}
                    onChange={(ev) => void handlePatch({ wayland_backend: ev.target.value })}
                  >
                    <option value="auto">{zh ? "自动路由" : "Auto"}</option>
                    <option value="kde">KDE Plasma 6</option>
                    <option value="gnome">GNOME Mutter</option>
                    <option value="portal">XDG Desktop Portal</option>
                  </select>
                </label>
              )}

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "默认采集物理显示器" : "Default Physical Display"}</span>
                <select
                  className="pl-select"
                  value={s.selected_display_id}
                  onChange={(ev) => void handlePatch({ selected_display_id: Number(ev.target.value) })}
                >
                  {overview.displays.length > 0 ? (
                    overview.displays.map((d) => (
                      <option key={d.display_id} value={d.display_id}>
                        #{d.display_id} {d.name} ({d.width}×{d.height}@{Math.round(d.refresh_mhz / 1000)}Hz)
                      </option>
                    ))
                  ) : (
                    <option value={0}>{zh ? "#0 主显示器" : "#0 Primary Display"}</option>
                  )}
                </select>
              </label>
            </div>

            <div
              style={{
                display: "flex",
                flexWrap: "wrap",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
                padding: "12px 14px",
                borderRadius: "10px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
              }}
            >
              <div>
                <div style={{ fontWeight: 600, fontSize: "13px" }}>{t("admin.media.vd_title")}</div>
                <div className="font-mono" style={{ fontSize: "12px", color: "var(--text-muted)", marginTop: "2px" }}>
                  {s.virtual_display_width}×{s.virtual_display_height}@{s.virtual_display_refresh_hz}Hz
                  {s.virtual_display_hdr ? " · HDR" : ""}
                  {overview.active_virtual_display_id !== null
                    ? zh
                      ? ` · 已启用 (#${overview.active_virtual_display_id})`
                      : ` · Active (#${overview.active_virtual_display_id})`
                    : ""}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                aria-label={t("admin.media.vd_title")}
                checked={overview.active_virtual_display_id !== null}
                disabled={busy || !overview.virtual_display_supported}
                onChange={(ev) => void handlePatch({ virtual_display_active: ev.target.checked })}
              />
            </div>
          </section>

          <section className="pl-section">
            <div>
              <h3 className="pl-section-title">
                {zh ? "编码器与无显卡 VM 软件编码精调" : "Encoder & No-GPU VM Software Tuning"}
              </h3>
              <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
                {zh
                  ? `硬件能力：${overview.hardware_codecs.join(", ") || "纯软件编码"} · 自动模式下无 GPU 时默认优选 libx264 低延迟编码。`
                  : `Hardware codecs: ${overview.hardware_codecs.join(", ") || "Software-only"} · Auto prefers libx264 low-latency when no GPU is present.`}
              </p>
            </div>

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "编码后端选择" : "Encoder Backend"}</span>
                <select
                  className="pl-select"
                  value={s.forced_encoder}
                  onChange={(ev) => void handlePatch({ forced_encoder: ev.target.value as ForcedEncoder })}
                >
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="vaapi">VA-API</option>
                  <option value="sw_x264">{zh ? "软件 libx264" : "Software libx264"}</option>
                  <option value="sw_x265">{zh ? "软件 libx265" : "Software libx265"}</option>
                  <option value="nvenc">NVENC</option>
                  <option value="amf">AMF</option>
                  <option value="qsv">Intel QSV</option>
                  <option value="video_toolbox">Apple VideoToolbox</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "软件编码速度档位" : "SW Encoder Preset"}</span>
                <select
                  className="pl-select"
                  value={s.sw_preset}
                  onChange={(ev) => void handlePatch({ sw_preset: ev.target.value as SwEncoderPreset })}
                >
                  <option value="ultrafast">ultrafast</option>
                  <option value="superfast">superfast</option>
                  <option value="veryfast">veryfast</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "软编码率控制" : "SW Rate Control"}</span>
                <select
                  className="pl-select"
                  value={s.sw_rate_control}
                  onChange={(ev) => void handlePatch({ sw_rate_control: ev.target.value as SwRateControl })}
                >
                  <option value="cbr">CBR</option>
                  <option value="vbr">VBR</option>
                  <option value="crf">CRF</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "软编切片线程数" : "SW Slice Threads"}
                </span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={0}
                  max={32}
                  value={swThreadsDraft}
                  onChange={(ev) => setSwThreadsDraft(ev.target.value)}
                  onBlur={() => {
                    const clamped = Math.min(32, Math.max(0, Math.round(Number(swThreadsDraft) || 0)));
                    setSwThreadsDraft(String(clamped));
                    if (clamped !== s.sw_threads) {
                      void handlePatch({ sw_threads: clamped });
                    }
                  }}
                />
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "VBV 缓冲区时长 (ms)" : "VBV Buffer (ms)"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={16}
                  max={500}
                  value={swVbvMsDraft}
                  onChange={(ev) => setSwVbvMsDraft(ev.target.value)}
                  onBlur={() => {
                    const clamped = Math.min(500, Math.max(16, Math.round(Number(swVbvMsDraft) || 40)));
                    setSwVbvMsDraft(String(clamped));
                    if (clamped !== s.sw_vbv_ms) {
                      void handlePatch({ sw_vbv_ms: clamped });
                    }
                  }}
                />
              </label>

              {s.sw_rate_control === "crf" && (
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>CRF</span>
                  <input
                    type="number"
                    className="pl-input font-mono"
                    min={18}
                    max={35}
                    value={swCrfDraft}
                    onChange={(ev) => setSwCrfDraft(ev.target.value)}
                    onBlur={() => {
                      const clamped = Math.min(35, Math.max(18, Math.round(Number(swCrfDraft) || 23)));
                      setSwCrfDraft(String(clamped));
                      if (clamped !== s.sw_crf) {
                        void handlePatch({ sw_crf: clamped });
                      }
                    }}
                  />
                </label>
              )}
            </div>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "静帧降频节能" : "Static-Frame Downclocking"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.static_frame_downclock}
                disabled={busy}
                onChange={(ev) => void handlePatch({ static_frame_downclock: ev.target.checked })}
              />
            </label>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "客户端断开连接后自动锁屏" : "Lock Host Screen on Disconnect"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.lock_on_disconnect}
                disabled={busy}
                onChange={(ev) => void handlePatch({ lock_on_disconnect: ev.target.checked })}
              />
            </label>

            <div className="pl-row-divider" style={{ display: "grid", gap: "10px" }}>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
                <div>
                  <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
                    <span style={{ fontSize: "13px", fontWeight: 560 }}>
                      {zh ? "连入时自动解锁锁屏（按单台设备独立授权）" : "Auto-Unlock Lock Screen (Per-Device Policy)"}
                    </span>
                    {(() => {
                      const polkitCheck = health.find((h) => h.component === "polkit-auto-unlock");
                      if (!polkitCheck) return null;
                      return (
                        <span
                          className="font-mono"
                          style={{
                            padding: "1px 7px",
                            borderRadius: "999px",
                            fontSize: "10.5px",
                            fontWeight: 600,
                            background: polkitCheck.ok ? "var(--status-lan-soft)" : "var(--status-derp-soft)",
                            color: polkitCheck.ok ? "var(--status-lan)" : "var(--status-derp)",
                          }}
                          title={polkitCheck.detail}
                        >
                          {polkitCheck.ok
                            ? zh
                              ? "Polkit 已就绪"
                              : "Polkit Ready"
                            : zh
                              ? "缺少 Polkit 规则"
                              : "Polkit Missing"}
                        </span>
                      );
                    })()}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginBlockStart: "2px" }}>
                    {zh
                      ? "已改为在「配对与设备 → 已信任设备」中按单台设备独立授权；需被控端对该设备开启且主控端同时勾选，并记入审计日志。"
                      : "Granted independently per trusted device under Pairing & Devices; requires mutual opt-in on both devices and is recorded in the audit log."}
                  </div>
                </div>
                <button
                  type="button"
                  className="pl-btn"
                  style={{ fontSize: "12px" }}
                  onClick={() => setTab("pair")}
                >
                  <KeyRound size={13} aria-hidden="true" />
                  <span>{zh ? "按设备管理" : "Manage Per Device"}</span>
                </button>
              </div>
              {overview.platform_os === "linux" && (
                <div
                  style={{
                    display: "grid",
                    gap: "6px",
                    padding: "10px 12px",
                    borderRadius: "10px",
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--border-subtle)",
                    fontSize: "11.5px",
                    color: "var(--text-secondary)",
                  }}
                >
                  <div style={{ fontWeight: 600, color: "var(--text-primary)" }}>
                    {zh ? "Linux SDDM 开机无人值守一键配置（终端执行）" : "Linux SDDM Unattended Setup (Run in Terminal)"}
                  </div>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px", flexWrap: "wrap" }}>
                    <code className="font-mono" style={{ fontSize: "11px", wordBreak: "break-all" }}>
                      sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma
                    </code>
                    <button
                      type="button"
                      className="pl-btn pl-btn-ghost"
                      style={{ padding: "2px 8px", fontSize: "11px" }}
                      onClick={() =>
                        void navigator.clipboard?.writeText(
                          'sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma',
                        )
                      }
                    >
                      {zh ? "复制方案 B" : "Copy Scheme B"}
                    </button>
                  </div>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px", flexWrap: "wrap" }}>
                    <code className="font-mono" style={{ fontSize: "11px", wordBreak: "break-all" }}>
                      sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode greeter-kms --user "$USER"
                    </code>
                    <button
                      type="button"
                      className="pl-btn pl-btn-ghost"
                      style={{ padding: "2px 8px", fontSize: "11px" }}
                      onClick={() =>
                        void navigator.clipboard?.writeText(
                          'sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode greeter-kms --user "$USER"',
                        )
                      }
                    >
                      {zh ? "复制方案 A" : "Copy Scheme A"}
                    </button>
                  </div>
                </div>
              )}
            </div>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "隐私黑屏保护" : "Privacy Black Screen"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.privacy_black_screen}
                disabled={busy}
                onChange={(ev) => void handlePatch({ privacy_black_screen: ev.target.checked })}
              />
            </label>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div>
                <div style={{ fontSize: "13px" }}>
                  {zh ? "隐私模式同时锁定本机物理键鼠（EVIOCGRAB）" : "Lock Local Physical Input in Privacy Mode (EVIOCGRAB)"}
                </div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                  {zh ? "默认关闭；断开连接或进程退出时由内核自动释放，不会永久锁死" : "Off by default; kernel automatically releases grab on disconnect or exit"}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={Boolean(s.privacy_lock_physical_input)}
                disabled={busy}
                onChange={(ev) => void handlePatch({ privacy_lock_physical_input: ev.target.checked })}
              />
            </label>
          </section>

          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "被控端桌面通知提醒" : "Host Desktop Notifications"}</h3>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div>
                <div style={{ fontSize: "13px", fontWeight: 560 }}>
                  {zh ? "启用本机系统通知" : "Enable Host OS Notifications"}
                </div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                  {zh
                    ? "远程设备连入、断开、发送聊天消息或上传文件时通过系统通知栏即时提醒。"
                    : "Sends native OS notifications on client connect/disconnect, chat messages, and incoming files."}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.notifications_enabled ?? true}
                disabled={busy}
                onChange={(ev) => void handlePatch({ notifications_enabled: ev.target.checked })}
              />
            </label>
            {(s.notifications_enabled ?? true) && (
              <div style={{ display: "grid", gap: "8px", paddingInlineStart: "10px", marginBlockStart: "8px" }}>
                {(
                  [
                    ["notify_on_connect", zh ? "设备连入时通知" : "Notify on Device Connected"],
                    ["notify_on_disconnect", zh ? "设备断开时通知" : "Notify on Device Disconnected"],
                    ["notify_on_chat", zh ? "收到聊天消息时通知" : "Notify on Chat Message"],
                    ["notify_on_file_transfer", zh ? "接收文件完成时通知" : "Notify on File Received"],
                  ] as const
                ).map(([field, label]) => (
                  <label
                    key={field}
                    className="pl-row-divider"
                    style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}
                  >
                    <span style={{ fontSize: "13px" }}>{label}</span>
                    <input
                      type="checkbox"
                      role="switch"
                      className="pl-switch"
                      checked={s[field] ?? true}
                      disabled={busy}
                      onChange={(ev) => void handlePatch({ [field]: ev.target.checked })}
                    />
                  </label>
                ))}
              </div>
            )}
          </section>
        </div>
      )}

      {/* Tab 4: Audio, Virtual Camera, Input & Bidirectional File Transfer */}
      {tab === "peripherals" && overview && s && (
        <div role="tabpanel" aria-labelledby="admin-tab-peripherals" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "被控端音频、虚拟麦克风与虚拟摄像头" : "Host Audio, Virtual Mic & Virtual Camera"}</h3>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "采集音频输出设备" : "Capture Audio Output Device"}</span>
                <select
                  className="pl-select"
                  value={s.preferred_audio_device ?? ""}
                  onChange={(ev) => void handlePatch({ preferred_audio_device: ev.target.value || null })}
                >
                  <option value="">{zh ? "系统默认输出设备" : "System Default Sink"}</option>
                  {overview.audio_outputs.map((dev) => (
                    <option key={dev} value={dev}>
                      {dev}
                    </option>
                  ))}
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "虚拟手柄模拟类型" : "Virtual Gamepad Emulation"}</span>
                <select
                  className="pl-select"
                  value={s.gamepad_emulation}
                  onChange={(ev) => void handlePatch({ gamepad_emulation: ev.target.value })}
                >
                  <option value="dualsense">DualSense</option>
                  <option value="xbox360">Xbox 360</option>
                </select>
              </label>
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
                padding: "10px 12px",
                borderRadius: "9px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
              }}
            >
              <div style={{ display: "flex", alignItems: "center", gap: "9px" }}>
                <Camera size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                <div>
                  <div style={{ fontWeight: 560, fontSize: "13px" }}>
                    {overview.platform_os === "linux"
                      ? zh
                        ? "PipeWire 虚拟摄像头"
                        : "PipeWire Virtual Camera"
                      : zh
                        ? "虚拟摄像头接收"
                        : "Virtual Camera Receiver"}
                  </div>
                  <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {overview.virtual_camera_supported
                      ? `${zh ? "就绪 · 累计接收帧数" : "Ready · Frames received"}: ${overview.virtual_camera_frames}`
                      : zh
                        ? "当前平台暂不支持用户态虚拟摄像头"
                        : "Not available on this platform"}
                  </div>
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.virtual_camera_enabled}
                disabled={busy || !overview.virtual_camera_supported}
                onChange={(ev) => void handlePatch({ virtual_camera_enabled: ev.target.checked })}
              />
            </div>

            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "客户端连接时默认静音本机扬声器" : "Mute Host Speakers on Client Connect"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.mute_host_on_connect}
                disabled={busy}
                onChange={(ev) => void handlePatch({ mute_host_on_connect: ev.target.checked })}
              />
            </label>
            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许全双工虚拟麦克风注入" : "Enable Virtual Microphone Uplink"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.virtual_mic_enabled}
                disabled={busy}
                onChange={(ev) => void handlePatch({ virtual_mic_enabled: ev.target.checked })}
              />
            </label>
            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许远端键鼠输入控制" : "Allow Remote Keyboard & Mouse Input"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.allow_keyboard_mouse}
                disabled={busy}
                onChange={(ev) => void handlePatch({ allow_keyboard_mouse: ev.target.checked })}
              />
            </label>
            <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许远端手柄输入控制" : "Allow Remote Gamepad Input"}</span>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.allow_gamepad}
                disabled={busy}
                onChange={(ev) => void handlePatch({ allow_gamepad: ev.target.checked })}
              />
            </label>
            <label
              className="pl-row-divider"
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
              }}
            >
              <div>
                <div style={{ fontSize: "13px", fontWeight: 560 }}>
                  {zh ? "允许远端电源操作（锁屏 / 休眠 / 重启 / 关机）" : "Allow Remote Power Actions (Lock / Sleep / Restart / Shutdown)"}
                </div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                  {zh
                    ? "默认关闭。开启后，已授权主控端可触发本机锁屏、休眠、重启或关机。"
                    : "Disabled by default. When enabled, trusted clients can lock, sleep, restart, or shut down this host."}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={Boolean(s.allow_remote_power)}
                disabled={busy}
                onChange={(ev) =>
                  void handlePatch(
                    { allow_remote_power: ev.target.checked },
                    zh ? "已更新远端电源控制策略" : "Updated remote power policy",
                  )
                }
              />
            </label>

            <div className="pl-row-divider" style={{ display: "grid", gap: "10px", paddingTop: "10px" }}>
              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "最大并发客户端数（多观看端共享硬编流）" : "Max Concurrent Clients"}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                    {zh
                      ? "控制端与观看端的总并发会话上限（1–16）"
                      : "Total concurrent controller & observer sessions (1–16)"}
                  </div>
                </div>
                <input
                  type="number"
                  className="pl-input font-mono"
                  style={{ inlineSize: "76px", textAlign: "center" }}
                  min={1}
                  max={16}
                  value={s.max_concurrent_sessions ?? 8}
                  disabled={busy}
                  onChange={(ev) => {
                    const n = Math.max(1, Math.min(16, Math.round(Number(ev.target.value) || 1)));
                    void handlePatch({ max_concurrent_sessions: n });
                  }}
                />
              </label>

              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "多控制端协作模式" : "Multi-Controller Control Mode"}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                    {zh
                      ? "单控独占仅 1 台主控操作（其余观看）；多控共享允许所有非只读控制端同时键鼠控制并混音语音输入"
                      : "Exclusive allows 1 active controller; Shared lets all non-view-only clients control and mix voice input simultaneously"}
                  </div>
                </div>
                <select
                  className="pl-select"
                  style={{ inlineSize: "160px" }}
                  value={s.control_mode === "shared" ? "shared" : "exclusive"}
                  disabled={busy}
                  onChange={(ev) =>
                    void handlePatch({
                      control_mode: ev.target.value === "shared" ? "shared" : "exclusive",
                    })
                  }
                >
                  <option value="exclusive">{zh ? "单控独占（默认）" : "Exclusive (Default)"}</option>
                  <option value="shared">{zh ? "多控共享（同时操作）" : "Shared (Simultaneous)"}</option>
                </select>
              </label>

              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "独立多视频流上限（1–4）" : "Max Independent Video Streams (1–4)"}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                    {zh
                      ? "同配置自动去重共享 1 路 GPU 编码，不同分辨率/帧率各自独立编码；>1 时观看端也可自由调整画质"
                      : "Identical profiles share 1 GPU encoder; distinct resolution/FPS spawn independent streams (observers can adjust their own quality when >1)"}
                  </div>
                </div>
                <input
                  type="number"
                  className="pl-input font-mono"
                  style={{ inlineSize: "76px", textAlign: "center" }}
                  min={1}
                  max={4}
                  value={s.max_video_streams ?? 3}
                  disabled={busy}
                  onChange={(ev) => {
                    const n = Math.max(1, Math.min(4, Math.round(Number(ev.target.value) || 1)));
                    void handlePatch({ max_video_streams: n });
                  }}
                />
              </label>

              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", cursor: "pointer" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "允许观看端请求接管控制权（独占模式）" : "Allow Observer Control Handoff Requests (Exclusive)"}
                  </div>
                </div>
                <input
                  type="checkbox"
                  role="switch"
                  className="pl-switch"
                  checked={s.allow_control_handoff ?? true}
                  disabled={busy || s.control_mode === "shared"}
                  onChange={(ev) => void handlePatch({ allow_control_handoff: ev.target.checked })}
                />
              </label>

              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", cursor: "pointer" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "主控断开后自动递补并接管分辨率/键鼠（独占模式）" : "Auto-Promote Observer on Controller Disconnect (Exclusive)"}
                  </div>
                </div>
                <input
                  type="checkbox"
                  role="switch"
                  className="pl-switch"
                  checked={s.auto_promote_observer_on_disconnect ?? true}
                  disabled={busy || s.control_mode === "shared"}
                  onChange={(ev) =>
                    void handlePatch({ auto_promote_observer_on_disconnect: ev.target.checked })
                  }
                />
              </label>
            </div>
          </section>

          <section className="pl-section">
            <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
              <Clipboard size={15} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
              <h3 className="pl-section-title">{zh ? "剪贴板与双向文件传输治理" : "Clipboard & Bidirectional File Transfer"}</h3>
            </div>

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "剪贴板方向限制" : "Clipboard Direction"}</span>
                <select
                  className="pl-select"
                  value={s.clipboard_direction}
                  onChange={(ev) => void handlePatch({ clipboard_direction: ev.target.value })}
                >
                  <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                  <option value="client_to_host">{zh ? "仅接收客户端 → 本机" : "Client → Host Only"}</option>
                  <option value="host_to_client">{zh ? "仅发送本机 → 客户端" : "Host → Client Only"}</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "文件传输限速上限 (MB/s)" : "File Rate Limit (MB/s)"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={5}
                  max={100}
                  value={fileRateLimitDraft}
                  onChange={(ev) => setFileRateLimitDraft(ev.target.value)}
                  onBlur={() => {
                    const clamped = Math.min(100, Math.max(5, Math.round(Number(fileRateLimitDraft) || 25)));
                    setFileRateLimitDraft(String(clamped));
                    if (clamped !== s.file_rate_limit_mbps) {
                      void handlePatch({ file_rate_limit_mbps: clamped });
                    }
                  }}
                />
              </label>
            </div>

            <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
              <label style={{ display: "grid", gap: "6px", flex: "1 1 260px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "客户端上传文件保存目录" : "Incoming File Save Directory"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  value={fileSaveDirDraft}
                  onChange={(ev) => setFileSaveDirDraft(ev.target.value)}
                />
              </label>
              <button
                type="button"
                className="pl-btn"
                disabled={busy}
                onClick={() =>
                  void handlePatch({ file_save_dir: fileSaveDirDraft }, zh ? "已保存接收目录" : "Save directory updated")
                }
              >
                {t("common.save")}
              </button>
            </div>

            <div
              style={{
                display: "grid",
                gap: "10px",
                paddingBlockStart: "10px",
                borderBlockStart: "1px solid var(--border-subtle)",
              }}
            >
              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                <div>
                  <div style={{ fontSize: "13px", fontWeight: 560 }}>
                    {zh ? "允许双栏远程文件管理浏览" : "Enable Dual-Pane Remote File Browser"}
                  </div>
                  <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {zh ? "严格限制在下方根目录内，自动拦截路径穿越与符号链接逃逸" : "Strictly sandboxed within the canonical root below (blocks traversal & symlink escape)"}
                  </div>
                </div>
                <input
                  type="checkbox"
                  role="switch"
                  className="pl-switch"
                  checked={s.file_browser_enabled ?? true}
                  disabled={busy}
                  onChange={(ev) => void handlePatch({ file_browser_enabled: ev.target.checked })}
                />
              </label>
              <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
                <label style={{ display: "grid", gap: "6px", flex: "1 1 260px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                    {zh ? "远程文件浏览根目录（留空默认 PrismLink 共享目录）" : "Remote File Browser Root (blank = Scoped Share Dir)"}
                  </span>
                  <input
                    type="text"
                    className="pl-input font-mono"
                    placeholder={zh ? "留空使用安全共享目录" : "Scoped PrismLink share directory"}
                    value={fileBrowserRootDraft}
                    onChange={(ev) => setFileBrowserRootDraft(ev.target.value)}
                  />
                </label>
                <button
                  type="button"
                  className="pl-btn"
                  disabled={busy}
                  onClick={() =>
                    void handlePatch(
                      { file_browser_root: fileBrowserRootDraft.trim() || null },
                      zh ? "已更新远程文件浏览根目录" : "Updated file browser root",
                    )
                  }
                >
                  {t("common.save")}
                </button>
              </div>
              <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                <div>
                  <div style={{ fontSize: "13px", color: "var(--status-danger)" }}>
                    {zh ? "允许远程删除文件/目录（高风险，默认关闭）" : "Allow Remote File/Folder Deletion (High Risk, Off by Default)"}
                  </div>
                </div>
                <input
                  type="checkbox"
                  role="switch"
                  className="pl-switch"
                  checked={Boolean(s.allow_file_browser_delete)}
                  disabled={busy}
                  onChange={(ev) => void handlePatch({ allow_file_browser_delete: ev.target.checked })}
                />
              </label>
            </div>

            {adapter.sendFileToSession && (
              <div
                style={{
                  display: "grid",
                  gap: "10px",
                  padding: "12px 14px",
                  borderRadius: "10px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-input)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: "7px", fontWeight: 600, fontSize: "13px" }}>
                  <FileUp size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                  <span>{zh ? "主动推送本机文件至已连接主控端" : "Push Local File to Connected Client"}</span>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
                  <input
                    type="text"
                    className="pl-input font-mono"
                    style={{ flex: "1 1 240px" }}
                    placeholder="/tmp/sample.bin"
                    value={sendFilePath}
                    onChange={(ev) => setSendFilePath(ev.target.value)}
                  />
                  {overview.active_sessions.length > 0 && (
                    <select
                      className="pl-select"
                      style={{ inlineSize: "190px" }}
                      value={sendFileSessionId}
                      onChange={(ev) => setSendFileSessionId(ev.target.value)}
                    >
                      <option value="">{zh ? "当前首个活跃会话" : "First Active Session"}</option>
                      {overview.active_sessions.map((sess) => (
                        <option key={sess.session_id} value={sess.session_id}>
                          {sess.client_name} ({sess.session_id})
                        </option>
                      ))}
                    </select>
                  )}
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={busy || !sendFilePath.trim() || overview.active_sessions.length === 0}
                    onClick={async () => {
                      if (!adapter.sendFileToSession) return;
                      setBusy(true);
                      try {
                        const res = await adapter.sendFileToSession(
                          sendFilePath.trim(),
                          sendFileSessionId || undefined,
                        );
                        setSendFilePath("");
                        setErrorMsg(null);
                        announce(
                          zh
                            ? `已开始推送至会话 ${res.session_id} (SHA-256: ${res.sha256.slice(0, 12)}…)`
                            : `File push started to ${res.session_id} (SHA-256: ${res.sha256.slice(0, 12)}…)`,
                        );
                      } catch (err) {
                        setErrorMsg(err instanceof Error ? err.message : String(err));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    <Send size={13} aria-hidden="true" />
                    <span>{zh ? "立即推送" : "Push File"}</span>
                  </button>
                </div>
              </div>
            )}
          </section>
        </div>
      )}

      {/* Tab 5: Startup & Backup, Global Prep/Undo Hooks, Applications & Audit Log (or focused Push File + Audit in ops mode) */}
      {tab === "ops" && overview && s && (
        <div role="tabpanel" aria-labelledby="admin-tab-ops" style={{ display: "grid", gap: "14px" }}>
          {opsOnly && adapter.sendFileToSession && (
            <section className="pl-section">
              <div style={{ display: "flex", alignItems: "center", gap: "7px", fontWeight: 600, fontSize: "13.5px" }}>
                <FileUp size={15} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                <span>{zh ? "主动推送本机文件至已连接主控端" : "Push Local File to Connected Client"}</span>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
                <input
                  type="text"
                  className="pl-input font-mono"
                  style={{ flex: "1 1 240px" }}
                  placeholder="/tmp/sample.bin"
                  value={sendFilePath}
                  onChange={(ev) => setSendFilePath(ev.target.value)}
                />
                {overview.active_sessions.length > 0 && (
                  <select
                    className="pl-select"
                    style={{ inlineSize: "190px" }}
                    value={sendFileSessionId}
                    onChange={(ev) => setSendFileSessionId(ev.target.value)}
                  >
                    <option value="">{zh ? "当前首个活跃会话" : "First Active Session"}</option>
                    {overview.active_sessions.map((sess) => (
                      <option key={sess.session_id} value={sess.session_id}>
                        {sess.client_name} ({sess.session_id})
                      </option>
                    ))}
                  </select>
                )}
                <button
                  type="button"
                  className="pl-btn pl-btn-primary"
                  disabled={busy || !sendFilePath.trim() || overview.active_sessions.length === 0}
                  onClick={async () => {
                    if (!adapter.sendFileToSession) return;
                    setBusy(true);
                    try {
                      const res = await adapter.sendFileToSession(
                        sendFilePath.trim(),
                        sendFileSessionId || undefined,
                      );
                      setSendFilePath("");
                      setErrorMsg(null);
                      announce(
                        zh
                          ? `已开始推送至会话 ${res.session_id} (SHA-256: ${res.sha256.slice(0, 12)}…)`
                          : `File push started to ${res.session_id} (SHA-256: ${res.sha256.slice(0, 12)}…)`,
                      );
                    } catch (err) {
                      setErrorMsg(err instanceof Error ? err.message : String(err));
                    } finally {
                      setBusy(false);
                    }
                  }}
                >
                  <Send size={13} aria-hidden="true" />
                  <span>{zh ? "立即推送" : "Push File"}</span>
                </button>
              </div>
            </section>
          )}

          {!opsOnly && (
          <>
          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "启动策略与配置备份" : "Startup & Configuration Backup"}</h3>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div>
                <div style={{ fontSize: "13px", fontWeight: 560 }}>
                  {zh ? "开机自启被控端服务" : "Launch Host on System Startup"}
                </div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                  {zh
                    ? "登录桌面时自动启动 PrismLink Host 守护进程"
                    : "Automatically starts the PrismLink Host daemon on sign-in"}
                </div>
              </div>
              <input
                type="checkbox"
                role="switch"
                className="pl-switch"
                checked={s.autostart_enabled}
                disabled={busy}
                onChange={(ev) => void handlePatch({ autostart_enabled: ev.target.checked })}
              />
            </label>
            <div className="pl-row-divider" style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
              {adapter.exportConfig && (
                <button
                  type="button"
                  className="pl-btn"
                  onClick={async () => {
                    const json = await adapter.exportConfig!();
                    const blob = new Blob([json], { type: "application/json" });
                    const url = URL.createObjectURL(blob);
                    const a = document.createElement("a");
                    a.href = url;
                    a.download = "prismlink-host-settings.json";
                    a.click();
                    URL.revokeObjectURL(url);
                    announce(zh ? "已导出 Host 配置 JSON" : "Exported Host JSON");
                  }}
                >
                  <Download size={13} aria-hidden="true" />
                  <span>{zh ? "导出 Host JSON" : "Export JSON"}</span>
                </button>
              )}
              {adapter.importConfig && (
                <>
                  <button
                    type="button"
                    className="pl-btn"
                    onClick={() => importInputRef.current?.click()}
                  >
                    <Upload size={13} aria-hidden="true" />
                    <span>{zh ? "导入 Host JSON" : "Import JSON"}</span>
                  </button>
                  <input
                    ref={importInputRef}
                    type="file"
                    accept="application/json,.json"
                    hidden
                    onChange={async (ev) => {
                      const f = ev.target.files?.[0];
                      ev.target.value = "";
                      if (!f) return;
                      setBusy(true);
                      try {
                        const ov = await adapter.importConfig!(await f.text());
                        setOverview(ov);
                        hydrateDrafts(ov);
                        announce(zh ? "已导入 Host 配置" : "Imported Host config");
                      } catch (err) {
                        setErrorMsg(err instanceof Error ? err.message : String(err));
                      } finally {
                        setBusy(false);
                      }
                    }}
                  />
                </>
              )}
              {adapter.resetConfig && (
                <button
                  type="button"
                  className={confirmReset ? "pl-btn pl-btn-danger" : "pl-btn"}
                  onClick={async () => {
                    if (!confirmReset) {
                      setConfirmReset(true);
                      return;
                    }
                    setConfirmReset(false);
                    setBusy(true);
                    try {
                      const ov = await adapter.resetConfig!();
                      setOverview(ov);
                      hydrateDrafts(ov);
                      announce(zh ? "已恢复 Host 默认配置" : "Host config reset");
                    } catch (err) {
                      setErrorMsg(err instanceof Error ? err.message : String(err));
                    } finally {
                      setBusy(false);
                    }
                  }}
                >
                  <RotateCcw size={13} aria-hidden="true" />
                  <span>{confirmReset ? (zh ? "确认恢复默认？" : "Confirm Reset?") : zh ? "恢复默认" : "Reset"}</span>
                </button>
              )}
            </div>
          </section>

          <section className="pl-section">
            <div>
              <h3 className="pl-section-title">
                {zh ? "全局会话生命周期钩子" : "Global Lifecycle Hooks"}
              </h3>
              <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
                {zh
                  ? "仅允许在本机 127.0.0.1 /admin 修改；每条命令严格限时 15 秒并自动终止残留子进程。"
                  : "Editable strictly via local 127.0.0.1 /admin only. Enforced 15s timeout with kill_on_drop."}
              </p>
            </div>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "连接前执行命令" : "Global Prep Command"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="echo prep >> /tmp/prismlink_hook.log"
                  value={prepCmdDraft}
                  onChange={(ev) => setPrepCmdDraft(ev.target.value)}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "断开后清理命令" : "Global Undo Command"}</span>
                <input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="echo undo >> /tmp/prismlink_hook.log"
                  value={undoCmdDraft}
                  onChange={(ev) => setUndoCmdDraft(ev.target.value)}
                />
              </label>
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", gap: "10px", alignItems: "center" }}>
              <button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() =>
                  void handlePatch(
                    {
                      global_prep_cmd: prepCmdDraft.trim() || null,
                      global_undo_cmd: undoCmdDraft.trim() || null,
                    },
                    zh ? "已保存生命周期钩子" : "Saved lifecycle hooks",
                  )
                }
              >
                {zh ? "保存钩子命令" : "Save Lifecycle Hooks"}
              </button>
            </div>
          </section>

          <section className="pl-section">
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
              <h3 className="pl-section-title">{zh ? "应用列表与启动项" : "Applications & Launch Commands"}</h3>
              <button
                type="button"
                className="pl-btn"
                onClick={() =>
                  setAppsDraft((prev) => [
                    ...prev,
                    {
                      id: `app-${Date.now().toString(36)}`,
                      name: zh ? "新应用" : "New App",
                      launch_cmd: null,
                      prep_cmd: null,
                      undo_cmd: null,
                      working_dir: null,
                    },
                  ])
                }
              >
                <Plus size={13} aria-hidden="true" />
                <span>{zh ? "添加应用" : "Add App"}</span>
              </button>
            </div>
            <div style={{ display: "grid", gap: "10px" }}>
              {appsDraft.map((app, idx) => (
                <div
                  key={app.id}
                  style={{
                    display: "grid",
                    gap: "8px",
                    padding: "12px",
                    borderRadius: "10px",
                    border: "1px solid var(--border-subtle)",
                    background: "var(--bg-input)",
                  }}
                >
                  <div style={{ display: "flex", gap: "8px", alignItems: "center" }}>
                    <input
                      type="text"
                      className="pl-input"
                      value={app.name}
                      onChange={(ev) =>
                        setAppsDraft((prev) =>
                          prev.map((item, i) => (i === idx ? { ...item, name: ev.target.value } : item)),
                        )
                      }
                    />
                    <input
                      type="text"
                      className="pl-input font-mono"
                      placeholder={zh ? "启动命令（Desktop 可留空）" : "Launch command (optional)"}
                      value={app.launch_cmd ?? ""}
                      onChange={(ev) =>
                        setAppsDraft((prev) =>
                          prev.map((item, i) =>
                            i === idx ? { ...item, launch_cmd: ev.target.value || null } : item,
                          ),
                        )
                      }
                    />
                    {appsDraft.length > 1 && (
                      <button
                        type="button"
                        className="pl-btn pl-btn-danger"
                        aria-label={zh ? "删除应用" : "Remove app"}
                        onClick={() => setAppsDraft((prev) => prev.filter((_, i) => i !== idx))}
                      >
                        <Trash2 size={13} aria-hidden="true" />
                      </button>
                    )}
                  </div>
                </div>
              ))}
            </div>
            <div style={{ display: "flex", justifyContent: "flex-end", flexWrap: "wrap", gap: "8px" }}>
              <button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() =>
                  void handlePatch({ apps: appsDraft }, zh ? "已保存应用列表" : "Applications saved")
                }
              >
                {zh ? "保存应用列表" : "Save Applications"}
              </button>
            </div>
          </section>
          </>
          )}

          <section className="pl-section">
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
                <HardDrive size={15} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                <h3 className="pl-section-title">
                  {zh ? `安全与会话审计日志 (${auditLog.length})` : `Connection & Operations Audit Log (${auditLog.length})`}
                </h3>
              </div>
              {adapter.getAuditLog && (
                <button
                  type="button"
                  className="pl-btn"
                  onClick={() => void adapter.getAuditLog!().then(setAuditLog).catch(() => {})}
                >
                  <RefreshCw size={13} aria-hidden="true" />
                  <span>{t("hosts.refresh")}</span>
                </button>
              )}
            </div>

            {auditLog.length === 0 ? (
              <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                {zh ? "暂无审计事件记录" : "No audit log entries recorded yet"}
              </div>
            ) : (
              <div className="pl-table-wrap" style={{ maxBlockSize: "340px", overflowY: "auto" }}>
                <table className="pl-table">
                  <thead>
                    <tr>
                      <th>{zh ? "时间" : "Time"}</th>
                      <th>{zh ? "事件" : "Event"}</th>
                      <th>{zh ? "客户端 / 来源" : "Client / Peer"}</th>
                      <th>{zh ? "详情" : "Detail"}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {auditLog.slice(0, 40).map((entry, idx) => (
                      <tr key={`${entry.timestamp_unix}-${idx}`}>
                        <td className="font-mono" style={{ whiteSpace: "nowrap", color: "var(--text-muted)" }}>
                          {new Date(entry.timestamp_unix * 1000).toLocaleTimeString()}
                        </td>
                        <td className="font-mono" style={{ fontWeight: 600, color: "var(--accent-primary)" }}>
                          {entry.event}
                        </td>
                        <td className="font-mono" style={{ whiteSpace: "nowrap" }}>
                          {entry.client_name} · {entry.peer_addr}
                        </td>
                        <td style={{ color: "var(--text-secondary)" }}>
                          {entry.detail}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            )}
          </section>
        </div>
      )}

      {/* Tab 6: One-Click Environment Health Check */}
      {tab === "health" && (
        <div role="tabpanel" aria-labelledby="admin-tab-health" style={{ display: "grid", gap: "12px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <h3 style={{ margin: 0, fontSize: "15px", fontWeight: 600 }}>{t("admin.health.heading")}</h3>
            <button type="button" className="pl-btn" onClick={() => void refreshAll()}>
              <RefreshCw size={14} aria-hidden="true" />
              <span>{t("admin.health.recheck")}</span>
            </button>
          </div>

          <div style={{ display: "grid", gap: "10px" }}>
            {health.map((item) => {
              const color = item.ok
                ? "var(--status-lan)"
                : item.severity === "error"
                  ? "var(--status-danger)"
                  : "var(--status-derp)";
              const bg = item.ok
                ? "var(--status-lan-soft)"
                : item.severity === "error"
                  ? "var(--status-danger-soft)"
                  : "var(--status-derp-soft)";
              return (
                <article key={item.component} className="pl-section" style={{ gap: "10px", padding: "16px 18px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
                    <span
                      style={{
                        display: "inline-flex",
                        alignItems: "center",
                        justifyContent: "center",
                        inlineSize: "28px",
                        blockSize: "28px",
                        borderRadius: "8px",
                        background: bg,
                        color,
                        flexShrink: 0,
                      }}
                    >
                      {item.ok ? (
                        <CheckCircle2 size={15} aria-hidden="true" />
                      ) : (
                        <TriangleAlert size={15} aria-hidden="true" />
                      )}
                    </span>
                    <div>
                      <div style={{ fontWeight: 600, fontSize: "13.5px" }}>{item.title}</div>
                      <div style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>{item.detail}</div>
                    </div>
                  </div>
                  {item.fix_guide && (
                    <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>{item.fix_guide}</div>
                  )}
                  {item.fix_command && (
                    <div
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: "8px",
                        padding: "8px 10px",
                        borderRadius: "8px",
                        background: "var(--bg-input)",
                        border: "1px solid var(--border-subtle)",
                      }}
                    >
                      <code className="font-mono" style={{ fontSize: "12px", overflowX: "auto" }}>
                        {item.fix_command}
                      </code>
                      <button
                        type="button"
                        className="pl-btn"
                        onClick={() => void handleCopyCommand(item.component, item.fix_command!)}
                        style={{ padding: "4px 9px", minBlockSize: "28px", fontSize: "12px", flexShrink: 0 }}
                      >
                        {copiedCmdId === item.component ? (
                          <Check size={13} aria-hidden="true" />
                        ) : (
                          <Copy size={13} aria-hidden="true" />
                        )}
                        <span>
                          {copiedCmdId === item.component ? t("admin.pin.copied") : t("admin.health.copy_cmd")}
                        </span>
                      </button>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
          {mode === "full" && adapter.checkAppUpdate && (
            <section className="pl-section" style={{ marginTop: "12px" }}>
              <AppUpdateCard
                currentVersion="0.1.5"
                onCheckUpdate={(includePre) => adapter.checkAppUpdate!(includePre)}
                onNotify={(msg) => announce(msg)}
              />
            </section>
          )}
        </div>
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
