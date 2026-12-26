import React from "react";
import { Button, Input, Select, Slider, Switch } from "../../controls";
import {
  FPS_PRESETS,
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  RESOLUTION_GROUPS,
  clampFps,
  isStandardResolution,
} from "../../presets";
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
} from "../../types";

export interface OverridesTabProps {
  zh: boolean;
  host: UnifiedHostCardDto;
  value: HostOverrideSettings;
  profiles: ClientProfile[];
  onChange: (next: HostOverrideSettings) => void;
}

export const OverridesTab: React.FC<OverridesTabProps> = ({
  zh,
  host,
  value,
  profiles,
  onChange,
}) => {
  const currentResValue = value.width && value.height ? `${value.width}x${value.height}` : "0x0";
  const bitrateMbps = value.bitrate_kbps ? Math.round(value.bitrate_kbps / 1000) : 0;
  const patchControlled = (patch: Partial<HostOverrideSettings>) => onChange({ ...value, ...patch });

  return (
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
          <Select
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
          </Select>
        </label>
      )}

      <div className="pl-grid-2">
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "分辨率覆写" : "Resolution"}
          </span>
          <Select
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
            {host.platformOs === "android" && (
              <optgroup label={zh ? "移动端投屏预设" : "Mobile Casting Presets"}>
                <option value="1080x2400">{zh ? "手机竖屏 1080×2400 (20:9)" : "Phone Portrait 1080×2400 (20:9)"}</option>
                <option value="1080x1920">{zh ? "手机竖屏 1080×1920 (9:16)" : "Phone Portrait 1080×1920 (9:16)"}</option>
                <option value="720x1600">{zh ? "节能竖屏 720×1600 (20:9)" : "Saver Portrait 720×1600 (20:9)"}</option>
                <option value="2400x1080">{zh ? "手机横屏 2400×1080 (20:9)" : "Phone Landscape 2400×1080 (20:9)"}</option>
              </optgroup>
            )}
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
          </Select>
        </label>

        <label style={{ display: "grid", gap: "5px", minInlineSize: 0 }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "目标帧率" : "Target FPS"}
          </span>
          <div style={{ display: "flex", gap: "6px", minInlineSize: 0 }}>
            <Select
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
            </Select>
            <Input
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
        <Select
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
        </Select>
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
        <Slider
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
          <Select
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
          </Select>
        </label>

        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "视频解码器" : "Video Decoder"}
          </span>
          <Select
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
          </Select>
        </label>
      </div>

      <div className="pl-grid-2">
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "渲染后端" : "Render Backend"}
          </span>
          <Select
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
          </Select>
        </label>

        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "色度采样" : "Chroma"}
          </span>
          <Select
            className="pl-select"
            value={value.chroma ?? ""}
            onChange={(ev) =>
              patchControlled({ chroma: (ev.target.value || null) as ChromaPreference | null })
            }
          >
            <option value="">{zh ? "跟随全局" : "Follow Global"}</option>
            <option value="yuv420">YUV 4:2:0</option>
            <option value="yuv444">YUV 4:4:4</option>
          </Select>
        </label>
      </div>

      <div className="pl-grid-2">
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "鼠标模式" : "Mouse Mode"}
          </span>
          <Select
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
          </Select>
        </label>

        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
            {zh ? "快捷键方案" : "Hotkey Layout"}
          </span>
          <Select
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
          </Select>
        </label>
      </div>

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
          <Switch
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
                  <Button
                    key={optKey}
                    type="button"
                    className="pl-segmented-btn"
                    aria-pressed={curVal === optKey}
                    onClick={() => onChange({ ...value, [field]: boolVal })}
                    style={{ padding: "2px 9px", fontSize: "11.5px", minBlockSize: "24px" }}
                  >
                    {optLabel}
                  </Button>
                ))}
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
};
