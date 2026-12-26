import React from "react";
import { Button, Input, Select } from "../../../controls";
import type { AdminOverviewResponse } from "../../../types";
import { RangeSlider, SwitchRow, TimingBadge } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface HostPortsFormProps {
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
  /** When true (UnifiedSettingsCenter), includes Log Level + TLS inputs under one Apply button. */
  includeLogLevel?: boolean;
  includeTls?: boolean;
  localHostBusy?: boolean;
  onRestartLocalHost?: () => Promise<void> | void;
  applyLabel?: string;
  successMsg?: string;
}

export const HostPortsForm: React.FC<HostPortsFormProps> = ({
  zh,
  overview,
  form,
  includeLogLevel = false,
  includeTls = false,
  localHostBusy = false,
  onRestartLocalHost,
  applyLabel,
  successMsg,
}) => {
  const hs = overview.settings;
  return (
    <>
      <div className="pl-grid-2">
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "监听 IP" : "Bind IP"}
          </span>
          <Input
            type="text"
            className="pl-input font-mono"
            value={form.bindIpDraft}
            onChange={(ev) => form.setBindIpDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "信令 TCP 端口" : "TCP Port"}
          </span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={1024}
            max={65535}
            value={form.tcpPortDraft}
            onChange={(ev) => form.setTcpPortDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "数据面 UDP 端口" : "UDP Port"}
          </span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={1024}
            max={65535}
            value={form.udpPortDraft}
            onChange={(ev) => form.setUdpPortDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "Web 精简远控端口" : "Web Port"}
          </span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={1024}
            max={65535}
            value={form.webPortDraft}
            onChange={(ev) => form.setWebPortDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "/admin 本机管理端口" : "Admin Loopback Port"}
          </span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={1024}
            max={65535}
            value={form.adminPortDraft}
            onChange={(ev) => form.setAdminPortDraft(ev.target.value)}
          />
        </label>
        {includeLogLevel && (
          <label style={{ display: "grid", gap: "5px" }}>
            <span
              style={{
                display: "flex",
                alignItems: "center",
                gap: "6px",
                flexWrap: "wrap",
                fontSize: "12px",
                color: "var(--text-secondary)",
              }}
            >
              <span>{zh ? "日志级别" : "Log Level"}</span>
              <TimingBadge timing="restart_required" zh={zh} />
            </span>
            <div style={{ display: "flex", gap: "6px", alignItems: "center" }}>
              <Select
                className="pl-select"
                style={{ flex: 1 }}
                value={hs.log_level}
                disabled={form.busy}
                onChange={(ev) => void form.patchHost({ log_level: ev.target.value })}
              >
                <option value="error">error</option>
                <option value="warn">warn</option>
                <option value="info">info</option>
                <option value="debug">debug</option>
              </Select>
              {onRestartLocalHost && (
                <Button
                  type="button"
                  className="pl-btn"
                  disabled={localHostBusy || form.busy}
                  onClick={() => void onRestartLocalHost()}
                  style={{ flexShrink: 0, fontSize: "12px" }}
                >
                  {zh ? "重启本机 Host" : "Restart Host"}
                </Button>
              )}
            </div>
          </label>
        )}
      </div>

      {includeTls && (
        <div className="pl-grid-2">
          <label style={{ display: "grid", gap: "5px" }}>
            <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Web TLS Cert</span>
            <Input
              type="text"
              className="pl-input font-mono"
              value={form.tlsCertDraft}
              onChange={(ev) => form.setTlsCertDraft(ev.target.value)}
              placeholder="/path/to/cert.pem"
            />
          </label>
          <label style={{ display: "grid", gap: "5px" }}>
            <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Web TLS Key</span>
            <Input
              type="text"
              className="pl-input font-mono"
              value={form.tlsKeyDraft}
              onChange={(ev) => form.setTlsKeyDraft(ev.target.value)}
              placeholder="/path/to/key.pem"
            />
          </label>
        </div>
      )}

      <div style={{ display: "flex", justifyContent: "flex-end" }}>
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={form.busy}
          onClick={() =>
            void form.patchHost(
              {
                bind_ip: form.bindIpDraft.trim(),
                tcp_port: Number(form.tcpPortDraft),
                udp_port: Number(form.udpPortDraft),
                web_port: Number(form.webPortDraft),
                admin_port: Number(form.adminPortDraft),
                ...(includeTls
                  ? {
                      web_tls_cert: form.tlsCertDraft.trim() || null,
                      web_tls_key: form.tlsKeyDraft.trim() || null,
                    }
                  : {}),
              },
              successMsg ?? (zh ? "端口与监听配置已生效" : "Saved ports & TLS"),
            )
          }
        >
          {applyLabel ?? (zh ? "应用端口与监听变更" : "Apply Ports & TLS")}
        </Button>
      </div>
    </>
  );
};

export const HostTlsForm: React.FC<{ zh: boolean; form: HostSettingsFormState }> = ({ zh, form }) => (
  <>
    <div className="pl-grid-2">
      <label style={{ display: "grid", gap: "6px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
          {zh ? "Web HTTPS 证书路径" : "Web TLS Cert Path"}
        </span>
        <Input
          type="text"
          className="pl-input font-mono"
          placeholder="/path/to/tailscale.crt"
          value={form.tlsCertDraft}
          onChange={(ev) => form.setTlsCertDraft(ev.target.value)}
        />
      </label>
      <label style={{ display: "grid", gap: "6px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
          {zh ? "Web HTTPS 私钥路径" : "Web TLS Key Path"}
        </span>
        <Input
          type="text"
          className="pl-input font-mono"
          placeholder="/path/to/tailscale.key"
          value={form.tlsKeyDraft}
          onChange={(ev) => form.setTlsKeyDraft(ev.target.value)}
        />
      </label>
    </div>
    <div style={{ display: "flex", justifyContent: "flex-end" }}>
      <Button
        type="button"
        className="pl-btn"
        disabled={form.busy}
        onClick={() =>
          void form.patchHost(
            {
              web_tls_cert: form.tlsCertDraft.trim() || null,
              web_tls_key: form.tlsKeyDraft.trim() || null,
            },
            zh ? "已更新 Web TLS 配置" : "Updated Web TLS paths",
          )
        }
      >
        {zh ? "保存 TLS 路径" : "Save TLS Paths"}
      </Button>
    </div>
  </>
);

export const HostBitrateFecForm: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
  showPersistWhois?: boolean;
}> = ({ zh, overview, form, showPersistWhois = false }) => {
  const hs = overview.settings;
  return (
    <div style={{ display: "grid", gap: "12px" }}>
      <RangeSlider
        label={zh ? "被控端允许最大码率上限" : "Host Max Bitrate Cap"}
        valueLabel={`${form.hostBitrateDraft} Mbps`}
        value={form.hostBitrateDraft}
        min={5}
        max={200}
        disabled={form.busy}
        onChange={(mbps) => form.setHostBitrateDraft(mbps)}
        onCommit={(mbps) => {
          if (mbps * 1000 !== hs.max_bitrate_kbps) {
            void form.patchHost({ max_bitrate_kbps: mbps * 1000 });
          }
        }}
      />
      <div className="pl-grid-2">
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "RS-FEC 策略" : "RS-FEC Mode"}
          </span>
          <Select
            className="pl-select"
            value={hs.fec_mode === "manual" ? "manual" : "auto"}
            disabled={form.busy}
            onChange={(ev) => void form.patchHost({ fec_mode: ev.target.value })}
          >
            <option value="auto">{zh ? "三档自适应（推荐）" : "Adaptive (Recommended)"}</option>
            <option value="manual">{zh ? "手动固定最小冗余" : "Manual Minimum Parity"}</option>
          </Select>
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "最小 FEC 冗余 (%)" : "Min FEC Parity (%)"}
          </span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={0}
            max={50}
            disabled={form.busy || hs.fec_mode !== "manual"}
            value={form.fecMinParityDraft}
            onChange={(ev) => form.setFecMinParityDraft(ev.target.value)}
            onBlur={() => {
              const clamped = Math.max(0, Math.min(50, Math.round(Number(form.fecMinParityDraft) || 0)));
              form.setFecMinParityDraft(String(clamped));
              if (clamped !== hs.fec_min_parity_percent) {
                void form.patchHost({ fec_min_parity_percent: clamped });
              }
            }}
          />
        </label>
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "链路档位覆盖" : "Link Profile Override"}
          </span>
          <Select
            className="pl-select"
            value={hs.link_profile_override}
            disabled={form.busy}
            onChange={(ev) => void form.patchHost({ link_profile_override: ev.target.value })}
          >
            <option value="auto">{zh ? "自动探测（推荐）" : "Auto Probe"}</option>
            <option value="lan">{zh ? "强制 LAN 档 (1420B)" : "Force LAN (1420B)"}</option>
            <option value="tailscale_p2p">{zh ? "强制 Tailscale P2P 档 (1180B)" : "Force Tailscale P2P (1180B)"}</option>
            <option value="relay_p2p">{zh ? "强制自建 Relay P2P 档 (1180B)" : "Force Relay P2P (1180B)"}</option>
            <option value="tailscale_derp">{zh ? "强制 DERP 应急档 (1150B)" : "Force DERP Safe (1150B)"}</option>
            <option value="relay_tunnel">{zh ? "强制自建中继隧道档 (1150B)" : "Force Relay Tunnel (1150B)"}</option>
          </Select>
        </label>
        {showPersistWhois && (
          <SwitchRow
            label={zh ? "持久化 Tailscale WhoIs 互信到磁盘" : "Persist Tailscale WhoIs to Disk"}
            checked={Boolean(hs.persist_tailscale_whois_trust)}
            disabled={form.busy || Boolean(hs.require_pin_always)}
            onChange={(val) => void form.patchHost({ persist_tailscale_whois_trust: val })}
          />
        )}
      </div>
    </div>
  );
};
