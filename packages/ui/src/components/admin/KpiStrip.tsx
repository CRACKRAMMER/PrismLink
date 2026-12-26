import React from "react";
import { Check, Copy, Globe } from "lucide-react";
import { Button, Card } from "../../controls";
import type { AdminHealthItem, AdminOverviewResponse } from "../../types";

export interface KpiStripProps {
  zh: boolean;
  overview: AdminOverviewResponse;
  health: AdminHealthItem[];
  copiedCmdId: string | null;
  onCopyCommand: (id: string, cmd: string) => void;
  onInspectHealth: () => void;
}

export const KpiStrip: React.FC<KpiStripProps> = ({
  zh,
  overview,
  health,
  copiedCmdId,
  onCopyCommand,
  onInspectHealth,
}) => {
  const okCount = health.filter((h) => h.ok).length;
  return (
    <div
      style={{
        display: "grid",
        gridTemplateColumns: "repeat(auto-fit, minmax(min(100%, 210px), 1fr))",
        gap: "10px",
      }}
    >
      <Card className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
        <div style={{ fontSize: "11px", fontWeight: 600, color: "var(--text-muted)", textTransform: "uppercase", letterSpacing: "0.04em" }}>
          {zh ? "设备身份指纹 (Ed25519)" : "Host Identity (Ed25519)"}
        </div>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
          <span className="font-mono" style={{ fontSize: "13.5px", fontWeight: 600, color: "var(--text-primary)" }}>
            {overview.short_fingerprint}
          </span>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            style={{ padding: "2px 6px", minBlockSize: "24px", fontSize: "11px" }}
            onClick={() => onCopyCommand("host-fp", overview.host_id)}
          >
            {copiedCmdId === "host-fp" ? <Check size={12} aria-hidden="true" /> : <Copy size={12} aria-hidden="true" />}
            <span>{copiedCmdId === "host-fp" ? (zh ? "已复制" : "Copied") : zh ? "复制 ID" : "Copy ID"}</span>
          </Button>
        </div>
      </Card>

      <Card className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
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
      </Card>

      <Card className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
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
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              style={{ padding: "2px 6px", minBlockSize: "24px", fontSize: "11px", flexShrink: 0 }}
              onClick={() => onCopyCommand("web-url", overview.web_url!)}
            >
              {copiedCmdId === "web-url" ? <Check size={12} aria-hidden="true" /> : <Globe size={12} aria-hidden="true" />}
              <span>Web</span>
            </Button>
          )}
        </div>
      </Card>

      <Card className="pl-section" style={{ padding: "12px 14px", gap: "6px" }}>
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
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            style={{ padding: "2px 7px", minBlockSize: "24px", fontSize: "11px" }}
            onClick={onInspectHealth}
          >
            {zh ? "查看体检" : "Inspect"}
          </Button>
        </div>
      </Card>
    </div>
  );
};
