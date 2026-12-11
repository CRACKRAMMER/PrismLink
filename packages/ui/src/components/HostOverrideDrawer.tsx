import React, { useEffect, useRef, useState } from "react";
import { Check, Network, RotateCcw, SlidersHorizontal, Trash2, X } from "lucide-react";
import { usePrismUi } from "../i18n";
import {
  FPS_PRESETS,
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  RESOLUTION_GROUPS,
  clampFps,
  isStandardResolution,
} from "../presets";
import type {
  ChromaPreference,
  ClientProfile,
  CodecPreference,
  DecoderPreference,
  FpsMode,
  FrameRateMode,
  HostOverrideSettings,
  HotkeyProfile,
  MouseMode,
  RenderBackendPreference,
  UnifiedHostCardDto,
} from "../types";

export interface HostConnectionUpdate {
  hostId: string;
  displayName: string;
  customAlias?: string;
  tags?: string[];
  favorite?: boolean;
  notes?: string;
  address: string;
  tcpPort: number;
  udpPort: number;
  wolMac: string;
  /** `""` clears pinned IP back to automatic Happy Eyeballs; non-empty pins a specific IP. */
  preferredIp?: string;
}

export interface HostOverrideDrawerProps {
  host: UnifiedHostCardDto | null;
  value: HostOverrideSettings;
  profiles?: ClientProfile[];
  onChange: (next: HostOverrideSettings) => void;
  onClear: () => void;
  onSaveConnection?: (patch: HostConnectionUpdate) => Promise<void>;
  onRemoveHost?: (hostId: string) => Promise<void>;
  onClose: () => void;
}

function splitHostPort(primaryTcpAddr?: string | null): { address: string; tcpPort: number } {
  if (!primaryTcpAddr) return { address: "", tcpPort: 48989 };
  const s = primaryTcpAddr.trim();
  if (s.startsWith("[")) {
    const close = s.indexOf("]");
    if (close > 0) {
      const address = s.slice(1, close);
      const portStr = s.slice(close + 2);
      const parsed = Number(portStr);
      return { address, tcpPort: Number.isFinite(parsed) && parsed > 0 ? parsed : 48989 };
    }
  }
  const lastColon = s.lastIndexOf(":");
  if (lastColon > 0 && s.indexOf(":") === lastColon) {
    const address = s.slice(0, lastColon);
    const parsed = Number(s.slice(lastColon + 1));
    return { address, tcpPort: Number.isFinite(parsed) && parsed > 0 ? parsed : 48989 };
  }
  return { address: s, tcpPort: 48989 };
}

type DrawerTab = "overrides" | "connection";

export const HostOverrideDrawer: React.FC<HostOverrideDrawerProps> = ({
  host,
  value,
  profiles = [],
  onChange,
  onClear,
  onSaveConnection,
  onRemoveHost,
  onClose,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const backdropDownRef = useRef(false);

  const [drawerTab, setDrawerTab] = useState<DrawerTab>("overrides");
  const [connName, setConnName] = useState("");
  const [connAlias, setConnAlias] = useState("");
  const [connTags, setConnTags] = useState("");
  const [connFavorite, setConnFavorite] = useState(false);
  const [connNotes, setConnNotes] = useState("");
  const [connAddress, setConnAddress] = useState("");
  const [connTcpPort, setConnTcpPort] = useState("48989");
  const [connUdpPort, setConnUdpPort] = useState("48990");
  const [connWolMac, setConnWolMac] = useState("");
  const [connPreferredIp, setConnPreferredIp] = useState("");
  const [connBusy, setConnBusy] = useState(false);
  const [connFeedback, setConnFeedback] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);

  useEffect(() => {
    if (!host) return;
    const { address, tcpPort } = splitHostPort(host.primaryTcpAddr);
    setConnName(host.displayName);
    setConnAlias(host.customAlias ?? "");
    setConnTags((host.tags ?? []).join(", "));
    setConnFavorite(Boolean(host.favorite));
    setConnNotes(host.notes ?? "");
    setConnAddress(address);
    setConnTcpPort(String(tcpPort));
    setConnUdpPort(String(host.udpPort || 48990));
    setConnWolMac(host.wolMac ?? "");
    setConnPreferredIp(host.preferredIp ?? "");
    setConnFeedback(null);
    setConfirmRemove(false);
    setDrawerTab("overrides");
  }, [
    host?.hostId,
    host?.primaryTcpAddr,
    host?.udpPort,
    host?.displayName,
    host?.customAlias,
    host?.favorite,
    host?.notes,
    host?.wolMac,
    host?.preferredIp,
  ]);

  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg) return;
    if (host && !dlg.open) {
      dlg.showModal();
    } else if (!host && dlg.open) {
      dlg.close();
    }
  }, [host]);

  // Progressive backdrop light-dismiss fallback when native `closedBy` is unsupported
  useEffect(() => {
    const dlg = dialogRef.current;
    if (!dlg || "closedBy" in HTMLDialogElement.prototype) return;
    const isOutside = (ev: PointerEvent) => {
      const r = dlg.getBoundingClientRect();
      return ev.clientX < r.left || ev.clientX > r.right || ev.clientY < r.top || ev.clientY > r.bottom;
    };
    const onDown = (ev: PointerEvent) => {
      backdropDownRef.current = isOutside(ev);
    };
    const onUp = (ev: PointerEvent) => {
      if (backdropDownRef.current && isOutside(ev)) {
        onClose();
      }
      backdropDownRef.current = false;
    };
    dlg.addEventListener("pointerdown", onDown);
    dlg.addEventListener("pointerup", onUp);
    return () => {
      dlg.removeEventListener("pointerdown", onDown);
      dlg.removeEventListener("pointerup", onUp);
    };
  }, [onClose]);

  const currentResValue = value.width && value.height ? `${value.width}x${value.height}` : "0x0";
  const bitrateMbps = value.bitrate_kbps ? Math.round(value.bitrate_kbps / 1000) : 0;

  const patchControlled = (patch: Partial<HostOverrideSettings>) => {
    onChange({
      ...value,
      ...patch,
    });
  };

  return (
    <dialog
      ref={dialogRef}
      className="pl-dialog pl-drawer"
      {...({ closedby: "any" } as Record<string, string>)}
      aria-labelledby="host-override-title"
      onCancel={(ev) => {
        ev.preventDefault();
        onClose();
      }}
    >
      {host && (
        <>
          <header
            style={{
              display: "grid",
              gap: "12px",
              padding: "18px 22px 14px",
              borderBlockEnd: "1px solid var(--border-subtle)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "10px", minInlineSize: 0 }}>
                <span className="pl-section-icon">
                  <SlidersHorizontal size={15} aria-hidden="true" />
                </span>
                <div style={{ minInlineSize: 0 }}>
                  <h2
                    id="host-override-title"
                    style={{
                      margin: 0,
                      fontSize: "15.5px",
                      fontWeight: 600,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {host.customAlias?.trim() || host.displayName}
                  </h2>
                  <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {host.shortFingerprint} · {host.primaryTcpAddr ?? "LAN"}
                  </div>
                </div>
              </div>
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={zh ? "关闭" : "Close"}
                onClick={onClose}
                style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
              >
                <X size={16} aria-hidden="true" />
              </button>
            </div>

            {onSaveConnection && (
              <div className="pl-segmented" role="tablist" aria-label={zh ? "主机配置分页" : "Host configuration tabs"} style={{ inlineSize: "100%" }}>
                <button
                  type="button"
                  role="tab"
                  className="pl-segmented-btn"
                  aria-selected={drawerTab === "overrides"}
                  onClick={() => setDrawerTab("overrides")}
                  style={{ flex: 1 }}
                >
                  <SlidersHorizontal size={13} aria-hidden="true" />
                  <span>{zh ? "串流参数覆写" : "Stream Overrides"}</span>
                </button>
                <button
                  type="button"
                  role="tab"
                  className="pl-segmented-btn"
                  aria-selected={drawerTab === "connection"}
                  onClick={() => setDrawerTab("connection")}
                  style={{ flex: 1 }}
                >
                  <Network size={13} aria-hidden="true" />
                  <span>{zh ? "连接与备注" : "Connection & Info"}</span>
                </button>
              </div>
            )}
          </header>

          <div
            style={{
              flex: 1,
              overflowY: "auto",
              padding: "18px 22px",
              display: "grid",
              gap: "16px",
              alignContent: "start",
            }}
          >
            {drawerTab === "connection" && onSaveConnection && (
              <section style={{ display: "grid", gap: "12px" }} className="pl-view-enter">
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "显示名称" : "Display Name"}
                    </span>
                    <input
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
                    <input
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
                  <input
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
                      <button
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
                      </button>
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
                          <button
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
                              <span
                                className="font-mono"
                                style={{ fontWeight: 560 }}
                              >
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
                          </button>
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
                    <input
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
                    <input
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
                    <input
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
                    <input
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
                  <input
                    type="text"
                    className="pl-input"
                    value={connNotes}
                    onChange={(ev) => setConnNotes(ev.target.value)}
                    placeholder={zh ? "显卡型号、物理位置等…" : "GPU, location, wake notes…"}
                  />
                </label>

                <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", padding: "6px 0" }}>
                  <span style={{ fontSize: "13px", fontWeight: 500 }}>{zh ? "置顶收藏主机" : "Pin as Favorite"}</span>
                  <input
                    type="checkbox"
                    role="switch"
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
                  <button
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
                  </button>
                </div>
              </section>
            )}

            {(drawerTab === "overrides" || !onSaveConnection) && (
              <div style={{ display: "grid", gap: "15px" }} className="pl-view-enter">
                <p style={{ margin: 0, fontSize: "12px", color: "var(--text-secondary)" }}>
                  {zh
                    ? "仅设置需要针对此主机覆盖的参数，未设置项自动继承全局设置。"
                    : "Configure only parameters you wish to override for this host. Unset fields inherit Global Settings."}
                </p>

                {profiles.length > 0 && (
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "绑定自定义配置方案" : "Bound Custom Profile"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.profile_id ?? ""}
                      onChange={(ev) => {
                        onChange({
                          ...value,
                          profile_id: ev.target.value || null,
                          preset: null,
                        });
                      }}
                    >
                      <option value="">{zh ? "跟随全局设置" : "Follow Global"}</option>
                      {profiles.map((prof) => (
                        <option key={prof.id} value={prof.id}>
                          {prof.name}
                        </option>
                      ))}
                    </select>
                  </label>
                )}

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "分辨率覆写" : "Resolution"}
                    </span>
                    <select
                      className="pl-select"
                      value={currentResValue}
                      onChange={(ev) => {
                        const [w, h] = ev.target.value.split("x").map(Number);
                        patchControlled({
                          width: w > 0 ? w : null,
                          height: h > 0 ? h : null,
                        });
                      }}
                    >
                      <option value="0x0">{zh ? "跟随全局设置" : "Follow Global"}</option>
                      {value.width && value.height && !isStandardResolution(value.width, value.height) && (
                        <option value={`${value.width}x${value.height}`}>
                          {`${value.width}×${value.height}`}
                        </option>
                      )}
                      {RESOLUTION_GROUPS.map((grp) => (
                        <optgroup key={grp.ratio} label={zh ? grp.labelZh : grp.labelEn}>
                          {grp.options.map((opt) => (
                            <option key={`${opt.w}x${opt.h}`} value={`${opt.w}x${opt.h}`}>
                              {opt.label}
                            </option>
                          ))}
                        </optgroup>
                      ))}
                    </select>
                  </label>

                  <label style={{ display: "grid", gap: "5px", minInlineSize: 0 }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "目标帧率" : "Target FPS"}
                    </span>
                    <div style={{ display: "flex", gap: "6px", minInlineSize: 0 }}>
                      <select
                        className="pl-select"
                        value={
                          value.fps_mode === "match_display"
                            ? "match_display"
                            : value.fps && FPS_PRESETS.includes(value.fps)
                              ? String(value.fps)
                              : value.fps
                                ? "custom"
                                : ""
                        }
                        onChange={(ev) => {
                          if (!ev.target.value) {
                            patchControlled({ fps: null, fps_mode: null });
                          } else if (ev.target.value === "match_display") {
                            patchControlled({ fps: null, fps_mode: "match_display" as FpsMode });
                          } else if (ev.target.value !== "custom") {
                            patchControlled({
                              fps: Number(ev.target.value),
                              fps_mode: "preset" as FpsMode,
                            });
                          }
                        }}
                        style={{ flex: "1 1 0%", minInlineSize: 0 }}
                      >
                        <option value="">{zh ? "跟随全局" : "Global"}</option>
                        <option value="match_display">{zh ? "跟随显示器刷新率" : "Match Display Hz"}</option>
                        {FPS_PRESETS.map((f) => (
                          <option key={f} value={f}>
                            {f} FPS
                          </option>
                        ))}
                        {value.fps && !FPS_PRESETS.includes(value.fps) && value.fps_mode !== "match_display" && (
                          <option value="custom">{value.fps} FPS</option>
                        )}
                      </select>
                      <input
                        type="number"
                        className="pl-input font-mono"
                        aria-label={zh ? "主机自定义帧率" : "Host Custom FPS"}
                        placeholder="FPS"
                        min={MIN_CUSTOM_FPS}
                        max={MAX_CUSTOM_FPS}
                        disabled={value.fps_mode === "match_display"}
                        value={value.fps ?? ""}
                        onChange={(ev) => {
                          if (!ev.target.value.trim()) {
                            patchControlled({ fps: null, fps_mode: null });
                            return;
                          }
                          const raw = Number(ev.target.value);
                          if (Number.isFinite(raw) && raw >= 1) {
                            patchControlled({ fps: raw, fps_mode: "custom" as FpsMode });
                          }
                        }}
                        onBlur={() => {
                          if (value.fps !== null && value.fps !== undefined) {
                            patchControlled({ fps: clampFps(value.fps) });
                          }
                        }}
                        style={{ inlineSize: "70px", flexShrink: 0, textAlign: "end" }}
                      />
                    </div>
                  </label>
                </div>

                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                    {zh ? "帧率输出模式" : "Frame Rate Mode"}
                  </span>
                  <select
                    className="pl-select"
                    value={value.frame_rate_mode ?? ""}
                    onChange={(ev) =>
                      patchControlled({
                        frame_rate_mode: (ev.target.value || null) as FrameRateMode | null,
                      })
                    }
                  >
                    <option value="">{zh ? "跟随全局设置" : "Follow Global"}</option>
                    <option value="dynamic_vfr">{zh ? "动态节能 (VFR)" : "Dynamic (VFR)"}</option>
                    <option value="fixed_cfr">{zh ? "固定恒定帧率 (CFR)" : "Fixed Constant (CFR)"}</option>
                  </select>
                </label>

                <label style={{ display: "grid", gap: "6px" }}>
                  <div
                    style={{
                      display: "flex",
                      alignItems: "center",
                      justifyContent: "space-between",
                      gap: "8px",
                      fontSize: "12.5px",
                      fontWeight: 500,
                    }}
                  >
                    <span style={{ minInlineSize: 0 }}>{zh ? "视频码率覆写" : "Video Bitrate Override"}</span>
                    <span
                      className="font-mono"
                      style={{
                        color: "var(--accent-primary)",
                        fontWeight: 600,
                        flexShrink: 0,
                        whiteSpace: "nowrap",
                      }}
                    >
                      {bitrateMbps > 0 ? `${bitrateMbps} Mbps` : zh ? "跟随全局" : "Global"}
                    </span>
                  </div>
                  <input
                    type="range"
                    className="pl-range"
                    min={0}
                    max={150}
                    step={1}
                    value={bitrateMbps}
                    aria-valuetext={bitrateMbps > 0 ? `${bitrateMbps} Mbps` : zh ? "跟随全局" : "Follow Global"}
                    style={
                      {
                        "--range-val": bitrateMbps,
                        "--range-min": 0,
                        "--range-max": 150,
                      } as React.CSSProperties
                    }
                    onChange={(ev) => {
                      const v = Number(ev.target.value);
                      patchControlled({ bitrate_kbps: v > 0 ? v * 1000 : null });
                    }}
                  />
                </label>

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "视频编码器" : "Video Codec"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.codec ?? ""}
                      onChange={(ev) =>
                        patchControlled({ codec: (ev.target.value || null) as CodecPreference | null })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="auto">{zh ? "自动" : "Auto"}</option>
                      <option value="h264">H.264</option>
                      <option value="hevc">HEVC</option>
                      <option value="av1">AV1</option>
                    </select>
                  </label>

                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "视频解码器" : "Video Decoder"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.decoder_mode ?? ""}
                      onChange={(ev) =>
                        onChange({ ...value, decoder_mode: (ev.target.value || null) as DecoderPreference | null })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="auto">{zh ? "自动" : "Auto"}</option>
                      <option value="vaapi">VA-API</option>
                      <option value="vulkan">Vulkan Video</option>
                      <option value="software">{zh ? "软件解码" : "Software"}</option>
                    </select>
                  </label>
                </div>

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "渲染后端" : "Render Backend"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.render_backend ?? ""}
                      onChange={(ev) =>
                        onChange({
                          ...value,
                          render_backend: (ev.target.value || null) as RenderBackendPreference | null,
                        })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="auto">{zh ? "自动" : "Auto"}</option>
                      <option value="vulkan">Vulkan</option>
                      <option value="compatibility">{zh ? "兼容模式" : "Compatibility"}</option>
                    </select>
                  </label>

                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "色度采样" : "Chroma"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.chroma ?? ""}
                      onChange={(ev) =>
                        patchControlled({ chroma: (ev.target.value || null) as ChromaPreference | null })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="yuv420">YUV 4:2:0</option>
                      <option value="yuv444">YUV 4:4:4</option>
                    </select>
                  </label>
                </div>

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "鼠标模式" : "Mouse Mode"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.mouse_mode ?? ""}
                      onChange={(ev) =>
                        patchControlled({ mouse_mode: (ev.target.value || null) as MouseMode | null })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="smart_hybrid">{zh ? "智能混合" : "Smart Hybrid"}</option>
                      <option value="relative_game">{zh ? "相对位移" : "Relative"}</option>
                      <option value="absolute_desktop">{zh ? "绝对坐标" : "Absolute"}</option>
                    </select>
                  </label>

                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                      {zh ? "快捷键方案" : "Hotkey Layout"}
                    </span>
                    <select
                      className="pl-select"
                      value={value.hotkey_profile ?? ""}
                      onChange={(ev) =>
                        onChange({
                          ...value,
                          hotkey_profile: (ev.target.value || null) as HotkeyProfile | null,
                        })
                      }
                    >
                      <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                      <option value="default">{zh ? "默认方案" : "Default"}</option>
                      <option value="kde_safe">{zh ? "KDE 防冲突方案" : "KDE-Safe F-Key"}</option>
                    </select>
                  </label>
                </div>

                {/* Dedicated Per-Device Auto-Unlock Switch (strictly per-host, never global) */}
                <div
                  style={{
                    display: "grid",
                    gap: "6px",
                    padding: "12px 14px",
                    borderRadius: "var(--radius-md)",
                    border: value.auto_unlock_on_connect
                      ? "1px solid rgb(16 185 129 / 0.35)"
                      : "1px solid var(--border-subtle)",
                    background: value.auto_unlock_on_connect
                      ? "var(--status-lan-soft)"
                      : "var(--bg-input)",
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
                      <div style={{ fontSize: "13px", fontWeight: 600, color: "var(--text-primary)" }}>
                        {zh ? "连入此主机时自动解锁（SDDM / 锁屏）" : "Auto-Unlock This Host on Connect"}
                      </div>
                      <div style={{ fontSize: "11.5px", color: "var(--text-secondary)", marginTop: "2px" }}>
                        {zh
                          ? "按单台设备生效：需对端主机在「本机接入 → 已信任设备」中也为当前设备开启自动解锁授权。"
                          : "Per-device opt-in: the remote Host must also grant Auto-Unlock to this device under Trusted Devices."}
                      </div>
                    </div>
                    <input
                      type="checkbox"
                      role="switch"
                      className="pl-switch"
                      checked={Boolean(value.auto_unlock_on_connect)}
                      onChange={(ev) =>
                        onChange({
                          ...value,
                          auto_unlock_on_connect: ev.target.checked ? true : null,
                        })
                      }
                    />
                  </label>
                </div>

                {/* 3-way Segmented Pills for boolean overrides */}
                <div
                  style={{
                    display: "grid",
                    gap: "10px",
                    paddingBlockStart: "12px",
                    borderBlockStart: "1px solid var(--border-subtle)",
                  }}
                >
                  {(
                    [
                      ["hdr10", zh ? "启用 10-bit HDR" : "Enable 10-bit HDR"],
                      ["mute_host_speakers", zh ? "串流时静音此被控端扬声器" : "Mute Host Speakers"],
                      ["view_only", zh ? "仅观看模式" : "View-Only Mode"],
                    ] as const
                  ).map(([field, label]) => {
                    const curVal =
                      value[field] === null || value[field] === undefined
                        ? "global"
                        : value[field]
                          ? "on"
                          : "off";
                    return (
                      <div
                        key={field}
                        style={{
                          display: "flex",
                          flexWrap: "wrap",
                          alignItems: "center",
                          justifyContent: "space-between",
                          gap: "8px 12px",
                        }}
                      >
                        <span style={{ fontSize: "13px", fontWeight: 500, minInlineSize: 0 }}>{label}</span>
                        <div className="pl-segmented" role="group" aria-label={label} style={{ flexShrink: 0 }}>
                          {(
                            [
                              ["global", zh ? "跟随" : "Global", null],
                              ["on", zh ? "开启" : "On", true],
                              ["off", zh ? "关闭" : "Off", false],
                            ] as const
                          ).map(([optKey, optLabel, boolVal]) => (
                            <button
                              key={optKey}
                              type="button"
                              className="pl-segmented-btn"
                              aria-pressed={curVal === optKey}
                              onClick={() => onChange({ ...value, [field]: boolVal })}
                              style={{ padding: "2px 9px", fontSize: "11.5px", minBlockSize: "24px" }}
                            >
                              {optLabel}
                            </button>
                          ))}
                        </div>
                      </div>
                    );
                  })}
                </div>
              </div>
            )}
          </div>

          <footer
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: "8px",
              padding: "14px 22px",
              borderBlockStart: "1px solid var(--border-subtle)",
              background: "var(--bg-sidebar)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
              <button type="button" className="pl-btn" onClick={onClear}>
                <RotateCcw size={13} aria-hidden="true" />
                <span>{zh ? "清除覆写" : "Reset Overrides"}</span>
              </button>
              {onRemoveHost && host.paired && (
                <button
                  type="button"
                  className={confirmRemove ? "pl-btn pl-btn-danger" : "pl-btn"}
                  style={{
                    color: "var(--status-danger)",
                  }}
                  onClick={async () => {
                    if (!confirmRemove) {
                      setConfirmRemove(true);
                      return;
                    }
                    setConnBusy(true);
                    try {
                      await onRemoveHost(host.hostId);
                      onClose();
                    } catch (err) {
                      setConnFeedback({
                        kind: "err",
                        text: err instanceof Error ? err.message : String(err),
                      });
                    } finally {
                      setConnBusy(false);
                      setConfirmRemove(false);
                    }
                  }}
                >
                  <Trash2 size={13} aria-hidden="true" />
                  <span>
                    {confirmRemove
                      ? zh
                        ? "再次点击确认移除"
                        : "Click Again to Remove"
                      : zh
                        ? "忘记主机"
                        : "Forget Host"}
                  </span>
                </button>
              )}
            </div>
            <button type="button" className="pl-btn pl-btn-primary" onClick={onClose}>
              {zh ? "完成" : "Done"}
            </button>
          </footer>
        </>
      )}
    </dialog>
  );
};
