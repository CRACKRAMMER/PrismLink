import React from "react";
import { Check } from "lucide-react";
import { Button, Input, Switch } from "../../controls";
import type { UnifiedHostCardDto } from "../../types";
import type { HostConnectionUpdate } from "../HostOverrideDrawer";

export interface ConnectionTabProps {
  zh: boolean;
  host: UnifiedHostCardDto;
  connName: string;
  setConnName: (v: string) => void;
  connAlias: string;
  setConnAlias: (v: string) => void;
  connTags: string;
  setConnTags: (v: string) => void;
  connFavorite: boolean;
  setConnFavorite: (v: boolean) => void;
  connNotes: string;
  setConnNotes: (v: string) => void;
  connAddress: string;
  setConnAddress: (v: string) => void;
  connTcpPort: string;
  setConnTcpPort: (v: string) => void;
  connUdpPort: string;
  setConnUdpPort: (v: string) => void;
  connWolMac: string;
  setConnWolMac: (v: string) => void;
  connPreferredIp: string;
  setConnPreferredIp: (v: string) => void;
  connBusy: boolean;
  setConnBusy: (v: boolean) => void;
  connFeedback: { kind: "ok" | "err"; text: string } | null;
  setConnFeedback: (v: { kind: "ok" | "err"; text: string } | null) => void;
  onSaveConnection: (patch: HostConnectionUpdate) => Promise<void>;
}

export const ConnectionTab: React.FC<ConnectionTabProps> = ({
  zh,
  host,
  connName,
  setConnName,
  connAlias,
  setConnAlias,
  connTags,
  setConnTags,
  connFavorite,
  setConnFavorite,
  connNotes,
  setConnNotes,
  connAddress,
  setConnAddress,
  connTcpPort,
  setConnTcpPort,
  connUdpPort,
  setConnUdpPort,
  connWolMac,
  setConnWolMac,
  connPreferredIp,
  setConnPreferredIp,
  connBusy,
  setConnBusy,
  connFeedback,
  setConnFeedback,
  onSaveConnection,
}) => (
  <section style={{ display: "grid", gap: "12px" }} className="pl-view-enter">
    <div className="pl-grid-2">
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
          {zh ? "显示名称" : "Display Name"}
        </span>
        <Input
          type="text"
          className="pl-input"
          value={connName}
          onChange={(ev) => setConnName(ev.target.value)}
          placeholder="PrismLink Host"
        />
      </label>
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
          {zh ? "自定义备注别名" : "Custom Alias"}
        </span>
        <Input
          type="text"
          className="pl-input"
          value={connAlias}
          onChange={(ev) => setConnAlias(ev.target.value)}
          placeholder={host.displayName}
        />
      </label>
    </div>

    <label style={{ display: "grid", gap: "5px" }}>
      <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
        {zh ? "IP 地址或主机名" : "IP Address / Hostname"}
      </span>
      <Input
        type="text"
        className="pl-input font-mono"
        value={connAddress}
        onChange={(ev) => setConnAddress(ev.target.value)}
        placeholder="192.168.1.100"
      />
    </label>

    {host.endpoints && host.endpoints.length > 0 && (
      <div
        style={{
          display: "grid",
          gap: "7px",
          padding: "10px 12px",
          borderRadius: "var(--radius-md)",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-elevated)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
          <span style={{ fontSize: "12px", fontWeight: 550, color: "var(--text-secondary)" }}>
            {zh
              ? `多网卡路径选择（共 ${host.endpoints.length} 条）`
              : `Multi-IP Path Routing (${host.endpoints.length})`}
          </span>
          <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>
            {connPreferredIp
              ? zh
                ? "已锁定指定 IP"
                : "Pinned IP"
              : zh
                ? "自动 Happy Eyeballs 择优"
                : "Auto Happy Eyeballs"}
          </span>
        </div>
        <div style={{ display: "grid", gap: "5px" }}>
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={connPreferredIp === ""}
            onClick={() => setConnPreferredIp("")}
            style={{
              justifyContent: "space-between",
              padding: "6px 10px",
              fontSize: "12px",
              borderColor: connPreferredIp === "" ? "var(--accent-primary)" : undefined,
              background: connPreferredIp === "" ? "var(--accent-soft)" : undefined,
            }}
          >
            <span>{zh ? "自动择优（LAN > P2P > ZeroTier > 中继）" : "Auto Best Path (LAN > P2P > ZeroTier)"}</span>
            {connPreferredIp === "" && <Check size={13} aria-hidden="true" />}
          </Button>
          {host.endpoints.map((ep) => {
            const selected = connPreferredIp === ep.ip;
            const srcLabel =
              ep.source === "lan"
                ? "LAN"
                : ep.source === "wan"
                  ? zh
                    ? "公网"
                    : "WAN"
                  : ep.source === "tailscale_p2p"
                    ? "Tailscale"
                    : ep.source === "zerotier"
                      ? "ZeroTier"
                      : ep.source === "tailscale_derp"
                        ? "DERP"
                        : zh
                          ? "手动"
                          : "Manual";
            return (
              <Button
                key={`${ep.ip}:${ep.tcpPort}`}
                type="button"
                className="pl-btn"
                aria-pressed={selected}
                onClick={() => {
                  setConnPreferredIp(ep.ip);
                  setConnAddress(ep.ip);
                  setConnTcpPort(String(ep.tcpPort));
                  setConnUdpPort(String(ep.udpPort));
                }}
                style={{
                  justifyContent: "space-between",
                  padding: "6px 10px",
                  fontSize: "12px",
                  borderColor: selected ? "var(--accent-primary)" : undefined,
                  background: selected ? "var(--accent-soft)" : undefined,
                }}
              >
                <span style={{ display: "inline-flex", alignItems: "center", gap: "7px" }}>
                  <span className="font-mono" style={{ fontWeight: 560 }}>
                    {ep.ip}:{ep.tcpPort}
                  </span>
                  <span
                    style={{
                      fontSize: "10.5px",
                      padding: "1px 6px",
                      borderRadius: "999px",
                      background: "var(--bg-surface)",
                      border: "1px solid var(--border-subtle)",
                      color: "var(--text-secondary)",
                    }}
                  >
                    {srcLabel}
                  </span>
                </span>
                <span
                  className="font-mono"
                  style={{
                    fontSize: "11px",
                    color: ep.reachable ? "var(--status-lan)" : "var(--text-muted)",
                  }}
                >
                  {ep.reachable && typeof ep.rttMs === "number"
                    ? `${ep.rttMs < 1 ? ep.rttMs.toFixed(1) : Math.round(ep.rttMs)} ms`
                    : zh
                      ? "不可达"
                      : "Offline"}
                </span>
              </Button>
            );
          })}
        </div>
      </div>
    )}

    <div className="pl-grid-2">
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
          {zh ? "TCP 端口" : "TCP Port"}
        </span>
        <Input
          type="number"
          className="pl-input font-mono"
          min={1}
          max={65535}
          value={connTcpPort}
          onChange={(ev) => setConnTcpPort(ev.target.value)}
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
          value={connUdpPort}
          onChange={(ev) => setConnUdpPort(ev.target.value)}
        />
      </label>
    </div>

    <div className="pl-grid-2">
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
          {zh ? "分组标签（逗号分隔）" : "Tags (comma-separated)"}
        </span>
        <Input
          type="text"
          className="pl-input"
          value={connTags}
          onChange={(ev) => setConnTags(ev.target.value)}
          placeholder={zh ? "游戏, 办公, 工作室" : "Gaming, Work, Lab"}
        />
      </label>
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
          {zh ? "WoL MAC 地址（可选）" : "Wake-on-LAN MAC"}
        </span>
        <Input
          type="text"
          className="pl-input font-mono"
          value={connWolMac}
          onChange={(ev) => setConnWolMac(ev.target.value)}
          placeholder="02:00:00:xx:xx:xx"
        />
      </label>
    </div>

    <label style={{ display: "grid", gap: "5px" }}>
      <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
        {zh ? "设备备注" : "Notes"}
      </span>
      <Input
        type="text"
        className="pl-input"
        value={connNotes}
        onChange={(ev) => setConnNotes(ev.target.value)}
        placeholder={zh ? "显卡型号、物理位置等…" : "GPU, location, wake notes…"}
      />
    </label>

    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 0" }}>
      <span style={{ fontSize: "13px", fontWeight: 500 }}>{zh ? "置顶收藏主机" : "Pin as Favorite"}</span>
      <Switch
        className="pl-switch"
        checked={connFavorite}
        onChange={(ev) => setConnFavorite(ev.target.checked)}
      />
    </label>

    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "10px",
        paddingBlockStart: "10px",
        borderBlockStart: "1px solid var(--border-subtle)",
      }}
    >
      <span
        style={{
          fontSize: "11.5px",
          color:
            connFeedback?.kind === "err"
              ? "var(--status-danger)"
              : connFeedback?.kind === "ok"
                ? "var(--status-lan)"
                : "var(--text-muted)",
        }}
      >
        {connFeedback?.text ??
          (zh ? "保存后立即落盘 known_hosts.toml 并刷新探测" : "Saves to known_hosts.toml and re-probes")}
      </span>
      <Button
        type="button"
        className="pl-btn pl-btn-primary"
        disabled={connBusy || !connAddress.trim()}
        onClick={async () => {
          const tcp = Number(connTcpPort);
          const udp = Number(connUdpPort);
          if (
            !Number.isInteger(tcp) ||
            tcp < 1 ||
            tcp > 65535 ||
            !Number.isInteger(udp) ||
            udp < 1 ||
            udp > 65535
          ) {
            setConnFeedback({
              kind: "err",
              text: zh ? "端口必须在 1–65535 之间" : "Ports must be between 1 and 65535",
            });
            return;
          }
          setConnBusy(true);
          setConnFeedback(null);
          try {
            await onSaveConnection({
              hostId: host.hostId,
              displayName: connName.trim() || host.displayName,
              customAlias: connAlias.trim(),
              tags: connTags
                .split(/[,，]/)
                .map((s) => s.trim())
                .filter((s) => s.length > 0),
              favorite: connFavorite,
              notes: connNotes.trim(),
              address: connAddress.trim(),
              tcpPort: tcp,
              udpPort: udp,
              wolMac: connWolMac.trim(),
              preferredIp: connPreferredIp.trim(),
            });
            setConnFeedback({
              kind: "ok",
              text: zh ? "地址与备注已保存并重新探测" : "Saved and re-probed",
            });
          } catch (err) {
            setConnFeedback({
              kind: "err",
              text: err instanceof Error ? err.message : String(err),
            });
          } finally {
            setConnBusy(false);
          }
        }}
        style={{ flexShrink: 0 }}
      >
        <Check size={13} aria-hidden="true" />
        <span>{connBusy ? (zh ? "保存中…" : "Saving…") : zh ? "保存连接信息" : "Save Info"}</span>
      </Button>
    </div>
  </section>
);
