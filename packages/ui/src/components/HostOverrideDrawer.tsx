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
  HostOverrideSettings,
  HotkeyProfile,
  MouseMode,
  RenderBackendPreference,
  UnifiedHostCardDto,
} from "../types";

export interface HostConnectionUpdate {
  hostId: string;
  displayName: string;
  address: string;
  tcpPort: number;
  udpPort: number;
  wolMac: string;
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

  const [connName, setConnName] = useState("");
  const [connAddress, setConnAddress] = useState("");
  const [connTcpPort, setConnTcpPort] = useState("48989");
  const [connUdpPort, setConnUdpPort] = useState("48990");
  const [connWolMac, setConnWolMac] = useState("");
  const [connBusy, setConnBusy] = useState(false);
  const [connFeedback, setConnFeedback] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);

  useEffect(() => {
    if (!host) return;
    const { address, tcpPort } = splitHostPort(host.primaryTcpAddr);
    setConnName(host.displayName);
    setConnAddress(address);
    setConnTcpPort(String(tcpPort));
    setConnUdpPort(String(host.udpPort || 48990));
    setConnWolMac(host.wolMac ?? "");
    setConnFeedback(null);
    setConfirmRemove(false);
  }, [host?.hostId, host?.primaryTcpAddr, host?.udpPort, host?.displayName, host?.wolMac]);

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
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "12px",
              padding: "18px 20px",
              borderBlockEnd: "1px solid var(--border-subtle)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "10px", minInlineSize: 0 }}>
              <SlidersHorizontal size={16} style={{ color: "var(--accent-primary)", flexShrink: 0 }} aria-hidden="true" />
              <div style={{ minInlineSize: 0 }}>
                <h2
                  id="host-override-title"
                  style={{
                    margin: 0,
                    fontSize: "15.5px",
                    fontWeight: 650,
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  {zh ? `${host.displayName} · 主机独立覆写` : `${host.displayName} · Per-Host Overrides`}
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
          </header>

          <div style={{ flex: 1, overflowY: "auto", padding: "18px 20px", display: "grid", gap: "14px", alignContent: "start" }}>
            {onSaveConnection && (
              <section
                style={{
                  display: "grid",
                  gap: "10px",
                  padding: "14px",
                  borderRadius: "10px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-sidebar)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12.5px", fontWeight: 650 }}>
                  <Network size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                  <span>{zh ? "主机连接地址与端口" : "Host Address & Ports"}</span>
                </div>

                <label style={{ display: "grid", gap: "4px" }}>
                  <span style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>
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

                <label style={{ display: "grid", gap: "4px" }}>
                  <span style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>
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

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "4px" }}>
                    <span style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>TCP 端口</span>
                    <input
                      type="number"
                      className="pl-input font-mono"
                      min={1}
                      max={65535}
                      value={connTcpPort}
                      onChange={(ev) => setConnTcpPort(ev.target.value)}
                    />
                  </label>
                  <label style={{ display: "grid", gap: "4px" }}>
                    <span style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>UDP 端口</span>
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

                <label style={{ display: "grid", gap: "4px" }}>
                  <span style={{ fontSize: "11.5px", color: "var(--text-secondary)" }}>
                    {zh ? "WoL MAC 地址（可选）" : "Wake-on-LAN MAC (Optional)"}
                  </span>
                  <input
                    type="text"
                    className="pl-input font-mono"
                    value={connWolMac}
                    onChange={(ev) => setConnWolMac(ev.target.value)}
                    placeholder="02:00:00:xx:xx:xx"
                  />
                </label>

                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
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
                      (zh ? "修改后立即落盘 known_hosts.toml 并重测在线状态" : "Saves to known_hosts.toml and re-probes reachability")}
                  </span>
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={connBusy || !connAddress.trim()}
                    onClick={async () => {
                      const tcp = Number(connTcpPort);
                      const udp = Number(connUdpPort);
                      if (!Number.isInteger(tcp) || tcp < 1 || tcp > 65535 || !Number.isInteger(udp) || udp < 1 || udp > 65535) {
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
                          address: connAddress.trim(),
                          tcpPort: tcp,
                          udpPort: udp,
                          wolMac: connWolMac.trim(),
                        });
                        setConnFeedback({
                          kind: "ok",
                          text: zh ? "地址与端口已保存并刷新探测" : "Saved and re-probed",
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
                    <span>{connBusy ? (zh ? "保存中…" : "Saving…") : zh ? "保存地址" : "Save Address"}</span>
                  </button>
                </div>
              </section>
            )}

            <p style={{ margin: 0, fontSize: "12px", color: "var(--text-secondary)" }}>
              {zh
                ? "仅设置需要针对此主机覆盖的参数，未设置项自动继承全局配置。"
                : "Set only the options you want to override for this host. Unset options inherit Global Settings."}
            </p>

            {profiles.length > 0 && (
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "绑定自定义配置方案" : "Custom Profile"}</span>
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
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "分辨率覆写" : "Resolution"}</span>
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

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>
                  {zh ? "目标帧率" : "Target FPS"}
                </span>
                <div style={{ display: "flex", gap: "6px" }}>
                  <select
                    className="pl-select"
                    value={value.fps && FPS_PRESETS.includes(value.fps) ? String(value.fps) : value.fps ? "custom" : ""}
                    onChange={(ev) => {
                      if (!ev.target.value) {
                        patchControlled({ fps: null });
                      } else if (ev.target.value !== "custom") {
                        patchControlled({ fps: Number(ev.target.value) });
                      }
                    }}
                    style={{ flex: 1 }}
                  >
                    <option value="">{zh ? "跟随全局" : "Global"}</option>
                    {FPS_PRESETS.map((f) => (
                      <option key={f} value={f}>
                        {f} FPS
                      </option>
                    ))}
                    {value.fps && !FPS_PRESETS.includes(value.fps) && (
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
                    value={value.fps ?? ""}
                    onChange={(ev) => {
                      if (!ev.target.value.trim()) {
                        patchControlled({ fps: null });
                        return;
                      }
                      const raw = Number(ev.target.value);
                      if (Number.isFinite(raw) && raw >= 1) {
                        patchControlled({ fps: raw });
                      }
                    }}
                    onBlur={() => {
                      if (value.fps !== null && value.fps !== undefined) {
                        patchControlled({ fps: clampFps(value.fps) });
                      }
                    }}
                    style={{ inlineSize: "74px", textAlign: "end" }}
                  />
                </div>
              </label>
            </div>

            <label style={{ display: "grid", gap: "6px" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12.5px", fontWeight: 550 }}>
                <span>{zh ? "视频码率覆写" : "Video Bitrate Override"}</span>
                <span className="font-mono" style={{ color: "var(--accent-primary)" }}>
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
                aria-valuetext={bitrateMbps > 0 ? `${bitrateMbps} Mbps` : "Follow Global"}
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
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "视频编码器" : "Video Codec"}</span>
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

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "视频解码器" : "Video Decoder"}</span>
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
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "渲染后端" : "Render Backend"}</span>
                <select
                  className="pl-select"
                  value={value.render_backend ?? ""}
                  onChange={(ev) =>
                    onChange({ ...value, render_backend: (ev.target.value || null) as RenderBackendPreference | null })
                  }
                >
                  <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="vulkan">Vulkan</option>
                  <option value="compatibility">{zh ? "兼容模式" : "Compatibility"}</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "色度采样" : "Chroma"}</span>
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
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "鼠标模式" : "Mouse Mode"}</span>
                <select
                  className="pl-select"
                  value={value.mouse_mode ?? ""}
                  onChange={(ev) =>
                    patchControlled({ mouse_mode: (ev.target.value || null) as MouseMode | null })
                  }
                >
                  <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                  <option value="relative_game">{zh ? "相对位移" : "Relative"}</option>
                  <option value="absolute_desktop">{zh ? "绝对坐标" : "Absolute"}</option>
                </select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 550 }}>{zh ? "快捷键方案" : "Hotkey Layout"}</span>
                <select
                  className="pl-select"
                  value={value.hotkey_profile ?? ""}
                  onChange={(ev) =>
                    onChange({ ...value, hotkey_profile: (ev.target.value || null) as HotkeyProfile | null })
                  }
                >
                  <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
                  <option value="default">{zh ? "默认方案" : "Default"}</option>
                  <option value="kde_safe">{zh ? "KDE 防冲突方案" : "KDE-Safe F-Key"}</option>
                </select>
              </label>
            </div>

            <div style={{ display: "grid", gap: "10px", paddingTop: "4px" }}>
              {(
                [
                  ["hdr10", zh ? "启用 HDR" : "Enable HDR"],
                  ["mute_host_speakers", zh ? "串流时静音此被控端扬声器" : "Mute Host Speakers While Streaming"],
                  ["view_only", zh ? "仅观看模式" : "View-Only Mode"],
                ] as const
              ).map(([field, label]) => (
                <label
                  key={field}
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: "10px",
                    fontSize: "13px",
                  }}
                >
                  <span>{label}</span>
                  <select
                    className="pl-select"
                    style={{ inlineSize: "136px" }}
                    value={value[field] === null || value[field] === undefined ? "" : value[field] ? "true" : "false"}
                    onChange={(ev) =>
                      onChange({
                        ...value,
                        [field]: ev.target.value === "" ? null : ev.target.value === "true",
                      })
                    }
                  >
                    <option value="">{zh ? "跟随全局" : "Global"}</option>
                    <option value="true">{zh ? "开启" : "On"}</option>
                    <option value="false">{zh ? "关闭" : "Off"}</option>
                  </select>
                </label>
              ))}
            </div>
          </div>

          <footer
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: "8px",
              padding: "14px 20px",
              borderBlockStart: "1px solid var(--border-subtle)",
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
                  className="pl-btn"
                  style={{
                    color: "var(--status-danger)",
                    borderColor: confirmRemove ? "var(--status-danger)" : "var(--border-subtle)",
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
