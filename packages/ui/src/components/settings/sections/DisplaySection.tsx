import React, { useEffect, useState } from "react";
import { Button, Input, Select } from "../../../controls";
import {
  FPS_PRESETS,
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  RESOLUTION_GROUPS,
  clampFps,
  isStandardResolution,
  resolveEffectiveMonitor,
} from "../../../presets";
import type {
  AdminOverviewResponse,
  ChromaPreference,
  ClientSettings,
  CodecPreference,
  CursorMode,
  DecoderPreference,
  DisplayWindowMode,
  ForcedEncoder,
  FpsMode,
  FrameRateMode,
  LocalMonitorDto,
  RenderBackendPreference,
  ResolutionMode,
  ScaleMode,
  UnifiedSettingsCategory,
} from "../../../types";
import { ProfileDropdown } from "../../ProfileDropdown";
import { HostSwEncoderForm } from "../host/EncoderForm";
import { HostStoppedNotice, RangeSlider, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface DisplaySectionProps {
  zh: boolean;
  isSearching: boolean;
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  patchVideo: (p: Partial<ClientSettings["video"]>) => void;
  localMonitors: LocalMonitorDto[];
  onRefreshLocalMonitors?: () => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  localHostBusy: boolean;
  onEnableLocalHost?: () => void;
  onRestartLocalHost?: () => Promise<void> | void;
  hostOverview: AdminOverviewResponse | null;
  hostForm: HostSettingsFormState;
}

export const DisplaySection: React.FC<DisplaySectionProps> = ({
  zh,
  isSearching,
  settings,
  onChange,
  patchVideo,
  localMonitors,
  onRefreshLocalMonitors,
  showCard,
  localHostRunning,
  localHostBusy,
  onEnableLocalHost,
  onRestartLocalHost,
  hostOverview,
  hostForm,
}) => {
  const v = settings.video;
  const hs = hostOverview?.settings;
  const [customW, setCustomW] = useState(String(v.width));
  const [customH, setCustomH] = useState(String(v.height));
  const [customFpsDraft, setCustomFpsDraft] = useState(String(v.fps));

  useEffect(() => {
    setCustomW(String(v.width));
    setCustomH(String(v.height));
    setCustomFpsDraft(String(v.fps));
  }, [v.width, v.height, v.fps]);

  const maxBitrateMbps = v.unlock_bitrate_limit ? 200 : 150;
  const bitrateMbps = Math.round(v.bitrate_kbps / 1000);
  const currentResVal = `${v.width}x${v.height}`;
  const isCustomRes = !isStandardResolution(v.width, v.height);

  return (
    <>
      {showCard("display-client", "display") && (
        <section className="pl-section">
          <SectionHeader
            title={zh ? "串流观看画质" : "Streaming Video Quality"}
            subtitle={zh ? "全局默认画质参数，可在工作台对单台主机单独覆写" : "Default video targets; overridable per host from Workbench"}
            role="client"
            timing="next_connect"
            zh={zh}
            action={<ProfileDropdown settings={settings} onChange={onChange} />}
          />

          <div className="pl-grid-2">
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "分辨率模式" : "Resolution Mode"}</span>
              <Select
                className="pl-select"
                value={v.resolution_mode}
                onChange={(ev) => patchVideo({ resolution_mode: ev.target.value as ResolutionMode })}
              >
                <option value="preset">{zh ? "标准预设" : "Standard Preset"}</option>
                <option value="match_client">{zh ? "匹配本机窗口 / 屏幕" : "Match Client Display"}</option>
                <option value="custom">{zh ? "自定义宽高" : "Custom Dimensions"}</option>
              </Select>
            </label>

            {v.resolution_mode === "preset" && (
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "目标分辨率" : "Resolution"}</span>
                <Select
                  className="pl-select"
                  value={isCustomRes ? "custom" : currentResVal}
                  onChange={(ev) => {
                    if (ev.target.value === "custom") {
                      patchVideo({ resolution_mode: "custom" });
                      return;
                    }
                    const [w, h] = ev.target.value.split("x").map(Number);
                    if (w > 0 && h > 0) patchVideo({ width: w, height: h });
                  }}
                >
                  {isCustomRes && <option value="custom">{`${v.width}×${v.height}`}</option>}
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
            )}

            {v.resolution_mode === "match_client" && (() => {
              const effMon = resolveEffectiveMonitor(localMonitors, v.target_display);
              return (
                <div
                  style={{
                    display: "grid",
                    gap: "4px",
                    alignContent: "center",
                    padding: "8px 12px",
                    borderRadius: "var(--radius-sm)",
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {zh ? "当前匹配屏幕规格" : "Matched Local Monitor"}
                  </span>
                  <span className="font-mono" style={{ fontSize: "13px", fontWeight: 600 }}>
                    {effMon
                      ? `${effMon.width}×${effMon.height}${effMon.refresh_rate_hz ? ` @ ${effMon.refresh_rate_hz} Hz` : ""} · ${effMon.name}`
                      : zh
                        ? "启动串流时按目标窗口像素自动协商"
                        : "Negotiates target window pixel size on connect"}
                  </span>
                </div>
              );
            })()}

            {v.resolution_mode === "custom" && (
              <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr", gap: "8px" }}>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "宽 (px)" : "Width"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={640}
                    max={7680}
                    value={customW}
                    onChange={(ev) => {
                      setCustomW(ev.target.value);
                      const n = Number(ev.target.value);
                      if (Number.isFinite(n) && n >= 640 && n <= 7680) patchVideo({ width: Math.round(n) });
                    }}
                  />
                </label>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "高 (px)" : "Height"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={360}
                    max={4320}
                    value={customH}
                    onChange={(ev) => {
                      setCustomH(ev.target.value);
                      const n = Number(ev.target.value);
                      if (Number.isFinite(n) && n >= 360 && n <= 4320) patchVideo({ height: Math.round(n) });
                    }}
                  />
                </label>
              </div>
            )}

            <label style={{ display: "grid", gap: "5px", minInlineSize: 0 }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "目标帧率 (FPS)" : "Target FPS"}</span>
              <div style={{ display: "flex", gap: "6px", minInlineSize: 0 }}>
                {(() => {
                  const effMon = resolveEffectiveMonitor(localMonitors, v.target_display);
                  const fpsMode = v.fps_mode ?? "preset";
                  const selectVal =
                    fpsMode === "match_display"
                      ? "match_display"
                      : FPS_PRESETS.includes(v.fps)
                        ? String(v.fps)
                        : "custom";
                  return (
                    <>
                      <Select
                        className="pl-select"
                        style={{ flex: "1 1 0%", minInlineSize: 0 }}
                        value={selectVal}
                        onChange={(ev) => {
                          if (ev.target.value === "match_display") {
                            patchVideo({
                              fps_mode: "match_display" as FpsMode,
                              ...(effMon?.refresh_rate_hz ? { fps: effMon.refresh_rate_hz } : {}),
                            });
                          } else if (ev.target.value !== "custom") {
                            const nextFps = Number(ev.target.value);
                            setCustomFpsDraft(String(nextFps));
                            patchVideo({ fps: nextFps, fps_mode: "preset" as FpsMode });
                          }
                        }}
                      >
                        <option value="match_display">
                          {effMon?.refresh_rate_hz
                            ? zh
                              ? `跟随本机屏幕刷新率 (${effMon.refresh_rate_hz} Hz)`
                              : `Match Display Refresh (${effMon.refresh_rate_hz} Hz)`
                            : zh
                              ? "跟随本机屏幕刷新率"
                              : "Match Display Refresh"}
                        </option>
                        {FPS_PRESETS.map((f) => (
                          <option key={f} value={f}>
                            {f} FPS
                          </option>
                        ))}
                        {fpsMode !== "match_display" && !FPS_PRESETS.includes(v.fps) && (
                          <option value="custom">{v.fps} FPS</option>
                        )}
                      </Select>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        style={{ inlineSize: "76px", flexShrink: 0, textAlign: "end" }}
                        min={MIN_CUSTOM_FPS}
                        max={MAX_CUSTOM_FPS}
                        disabled={fpsMode === "match_display"}
                        value={fpsMode === "match_display" && effMon?.refresh_rate_hz ? String(effMon.refresh_rate_hz) : customFpsDraft}
                        onChange={(ev) => {
                          setCustomFpsDraft(ev.target.value);
                          const n = Number(ev.target.value);
                          if (Number.isFinite(n) && n >= MIN_CUSTOM_FPS && n <= MAX_CUSTOM_FPS) {
                            patchVideo({ fps: Math.round(n), fps_mode: "custom" as FpsMode });
                          }
                        }}
                        onBlur={() => {
                          const c = clampFps(Number(customFpsDraft) || v.fps);
                          setCustomFpsDraft(String(c));
                          patchVideo({ fps: c, fps_mode: FPS_PRESETS.includes(c) ? "preset" : "custom" });
                        }}
                      />
                    </>
                  );
                })()}
              </div>
            </label>

            <div style={{ display: "grid", gap: "5px", minInlineSize: 0 }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "帧率输出模式" : "Frame Rate Mode"}</span>
              <div
                className="pl-segmented"
                role="group"
                aria-label={zh ? "帧率输出模式" : "Frame Rate Mode"}
                style={{ inlineSize: "100%" }}
              >
                <Button
                  type="button"
                  className="pl-segmented-btn"
                  style={{ flex: "1 1 0%" }}
                  aria-pressed={(v.frame_rate_mode ?? "dynamic_vfr") === "dynamic_vfr"}
                  onClick={() => patchVideo({ frame_rate_mode: "dynamic_vfr" as FrameRateMode })}
                >
                  <span>{zh ? "动态节能 (VFR)" : "Dynamic (VFR)"}</span>
                </Button>
                <Button
                  type="button"
                  className="pl-segmented-btn"
                  style={{ flex: "1 1 0%" }}
                  aria-pressed={v.frame_rate_mode === "fixed_cfr"}
                  onClick={() => patchVideo({ frame_rate_mode: "fixed_cfr" as FrameRateMode })}
                >
                  <span>{zh ? "固定恒定 (CFR)" : "Fixed (CFR)"}</span>
                </Button>
              </div>
              <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                {v.frame_rate_mode === "fixed_cfr"
                  ? zh
                    ? "静止画面按目标刷新率复用显存补帧，保证帧时间恒定流畅（略增编解码功耗与码率）。"
                    : "Repeats GPU frames at exact target Hz for steady pacing (slightly higher GPU & bitrate)."
                  : zh
                    ? "仅在画面更新时编码发送，静止办公省电低带宽，游戏全速运行时仍满帧输出。"
                    : "Encodes only on screen damage to save GPU & bandwidth while running full speed in motion."}
              </span>
            </div>

            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "视频编码偏好" : "Video Codec"}</span>
              <Select
                className="pl-select"
                value={v.codec}
                onChange={(ev) => patchVideo({ codec: ev.target.value as CodecPreference })}
              >
                <option value="auto">{zh ? "自动协商（推荐）" : "Auto (Recommended)"}</option>
                <option value="av1">AV1</option>
                <option value="hevc">HEVC (H.265)</option>
                <option value="h264">H.264</option>
              </Select>
            </label>
          </div>

          <RangeSlider
            label={zh ? "目标视频码率" : "Target Video Bitrate"}
            valueLabel={`${bitrateMbps} Mbps`}
            value={Math.min(maxBitrateMbps, Math.max(1, bitrateMbps))}
            min={1}
            max={maxBitrateMbps}
            onChange={(mbps) => patchVideo({ bitrate_kbps: mbps * 1000 })}
          />

          <div className="pl-grid-2">
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "色彩采样" : "Chroma Subsampling"}</span>
              <Select
                className="pl-select"
                value={v.chroma}
                onChange={(ev) => patchVideo({ chroma: ev.target.value as ChromaPreference })}
              >
                <option value="yuv420">{zh ? "YUV 4:2:0（游戏与常规低延迟）" : "YUV 4:2:0 (Gaming / Standard)"}</option>
                <option value="yuv444">{zh ? "YUV 4:4:4（写代码锐利无彩边）" : "YUV 4:4:4 (Sharp Text / Code)"}</option>
              </Select>
            </label>
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "串流窗口模式" : "Stream Window"}</span>
              <Select
                className="pl-select"
                value={v.display_mode}
                onChange={(ev) => patchVideo({ display_mode: ev.target.value as DisplayWindowMode })}
              >
                <option value="windowed">{zh ? "窗口模式" : "Windowed"}</option>
                <option value="borderless">{zh ? "无边框全屏" : "Borderless Fullscreen"}</option>
                <option value="fullscreen">{zh ? "独占全屏" : "Exclusive Fullscreen"}</option>
              </Select>
            </label>
            <label style={{ display: "grid", gap: "5px" }}>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
                  {zh ? "主控端输出显示器" : "Output Monitor (This Device)"}
                </span>
                {onRefreshLocalMonitors && (
                  <Button
                    type="button"
                    className="pl-btn pl-btn-ghost"
                    style={{ padding: "1px 6px", fontSize: "11px" }}
                    onClick={onRefreshLocalMonitors}
                  >
                    {zh ? "刷新" : "Refresh"}
                  </Button>
                )}
              </div>
              <Select
                className="pl-select"
                value={v.target_display ?? ""}
                onChange={(ev) => patchVideo({ target_display: ev.target.value ? ev.target.value : null })}
              >
                <option value="">{zh ? "跟随启动器当前屏幕（自动）" : "Follow Launcher Monitor (Auto)"}</option>
                <option value="primary">{zh ? "系统主显示器" : "System Primary Display"}</option>
                {localMonitors.map((m) => (
                  <option key={m.id} value={m.id}>
                    #{m.index + 1} {m.name} ({m.width}×{m.height}
                    {m.refresh_rate_hz ? ` @ ${m.refresh_rate_hz}Hz` : ""}
                    {m.is_primary ? (zh ? " · 主屏" : " · Primary") : ""}
                    {m.is_current ? (zh ? " · 当前" : " · Current") : ""})
                  </option>
                ))}
                {v.target_display &&
                  v.target_display !== "primary" &&
                  !localMonitors.some((m) => m.id === v.target_display) && (
                    <option value={v.target_display}>
                      {zh ? `已保存（未连接）: ${v.target_display}` : `Saved (Disconnected): ${v.target_display}`}
                    </option>
                  )}
              </Select>
            </label>
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "画面缩放" : "Scaling"}</span>
              <Select
                className="pl-select"
                value={v.scale_mode}
                onChange={(ev) => patchVideo({ scale_mode: ev.target.value as ScaleMode })}
              >
                <option value="aspect_fit">{zh ? "等比适应" : "Aspect Fit"}</option>
                <option value="native1_to1">{zh ? "1:1 原始像素" : "Native 1:1"}</option>
                <option value="stretch">{zh ? "铺满拉伸" : "Stretch"}</option>
              </Select>
            </label>
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "光标渲染" : "Cursor Mode"}</span>
              <Select
                className="pl-select"
                value={v.cursor_mode === "dual_overlay" ? "dual_overlay" : "remote_game"}
                onChange={(ev) => patchVideo({ cursor_mode: ev.target.value as CursorMode })}
              >
                <option value="remote_game">
                  {zh ? "单光标 · 跟随远端（游戏与办公推荐，无重影）" : "Single Remote Cursor (No Overlap, Recommended)"}
                </option>
                <option value="dual_overlay">
                  {zh ? "双光标叠加（高延迟网络定位辅助）" : "Show Local + Remote Cursors (High-Latency Assist)"}
                </option>
              </Select>
            </label>
          </div>

          <div className="pl-row-divider" style={{ display: "grid" }}>
            <SwitchRow
              label={zh ? "启用自适应码率控制（ABR）" : "Adaptive Bitrate (ABR)"}
              checked={v.abr_enabled}
              onChange={(val) => patchVideo({ abr_enabled: val })}
            />
            <SwitchRow
              label={zh ? "启用 10-bit HDR10 输出" : "Enable 10-bit HDR10"}
              checked={v.hdr10}
              onChange={(val) => patchVideo({ hdr10: val })}
            />
            <SwitchRow
              label={zh ? "垂直同步（VSync）" : "Vertical Sync (VSync)"}
              hint={zh ? "消除画面撕裂；竞技高刷游戏建议关闭以追求极限输入延迟" : "Eliminates screen tearing; keep off for lowest competitive FPS input latency"}
              checked={v.vsync}
              onChange={(val) => patchVideo({ vsync: val })}
            />
            <SwitchRow
              label={zh ? "帧节奏平滑（Frame Pacing）" : "Frame Pacing Smoothing"}
              hint={zh ? "吸收轻微网络抖动，避免微卡顿（略增约半帧队列缓冲）" : "Smooths micro-stutter from network jitter at a tiny buffering cost"}
              checked={v.frame_pacing}
              onChange={(val) => patchVideo({ frame_pacing: val })}
            />
            <SwitchRow
              label={zh ? "串流时默认展开性能遥测" : "Show Performance Telemetry Overlay"}
              checked={v.show_performance_stats}
              onChange={(val) => patchVideo({ show_performance_stats: val })}
            />
          </div>
        </section>
      )}

      {showCard("display-host", "display") &&
        (localHostRunning && hostOverview && hs ? (
          <section className="pl-section">
            <SectionHeader
              title={zh ? "本机画面采集与虚拟显示器" : "Host Capture & Virtual Display"}
              role="host"
              timing="next_connect"
              zh={zh}
            />

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "默认采集显示器" : "Capture Display"}</span>
                <Select
                  className="pl-select"
                  value={hs.selected_display_id}
                  disabled={hostForm.busy}
                  onChange={(ev) =>
                    void hostForm.patchHost(
                      { selected_display_id: Number(ev.target.value) },
                      zh ? "已切换采集显示器" : "Capture display updated",
                    )
                  }
                >
                  {!hostOverview.displays.some((d) => d.display_id === 0) && (
                    <option value={0}>{zh ? "主显示器（自动）" : "Primary Display (Auto)"}</option>
                  )}
                  {hostOverview.displays.map((d) => (
                    <option key={d.display_id} value={d.display_id}>
                      {d.name} ({d.width}×{d.height}@{Math.round(d.refresh_mhz / 1000)}Hz)
                    </option>
                  ))}
                </Select>
              </label>

              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "本机视频编码器" : "Host Video Encoder"}</span>
                <Select
                  className="pl-select"
                  value={hs.forced_encoder}
                  disabled={hostForm.busy}
                  onChange={(ev) => void hostForm.patchHost({ forced_encoder: ev.target.value as ForcedEncoder })}
                >
                  <option value="auto">{zh ? "自动优选硬件编码器" : "Auto (Hardware Preferred)"}</option>
                  <option value="vaapi">VA-API (Linux AMD/Intel)</option>
                  <option value="nvenc">NVENC (NVIDIA)</option>
                  <option value="amf">AMF (AMD Windows)</option>
                  <option value="qsv">Intel QSV</option>
                  <option value="video_toolbox">Apple VideoToolbox</option>
                  <option value="sw_x264">Software x264</option>
                  <option value="sw_x265">Software x265</option>
                </Select>
              </label>
            </div>

            <div className="pl-row-divider" style={{ display: "grid", gap: "8px" }}>
              <SwitchRow
                label={zh ? "按需自动创建虚拟显示器（无头 / 独立分辨率）" : "Create Virtual Display on Connect"}
                hint={
                  hostOverview.virtual_display_supported
                    ? zh
                      ? "支持原生虚拟屏（KDE KWin / Windows IDD / macOS CGVirtualDisplay），断开自动销毁。"
                      : "Supported on this system; created on connect and cleaned up on disconnect."
                    : zh
                      ? "当前环境暂未检测到可用虚拟显示器后端，请查看「本机接入 → 环境体检」。"
                      : "No virtual display backend detected; inspect Local Access → Health."
                }
                checked={hs.virtual_display_enabled}
                disabled={hostForm.busy || !hostOverview.virtual_display_supported}
                onChange={(val) =>
                  void hostForm.patchHost(
                    { virtual_display_enabled: val },
                    val ? (zh ? "已开启虚拟显示器" : "Virtual display enabled") : zh ? "已关闭虚拟显示器" : "Virtual display disabled",
                  )
                }
              />
              {hs.virtual_display_enabled && (
                <div className="pl-grid-2" style={{ paddingInlineStart: "4px" }}>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "虚拟屏分辨率" : "Virtual Display Resolution"}</span>
                    <Select
                      className="pl-select"
                      value={`${hs.virtual_display_width}x${hs.virtual_display_height}`}
                      disabled={hostForm.busy}
                      onChange={(ev) => {
                        const [w, h] = ev.target.value.split("x").map(Number);
                        void hostForm.patchHost({ virtual_display_width: w, virtual_display_height: h });
                      }}
                    >
                      <option value="1920x1080">1920×1080 (1080p)</option>
                      <option value="2560x1440">2560×1440 (1440p)</option>
                      <option value="3840x2160">3840×2160 (4K)</option>
                      <option value="2560x1600">2560×1600 (16:10)</option>
                      <option value="3440x1440">3440×1440 (21:9)</option>
                    </Select>
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "虚拟屏刷新率" : "Virtual Refresh Rate"}</span>
                    <Select
                      className="pl-select"
                      value={hs.virtual_display_refresh_hz}
                      disabled={hostForm.busy}
                      onChange={(ev) => void hostForm.patchHost({ virtual_display_refresh_hz: Number(ev.target.value) })}
                    >
                      {[60, 90, 120, 144, 165, 240].map((hz) => (
                        <option key={hz} value={hz}>
                          {hz} Hz
                        </option>
                      ))}
                    </Select>
                  </label>
                </div>
              )}
              <SwitchRow
                label={zh ? "硬件编码极速低延迟（禁用 B 帧与 Lookahead）" : "Hardware Ultra-Low-Latency Mode"}
                checked={hs.hw_low_latency}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ hw_low_latency: val })}
              />
              <SwitchRow
                label={zh ? "静帧自动降频节能" : "Static-Frame Downclocking"}
                hint={zh ? "画面静止时降低编码功耗，光标或窗口变化时瞬时唤醒" : "Reduces idle encode load and wakes instantly on screen change"}
                checked={hs.static_frame_downclock}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ static_frame_downclock: val })}
              />
            </div>
          </section>
        ) : (
          <HostStoppedNotice
            zh={zh}
            busy={localHostBusy}
            onEnable={onEnableLocalHost}
            description={zh ? "开启后可配置采集显示器、虚拟显示器与硬件编码器参数。" : "Enable to configure Host capture display, virtual display, and encoder."}
          />
        ))}

      {showCard("display-advanced", "display") && (
        <details className="pl-disclosure" open={isSearching ? true : undefined}>
          <summary>{zh ? "高级画质与编码调优（解码后端、渲染、软编 CRF/VBV）" : "Advanced Video & Encoder Tuning"}</summary>
          <div className="pl-disclosure-body">
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "主控解码器后端" : "Client Decoder Backend"}</span>
                <Select
                  className="pl-select"
                  value={v.decoder_mode}
                  onChange={(ev) => patchVideo({ decoder_mode: ev.target.value as DecoderPreference })}
                >
                  <option value="auto">{zh ? "自动选择（推荐）" : "Auto"}</option>
                  <option value="vaapi">VA-API / Native HW</option>
                  <option value="vulkan">Vulkan Video</option>
                  <option value="software">{zh ? "纯软件解码" : "Software"}</option>
                </Select>
              </label>
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "主控图形渲染后端" : "Client Render Backend"}</span>
                <Select
                  className="pl-select"
                  value={v.render_backend}
                  onChange={(ev) => patchVideo({ render_backend: ev.target.value as RenderBackendPreference })}
                >
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="vulkan">Vulkan (Zero-Copy)</option>
                  <option value="compatibility">{zh ? "兼容模式" : "Compatibility"}</option>
                </Select>
              </label>
            </div>
            <SwitchRow
              label={zh ? "解锁 150 Mbps 码率上限（最高 200 Mbps）" : "Unlock Bitrate Limit (Up to 200 Mbps)"}
              hint={zh ? "关闭时自动将超过 150 Mbps 的码率回落至 150 Mbps" : "Automatically clamps target bitrate back to 150 Mbps when turned off"}
              checked={v.unlock_bitrate_limit}
              onChange={(val) =>
                patchVideo({
                  unlock_bitrate_limit: val,
                  ...(!val && v.bitrate_kbps > 150_000 ? { bitrate_kbps: 150_000 } : {}),
                })
              }
            />

            {localHostRunning && hostOverview && (
              <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
                <HostSwEncoderForm
                  zh={zh}
                  overview={hostOverview}
                  form={hostForm}
                  showWaylandBackend
                  localHostBusy={localHostBusy}
                  onRestartLocalHost={onRestartLocalHost}
                />
              </div>
            )}
          </div>
        </details>
      )}
    </>
  );
};
