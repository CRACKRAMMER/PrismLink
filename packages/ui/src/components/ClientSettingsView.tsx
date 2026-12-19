import { Button, Input, Select, Slider, Switch } from "../controls";
import React, { useRef, useState } from "react";
import {
  Camera,
  Clipboard,
  Download,
  Gamepad2,
  Globe,
  Headphones,
  Keyboard,
  Monitor,
  Moon,
  RotateCcw,
  Settings,
  Sun,
  SunMoon,
  Upload,
  Video,
} from "lucide-react";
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
  ClientSettings,
  ClipboardDirection,
  CodecPreference,
  CursorMode,
  DecoderPreference,
  DisplayWindowMode,
  FileReceiveMode,
  FpsMode,
  FrameRateMode,
  HudDisplayMode,
  HudPosition,
  LocalAudioDevicesDto,
  LocalCameraDto,
  LocaleMode,
  MicInputMode,
  MouseMode,
  NoiseSuppressionLevel,
  RenderBackendPreference,
  ResolutionMode,
  ScaleMode,
  ShortcutCaptureScope,
  ThemeMode,
  ToastPosition,
} from "../types";
import { HotkeyRecorder } from "./HotkeyRecorder";
import { ProfileDropdown } from "./ProfileDropdown";
import { useToast } from "./ToastViewport";

export type ClientSettingsTab =
  | "video"
  | "audio"
  | "camera"
  | "input"
  | "hotkeys"
  | "collab"
  | "general";

export interface ClientSettingsViewProps {
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  audioDevices: LocalAudioDevicesDto;
  cameras: LocalCameraDto[];
  micLevelDbfs?: number;
  initialTab?: ClientSettingsTab;
  onExportJson?: () => Promise<string>;
  onImportJson?: (raw: string) => Promise<void>;
  onResetDefault?: () => Promise<void>;
}

function SwitchRow({
  label,
  hint,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  hint?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <label
      className="pl-switch-row"
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "14px",
        padding: "7px 0",
        cursor: disabled ? "not-allowed" : "pointer",
        opacity: disabled ? 0.55 : 1,
      }}
    >
      <div>
        <div style={{ fontSize: "13px", fontWeight: 540 }}>{label}</div>
        {hint && (
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
            {hint}
          </div>
        )}
      </div>
      <Switch
        className="pl-switch"
        checked={checked}
        disabled={disabled}
        onChange={(ev) => onChange(ev.target.checked)}
      />
    </label>
  );
}

function RangeSlider({
  label,
  valueLabel,
  value,
  min,
  max,
  step = 1,
  onChange,
  hint,
}: {
  label: string;
  valueLabel: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (v: number) => void;
  hint?: string;
}) {
  return (
    <label style={{ display: "grid", gap: "6px" }}>
      <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: "10px" }}>
        <span style={{ fontSize: "13px", fontWeight: 540 }}>{label}</span>
        <span className="font-mono" style={{ fontSize: "12.5px", color: "var(--accent-primary)", fontWeight: 600 }}>
          {valueLabel}
        </span>
      </div>
      <Slider
        className="pl-range"
        min={min}
        max={max}
        step={step}
        value={value}
        aria-valuetext={valueLabel}
        style={
          {
            "--range-val": value,
            "--range-min": min,
            "--range-max": max,
          } as React.CSSProperties
        }
        onChange={(ev) => onChange(Number(ev.target.value))}
      />
      {hint && <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>{hint}</span>}
    </label>
  );
}

export const ClientSettingsView: React.FC<ClientSettingsViewProps> = ({
  settings,
  onChange,
  audioDevices,
  cameras,
  micLevelDbfs,
  initialTab = "video",
  onExportJson,
  onImportJson,
  onResetDefault,
}) => {
  const { locale, localeMode, setLocaleMode, themeMode, setThemeMode, t } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";
  const [tab, setTab] = useState<ClientSettingsTab>(initialTab);
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [confirmReset, setConfirmReset] = useState(false);
  const importInputRef = useRef<HTMLInputElement | null>(null);

  const [widthDraft, setWidthDraft] = useState(String(settings.video.width));
  const [heightDraft, setHeightDraft] = useState(String(settings.video.height));
  const [clipMaxMbDraft, setClipMaxMbDraft] = useState(String(settings.clipboard.max_item_mb));
  const [reconnAttemptsDraft, setReconnAttemptsDraft] = useState(
    String(settings.session.reconnect_max_attempts),
  );
  const [reconnIntervalDraft, setReconnIntervalDraft] = useState(
    String(settings.session.reconnect_interval_secs),
  );

  React.useEffect(() => {
    setWidthDraft(String(settings.video.width));
  }, [settings.video.width]);
  React.useEffect(() => {
    setHeightDraft(String(settings.video.height));
  }, [settings.video.height]);
  React.useEffect(() => {
    setClipMaxMbDraft(String(settings.clipboard.max_item_mb));
  }, [settings.clipboard.max_item_mb]);
  React.useEffect(() => {
    setReconnAttemptsDraft(String(settings.session.reconnect_max_attempts));
  }, [settings.session.reconnect_max_attempts]);
  React.useEffect(() => {
    setReconnIntervalDraft(String(settings.session.reconnect_interval_secs));
  }, [settings.session.reconnect_interval_secs]);

  const tabs: Array<{ id: ClientSettingsTab; label: string; Icon: React.FC<{ size?: number }> }> = [
    { id: "video", label: zh ? "视频与显示" : "Video", Icon: Monitor },
    { id: "audio", label: zh ? "音频与语音" : "Audio & Voice", Icon: Headphones },
    { id: "camera", label: zh ? "摄像头上行" : "Camera", Icon: Camera },
    { id: "input", label: zh ? "输入与手柄" : "Input & Gamepad", Icon: Gamepad2 },
    { id: "hotkeys", label: zh ? "快捷键" : "Hotkeys", Icon: Keyboard },
    { id: "collab", label: zh ? "剪贴板与文件" : "Clipboard & Files", Icon: Clipboard },
    { id: "general", label: zh ? "通用与外观" : "General & HUD", Icon: Settings },
  ];

  const v = settings.video;
  const a = settings.audio;
  const c = settings.camera;
  const inp = settings.input;
  const clip = settings.clipboard;
  const ft = settings.file_transfer;
  const sess = settings.session;
  const ui = settings.ui;
  const notif = {
    enabled: true,
    notify_chat: true,
    notify_file_transfer: true,
    notify_disconnect: true,
    toast_position: "top_right" as ToastPosition,
    toast_duration_secs: 5,
    ...(settings.notifications ?? {}),
  };

  const maxBitrateMbps = v.unlock_bitrate_limit ? 200 : 150;
  const bitrateMbps = Math.min(maxBitrateMbps, Math.max(1, Math.round(v.bitrate_kbps / 1000)));
  const micMeterPct =
    typeof micLevelDbfs === "number"
      ? Math.max(0, Math.min(100, ((micLevelDbfs + 60) / 60) * 100))
      : 0;
  const vadTickPct = Math.max(0, Math.min(100, ((a.vad_threshold_db + 60) / 60) * 100));

  const patchVideo = (p: Partial<ClientSettings["video"]>) =>
    onChange({ ...settings, video: { ...v, ...p, preset: "custom" } });
  const patchAudio = (p: Partial<ClientSettings["audio"]>) =>
    onChange({ ...settings, audio: { ...a, ...p } });
  const patchCamera = (p: Partial<ClientSettings["camera"]>) =>
    onChange({ ...settings, camera: { ...c, ...p } });
  const patchInput = (p: Partial<ClientSettings["input"]>) =>
    onChange({ ...settings, input: { ...inp, ...p } });
  const patchClipboard = (p: Partial<ClientSettings["clipboard"]>) =>
    onChange({ ...settings, clipboard: { ...clip, ...p } });
  const patchFileTransfer = (p: Partial<ClientSettings["file_transfer"]>) =>
    onChange({ ...settings, file_transfer: { ...ft, ...p } });
  const patchSession = (p: Partial<ClientSettings["session"]>) =>
    onChange({ ...settings, session: { ...sess, ...p } });
  const patchNotifications = (p: Partial<NonNullable<ClientSettings["notifications"]>>) =>
    onChange({ ...settings, notifications: { ...notif, ...p } });
  const patchUi = (p: Partial<ClientSettings["ui"]>) =>
    onChange({ ...settings, ui: { ...ui, ...p } });

  const flash = (msg: string) => {
    if (toast.hasProvider) {
      toast.pushToast({
        id: "client-settings-status",
        tone: "success",
        message: msg,
      });
      return;
    }
    setStatusMsg(msg);
    window.setTimeout(() => setStatusMsg(null), 3000);
  };

  return (
    <div
      className="pl-view-enter"
      style={{
        display: "grid",
        gridTemplateColumns: "minmax(0, 1fr)",
        gap: "18px",
        inlineSize: "100%",
        maxInlineSize: "980px",
        marginInline: "auto",
      }}
    >
      <header style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
        <div>
          <h1 style={{ margin: 0, fontSize: "20px", fontWeight: 700, letterSpacing: "-0.025em" }}>
            {zh ? "客户端设置中心" : "Client Settings"}
          </h1>
          <p style={{ margin: "3px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {zh
              ? "所有参数实时持久化并即时生效于原生串流会话。"
              : "All parameters persist automatically and apply immediately to native streaming sessions."}
          </p>
        </div>
        <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
          <ProfileDropdown settings={settings} onChange={onChange} />
          {!toast.hasProvider && statusMsg && (
            <span
              role="status"
              style={{
                padding: "5px 11px",
                borderRadius: "999px",
                background: "var(--status-lan-soft)",
                color: "var(--status-lan)",
                fontSize: "12px",
                fontWeight: 600,
              }}
            >
              {statusMsg}
            </span>
          )}
        </div>
      </header>

      {/* Single-row scrollable WAI-ARIA sticky tablist */}
      <div className="pl-tablist pl-tablist-sticky" role="tablist" aria-label={zh ? "客户端设置分类" : "Client settings sections"}>
        {tabs.map(({ id, label, Icon }) => (
          <Button
            key={id}
            id={`client-tab-${id}`}
            type="button"
            role="tab"
            className="pl-tab"
            aria-selected={tab === id}
            onClick={(ev) => {
              setTab(id);
              ev.currentTarget.scrollIntoView({ block: "nearest", inline: "nearest" });
            }}
          >
            <Icon size={14} />
            <span>{label}</span>
          </Button>
        ))}
      </div>

      {/* Tab 1: Video & Display */}
      {tab === "video" && (
        <div role="tabpanel" aria-labelledby="client-tab-video" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "分辨率、帧率与码率" : "Resolution, FPS & Bitrate"}</h2>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px", alignContent: "start" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "分辨率模式" : "Resolution Mode"}</span>
                <Select
                  className="pl-select"
                  value={v.resolution_mode}
                  onChange={(ev) => patchVideo({ resolution_mode: ev.target.value as ResolutionMode })}
                >
                  <option value="preset">{zh ? "标准分辨率" : "Standard Resolution"}</option>
                  <option value="match_client">{zh ? "自动匹配本机显示器" : "Match Client Display"}</option>
                  <option value="custom">{zh ? "手动自定义宽高" : "Custom Width × Height"}</option>
                </Select>
              </label>

              {v.resolution_mode === "preset" && (
                <label style={{ display: "grid", gap: "6px", alignContent: "start" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "目标分辨率" : "Target Resolution"}</span>
                  <Select
                    className="pl-select"
                    value={`${v.width}x${v.height}`}
                    onChange={(ev) => {
                      const [w, h] = ev.target.value.split("x").map(Number);
                      patchVideo({ width: w, height: h });
                    }}
                  >
                    {!isStandardResolution(v.width, v.height) && (
                      <option value={`${v.width}x${v.height}`}>
                        {`${v.width}×${v.height}`}
                      </option>
                    )}
                    {RESOLUTION_GROUPS.map((grp) => (
                      <optgroup key={grp.ratio} label={zh ? grp.labelZh : grp.labelEn}>
                        {grp.options.map((r) => (
                          <option key={`${r.w}x${r.h}`} value={`${r.w}x${r.h}`}>
                            {r.label}
                          </option>
                        ))}
                      </optgroup>
                    ))}
                  </Select>
                </label>
              )}
            </div>

            {v.resolution_mode === "custom" && (
              <div className="pl-grid-2">
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "宽度 (px)" : "Width (px)"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={640}
                    max={7680}
                    step={2}
                    value={widthDraft}
                    onChange={(ev) => {
                      const raw = ev.target.value;
                      setWidthDraft(raw);
                      const n = Number(raw);
                      if (raw.trim() !== "" && Number.isFinite(n) && n >= 640 && n <= 7680) {
                        patchVideo({ width: Math.round(n) });
                      }
                    }}
                    onBlur={() => {
                      const clamped = Math.max(640, Math.min(7680, Math.round(Number(widthDraft) || 1920)));
                      setWidthDraft(String(clamped));
                      patchVideo({ width: clamped });
                    }}
                  />
                </label>
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "高度 (px)" : "Height (px)"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={480}
                    max={4320}
                    step={2}
                    value={heightDraft}
                    onChange={(ev) => {
                      const raw = ev.target.value;
                      setHeightDraft(raw);
                      const n = Number(raw);
                      if (raw.trim() !== "" && Number.isFinite(n) && n >= 480 && n <= 4320) {
                        patchVideo({ height: Math.round(n) });
                      }
                    }}
                    onBlur={() => {
                      const clamped = Math.max(480, Math.min(4320, Math.round(Number(heightDraft) || 1080)));
                      setHeightDraft(String(clamped));
                      patchVideo({ height: clamped });
                    }}
                  />
                </label>
              </div>
            )}

            {/* Target FPS: always visible across all resolution modes, with quick presets + custom numeric input (15–360) */}
            <div style={{ display: "grid", gap: "8px" }}>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", flexWrap: "wrap" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "目标帧率" : "Target Frame Rate"}
                </span>
                <div style={{ display: "inline-flex", alignItems: "center", gap: "6px" }}>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    aria-label={zh ? "自定义目标帧率" : "Custom Target FPS"}
                    min={MIN_CUSTOM_FPS}
                    max={MAX_CUSTOM_FPS}
                    step={1}
                    disabled={v.fps_mode === "match_display"}
                    value={v.fps}
                    onChange={(ev) => {
                      const raw = Number(ev.target.value);
                      if (Number.isFinite(raw) && raw >= 1) {
                        patchVideo({ fps: raw, fps_mode: "custom" as FpsMode });
                      }
                    }}
                    onBlur={() =>
                      patchVideo({
                        fps: clampFps(v.fps),
                        fps_mode: FPS_PRESETS.includes(clampFps(v.fps)) ? "preset" : "custom",
                      })
                    }
                    style={{ inlineSize: "84px", textAlign: "end" }}
                  />
                  <span className="font-mono" style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                    FPS
                  </span>
                </div>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                <Button
                  type="button"
                  className="pl-btn"
                  aria-pressed={v.fps_mode === "match_display"}
                  onClick={() => patchVideo({ fps_mode: "match_display" as FpsMode })}
                  style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
                >
                  {zh ? "跟随屏幕刷新率" : "Match Display Hz"}
                </Button>
                {FPS_PRESETS.map((f) => (
                  <Button
                    key={f}
                    type="button"
                    className="pl-btn font-mono"
                    aria-pressed={v.fps_mode !== "match_display" && v.fps === f}
                    onClick={() => patchVideo({ fps: f, fps_mode: "preset" as FpsMode })}
                    style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
                  >
                    {f} FPS
                  </Button>
                ))}
              </div>
              <div style={{ display: "grid", gap: "6px", marginTop: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "帧率输出模式" : "Frame Rate Mode"}
                </span>
                <div className="pl-segmented" role="group" aria-label={zh ? "帧率输出模式" : "Frame Rate Mode"}>
                  <Button
                    type="button"
                    className="pl-segmented-btn"
                    style={{ flex: 1 }}
                    aria-pressed={(v.frame_rate_mode ?? "dynamic_vfr") === "dynamic_vfr"}
                    onClick={() => patchVideo({ frame_rate_mode: "dynamic_vfr" as FrameRateMode })}
                  >
                    <span>{zh ? "动态节能 (VFR)" : "Dynamic (VFR)"}</span>
                  </Button>
                  <Button
                    type="button"
                    className="pl-segmented-btn"
                    style={{ flex: 1 }}
                    aria-pressed={v.frame_rate_mode === "fixed_cfr"}
                    onClick={() => patchVideo({ frame_rate_mode: "fixed_cfr" as FrameRateMode })}
                  >
                    <span>{zh ? "固定恒定 (CFR)" : "Fixed (CFR)"}</span>
                  </Button>
                </div>
              </div>
            </div>

            <RangeSlider
              label={zh ? "视频目标码率" : "Video Bitrate"}
              valueLabel={`${bitrateMbps} Mbps`}
              value={bitrateMbps}
              min={1}
              max={maxBitrateMbps}
              onChange={(m) => patchVideo({ bitrate_kbps: m * 1000 })}
              hint={
                zh
                  ? "弱网下调低码率可降低丢包；局域网 4K / 高刷建议 40–150 Mbps。"
                  : "Lower bitrate on constrained links; 40–150 Mbps recommended for LAN 4K or high refresh."
              }
            />

            <SwitchRow
              label={zh ? "解锁 200 Mbps 码率上限" : "Unlock 200 Mbps Bitrate Limit"}
              checked={v.unlock_bitrate_limit}
              onChange={(val) =>
                patchVideo({
                  unlock_bitrate_limit: val,
                  bitrate_kbps: val ? v.bitrate_kbps : Math.min(v.bitrate_kbps, 150_000),
                })
              }
            />
            <SwitchRow
              label={zh ? "自适应动态码率" : "Adaptive Bitrate"}
              hint={zh ? "根据实测 RTT 与丢包率平滑升降码率；关闭后严格锁定设定码率。" : "Dynamically adapts bitrate to link loss and RTT."}
              checked={v.abr_enabled}
              onChange={(val) => patchVideo({ abr_enabled: val })}
            />
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "编解码、渲染与显示" : "Codec, Rendering & Display"}</h2>
            <div className="pl-grid-2" style={{ alignItems: "start" }}>
              <label style={{ display: "grid", gap: "6px", alignContent: "start" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "视频编码器偏好" : "Video Codec"}</span>
                <Select
                  className="pl-select"
                  value={v.codec}
                  onChange={(ev) => patchVideo({ codec: ev.target.value as CodecPreference })}
                >
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="h264">H.264 / AVC</option>
                  <option value="hevc">HEVC / H.265</option>
                  <option value="av1">AV1</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "视频解码器" : "Video Decoder"}</span>
                <Select
                  className="pl-select"
                  value={v.decoder_mode}
                  onChange={(ev) => patchVideo({ decoder_mode: ev.target.value as DecoderPreference })}
                >
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="vaapi">VA-API</option>
                  <option value="vulkan">Vulkan Video</option>
                  <option value="software">{zh ? "软件解码" : "Software"}</option>
                </Select>
                <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                  {zh
                    ? "自动优先 VA-API 零拷贝硬解；遇到 4:4:4 无感回退低延迟软解。"
                    : "Auto prefers VA-API zero-copy decode and falls back seamlessly for 4:4:4."}
                </span>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "渲染后端" : "Render Backend"}</span>
                <Select
                  className="pl-select"
                  value={v.render_backend ?? "auto"}
                  onChange={(ev) => patchVideo({ render_backend: ev.target.value as RenderBackendPreference })}
                >
                  <option value="auto">{zh ? "自动" : "Auto"}</option>
                  <option value="vulkan">Vulkan</option>
                  <option value="compatibility">{zh ? "兼容模式" : "Compatibility"}</option>
                </Select>
                <span style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                  {zh
                    ? "默认优先 Vulkan 零拷贝呈现；驱动异常时可切 OpenGL 兼容模式。"
                    : "Uses Vulkan zero-copy presentation by default; Compatibility uses OpenGL/EGL."}
                </span>
              </label>

              <label style={{ display: "grid", gap: "6px", alignContent: "start" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "色度采样" : "Chroma Subsampling"}</span>
                <Select
                  className="pl-select"
                  value={v.chroma}
                  onChange={(ev) => patchVideo({ chroma: ev.target.value as ChromaPreference })}
                >
                  <option value="yuv420">YUV 4:2:0</option>
                  <option value="yuv444">YUV 4:4:4</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "显示窗口模式" : "Display Mode"}</span>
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

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "画面缩放模式" : "Scaling Mode"}</span>
                <Select
                  className="pl-select"
                  value={v.scale_mode}
                  onChange={(ev) => patchVideo({ scale_mode: ev.target.value as ScaleMode })}
                >
                  <option value="aspect_fit">{zh ? "保持比例适应" : "Aspect Fit"}</option>
                  <option value="native1_to1">{zh ? "1:1 像素点对点" : "Native 1:1"}</option>
                  <option value="stretch">{zh ? "铺满拉伸" : "Stretch"}</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "光标渲染策略" : "Cursor Mode"}</span>
                <Select
                  className="pl-select"
                  value={v.cursor_mode === "dual_overlay" ? "dual_overlay" : "remote_game"}
                  onChange={(ev) => patchVideo({ cursor_mode: ev.target.value as CursorMode })}
                >
                  <option value="remote_game">{zh ? "单光标 · 跟随远端（无重影）" : "Single Remote Cursor"}</option>
                  <option value="dual_overlay">{zh ? "双光标叠加（高延迟辅助）" : "Dual Cursor Overlay"}</option>
                </Select>
              </label>
            </div>

            <SwitchRow
              label={zh ? "垂直同步" : "V-Sync"}
              hint={zh ? "开启使用 FIFO 消除撕裂；关闭使用 Immediate / Mailbox 极限低延迟。" : "Fifo tear-free vs Immediate/Mailbox ultra-low latency."}
              checked={v.vsync}
              onChange={(val) => patchVideo({ vsync: val })}
            />
            <SwitchRow
              label={zh ? "帧平滑节拍" : "Frame Pacing"}
              hint={zh ? "启用 Mailbox 平滑微抖动；追求最低单帧延迟可关闭。" : "Smooths micro-stutter via Mailbox pacing."}
              checked={v.frame_pacing}
              onChange={(val) => patchVideo({ frame_pacing: val })}
            />
            <SwitchRow
              label={zh ? "启用 HDR" : "Enable HDR"}
              hint={zh ? "10-bit BT.2020 PQ" : "10-bit BT.2020 PQ"}
              checked={v.hdr10}
              onChange={(val) => patchVideo({ hdr10: val })}
            />
            <SwitchRow
              label={zh ? "串流启动时默认显示性能遥测面板" : "Show Performance Stats While Streaming"}
              checked={v.show_performance_stats}
              onChange={(val) => patchVideo({ show_performance_stats: val })}
            />
          </section>
        </div>
      )}

      {/* Tab 2: Audio & Voice DSP */}
      {tab === "audio" && (
        <div role="tabpanel" aria-labelledby="client-tab-audio" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "下行系统音频播放" : "Downlink Audio Output"}</h2>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "输出播放设备" : "Output Device"}</span>
                <Select
                  className="pl-select"
                  value={a.output_device ?? ""}
                  onChange={(ev) => patchAudio({ output_device: ev.target.value || null })}
                >
                  <option value="">{zh ? "跟随系统默认输出" : "System Default"}</option>
                  {audioDevices.outputs.map((dev) => (
                    <option key={dev} value={dev}>
                      {dev}
                    </option>
                  ))}
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "声道布局" : "Audio Configuration"}</span>
                <Select
                  className="pl-select"
                  value={a.channel_layout}
                  onChange={(ev) => patchAudio({ channel_layout: ev.target.value })}
                >
                  <option value="2.0">{zh ? "立体声 2.0" : "Stereo 2.0"}</option>
                  <option value="5.1">{zh ? "5.1 环绕声" : "5.1 Surround"}</option>
                  <option value="7.1">{zh ? "7.1 环绕声" : "7.1 Surround"}</option>
                </Select>
              </label>
            </div>

            <RangeSlider
              label={zh ? "下行播放音量" : "Playback Volume"}
              valueLabel={`${a.output_volume_percent}%`}
              value={a.output_volume_percent}
              min={0}
              max={200}
              onChange={(vol) => patchAudio({ output_volume_percent: vol })}
            />

            <SwitchRow
              label={zh ? "串流时自动静音被控端主机扬声器" : "Mute Host PC Speakers While Streaming"}
              hint={zh ? "断开连接或异常掉线时自动恢复被控端原始音量与静音状态。" : "Automatically restores original host mute state upon disconnect."}
              checked={a.mute_host_speakers}
              onChange={(val) => patchAudio({ mute_host_speakers: val })}
            />
            <SwitchRow
              label={zh ? "窗口失去焦点时自动静音音频流" : "Mute Audio Stream When Window Is Unfocused"}
              checked={a.mute_when_unfocused}
              onChange={(val) => patchAudio({ mute_when_unfocused: val })}
            />
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "全双工虚拟麦克风上行与 WebRTC DSP" : "Virtual Microphone Uplink & WebRTC DSP"}</h2>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "麦克风输入设备" : "Microphone Device"}</span>
                <Select
                  className="pl-select"
                  value={a.input_device ?? ""}
                  onChange={(ev) => patchAudio({ input_device: ev.target.value || null })}
                >
                  <option value="">{zh ? "跟随系统默认麦克风" : "System Default"}</option>
                  {audioDevices.inputs.map((dev) => (
                    <option key={dev} value={dev}>
                      {dev}
                    </option>
                  ))}
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "触发模式" : "Input Trigger Mode"}</span>
                <Select
                  className="pl-select"
                  value={a.input_mode}
                  onChange={(ev) => patchAudio({ input_mode: ev.target.value as MicInputMode })}
                >
                  <option value="muted">{zh ? "静音" : "Muted"}</option>
                  <option value="push_to_talk">{zh ? "按住说话" : "Push-to-Talk"}</option>
                  <option value="vad">{zh ? "语音自动激活" : "Voice Activity"}</option>
                  <option value="open">{zh ? "自由麦常开" : "Open Mic"}</option>
                </Select>
              </label>
            </div>

            <RangeSlider
              label={zh ? "麦克风输入增益" : "Microphone Input Gain"}
              valueLabel={`${a.input_gain_percent}%`}
              value={a.input_gain_percent}
              min={0}
              max={200}
              onChange={(g) => patchAudio({ input_gain_percent: g })}
            />

            {/* Live Microphone dBFS Level Meter with VAD threshold marker */}
            <div style={{ display: "grid", gap: "6px" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12px", color: "var(--text-secondary)" }}>
                <span>{zh ? "实时麦克风电平表" : "Live Mic Input Level"}</span>
                <span className="font-mono">
                  {typeof micLevelDbfs === "number"
                    ? `${micLevelDbfs.toFixed(1)} dBFS · VAD ${a.vad_threshold_db} dB`
                    : zh
                      ? `串流激活后实时显示 · VAD ${a.vad_threshold_db} dB`
                      : `Live during stream · VAD ${a.vad_threshold_db} dB`}
                </span>
              </div>
              {typeof micLevelDbfs === "number" && (
                <div
                  style={{
                    position: "relative",
                    blockSize: "10px",
                    borderRadius: "999px",
                    background: "var(--bg-input)",
                    border: "1px solid var(--border-subtle)",
                    overflow: "hidden",
                  }}
                >
                  <div
                    style={{
                      blockSize: "100%",
                      inlineSize: `${micMeterPct}%`,
                      background:
                        micLevelDbfs >= a.vad_threshold_db
                          ? "var(--status-lan)"
                          : "var(--accent-primary)",
                      transition: "inline-size 120ms linear",
                    }}
                  />
                  <span
                    aria-hidden="true"
                    style={{
                      position: "absolute",
                      insetBlock: 0,
                      insetInlineStart: `${vadTickPct}%`,
                      inlineSize: "2px",
                      background: "var(--status-derp)",
                    }}
                  />
                </div>
              )}
            </div>

            {a.input_mode === "vad" && (
              <RangeSlider
                label={zh ? "语音自动激活阈值" : "VAD Activation Threshold"}
                valueLabel={`${a.vad_threshold_db} dBFS`}
                value={a.vad_threshold_db}
                min={-60}
                max={-5}
                onChange={(db) => patchAudio({ vad_threshold_db: db })}
              />
            )}

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "WebRTC 降噪强度" : "Noise Suppression"}</span>
              <Select
                className="pl-select"
                value={a.noise_suppression}
                onChange={(ev) => patchAudio({ noise_suppression: ev.target.value as NoiseSuppressionLevel })}
              >
                <option value="off">{zh ? "关闭" : "Off"}</option>
                <option value="low">{zh ? "低" : "Low"}</option>
                <option value="medium">{zh ? "中" : "Medium"}</option>
                <option value="high">{zh ? "高" : "High"}</option>
              </Select>
            </label>

            <SwitchRow
              label={zh ? "WebRTC AEC3 回声消除" : "WebRTC AEC3 Echo Cancellation"}
              checked={a.aec3_enabled}
              onChange={(val) => patchAudio({ aec3_enabled: val })}
            />
            <SwitchRow
              label={zh ? "自动增益控制" : "Automatic Gain Control"}
              checked={a.agc_enabled}
              onChange={(val) => patchAudio({ agc_enabled: val })}
            />
            <SwitchRow
              label={zh ? "高通滤波" : "High-Pass Filter"}
              hint={zh ? "滤除低频环境底噪" : "Filters out low-frequency hum and rumble"}
              checked={a.hpf_enabled}
              onChange={(val) => patchAudio({ hpf_enabled: val })}
            />
          </section>
        </div>
      )}

      {/* Tab 3: Camera Uplink */}
      {tab === "camera" && (
        <div role="tabpanel" aria-labelledby="client-tab-camera" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
              <Video size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
              <h2 className="pl-section-title">{zh ? "本地摄像头上行 → 被控端虚拟摄像头" : "Local Camera Uplink → Host Virtual Camera"}</h2>
            </div>

            <div
              style={{
                display: "flex",
                alignItems: "center",
                gap: "10px",
                padding: "10px 12px",
                borderRadius: "9px",
                border: c.enabled ? "1px solid var(--status-danger)" : "1px solid var(--border-subtle)",
                background: c.enabled ? "var(--status-danger-soft)" : "var(--bg-input)",
                color: c.enabled ? "var(--status-danger)" : "var(--text-secondary)",
                fontSize: "12.5px",
              }}
            >
              <span
                aria-hidden="true"
                style={{
                  inlineSize: "8px",
                  blockSize: "8px",
                  borderRadius: "50%",
                  background: c.enabled ? "var(--status-danger)" : "var(--status-offline)",
                  flexShrink: 0,
                }}
              />
              <span>
                {c.enabled
                  ? zh
                    ? "隐私提示：摄像头上行已设为默认开启。串流期间 HUD 顶部将持续亮起红点「● CAM」，断开会话立即停止采集。"
                    : "Privacy notice: Camera uplink is armed. A red '● CAM' LED remains visible in the HUD while streaming."
                  : zh
                    ? "默认关闭以保护隐私。无物理摄像头时可选「720p30 彩条测试源」验证被控端 PipeWire 虚拟摄像头闭环。"
                    : "Disabled by default for privacy. Use the 720p30 Synthetic Color-Bar source when no physical webcam is attached."}
              </span>
            </div>

            <SwitchRow
              label={zh ? "连接时自动启用摄像头上行" : "Enable Camera Uplink on Connect"}
              checked={c.enabled}
              onChange={(val) => patchCamera({ enabled: val })}
            />

            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "视频输入源" : "Camera Device"}</span>
                <Select
                  className="pl-select"
                  value={c.device}
                  onChange={(ev) => patchCamera({ device: ev.target.value })}
                >
                  <option value="auto">{zh ? "自动选择" : "Auto"}</option>
                  {cameras.map((cam) => (
                    <option key={cam.id} value={cam.id}>
                      {cam.name}
                    </option>
                  ))}
                  {!cameras.some((x) => x.id === "synthetic_test") && (
                    <option value="synthetic_test">
                      {zh ? "内置彩条测试源 · 720p30" : "Built-in Color-Bar Source · 720p30"}
                    </option>
                  )}
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "上行分辨率与帧率" : "Uplink Resolution & FPS"}</span>
                <Select
                  className="pl-select"
                  value={`${c.width}x${c.height}@${c.fps}`}
                  onChange={(ev) => {
                    const [wh, f] = ev.target.value.split("@");
                    const [w, h] = wh.split("x").map(Number);
                    patchCamera({ width: w, height: h, fps: Number(f) });
                  }}
                >
                  <option value="640x480@15">480p @ 15 FPS</option>
                  <option value="640x480@30">480p @ 30 FPS</option>
                  <option value="1280x720@15">720p @ 15 FPS</option>
                  <option value="1280x720@30">720p @ 30 FPS</option>
                  <option value="1920x1080@30">1080p @ 30 FPS</option>
                </Select>
              </label>
            </div>
          </section>
        </div>
      )}

      {/* Tab 4: Input & Gamepad */}
      {tab === "input" && (
        <div role="tabpanel" aria-labelledby="client-tab-input" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "鼠标与键盘输入设置" : "Mouse & Keyboard Input"}</h2>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "鼠标坐标模式" : "Mouse Mode"}</span>
                <Select
                  className="pl-select"
                  value={inp.mouse_mode}
                  onChange={(ev) => patchInput({ mouse_mode: ev.target.value as MouseMode })}
                >
                  <option value="smart_hybrid">{zh ? "智能混合（办公 + 自动锁鼠）" : "Smart Hybrid (Auto)"}</option>
                  <option value="relative_game">{zh ? "原始相对位移" : "Relative Mouse"}</option>
                  <option value="absolute_desktop">{zh ? "绝对坐标对齐" : "Absolute Desktop"}</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "捕获系统键盘快捷键" : "Capture System Keyboard Shortcuts"}</span>
                <Select
                  className="pl-select"
                  value={inp.capture_system_shortcuts}
                  onChange={(ev) =>
                    patchInput({ capture_system_shortcuts: ev.target.value as ShortcutCaptureScope })
                  }
                >
                  <option value="never">{zh ? "从不捕获" : "Never"}</option>
                  <option value="fullscreen">{zh ? "仅在全屏时" : "In Fullscreen"}</option>
                  <option value="always">{zh ? "始终捕获" : "Always"}</option>
                </Select>
              </label>
            </div>

            <SwitchRow
              label={zh ? "全屏办公模式边缘锁边（MOBA / RTS）" : "Confine Cursor to Edges in Fullscreen Office Mode"}
              checked={Boolean(inp.confine_cursor_in_office_fullscreen)}
              onChange={(val) => patchInput({ confine_cursor_in_office_fullscreen: val })}
            />

            <SwitchRow
              label={zh ? "将触摸屏作为虚拟触控板使用" : "Use Touchscreen as a Virtual Trackpad"}
              checked={inp.touchscreen_trackpad}
              onChange={(val) => patchInput({ touchscreen_trackpad: val })}
            />
            <SwitchRow
              label={zh ? "交换鼠标左键与右键" : "Swap Left and Right Mouse Buttons"}
              checked={inp.swap_mouse_buttons}
              onChange={(val) => patchInput({ swap_mouse_buttons: val })}
            />
            <SwitchRow
              label={zh ? "反转鼠标滚轮滚动方向" : "Reverse Mouse Scrolling Direction"}
              checked={inp.reverse_scroll}
              onChange={(val) => patchInput({ reverse_scroll: val })}
            />
            <label style={{ display: "grid", gap: "6px", padding: "6px 0" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12.5px", fontWeight: 540 }}>
                <span>{zh ? "鼠标滚轮灵敏度" : "Mouse Scroll Sensitivity"}</span>
                <span className="font-mono" style={{ color: "var(--accent-primary)", fontWeight: 600 }}>
                  {inp.scroll_sensitivity_percent ?? 100}%
                </span>
              </div>
              <Slider
                className="pl-range"
                min={50}
                max={300}
                step={10}
                value={inp.scroll_sensitivity_percent ?? 100}
                onChange={(ev) =>
                  patchInput({ scroll_sensitivity_percent: Number(ev.target.value) })
                }
                style={
                  {
                    "--range-val": inp.scroll_sensitivity_percent ?? 100,
                    "--range-min": 50,
                    "--range-max": 300,
                  } as React.CSSProperties
                }
              />
            </label>
            <SwitchRow
              label={zh ? "跨平台按键重映射：交换 Cmd/Super ↔ Ctrl" : "Swap Cmd/Super ↔ Ctrl"}
              checked={inp.swap_cmd_ctrl}
              onChange={(val) => patchInput({ swap_cmd_ctrl: val })}
            />
            <SwitchRow
              label={zh ? "跨平台按键重映射：交换 Option ↔ Alt" : "Swap Option ↔ Alt"}
              checked={inp.swap_opt_alt}
              onChange={(val) => patchInput({ swap_opt_alt: val })}
            />
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "手柄与力反馈设置" : "Gamepad Settings"}</h2>
            <SwitchRow
              label={zh ? "交换手柄 A/B 与 X/Y 按键" : "Swap A/B and X/Y Gamepad Buttons"}
              checked={inp.gamepad_swap_ab_xy}
              onChange={(val) => patchInput({ gamepad_swap_ab_xy: val })}
            />
            <SwitchRow
              label={zh ? "强制 1 号手柄始终保持连接" : "Force Gamepad #1 Always Connected"}
              checked={inp.gamepad_force_slot1}
              onChange={(val) => patchInput({ gamepad_force_slot1: val })}
            />
            <SwitchRow
              label={zh ? "长按 Start 键切换手柄模拟鼠标控制" : "Enable Mouse Control With Gamepads by Holding 'Start'"}
              checked={inp.gamepad_start_mouse_mode}
              onChange={(val) => patchInput({ gamepad_start_mouse_mode: val })}
            />
            <SwitchRow
              label={zh ? "窗口处于后台时继续处理手柄输入" : "Process Gamepad Input When in the Background"}
              checked={inp.gamepad_background_input}
              onChange={(val) => patchInput({ gamepad_background_input: val })}
            />
            <SwitchRow
              label={zh ? "启用马达与扳机震动反馈" : "Enable Rumble / Haptic Feedback"}
              checked={inp.gamepad_rumble}
              onChange={(val) => patchInput({ gamepad_rumble: val })}
            />
            <SwitchRow
              label={zh ? "启用 6 轴陀螺仪体感透传" : "Enable 6-Axis Gyroscope"}
              checked={inp.gamepad_gyro}
              onChange={(val) => patchInput({ gamepad_gyro: val })}
            />

            <RangeSlider
              label={zh ? "摇杆中心死区比例" : "Analog Stick Deadzone"}
              valueLabel={`${inp.gamepad_deadzone_percent}%`}
              value={inp.gamepad_deadzone_percent}
              min={0}
              max={40}
              onChange={(dz) => patchInput({ gamepad_deadzone_percent: dz })}
            />
          </section>
        </div>
      )}

      {/* Tab 5: Hotkeys */}
      {tab === "hotkeys" && (
        <div role="tabpanel" aria-labelledby="client-tab-hotkeys">
          <HotkeyRecorder
            value={settings.hotkeys}
            onChange={(nextHotkeys) => onChange({ ...settings, hotkeys: nextHotkeys })}
          />
        </div>
      )}

      {/* Tab 6: Clipboard & File Transfer */}
      {tab === "collab" && (
        <div role="tabpanel" aria-labelledby="client-tab-collab" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "防回环延迟拉取剪贴板" : "Anti-Loop Lazy-Fetch Clipboard"}</h2>
            <SwitchRow
              label={zh ? "启用剪贴板自动同步" : "Enable Clipboard Sync"}
              checked={clip.enabled}
              onChange={(val) => patchClipboard({ enabled: val })}
            />
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "同步方向策略" : "Sync Direction"}</span>
                <Select
                  className="pl-select"
                  value={clip.direction}
                  onChange={(ev) => patchClipboard({ direction: ev.target.value as ClipboardDirection })}
                >
                  <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                  <option value="client_to_host">{zh ? "仅主控端 → 被控端" : "Client → Host Only"}</option>
                  <option value="host_to_client">{zh ? "仅被控端 → 主控端" : "Host → Client Only"}</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "单项体积上限 (MB)" : "Max Item Size (MB)"}</span>
                <Input
                  type="number"
                  className="pl-input font-mono"
                  min={1}
                  max={256}
                  value={clipMaxMbDraft}
                  onChange={(ev) => {
                    const raw = ev.target.value;
                    setClipMaxMbDraft(raw);
                    const n = Number(raw);
                    if (raw.trim() !== "" && Number.isFinite(n) && n >= 1 && n <= 256) {
                      patchClipboard({ max_item_mb: Math.round(n) });
                    }
                  }}
                  onBlur={() => {
                    const clamped = Math.max(1, Math.min(256, Math.round(Number(clipMaxMbDraft) || 16)));
                    setClipMaxMbDraft(String(clamped));
                    patchClipboard({ max_item_mb: clamped });
                  }}
                />
              </label>
            </div>

            <SwitchRow
              label={zh ? "同步图片与富文本" : "Sync Images & Rich Formats"}
              hint={zh ? "采用按需延迟拉取，粘贴时才传输大体积数据" : "Uses lazy on-demand fetch when pasting"}
              checked={clip.sync_images}
              onChange={(val) => patchClipboard({ sync_images: val })}
            />
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "双向限速文件传输" : "Bidirectional File Transfer"}</h2>
            <SwitchRow
              label={zh ? "启用双向文件传输" : "Enable Bidirectional File Transfer"}
              checked={ft.enabled}
              onChange={(val) => patchFileTransfer({ enabled: val })}
            />

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                {zh ? "被控端推送文件接收策略" : "Incoming File Receive Policy"}
              </span>
              <Select
                className="pl-select"
                value={ft.receive_mode ?? "prompt"}
                onChange={(ev) =>
                  patchFileTransfer({ receive_mode: ev.target.value as FileReceiveMode })
                }
              >
                <option value="prompt">
                  {zh ? "弹窗确认后再保存（推荐）" : "Prompt Before Saving (Recommended)"}
                </option>
                <option value="auto_save">
                  {zh ? "自动保存到默认目录" : "Auto-Save to Default Directory"}
                </option>
              </Select>
            </label>

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "接收文件默认保存目录" : "Default Download Directory"}</span>
              <Input
                type="text"
                className="pl-input font-mono"
                value={ft.default_save_dir}
                onChange={(ev) => patchFileTransfer({ default_save_dir: ev.target.value })}
              />
            </label>

            <RangeSlider
              label={zh ? "平滑限速上限" : "Smooth Pacing Rate Limit"}
              hint={zh ? "平滑分块限速，避免抢占音视频带宽" : "Paces file chunks to protect video/audio latency"}
              valueLabel={`${ft.rate_limit_mbps} MB/s`}
              value={ft.rate_limit_mbps}
              min={5}
              max={100}
              onChange={(mbps) => patchFileTransfer({ rate_limit_mbps: mbps })}
            />
          </section>
        </div>
      )}

      {/* Tab 7: General, Session & Backup */}
      {tab === "general" && (
        <div role="tabpanel" aria-labelledby="client-tab-general" style={{ display: "grid", gap: "14px" }}>
          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "外观主题与界面语言" : "Appearance & Language"}</h2>
            <div style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{t("theme.label")}</span>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
                {(
                  [
                    [
                      "system",
                      t("theme.system"),
                      SunMoon,
                    ],
                    ["dark", t("theme.dark"), Moon],
                    ["light", t("theme.light"), Sun],
                  ] as Array<[ThemeMode, string, React.FC<{ size?: number }>]>
                ).map(([mode, label, Icon]) => (
                  <Button
                    key={mode}
                    type="button"
                    className="pl-btn"
                    aria-pressed={themeMode === mode}
                    onClick={() => {
                      setThemeMode(mode);
                      patchUi({ theme: mode });
                    }}
                  >
                    <Icon size={14} />
                    <span>{label}</span>
                  </Button>
                ))}
              </div>
            </div>

            <div style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{t("lang.label")}</span>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
                {(
                  [
                    ["system", t("lang.system")],
                    ["zh-CN", "简体中文"],
                    ["en", "English"],
                  ] as Array<[LocaleMode, string]>
                ).map(([mode, label]) => (
                  <Button
                    key={mode}
                    type="button"
                    className="pl-btn"
                    aria-pressed={localeMode === mode}
                    onClick={() => {
                      setLocaleMode(mode);
                      patchUi({ locale: mode });
                    }}
                  >
                    <Globe size={14} aria-hidden="true" />
                    <span>{label}</span>
                  </Button>
                ))}
              </div>
            </div>
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "串流内 HUD 浮窗" : "In-Stream HUD"}</h2>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "HUD 展现形态" : "HUD Style"}</span>
                <Select
                  className="pl-select"
                  value={ui.hud_default_mode}
                  onChange={(ev) => patchUi({ hud_default_mode: ev.target.value as HudDisplayMode })}
                >
                  <option value="hidden">{zh ? "完全隐藏" : "Hidden"}</option>
                  <option value="status_dot">{zh ? "极简状态点" : "Status Dot"}</option>
                  <option value="micro_pill">{zh ? "极简微胶囊" : "Micro-Pill"}</option>
                  <option value="detailed_bar">{zh ? "详细指标条" : "Detailed Bar"}</option>
                </Select>
              </label>

              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "HUD 停靠位置" : "HUD Position"}</span>
                <Select
                  className="pl-select"
                  value={ui.hud_position ?? "top_center"}
                  onChange={(ev) => patchUi({ hud_position: ev.target.value as HudPosition })}
                >
                  <option value="top_center">{zh ? "顶部居中" : "Top Center"}</option>
                  <option value="top_left">{zh ? "左上角" : "Top Left"}</option>
                  <option value="top_right">{zh ? "右上角" : "Top Right"}</option>
                  <option value="bottom_left">{zh ? "左下角" : "Bottom Left"}</option>
                  <option value="bottom_right">{zh ? "右下角" : "Bottom Right"}</option>
                </Select>
              </label>
            </div>

            <RangeSlider
              label={zh ? "HUD 浮窗不透明度" : "HUD Opacity"}
              valueLabel={`${ui.hud_opacity_percent ?? 88}%`}
              value={ui.hud_opacity_percent ?? 88}
              min={30}
              max={100}
              onChange={(op) => patchUi({ hud_opacity_percent: op })}
              hint={
                zh
                  ? "解锁鼠标时可直接拖拽位置；锁定鼠标后自动柔化透明。"
                  : "Draggable when mouse is unlocked; softens further when locked."
              }
            />

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "启动器窗口模式" : "Launcher Display Mode"}</span>
              <Select
                className="pl-select"
                value={ui.gui_display_mode}
                onChange={(ev) => patchUi({ gui_display_mode: ev.target.value })}
              >
                <option value="windowed">{zh ? "窗口" : "Windowed"}</option>
                <option value="maximized">{zh ? "最大化" : "Maximized"}</option>
                <option value="fullscreen">{zh ? "全屏" : "Fullscreen"}</option>
              </Select>
            </label>
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "会话行为、告警与发现" : "Session, Warnings & Discovery"}</h2>
            <SwitchRow
              label={zh ? "串流期间阻止本机熄屏与休眠" : "Keep the Display Awake While Streaming"}
              checked={sess.keep_awake}
              onChange={(val) => patchSession({ keep_awake: val })}
            />
            <SwitchRow
              label={zh ? "开启本机被控时关闭窗口最小化到托盘" : "Minimize to System Tray on Close While Host Is Active"}
              checked={ui.minimize_to_tray_on_close ?? true}
              onChange={(val) => patchUi({ minimize_to_tray_on_close: val })}
              hint={
                zh
                  ? "保持后台可被远程连接；关闭本机被控时关窗直接退出。"
                  : "Keeps incoming remote control active in the tray; closes immediately when remote control is off."
              }
            />
            <SwitchRow
              label={zh ? "仅观看模式" : "View-Only Mode"}
              hint={zh ? "默认阻止向远端发送键鼠与手柄输入" : "Blocks keyboard, mouse and gamepad input by default"}
              checked={sess.view_only}
              onChange={(val) => patchSession({ view_only: val })}
            />
            <SwitchRow
              label={zh ? "断线自动重连" : "Automatic Reconnect on Drop"}
              checked={sess.auto_reconnect}
              onChange={(val) => patchSession({ auto_reconnect: val })}
            />
            {sess.auto_reconnect && (
              <div className="pl-grid-2" style={{ paddingInlineStart: "4px" }}>
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                    {zh ? "最大自动重连次数" : "Max Reconnect Attempts"}
                  </span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={1}
                    max={20}
                    value={reconnAttemptsDraft}
                    onChange={(ev) => {
                      const raw = ev.target.value;
                      setReconnAttemptsDraft(raw);
                      const n = Number(raw);
                      if (raw.trim() !== "" && Number.isFinite(n) && n >= 1 && n <= 20) {
                        patchSession({ reconnect_max_attempts: Math.round(n) });
                      }
                    }}
                    onBlur={() => {
                      const clamped = Math.max(1, Math.min(20, Math.round(Number(reconnAttemptsDraft) || 5)));
                      setReconnAttemptsDraft(String(clamped));
                      patchSession({ reconnect_max_attempts: clamped });
                    }}
                  />
                </label>
                <label style={{ display: "grid", gap: "6px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                    {zh ? "初始重试间隔（秒）" : "Initial Retry Interval (s)"}
                  </span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={1}
                    max={30}
                    value={reconnIntervalDraft}
                    onChange={(ev) => {
                      const raw = ev.target.value;
                      setReconnIntervalDraft(raw);
                      const n = Number(raw);
                      if (raw.trim() !== "" && Number.isFinite(n) && n >= 1 && n <= 30) {
                        patchSession({ reconnect_interval_secs: Math.round(n) });
                      }
                    }}
                    onBlur={() => {
                      const clamped = Math.max(1, Math.min(30, Math.round(Number(reconnIntervalDraft) || 3)));
                      setReconnIntervalDraft(String(clamped));
                      patchSession({ reconnect_interval_secs: clamped });
                    }}
                  />
                </label>
              </div>
            )}
            <SwitchRow
              label={zh ? "结束串流后通知被控端退出当前应用" : "Quit App on Host PC After Ending Stream"}
              checked={sess.quit_app_on_disconnect}
              onChange={(val) => patchSession({ quit_app_on_disconnect: val })}
            />
            <SwitchRow
              label={zh ? "显示连接质量告警" : "Show Connection Quality Warnings"}
              hint={zh ? "检测到 DERP 中继或丢包抖动时给出提示" : "Warns on DERP relay or packet loss spikes"}
              checked={ui.show_connection_warnings}
              onChange={(val) => patchUi({ show_connection_warnings: val })}
            />
            <SwitchRow
              label={zh ? "显示配置兼容告警" : "Show Configuration Warnings"}
              checked={ui.show_config_warnings}
              onChange={(val) => patchUi({ show_config_warnings: val })}
            />
            <SwitchRow
              label={zh ? "自动发现局域网主机" : "Automatically Find Hosts on LAN"}
              checked={ui.auto_discover_lan}
              onChange={(val) => patchUi({ auto_discover_lan: val })}
            />
            <SwitchRow
              label={zh ? "在远程设备列表中显示本机（单机调试）" : "Show This Machine in Remote Hosts List (Debug)"}
              hint={
                zh
                  ? "默认隐藏本机以防回环误连；开启后可在远程设备列表看到本机并用于单机自测。"
                  : "Hidden by default to prevent loopback accidents; enable only for single-machine debugging."
              }
              checked={ui.show_self_in_host_list ?? false}
              onChange={(val) => patchUi({ show_self_in_host_list: val })}
            />
            <div
              style={{
                display: "grid",
                gap: "8px",
                paddingBlockStart: "10px",
                borderBlockStart: "1px solid var(--border-subtle)",
              }}
            >
              <div style={{ fontSize: "12.5px", fontWeight: 620, color: "var(--text-secondary)" }}>
                {zh ? "客户端系统与串流内通知" : "Client Notifications"}
              </div>
              <SwitchRow
                label={zh ? "启用客户端通知提醒" : "Enable Client Notifications"}
                hint={
                  zh
                    ? "控制串流画面悬浮提示与系统原生通知弹窗的总开关。"
                    : "Master toggle for in-stream toast banners and native OS notifications."
                }
                checked={notif.enabled}
                onChange={(val) => patchNotifications({ enabled: val })}
              />
              {notif.enabled && (
                <div style={{ display: "grid", gap: "6px", paddingInlineStart: "12px" }}>
                  <SwitchRow
                    label={zh ? "收到对端聊天消息时提醒" : "Notify on Incoming Chat Messages"}
                    hint={zh ? "仅在聊天面板未打开时提醒" : "Alerts when the chat panel is closed"}
                    checked={notif.notify_chat}
                    onChange={(val) => patchNotifications({ notify_chat: val })}
                  />
                  <SwitchRow
                    label={zh ? "文件传输完成时提醒" : "Notify on File Transfer Complete"}
                    checked={notif.notify_file_transfer}
                    onChange={(val) => patchNotifications({ notify_file_transfer: val })}
                  />
                  <SwitchRow
                    label={zh ? "串流意外断线时提醒" : "Notify on Unexpected Disconnect"}
                    checked={notif.notify_disconnect}
                    onChange={(val) => patchNotifications({ notify_disconnect: val })}
                  />
                </div>
              )}
              <div className="pl-grid-2" style={{ paddingBlockStart: "6px" }}>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                    {zh ? "悬浮弹出通知位置" : "Popup Notification Corner"}
                  </span>
                  <Select
                    className="pl-select"
                    value={notif.toast_position === "bottom_right" ? "bottom_right" : "top_right"}
                    onChange={(ev) => {
                      const pos: ToastPosition =
                        ev.target.value === "bottom_right" ? "bottom_right" : "top_right";
                      patchNotifications({ toast_position: pos });
                      toast.setPosition(pos);
                    }}
                  >
                    <option value="top_right">{zh ? "右上角（默认）" : "Top Right (Default)"}</option>
                    <option value="bottom_right">{zh ? "右下角" : "Bottom Right"}</option>
                  </Select>
                </label>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                    {zh ? "通知自动消失时长" : "Auto-Dismiss Duration"}
                  </span>
                  <Select
                    className="pl-select"
                    value={String(notif.toast_duration_secs ?? 5)}
                    onChange={(ev) => {
                      const secs = Math.max(0, Math.min(30, Math.round(Number(ev.target.value) || 0)));
                      patchNotifications({ toast_duration_secs: secs });
                      toast.setDurationSecs(secs);
                    }}
                  >
                    <option value="2">{zh ? "2 秒" : "2 seconds"}</option>
                    <option value="3">{zh ? "3 秒" : "3 seconds"}</option>
                    <option value="5">{zh ? "5 秒（默认）" : "5 seconds (Default)"}</option>
                    <option value="8">{zh ? "8 秒" : "8 seconds"}</option>
                    <option value="10">{zh ? "10 秒" : "10 seconds"}</option>
                    <option value="15">{zh ? "15 秒" : "15 seconds"}</option>
                    <option value="30">{zh ? "30 秒" : "30 seconds"}</option>
                    <option value="0">{zh ? "不自动消失（手动关闭）" : "Manual dismiss (sticky)"}</option>
                  </Select>
                </label>
              </div>
            </div>
            <div
              className="pl-grid-2"
              style={{ paddingBlockStart: "10px", borderBlockStart: "1px solid var(--border-subtle)" }}
            >
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "自建中继 / 打洞服务器 (可选)" : "Self-Hosted Relay Server (Optional)"}
                </span>
                <Input
                  type="text"
                  className="pl-input font-mono"
                  placeholder="relay.example.com:48995"
                  value={sess.relay_server ?? ""}
                  onChange={(ev) => patchSession({ relay_server: ev.target.value.trim() || null })}
                />
              </label>
              <label style={{ display: "grid", gap: "6px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                  {zh ? "中继鉴权密钥 (可选)" : "Relay Auth Key (Optional)"}
                </span>
                <Input
                  type="password"
                  visibilityToggle={false}
                  nativeAppearance
                  className="pl-input font-mono"
                  placeholder={zh ? "HMAC 共享密钥" : "HMAC shared key"}
                  value={sess.relay_key ?? ""}
                  onChange={(ev) => patchSession({ relay_key: ev.target.value.trim() || null })}
                />
              </label>
            </div>
          </section>

          <section className="pl-section">
            <h2 className="pl-section-title">{zh ? "配置导入导出与恢复默认" : "Configuration Backup & Reset"}</h2>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
              <Button
                type="button"
                className="pl-btn"
                onClick={async () => {
                  const raw = onExportJson ? await onExportJson() : JSON.stringify(settings, null, 2);
                  const blob = new Blob([raw], { type: "application/json" });
                  const url = URL.createObjectURL(blob);
                  const aEl = document.createElement("a");
                  aEl.href = url;
                  aEl.download = "prismlink-client-settings.json";
                  aEl.click();
                  URL.revokeObjectURL(url);
                  flash(zh ? "已导出 client-settings.json" : "Exported client-settings.json");
                }}
              >
                <Download size={14} aria-hidden="true" />
                <span>{zh ? "导出配置 JSON" : "Export JSON"}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn"
                onClick={() => importInputRef.current?.click()}
              >
                <Upload size={14} aria-hidden="true" />
                <span>{zh ? "导入配置 JSON" : "Import JSON"}</span>
              </Button>
              <Input
                ref={importInputRef}
                type="file"
                accept="application/json,.json"
                hidden
                onChange={async (ev) => {
                  const f = ev.target.files?.[0];
                  ev.target.value = "";
                  if (!f) return;
                  try {
                    const text = await f.text();
                    if (onImportJson) {
                      await onImportJson(text);
                    } else {
                      onChange(JSON.parse(text) as ClientSettings);
                    }
                    flash(zh ? "配置已导入并持久化" : "Settings imported & saved");
                  } catch (err) {
                    flash(err instanceof Error ? err.message : String(err));
                  }
                }}
              />

              <Button
                type="button"
                className={confirmReset ? "pl-btn pl-btn-danger" : "pl-btn"}
                onClick={async () => {
                  if (!confirmReset) {
                    setConfirmReset(true);
                    return;
                  }
                  setConfirmReset(false);
                  if (onResetDefault) {
                    await onResetDefault();
                  }
                  flash(zh ? "已恢复全部客户端默认设置" : "Restored default client settings");
                }}
              >
                <RotateCcw size={14} aria-hidden="true" />
                <span>
                  {confirmReset
                    ? zh
                      ? "确认恢复全部默认？"
                      : "Confirm Reset All?"
                    : zh
                      ? "恢复默认配置"
                      : "Reset to Defaults"}
                </span>
              </Button>
            </div>
          </section>
        </div>
      )}
    </div>
  );
};
