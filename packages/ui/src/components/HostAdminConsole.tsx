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
  Monitor,
  Network,
  Plus,
  PowerOff,
  RefreshCw,
  RotateCcw,
  Send,
  Shield,
  Terminal,
  Trash2,
  TriangleAlert,
  Upload,
  Volume2,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import type {
  AdminHealthItem,
  AdminOverviewResponse,
  AdminSettingsPatch,
  AuditLogEntry,
  AuthorizedClient,
  ForcedEncoder,
  HostAdminAdapter,
  HostAppConfig,
  PinStatusSnapshot,
  SwEncoderPreset,
  SwRateControl,
} from "../types";
import { QrPairingPanel } from "./QrPairingPanel";

export type AdminTab = "pair" | "network" | "capture" | "peripherals" | "ops" | "health";

export interface HostAdminConsoleProps {
  adapter: HostAdminAdapter;
  initialTab?: AdminTab;
  showHeader?: boolean;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
}

export const HostAdminConsole: React.FC<HostAdminConsoleProps> = ({
  adapter,
  initialTab,
  showHeader = true,
  onAdminPortRebound,
}) => {
  const { locale, t } = usePrismUi();
  const zh = locale === "zh-CN";

  const [tab, setTab] = useState<AdminTab>(() => {
    if (initialTab) return initialTab;
    const h = typeof window !== "undefined" ? window.location.hash.replace("#", "") : "";
    if (h === "network" || h === "ports") return "network";
    if (h === "capture" || h === "media" || h === "settings") return "capture";
    if (h === "peripherals" || h === "audio") return "peripherals";
    if (h === "ops" || h === "audit" || h === "apps") return "ops";
    if (h === "health") return "health";
    return "pair";
  });

  const [overview, setOverview] = useState<AdminOverviewResponse | null>(null);
  const [pinStatus, setPinStatus] = useState<PinStatusSnapshot | null>(null);
  const [devices, setDevices] = useState<AuthorizedClient[]>([]);
  const [health, setHealth] = useState<AdminHealthItem[]>([]);
  const [auditLog, setAuditLog] = useState<AuditLogEntry[]>([]);

  // Drafts for multi-field explicit save groups (ports, host name, hooks, send file)
  const [hostNameDraft, setHostNameDraft] = useState("");
  const [bindIpDraft, setBindIpDraft] = useState("0.0.0.0");
  const [tcpPortDraft, setTcpPortDraft] = useState("48989");
  const [udpPortDraft, setUdpPortDraft] = useState("48990");
  const [webPortDraft, setWebPortDraft] = useState("48991");
  const [adminPortDraft, setAdminPortDraft] = useState("48992");
  const [tlsCertDraft, setTlsCertDraft] = useState("");
  const [tlsKeyDraft, setTlsKeyDraft] = useState("");
  const [fileSaveDirDraft, setFileSaveDirDraft] = useState("");
  const [sendFilePath, setSendFilePath] = useState("");
  const [sendFileSessionId, setSendFileSessionId] = useState("");
  const [prepCmdDraft, setPrepCmdDraft] = useState("");
  const [undoCmdDraft, setUndoCmdDraft] = useState("");
  const [appsDraft, setAppsDraft] = useState<HostAppConfig[]>([]);
  const [draftsInitialized, setDraftsInitialized] = useState(false);

  const [confirmRevokeId, setConfirmRevokeId] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const [busy, setBusy] = useState(false);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);
  const [copiedCmdId, setCopiedCmdId] = useState<string | null>(null);
  const [liveStatus, setLiveStatus] = useState("");
  const lastAnnounceRef = useRef("");
  const importInputRef = useRef<HTMLInputElement | null>(null);

  const announce = useCallback((msg: string) => {
    let text = msg;
    if (text === lastAnnounceRef.current) text += "\u00A0";
    lastAnnounceRef.current = text;
    setLiveStatus(text);
    window.setTimeout(() => setLiveStatus(""), 3200);
  }, []);

  const hydrateDrafts = useCallback((ov: AdminOverviewResponse) => {
    setHostNameDraft(ov.settings.host_name);
    setBindIpDraft(ov.settings.bind_ip);
    setTcpPortDraft(String(ov.settings.tcp_port));
    setUdpPortDraft(String(ov.settings.udp_port));
    setWebPortDraft(String(ov.settings.web_port));
    setAdminPortDraft(String(ov.settings.admin_port));
    setTlsCertDraft(ov.settings.web_tls_cert ?? "");
    setTlsKeyDraft(ov.settings.web_tls_key ?? "");
    setFileSaveDirDraft(ov.settings.file_save_dir);
    setPrepCmdDraft(ov.settings.global_prep_cmd ?? "");
    setUndoCmdDraft(ov.settings.global_undo_cmd ?? "");
    setAppsDraft(ov.settings.apps ?? []);
    setDraftsInitialized(true);
  }, []);

  const refreshAll = useCallback(async () => {
    try {
      const [ov, pin, devs, hlth, logs] = await Promise.all([
        adapter.getOverview(),
        adapter.getPinStatus(),
        adapter.listDevices(),
        adapter.getHealth(),
        adapter.getAuditLog ? adapter.getAuditLog().catch(() => []) : Promise.resolve([]),
      ]);
      setOverview(ov);
      setPinStatus(pin);
      setDevices(devs);
      setHealth(hlth);
      setAuditLog(logs);
      if (!draftsInitialized) {
        hydrateDrafts(ov);
      }
      setErrorMsg(null);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    }
  }, [adapter, draftsInitialized, hydrateDrafts]);

  useEffect(() => {
    void refreshAll();
    const id = window.setInterval(() => {
      void adapter
        .getPinStatus()
        .then(setPinStatus)
        .catch(() => {});
      void adapter
        .getOverview()
        .then(setOverview)
        .catch(() => {});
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
      hydrateDrafts(next);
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

  const adminTabs: Array<{ id: AdminTab; label: string; Icon: React.FC<{ size?: number }> }> = [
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
    <div style={{ display: "grid", gap: "18px", maxInlineSize: "1060px", marginInline: "auto" }}>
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
            <h1 style={{ margin: 0, fontSize: "20px", fontWeight: 650, letterSpacing: "-0.02em" }}>
              {t("admin.title")}
            </h1>
            <p style={{ margin: "4px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
              {overview
                ? `${overview.host_name} · ${overview.short_fingerprint} · TCP ${overview.tcp_port} / UDP ${overview.udp_port} · ${overview.local_addrs.join(" / ")}`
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
                  padding: "4px 10px",
                  borderRadius: "999px",
                  background:
                    overview.active_sessions.length + overview.web_active_peers > 0
                      ? "var(--status-lan-soft)"
                      : "var(--bg-sidebar)",
                  color:
                    overview.active_sessions.length + overview.web_active_peers > 0
                      ? "var(--status-lan)"
                      : "var(--text-secondary)",
                  fontSize: "12px",
                  fontWeight: 550,
                }}
              >
                <span
                  aria-hidden="true"
                  style={{
                    inlineSize: "6px",
                    blockSize: "6px",
                    borderRadius: "50%",
                    background: "currentColor",
                  }}
                />
                {overview.active_sessions.length + overview.web_active_peers > 0
                  ? `${overview.active_sessions.length + overview.web_active_peers} active`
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

      {errorMsg && (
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

      {/* Single-row scrollable WAI-ARIA Tablist (no aria-controls) */}
      <div className="pl-tablist" role="tablist" aria-label="Host admin sections">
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
                  {overview.active_sessions.map((sess) => (
                    <div
                      key={sess.session_id}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: "10px",
                        padding: "10px 12px",
                        borderRadius: "9px",
                        border: "1px solid var(--border-subtle)",
                        background: "var(--bg-input)",
                      }}
                    >
                      <div>
                        <div style={{ fontWeight: 550, fontSize: "13px" }}>{sess.client_name}</div>
                        <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                          {sess.link_profile} · {sess.peer_addr}
                        </div>
                      </div>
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
                  ))}
                </div>
              ) : (
                <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                  {t("admin.sessions.none")}
                </div>
              )}
            </section>

            {overview && (
              <section
                className="pl-section"
                style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "14px" }}
              >
                <div>
                  <div style={{ fontWeight: 600, fontSize: "13.5px" }}>{t("admin.whois.title")}</div>
                  <div style={{ fontSize: "12px", color: "var(--text-secondary)", marginTop: "3px" }}>
                    {t("admin.whois.desc")}
                  </div>
                </div>
                <input
                  type="checkbox"
                  className="pl-check"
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
              </section>
            )}

            <section className="pl-section">
              <h3 className="pl-section-title">
                {t("admin.devices.heading")} ({devices.length})
              </h3>
              {devices.length === 0 ? (
                <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                  {t("admin.devices.empty")}
                </div>
              ) : (
                <div style={{ display: "grid", gap: "8px" }}>
                  {devices.map((d) => {
                    const confirming = confirmRevokeId === d.client_id;
                    return (
                      <div
                        key={d.client_id}
                        style={{
                          display: "flex",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: "10px",
                          padding: "10px 12px",
                          borderRadius: "9px",
                          border: "1px solid var(--border-subtle)",
                          background: "var(--bg-input)",
                        }}
                      >
                        <div style={{ minInlineSize: 0 }}>
                          <div style={{ fontWeight: 550, fontSize: "13px" }}>
                            {d.client_name || d.client_id}
                          </div>
                          <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                            {d.client_id.slice(0, 18)}… · {d.trust_source}
                          </div>
                        </div>
                        <button
                          type="button"
                          className={confirming ? "pl-btn pl-btn-danger" : "pl-btn"}
                          disabled={busy}
                          onClick={() => void handleRevoke(d.client_id)}
                        >
                          <Trash2 size={13} aria-hidden="true" />
                          <span>
                            {confirming ? t("admin.devices.confirm_revoke") : t("admin.devices.revoke")}
                          </span>
                        </button>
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
                className="pl-check"
                checked={s.enable_mdns}
                disabled={busy}
                onChange={(ev) => void handlePatch({ enable_mdns: ev.target.checked })}
              />
            </label>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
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
                className="pl-check"
                checked={s.enable_tailscale_discovery}
                disabled={busy}
                onChange={(ev) => void handlePatch({ enable_tailscale_discovery: ev.target.checked })}
              />
            </label>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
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
                className="pl-check"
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
          </section>

          <section className="pl-section">
            <h3 className="pl-section-title">{zh ? "码率上限、RS-FEC 与链路档位覆盖" : "Bitrate Ceiling, RS-FEC & Link Profile"}</h3>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? `全局最高码率上限 (${Math.round(s.max_bitrate_kbps / 1000)} Mbps)` : `Max Bitrate Ceiling (${Math.round(s.max_bitrate_kbps / 1000)} Mbps)`}
                </span>
                <input
                  type="range"
                  className="pl-range"
                  min={5}
                  max={200}
                  value={Math.round(s.max_bitrate_kbps / 1000)}
                  style={
                    {
                      "--range-val": Math.round(s.max_bitrate_kbps / 1000),
                      "--range-min": 5,
                      "--range-max": 200,
                    } as React.CSSProperties
                  }
                  onChange={(ev) =>
                    void handlePatch({ max_bitrate_kbps: Number(ev.target.value) * 1000 })
                  }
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
                  <option value="tailscale_derp">{zh ? "DERP 应急 · 1150B" : "DERP Safe · 1150B"}</option>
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
                  value={s.fec_min_parity_percent}
                  onChange={(ev) =>
                    void handlePatch({ fec_min_parity_percent: Math.min(50, Math.max(0, Number(ev.target.value) || 0)) })
                  }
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
                    <option value={0}>#0 Primary Display</option>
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
                    ? ` · Active (#${overview.active_virtual_display_id})`
                    : ""}
                </div>
              </div>
              <input
                type="checkbox"
                className="pl-check"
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
                  value={s.sw_threads}
                  onChange={(ev) => void handlePatch({ sw_threads: Number(ev.target.value) || 0 })}
                />
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "VBV 缓冲区时长 (ms)" : "VBV Buffer (ms)"}</span>
                <input
                  type="number"
                  className="pl-input font-mono"
                  min={16}
                  max={500}
                  value={s.sw_vbv_ms}
                  onChange={(ev) => void handlePatch({ sw_vbv_ms: Math.max(16, Number(ev.target.value) || 40) })}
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
                    value={s.sw_crf}
                    onChange={(ev) => void handlePatch({ sw_crf: Number(ev.target.value) || 23 })}
                  />
                </label>
              )}
            </div>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "静帧降频节能" : "Static-Frame Downclocking"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.static_frame_downclock}
                disabled={busy}
                onChange={(ev) => void handlePatch({ static_frame_downclock: ev.target.checked })}
              />
            </label>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "客户端断开连接后自动锁屏" : "Lock Host Screen on Disconnect"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.lock_on_disconnect}
                disabled={busy}
                onChange={(ev) => void handlePatch({ lock_on_disconnect: ev.target.checked })}
              />
            </label>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "隐私黑屏保护" : "Privacy Black Screen"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.privacy_black_screen}
                disabled={busy}
                onChange={(ev) => void handlePatch({ privacy_black_screen: ev.target.checked })}
              />
            </label>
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
                    {zh ? "PipeWire 虚拟摄像头" : "PipeWire Virtual Camera"}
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
                className="pl-check"
                checked={s.virtual_camera_enabled}
                disabled={busy}
                onChange={(ev) => void handlePatch({ virtual_camera_enabled: ev.target.checked })}
              />
            </div>

            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "客户端连接时默认静音本机扬声器" : "Mute Host Speakers on Client Connect"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.mute_host_on_connect}
                disabled={busy}
                onChange={(ev) => void handlePatch({ mute_host_on_connect: ev.target.checked })}
              />
            </label>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许全双工虚拟麦克风注入" : "Enable Virtual Microphone Uplink"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.virtual_mic_enabled}
                disabled={busy}
                onChange={(ev) => void handlePatch({ virtual_mic_enabled: ev.target.checked })}
              />
            </label>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许远端键鼠输入控制" : "Allow Remote Keyboard & Mouse Input"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.allow_keyboard_mouse}
                disabled={busy}
                onChange={(ev) => void handlePatch({ allow_keyboard_mouse: ev.target.checked })}
              />
            </label>
            <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <span style={{ fontSize: "13px" }}>{zh ? "允许远端手柄输入控制" : "Allow Remote Gamepad Input"}</span>
              <input
                type="checkbox"
                className="pl-check"
                checked={s.allow_gamepad}
                disabled={busy}
                onChange={(ev) => void handlePatch({ allow_gamepad: ev.target.checked })}
              />
            </label>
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
                  value={s.file_rate_limit_mbps}
                  onChange={(ev) =>
                    void handlePatch({ file_rate_limit_mbps: Math.min(100, Math.max(5, Number(ev.target.value) || 25)) })
                  }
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

      {/* Tab 5: Applications, Global Prep/Undo Hooks, Config Backup & Audit Log */}
      {tab === "ops" && overview && s && (
        <div role="tabpanel" aria-labelledby="admin-tab-ops" style={{ display: "grid", gap: "14px" }}>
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
            <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: "10px", alignItems: "center" }}>
              <label style={{ display: "flex", alignItems: "center", gap: "8px", fontSize: "13px" }}>
                <input
                  type="checkbox"
                  className="pl-check"
                  checked={s.autostart_enabled}
                  disabled={busy}
                  onChange={(ev) => void handlePatch({ autostart_enabled: ev.target.checked })}
                />
                <span>{zh ? "开机自启被控端服务" : "Launch Host on System Startup"}</span>
              </label>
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
            <div style={{ display: "flex", justifyContent: "space-between", flexWrap: "wrap", gap: "8px" }}>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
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
              <div style={{ overflowX: "auto" }}>
                <table style={{ inlineSize: "100%", borderCollapse: "collapse", fontSize: "12px" }}>
                  <thead>
                    <tr style={{ borderBlockEnd: "1px solid var(--border-subtle)", color: "var(--text-muted)", textAlign: "start" }}>
                      <th style={{ padding: "6px 8px", textAlign: "start" }}>{zh ? "时间" : "Time"}</th>
                      <th style={{ padding: "6px 8px", textAlign: "start" }}>{zh ? "事件" : "Event"}</th>
                      <th style={{ padding: "6px 8px", textAlign: "start" }}>{zh ? "客户端 / 来源" : "Client / Peer"}</th>
                      <th style={{ padding: "6px 8px", textAlign: "start" }}>{zh ? "详情" : "Detail"}</th>
                    </tr>
                  </thead>
                  <tbody>
                    {auditLog.slice(0, 30).map((entry, idx) => (
                      <tr key={`${entry.timestamp_unix}-${idx}`} style={{ borderBlockEnd: "1px solid var(--border-subtle)" }}>
                        <td className="font-mono" style={{ padding: "7px 8px", whiteSpace: "nowrap", color: "var(--text-muted)" }}>
                          {new Date(entry.timestamp_unix * 1000).toLocaleTimeString()}
                        </td>
                        <td className="font-mono" style={{ padding: "7px 8px", fontWeight: 600, color: "var(--accent-primary)" }}>
                          {entry.event}
                        </td>
                        <td className="font-mono" style={{ padding: "7px 8px", whiteSpace: "nowrap" }}>
                          {entry.client_name} · {entry.peer_addr}
                        </td>
                        <td style={{ padding: "7px 8px", color: "var(--text-secondary)" }}>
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
        </div>
      )}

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
    </div>
  );
};
