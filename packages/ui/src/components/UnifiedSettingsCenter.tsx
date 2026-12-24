import { Button, Input, Select, Slider, Switch } from "../controls";
import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  Bell,
  Check,
  Clipboard,
  Copy,
  Download,
  Gamepad2,
  Globe,
  Headphones,
  KeyRound,
  Monitor,
  Moon,
  Play,
  Plus,
  RotateCcw,
  Search,
  Settings,
  Shield,
  Sun,
  SunMoon,
  Trash2,
  Upload,
  X,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import { downloadSettings } from "./downloadSettings";
import { useToast } from "./ToastViewport";
import {
  FPS_PRESETS,
  MAX_CUSTOM_FPS,
  MIN_CUSTOM_FPS,
  RESOLUTION_GROUPS,
  clampFps,
  isStandardResolution,
  resolveEffectiveMonitor,
} from "../presets";
import type {
  AdminHealthItem,
  AdminOverviewResponse,
  AdminSettingsPatch,
  AppUpdateCheckResult,
  ChromaPreference,
  ClientSettings,
  ClipboardDirection,
  CodecPreference,
  CursorMode,
  DecoderPreference,
  DisplayWindowMode,
  FileReceiveMode,
  ForcedEncoder,
  FpsMode,
  FrameRateMode,
  HostAdminAdapter,
  HostAppConfig,
  HudDisplayMode,
  HudPosition,
  LocalAudioDevicesDto,
  LocalCameraDto,
  LocalMonitorDto,
  LocaleMode,
  MacosAccessibilityDto,
  MicInputMode,
  MouseMode,
  NoiseSuppressionLevel,
  RenderBackendPreference,
  ResolutionMode,
  ScaleMode,
  ShortcutCaptureScope,
  SwEncoderPreset,
  SwRateControl,
  ThemeMode,
  ToastPosition,
  UnifiedSettingsCategory,
} from "../types";
import { AppUpdateCard } from "./AppUpdateCard";
import { HotkeyRecorder } from "./HotkeyRecorder";
import { ProfileDropdown } from "./ProfileDropdown";

export interface UnifiedSettingsCenterProps {
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  audioDevices: LocalAudioDevicesDto;
  cameras: LocalCameraDto[];
  localMonitors?: LocalMonitorDto[];
  onRefreshLocalMonitors?: () => void;
  macosAccessibility?: MacosAccessibilityDto | null;
  onCheckMacosAccessibility?: () => void;
  onRequestMacosAccessibility?: () => void;
  onResetMacosAccessibility?: () => void;
  initialCategory?: UnifiedSettingsCategory;
  localHostRunning: boolean;
  localHostBusy?: boolean;
  onEnableLocalHost?: () => void;
  hostAutostart?: boolean;
  hostAutostartBusy?: boolean;
  onToggleHostAutostart?: () => void;
  adminAdapter: HostAdminAdapter;
  onNavigateToTrustedDevices?: () => void;
  onAdminPortRebound?: (newPort: number, bootstrapUrl?: string | null) => void;
  onExportClientJson?: () => Promise<string>;
  onImportClientJson?: (raw: string) => Promise<void>;
  onResetClientDefault?: () => Promise<void>;
  appVersion?: string;
  onUpdatesReady?: () => void;
  onCheckAppUpdate?: (includePrerelease: boolean) => Promise<AppUpdateCheckResult>;
  onOpenExternalUrl?: (url: string) => Promise<void> | void;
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
      <div style={{ minInlineSize: 0 }}>
        <div style={{ fontSize: "13px", fontWeight: 530, color: "var(--text-primary)" }}>{label}</div>
        {hint && (
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px", lineHeight: 1.45 }}>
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
  disabled,
}: {
  label: string;
  valueLabel: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (v: number) => void;
  hint?: string;
  disabled?: boolean;
}) {
  return (
    <label style={{ display: "grid", gap: "6px", opacity: disabled ? 0.55 : 1 }}>
      <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: "10px" }}>
        <span style={{ fontSize: "13px", fontWeight: 530 }}>{label}</span>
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
        disabled={disabled}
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

function RoleBadge({ role, zh }: { role: "client" | "host" | "shared"; zh: boolean }) {
  const label =
    role === "client"
      ? zh
        ? "作为主控"
        : "Controller"
      : role === "host"
        ? zh
          ? "作为被控"
          : "This Host"
        : zh
          ? "通用"
          : "Shared";
  return (
    <span className="pl-role-badge" data-role={role}>
      {label}
    </span>
  );
}

function TimingBadge({ timing, zh }: { timing: "instant" | "next_connect" | "apply_button"; zh: boolean }) {
  const label =
    timing === "instant"
      ? zh
        ? "即时生效"
        : "Applies Instantly"
      : timing === "next_connect"
        ? zh
          ? "下次连接生效"
          : "Next Connection"
        : zh
          ? "需点击保存"
          : "Click Save to Apply";
  const style: React.CSSProperties =
    timing === "instant"
      ? { background: "var(--status-lan-soft)", color: "var(--status-lan)" }
      : timing === "next_connect"
        ? { background: "var(--accent-soft)", color: "var(--accent-text)" }
        : { background: "var(--bg-elevated)", color: "var(--text-secondary)", border: "1px solid var(--border-subtle)" };
  return (
    <span
      className="pl-role-badge"
      style={{
        ...style,
        fontWeight: 550,
      }}
    >
      {label}
    </span>
  );
}

function SectionHeader({
  title,
  subtitle,
  role,
  timing,
  zh,
  action,
}: {
  title: string;
  subtitle?: string;
  role?: "client" | "host" | "shared";
  timing?: "instant" | "next_connect" | "apply_button";
  zh: boolean;
  action?: React.ReactNode;
}) {
  return (
    <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
      <div style={{ minInlineSize: 0 }}>
        <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
          <h2 className="pl-section-title">{title}</h2>
          {role && <RoleBadge role={role} zh={zh} />}
          {timing && <TimingBadge timing={timing} zh={zh} />}
        </div>
        {subtitle && (
          <p style={{ margin: "3px 0 0", fontSize: "12px", color: "var(--text-muted)" }}>{subtitle}</p>
        )}
      </div>
      {action}
    </div>
  );
}

function HostStoppedNotice({
  zh,
  busy,
  onEnable,
  description,
}: {
  zh: boolean;
  busy?: boolean;
  onEnable?: () => void;
  description: string;
}) {
  return (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        flexWrap: "wrap",
        gap: "12px",
        padding: "13px 16px",
        borderRadius: "var(--radius-lg)",
        border: "1px dashed var(--border-strong)",
        background: "var(--bg-surface)",
      }}
    >
      <div style={{ display: "grid", gap: "3px", minInlineSize: 0 }}>
        <div style={{ display: "flex", alignItems: "center", gap: "7px", fontSize: "13px", fontWeight: 600 }}>
          <RoleBadge role="host" zh={zh} />
          <span>{zh ? "本机被控服务当前未开启" : "Local Host Service Is Off"}</span>
        </div>
        <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>{description}</div>
      </div>
      {onEnable && (
        <Button type="button" className="pl-btn pl-btn-primary" disabled={busy} onClick={onEnable}>
          <Play size={12} fill="currentColor" aria-hidden="true" />
          <span>{busy ? (zh ? "启动中…" : "Starting…") : zh ? "开启本机被控" : "Enable Local Host"}</span>
        </Button>
      )}
    </div>
  );
}

interface SearchCardMeta {
  id: string;
  category: UnifiedSettingsCategory;
  keywords: string;
  advanced?: boolean;
}

const CARD_INDEX: SearchCardMeta[] = [
  {
    id: "general-appearance",
    category: "general",
    keywords:
      "常规 外观 主题 深色 浅色 跟随系统 语言 中文 english theme dark light locale language 本机名称 host name 自启 autostart 托盘 tray 最小化 hud 悬浮 窗口 mode 本机调试 self",
  },
  {
    id: "general-notifications",
    category: "general",
    keywords:
      "通知 提醒 消息 弹窗 悬浮 右上角 右下角 自动消失 时长 聊天 文件 连接 断开 notification alert toast popup corner top right bottom duration auto dismiss chat file connect disconnect host client",
  },
  {
    id: "general-session",
    category: "general",
    keywords:
      "会话 熄屏 休眠 自动重连 仅观看 告警 质量 退出应用 keep awake reconnect view only warning quit app",
  },
  {
    id: "general-backup",
    category: "general",
    keywords: "备份 导入 导出 恢复默认 json backup export import reset defaults",
  },
  {
    id: "general-updates",
    category: "general",
    keywords: "更新 检查更新 版本 新版本 发布 update version release github homebrew pacman about 关于",
  },
  {
    id: "display-client",
    category: "display",
    keywords:
      "画面 画质 视频 分辨率 帧率 fps 码率 bitrate abr 编码 codec av1 hevc h264 hdr 444 4:4:4 窗口 缩放 光标 vsync 帧节奏 性能统计 profile 方案 preset",
  },
  {
    id: "display-host",
    category: "display",
    keywords:
      "被控 采集 显示器 虚拟显示器 虚拟屏 virtual display 刷新率 强制编码器 硬件低延迟 静帧降频 nvenc vaapi qsv amf videotoolbox",
  },
  {
    id: "display-advanced",
    category: "display",
    advanced: true,
    keywords:
      "高级 解码器 渲染后端 vulkan vaapi software compatibility 解锁码率 wayland kde gnome portal 软编 x264 x265 crf vbv threads preset",
  },
  {
    id: "audio-client",
    category: "audio",
    keywords:
      "音频 扬声器 声道 5.1 7.1 音量 静音 失焦 麦克风 mic 输入模式 按住说话 ptt vad 阈值 threshold aec3 回声消除 降噪 agc hpf 增益 高通",
  },
  {
    id: "audio-host",
    category: "audio",
    keywords: "被控 声卡 音频采集 静音本机 虚拟麦克风 virtual mic pipewire vb-cable coreaudio",
  },
  {
    id: "audio-camera",
    category: "audio",
    keywords: "摄像头 camera 透传 虚拟摄像头 virtual camera webcam",
  },
  {
    id: "input-client",
    category: "input",
    keywords:
      "操控 键鼠 鼠标 相对 绝对 系统快捷键 触控板 触屏 touchscreen 滚轮 交换按键 cmd ctrl alt opt option 手柄 gamepad 震动 rumble 陀螺仪 gyro 死区 deadzone slot1 start mouse ab xy 后台手柄",
  },
  {
    id: "input-hotkeys",
    category: "input",
    keywords: "快捷键 热键 hotkey kde 方案 录制 冲突 toggle hud mouse lock disconnect mute ptt voice fullscreen",
  },
  {
    id: "input-host",
    category: "input",
    keywords: "被控 键鼠权限 手柄权限 允许远程键鼠 允许远程手柄 手柄模拟 xinput ds4 vigem inputtino",
    advanced: false,
  },
  {
    id: "collab-clipboard",
    category: "collab",
    keywords: "协作 剪贴板 clipboard 双向 图片 同步 限速 大小上限",
  },
  {
    id: "collab-files",
    category: "collab",
    keywords: "文件传输 file transfer 接收 保存目录 自动保存 确认 限速 远程文件浏览 file browser 删除根目录",
  },
  {
    id: "network-discovery-relay",
    category: "network",
    keywords: "网络 发现 局域网 mdns tailscale 中继 relay 打洞 密钥 web 精简端 webrtc",
  },
  {
    id: "network-security",
    category: "network",
    keywords:
      "安全 隐私 自动解锁 自动登录 sddm 锁屏 信任设备 无人值守密码 argon2id 连接审批 approval whois 断开锁屏 隐私黑屏 物理键鼠 eviocgrab 远程电源 power 多控 共享 独占 接管 控制权 多视频流 multi-stream shared exclusive handoff promote",
  },
  {
    id: "network-advanced",
    category: "network",
    advanced: true,
    keywords:
      "高级 端口 port tcp udp web admin bind ip tls cert key 码率上限 fec 冗余 link profile mtu 日志级别 log level",
  },
  {
    id: "network-apps-hooks",
    category: "network",
    advanced: true,
    keywords: "高级 应用 托管应用 apps 启动命令 钩子 hooks prep undo 脚本",
  },
];

export const UnifiedSettingsCenter: React.FC<UnifiedSettingsCenterProps> = ({
  settings,
  onChange,
  audioDevices,
  cameras,
  localMonitors = [],
  onRefreshLocalMonitors,
  macosAccessibility = null,
  onCheckMacosAccessibility,
  onRequestMacosAccessibility,
  onResetMacosAccessibility,
  initialCategory = "general",
  localHostRunning,
  localHostBusy = false,
  onEnableLocalHost,
  hostAutostart = false,
  hostAutostartBusy = false,
  onToggleHostAutostart,
  adminAdapter,
  onNavigateToTrustedDevices,
  onAdminPortRebound,
  onExportClientJson,
  onImportClientJson,
  onResetClientDefault,
  appVersion,
  onUpdatesReady,
  onCheckAppUpdate,
  onOpenExternalUrl,
}) => {
  const { locale, localeMode, themeMode, setThemeMode, setLocaleMode } = usePrismUi();
  const toast = useToast();
  const zh = locale === "zh-CN";

  const [category, setCategory] = useState<UnifiedSettingsCategory>(initialCategory);
  const [searchQuery, setSearchQuery] = useState("");
  const [statusMsg, setStatusMsg] = useState<string | null>(null);
  const [errorMsg, setErrorMsg] = useState<string | null>(null);

  useEffect(() => {
    if (!toast.hasProvider || !errorMsg) return;
    toast.pushToast({
      id: "unified-settings-error",
      tone: "error",
      title: zh ? "设置操作失败" : "Settings Error",
      message: errorMsg,
    });
    setErrorMsg(null);
  }, [errorMsg, toast, zh]);

  // Client drafts
  const [resetTarget, setResetTarget] = useState<"client" | "host" | null>(null);
  const [backupBusy, setBackupBusy] = useState(false);

  useEffect(() => { setResetTarget(null); }, [category, searchQuery]);
  useEffect(() => {
    if (!resetTarget) return;
    const timer = window.setTimeout(() => setResetTarget(null), 8000);
    return () => window.clearTimeout(timer);
  }, [resetTarget]);
  const clientImportRef = useRef<HTMLInputElement | null>(null);
  const hostImportRef = useRef<HTMLInputElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const updatesRef = useRef<HTMLElement>(null);
  const requestedTop = useRef<number | null>(null);
  const revealUpdateResult = useCallback(() => {
    const card = updatesRef.current;
    const top = requestedTop.current;
    requestedTop.current = null;
    // A slow response must not pull the user back after they scroll or move focus.
    if (!card || top === null || document.activeElement !== card) return;
    const rect = card.getBoundingClientRect();
    if (Math.abs(rect.top - top) > 1 || rect.bottom <= window.innerHeight) return;
    card.scrollIntoView({ block: rect.height > window.innerHeight ? "start" : "nearest" });
  }, []);

  useEffect(() => {
    if (!onUpdatesReady) return;
    if (category !== "general" || searchQuery) {
      setCategory("general");
      setSearchQuery("");
      return;
    }
    if (!updatesRef.current) return;
    updatesRef.current.focus({ preventScroll: true });
    const card = updatesRef.current;
    card.scrollIntoView({ block: card.offsetHeight > window.innerHeight ? "start" : "center" });
    requestedTop.current = card.getBoundingClientRect().top;
    onUpdatesReady();
  }, [category, searchQuery, onUpdatesReady]);

  const [customW, setCustomW] = useState<string>(String(settings.video.width));
  const [customH, setCustomH] = useState<string>(String(settings.video.height));
  const [customFpsDraft, setCustomFpsDraft] = useState<string>(String(settings.video.fps));
  const [reconnAttemptsDraft, setReconnAttemptsDraft] = useState<string>(
    String(settings.session.reconnect_max_attempts),
  );
  const [reconnIntervalDraft, setReconnIntervalDraft] = useState<string>(
    String(settings.session.reconnect_interval_secs),
  );

  // Host overview & drafts
  const [hostOverview, setHostOverview] = useState<AdminOverviewResponse | null>(null);
  const [hostHealth, setHostHealth] = useState<AdminHealthItem[]>([]);
  const [hostBusy, setHostBusy] = useState(false);

  const [hostNameDraft, setHostNameDraft] = useState("");
  const [bindIpDraft, setBindIpDraft] = useState("0.0.0.0");
  const [tcpPortDraft, setTcpPortDraft] = useState("48989");
  const [udpPortDraft, setUdpPortDraft] = useState("48990");
  const [webPortDraft, setWebPortDraft] = useState("48991");
  const [adminPortDraft, setAdminPortDraft] = useState("48992");
  const [tlsCertDraft, setTlsCertDraft] = useState("");
  const [tlsKeyDraft, setTlsKeyDraft] = useState("");
  const [hostRelayDraft, setHostRelayDraft] = useState("");
  const [hostRelayKeyDraft, setHostRelayKeyDraft] = useState("");
  const [shareRelayConfig, setShareRelayConfig] = useState(true);
  const [unifiedRelayAddrDraft, setUnifiedRelayAddrDraft] = useState(settings.session.relay_server ?? "");
  const [unifiedRelayKeyDraft, setUnifiedRelayKeyDraft] = useState(settings.session.relay_key ?? "");
  const shareRelayTouchedRef = useRef(false);
  const [unattendedPwDraft, setUnattendedPwDraft] = useState("");
  const [hostFileDirDraft, setHostFileDirDraft] = useState("");
  const [hostFileRateDraft, setHostFileRateDraft] = useState("25");
  const [hostBrowserRootDraft, setHostBrowserRootDraft] = useState("");
  const [hostBitrateDraft, setHostBitrateDraft] = useState(80);
  const [fecMinParityDraft, setFecMinParityDraft] = useState("10");
  const [swThreadsDraft, setSwThreadsDraft] = useState("0");
  const [swVbvMsDraft, setSwVbvMsDraft] = useState("40");
  const [swCrfDraft, setSwCrfDraft] = useState("23");
  const [prepCmdDraft, setPrepCmdDraft] = useState("");
  const [undoCmdDraft, setUndoCmdDraft] = useState("");
  const [appsDraft, setAppsDraft] = useState<HostAppConfig[]>([]);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    setCategory(initialCategory);
  }, [initialCategory]);

  useEffect(() => {
    setCustomW(String(settings.video.width));
    setCustomH(String(settings.video.height));
    setCustomFpsDraft(String(settings.video.fps));
    setReconnAttemptsDraft(String(settings.session.reconnect_max_attempts));
    setReconnIntervalDraft(String(settings.session.reconnect_interval_secs));
  }, [
    settings.video.width,
    settings.video.height,
    settings.video.fps,
    settings.session.reconnect_max_attempts,
    settings.session.reconnect_interval_secs,
  ]);

  const flash = useCallback(
    (msg: string) => {
      if (toast.hasProvider) {
        toast.pushToast({
          id: "unified-settings-status",
          tone: "success",
          message: msg,
        });
        return;
      }
      setStatusMsg(msg);
      window.setTimeout(() => setStatusMsg(null), 2600);
    },
    [toast],
  );

  const runBackup = async (action: () => Promise<void>, success: string) => {
    setResetTarget(null);
    setBackupBusy(true);
    try {
      await action();
      setErrorMsg(null);
      flash(success);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  };

  useEffect(() => {
    if (shareRelayConfig) {
      setUnifiedRelayAddrDraft(settings.session.relay_server ?? "");
      setUnifiedRelayKeyDraft(settings.session.relay_key ?? "");
    }
  }, [settings.session.relay_server, settings.session.relay_key, shareRelayConfig]);

  const hydrateHostDrafts = useCallback((ov: AdminOverviewResponse) => {
    setHostNameDraft(ov.settings.host_name);
    setBindIpDraft(ov.settings.bind_ip);
    setTcpPortDraft(String(ov.settings.tcp_port));
    setUdpPortDraft(String(ov.settings.udp_port));
    setWebPortDraft(String(ov.settings.web_port));
    setAdminPortDraft(String(ov.settings.admin_port));
    setTlsCertDraft(ov.settings.web_tls_cert ?? "");
    setTlsKeyDraft(ov.settings.web_tls_key ?? "");
    setHostRelayDraft(ov.settings.relay_server ?? "");
    setHostRelayKeyDraft("");
    if (!shareRelayTouchedRef.current) {
      const clientRelay = (settings.session.relay_server ?? "").trim();
      const hostRelay = (ov.settings.relay_server ?? "").trim();
      const matchesOrEmpty = !hostRelay || !clientRelay || clientRelay === hostRelay;
      setShareRelayConfig(matchesOrEmpty);
      if (matchesOrEmpty && !clientRelay && hostRelay) {
        setUnifiedRelayAddrDraft(hostRelay);
      }
    }
    setHostFileDirDraft(ov.settings.file_save_dir);
    setHostFileRateDraft(String(ov.settings.file_rate_limit_mbps));
    setHostBrowserRootDraft(ov.settings.file_browser_root ?? "");
    setHostBitrateDraft(Math.max(5, Math.min(200, Math.round(ov.settings.max_bitrate_kbps / 1000))));
    setFecMinParityDraft(String(ov.settings.fec_min_parity_percent));
    setSwThreadsDraft(String(ov.settings.sw_threads));
    setSwVbvMsDraft(String(ov.settings.sw_vbv_ms));
    setSwCrfDraft(String(ov.settings.sw_crf));
    setPrepCmdDraft(ov.settings.global_prep_cmd ?? "");
    setUndoCmdDraft(ov.settings.global_undo_cmd ?? "");
    setAppsDraft(ov.settings.apps ?? []);
  }, [settings.session.relay_server]);

  const loadHostOverview = useCallback(async () => {
    if (!localHostRunning) {
      setHostOverview(null);
      setHostHealth([]);
      return;
    }
    try {
      const [ov, hlth] = await Promise.all([
        adminAdapter.getOverview(),
        adminAdapter.getHealth().catch(() => []),
      ]);
      setHostOverview(ov);
      setHostHealth(hlth);
      hydrateHostDrafts(ov);
      setErrorMsg(null);
    } catch {
      // transient daemon startup window
    }
  }, [adminAdapter, hydrateHostDrafts, localHostRunning]);

  useEffect(() => {
    void loadHostOverview();
  }, [loadHostOverview]);

  const patchHost = async (patch: AdminSettingsPatch, okMsg?: string) => {
    if (!localHostRunning) return;
    setHostBusy(true);
    try {
      const next = await adminAdapter.updateSettings(patch);
      setHostOverview(next);
      if (patch.host_name !== undefined) setHostNameDraft(next.settings.host_name);
      if (patch.bind_ip !== undefined) setBindIpDraft(next.settings.bind_ip);
      if (patch.tcp_port !== undefined) setTcpPortDraft(String(next.settings.tcp_port));
      if (patch.udp_port !== undefined) setUdpPortDraft(String(next.settings.udp_port));
      if (patch.web_port !== undefined) setWebPortDraft(String(next.settings.web_port));
      if (patch.admin_port !== undefined) setAdminPortDraft(String(next.settings.admin_port));
      if (patch.web_tls_cert !== undefined) setTlsCertDraft(next.settings.web_tls_cert ?? "");
      if (patch.web_tls_key !== undefined) setTlsKeyDraft(next.settings.web_tls_key ?? "");
      if (patch.relay_server !== undefined) setHostRelayDraft(next.settings.relay_server ?? "");
      if (patch.relay_key !== undefined) setHostRelayKeyDraft("");
      if (patch.file_save_dir !== undefined) setHostFileDirDraft(next.settings.file_save_dir);
      if (patch.file_rate_limit_mbps !== undefined) setHostFileRateDraft(String(next.settings.file_rate_limit_mbps));
      if (patch.file_browser_root !== undefined) setHostBrowserRootDraft(next.settings.file_browser_root ?? "");
      if (patch.max_bitrate_kbps !== undefined) {
        setHostBitrateDraft(Math.max(5, Math.min(200, Math.round(next.settings.max_bitrate_kbps / 1000))));
      }
      if (patch.fec_min_parity_percent !== undefined) {
        setFecMinParityDraft(String(next.settings.fec_min_parity_percent));
      }
      if (patch.sw_threads !== undefined) setSwThreadsDraft(String(next.settings.sw_threads));
      if (patch.sw_vbv_ms !== undefined) setSwVbvMsDraft(String(next.settings.sw_vbv_ms));
      if (patch.sw_crf !== undefined) setSwCrfDraft(String(next.settings.sw_crf));
      if (patch.global_prep_cmd !== undefined) setPrepCmdDraft(next.settings.global_prep_cmd ?? "");
      if (patch.global_undo_cmd !== undefined) setUndoCmdDraft(next.settings.global_undo_cmd ?? "");
      if (patch.apps !== undefined) setAppsDraft(next.settings.apps ?? []);
      setErrorMsg(null);
      if (next.rebound_admin_port && onAdminPortRebound) {
        onAdminPortRebound(next.rebound_admin_port, next.rebound_bootstrap_url);
      }
      if (okMsg) flash(okMsg);
    } catch (err) {
      setErrorMsg(err instanceof Error ? err.message : String(err));
    } finally {
      setHostBusy(false);
    }
  };

  // Client partial updaters
  const patchVideo = (p: Partial<ClientSettings["video"]>) =>
    onChange({ ...settings, video: { ...settings.video, ...p, preset: "custom" } });
  const patchAudio = (p: Partial<ClientSettings["audio"]>) =>
    onChange({ ...settings, audio: { ...settings.audio, ...p } });
  const patchCamera = (p: Partial<ClientSettings["camera"]>) =>
    onChange({ ...settings, camera: { ...settings.camera, ...p } });
  const patchInput = (p: Partial<ClientSettings["input"]>) =>
    onChange({ ...settings, input: { ...settings.input, ...p } });
  const patchClipboard = (p: Partial<ClientSettings["clipboard"]>) =>
    onChange({ ...settings, clipboard: { ...settings.clipboard, ...p } });
  const patchFile = (p: Partial<ClientSettings["file_transfer"]>) =>
    onChange({ ...settings, file_transfer: { ...settings.file_transfer, ...p } });
  const patchSession = (p: Partial<ClientSettings["session"]>) =>
    onChange({ ...settings, session: { ...settings.session, ...p } });
  const patchUi = (p: Partial<ClientSettings["ui"]>) =>
    onChange({ ...settings, ui: { ...settings.ui, ...p } });
  const patchNotifications = (p: Partial<NonNullable<ClientSettings["notifications"]>>) =>
    onChange({
      ...settings,
      notifications: {
        enabled: true,
        notify_chat: true,
        notify_file_transfer: true,
        notify_disconnect: true,
        toast_position: "top_right",
        toast_duration_secs: 5,
        ...(settings.notifications ?? {}),
        ...p,
      },
    });

  // Search filtering across all 6 categories
  const normQuery = searchQuery.trim().toLowerCase();
  const isSearching = normQuery.length > 0;

  const matchedCards = useMemo(() => {
    if (!isSearching) return null;
    const tokens = normQuery.split(/\s+/).filter(Boolean);
    const set = new Set<string>();
    for (const c of CARD_INDEX) {
      const hay = c.keywords.toLowerCase();
      if (tokens.every((tok) => hay.includes(tok))) {
        set.add(c.id);
      }
    }
    return set;
  }, [isSearching, normQuery]);

  const showCard = (id: string, cat: UnifiedSettingsCategory): boolean => {
    if (isSearching) return Boolean(matchedCards?.has(id));
    return category === cat;
  };

  const countByCategory = useMemo(() => {
    if (!matchedCards) return null;
    const counts: Record<UnifiedSettingsCategory, number> = {
      general: 0,
      display: 0,
      audio: 0,
      input: 0,
      collab: 0,
      network: 0,
    };
    for (const c of CARD_INDEX) {
      if (matchedCards.has(c.id)) counts[c.category] += 1;
    }
    return counts;
  }, [matchedCards]);

  const totalMatches = matchedCards ? matchedCards.size : 0;

  const navItems: Array<{
    id: UnifiedSettingsCategory;
    label: string;
    Icon: React.FC<{ size?: number }>;
  }> = [
    { id: "general", label: zh ? "常规与通知" : "General & Alerts", Icon: Settings },
    { id: "display", label: zh ? "画面与编码" : "Display & Video", Icon: Monitor },
    { id: "audio", label: zh ? "音频与摄像头" : "Audio & Camera", Icon: Headphones },
    { id: "input", label: zh ? "操控与快捷键" : "Input & Hotkeys", Icon: Gamepad2 },
    { id: "collab", label: zh ? "协作与传输" : "Clipboard & Files", Icon: Clipboard },
    { id: "network", label: zh ? "网络、安全与进阶" : "Network & Security", Icon: Shield },
  ];

  const v = settings.video;
  const a = settings.audio;
  const cam = settings.camera;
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
  const hs = hostOverview?.settings;
  const maxBitrateMbps = v.unlock_bitrate_limit ? 200 : 150;
  const bitrateMbps = Math.round(v.bitrate_kbps / 1000);
  const currentResVal = `${v.width}x${v.height}`;
  const isCustomRes = !isStandardResolution(v.width, v.height);

  const copySnippet = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      flash(zh ? "已复制到剪贴板" : "Copied to clipboard");
      window.setTimeout(() => setCopiedKey(null), 1800);
    });
  };

  return (
    <div style={{ display: "grid", gap: "16px", maxInlineSize: "1080px", inlineSize: "100%", marginInline: "auto" }}>
      {/* Clean Page Header */}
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
          <h1 style={{ margin: 0, fontSize: "21px", fontWeight: 700, letterSpacing: "-0.025em" }}>
            {zh ? "设置中心" : "Settings"}
          </h1>
          <p style={{ margin: "3px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
            {zh
              ? "统一管理主控观看体验与本机被控参数（各区块已标注即时生效 / 下次连接生效 / 需点击保存）。"
              : "Unified configuration for controller preferences and local host settings (apply timing is shown per section)."}
          </p>
        </div>
        {!toast.hasProvider && statusMsg && (
          <span
            role="status"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: "4px 11px",
              borderRadius: "999px",
              background: "var(--status-lan-soft)",
              color: "var(--status-lan)",
              fontSize: "12px",
              fontWeight: 600,
            }}
          >
            <Check size={13} aria-hidden="true" />
            <span>{statusMsg}</span>
          </span>
        )}
      </header>

      {!toast.hasProvider && errorMsg && (
        <div
          role="alert"
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "10px",
            padding: "10px 14px",
            borderRadius: "var(--radius-md)",
            border: "1px solid var(--status-danger)",
            background: "var(--status-danger-soft)",
            color: "var(--status-danger)",
            fontSize: "12.5px",
          }}
        >
          <span>{errorMsg}</span>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={() => setErrorMsg(null)}
            style={{ color: "var(--status-danger)", padding: "2px 8px", minBlockSize: "24px" }}
          >
            <X size={13} aria-hidden="true" />
          </Button>
        </div>
      )}

      {/* 2-Column Unified Settings Shell: Left Rail + Right Content */}
      <div className="pl-settings-shell">
        <aside className="pl-settings-rail">
          {/* Instant Cross-Group Search */}
          <div className="pl-search-box">
            <Search size={14} className="pl-search-icon" aria-hidden="true" />
            <Input
              ref={searchRef}
              type="search"
              className="pl-input"
              value={searchQuery}
              onChange={(ev) => setSearchQuery(ev.target.value)}
              placeholder={zh ? "搜索设置项…" : "Search settings…"}
              aria-label={zh ? "搜索设置项" : "Search settings"}
            />
            {isSearching && (
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={zh ? "清空搜索" : "Clear search"}
                onClick={() => setSearchQuery("")}
                style={{
                  position: "absolute",
                  insetInlineEnd: "4px",
                  padding: "2px",
                  minInlineSize: "24px",
                  minBlockSize: "24px",
                }}
              >
                <X size={13} aria-hidden="true" />
              </Button>
            )}
          </div>

          <nav aria-label={zh ? "设置分类" : "Settings categories"} className="pl-settings-nav">
            {navItems.map(({ id, label, Icon }) => {
              const active = !isSearching && category === id;
              const matchCount = countByCategory ? countByCategory[id] : null;
              return (
                <Button
                  key={id}
                  type="button"
                  className="pl-settings-nav-btn"
                  aria-current={active ? "true" : undefined}
                  onClick={() => {
                    setSearchQuery("");
                    setCategory(id);
                  }}
                >
                  <span style={{ display: "inline-flex", alignItems: "center", gap: "9px", minInlineSize: 0 }}>
                    <Icon size={15} />
                    <span style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                      {label}
                    </span>
                  </span>
                  {matchCount !== null && matchCount > 0 && (
                    <span
                      className="font-mono"
                      style={{
                        padding: "1px 6px",
                        borderRadius: "999px",
                        fontSize: "10.5px",
                        fontWeight: 600,
                        background: "var(--accent-soft)",
                        color: "var(--accent-text)",
                      }}
                    >
                      {matchCount}
                    </span>
                  )}
                </Button>
              );
            })}
          </nav>
        </aside>

        {/* Right Scrollable Settings Content */}
        <div className="pl-settings-content">
          {isSearching && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "10px",
                fontSize: "12.5px",
                color: "var(--text-secondary)",
                paddingInline: "2px",
              }}
            >
              <span>
                {totalMatches > 0
                  ? zh
                    ? `找到 ${totalMatches} 个匹配设置区块（已自动展开相关高级项）`
                    : `Found ${totalMatches} matching settings sections`
                  : zh
                    ? `没有找到与 “${searchQuery.trim()}” 相关的设置项`
                    : `No settings match “${searchQuery.trim()}”`}
              </span>
              <Button type="button" className="pl-btn pl-btn-ghost" onClick={() => setSearchQuery("")}>
                {zh ? "清除搜索" : "Clear"}
              </Button>
            </div>
          )}

          {/* ================================================================ */}
          {/* GROUP 1: GENERAL & NOTIFICATIONS                                 */}
          {/* ================================================================ */}
          {showCard("general-appearance", "general") && (
            <section className="pl-section">
              <SectionHeader
                title={zh ? "外观、语言与桌面行为" : "Appearance, Language & Desktop"}
                role="shared"
                timing="instant"
                zh={zh}
              />

              <div style={{ display: "grid", gap: "12px" }}>
                <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
                  <span style={{ fontSize: "13px", fontWeight: 530 }}>{zh ? "界面主题" : "Theme"}</span>
                  <div className="pl-segmented" role="radiogroup" aria-label={zh ? "界面主题" : "Theme"}>
                    {(
                      [
                        ["system", zh ? "跟随系统" : "System", SunMoon],
                        ["dark", zh ? "深色" : "Dark", Moon],
                        ["light", zh ? "浅色" : "Light", Sun],
                      ] as const
                    ).map(([m, lbl, Icon]) => (
                      <Button
                        key={m}
                        type="button"
                        role="radio"
                        className="pl-segmented-btn"
                        aria-checked={themeMode === m}
                        aria-pressed={themeMode === m}
                        onClick={() => {
                          setThemeMode(m as ThemeMode);
                          patchUi({ theme: m });
                        }}
                      >
                        <Icon size={13} aria-hidden="true" />
                        <span>{lbl}</span>
                      </Button>
                    ))}
                  </div>
                </div>

                <div
                  className="pl-row-divider"
                  style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "10px" }}
                >
                  <div>
                    <div style={{ fontSize: "13px", fontWeight: 530 }}>{zh ? "界面与通知语言" : "Interface & Notification Language"}</div>
                    <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                      {zh ? "统一同步主控界面与本机被控系统通知语言" : "Synced across both controller UI and local Host notifications"}
                    </div>
                  </div>
                  <div className="pl-segmented" role="radiogroup" aria-label={zh ? "界面语言" : "Language"}>
                    {(
                      [
                        ["system", zh ? "跟随系统" : "System"],
                        ["zh-CN", "简体中文"],
                        ["en", "English"],
                      ] as const
                    ).map(([modeVal, lbl]) => (
                      <Button
                        key={modeVal}
                        type="button"
                        role="radio"
                        className="pl-segmented-btn"
                        aria-checked={localeMode === modeVal}
                        aria-pressed={localeMode === modeVal}
                        onClick={() => {
                          setLocaleMode(modeVal as LocaleMode);
                          patchUi({ locale: modeVal });
                          if (localHostRunning && hostOverview) {
                            void patchHost({ ui_language: modeVal });
                          }
                        }}
                      >
                        <Globe size={12} aria-hidden="true" />
                        <span>{lbl}</span>
                      </Button>
                    ))}
                  </div>
                </div>

                {localHostRunning && hs && (
                  <div
                    className="pl-row-divider"
                    style={{ display: "flex", flexWrap: "wrap", alignItems: "flex-end", gap: "10px" }}
                  >
                    <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
                        {zh ? "本机显示名称（对端设备可见）" : "This Device Display Name"}
                      </span>
                      <Input
                        type="text"
                        className="pl-input"
                        value={hostNameDraft}
                        onChange={(ev) => setHostNameDraft(ev.target.value)}
                      />
                    </label>
                    <Button
                      type="button"
                      className="pl-btn"
                      disabled={hostBusy || !hostNameDraft.trim() || hostNameDraft.trim() === hs.host_name}
                      onClick={() =>
                        void patchHost(
                          { host_name: hostNameDraft.trim() },
                          zh ? "已更新本机名称" : "Updated device name",
                        )
                      }
                    >
                      {zh ? "保存名称" : "Save Name"}
                    </Button>
                  </div>
                )}

                <div className="pl-row-divider" style={{ display: "grid", gap: "4px" }}>
                  {onToggleHostAutostart && (
                    <SwitchRow
                      label={zh ? "开机自动启动本机被控服务" : "Start Local Host Service on Login"}
                      hint={zh ? "登录系统后后台静默就绪，方便随时从其他设备连接本机" : "Runs the background host service automatically on sign-in"}
                      checked={hostAutostart}
                      disabled={hostAutostartBusy}
                      onChange={() => onToggleHostAutostart()}
                    />
                  )}
                  <SwitchRow
                    label={zh ? "关闭窗口时最小化到托盘" : "Minimize to tray on close"}
                    hint={zh ? "开启被控、协同或正在串流时，保留托盘入口。" : "Keeps the tray available while remote access, collaboration or streaming is active."}
                    checked={ui.minimize_to_tray_on_close ?? true}
                    onChange={(val) => patchUi({ minimize_to_tray_on_close: val })}
                  />
                  <SwitchRow
                    label={zh ? "在远程设备列表中显示本机（单机调试）" : "Show This Machine in Remote Devices (Debug)"}
                    hint={zh ? "默认隐藏本机防止回环误连；仅在单机自测时开启" : "Hidden by default to prevent loopback connections"}
                    checked={ui.show_self_in_host_list ?? false}
                    onChange={(val) => patchUi({ show_self_in_host_list: val })}
                  />
                </div>

                <div className="pl-row-divider pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "串流内悬浮球 / HUD 样式" : "In-Stream HUD Style"}</span>
                    <Select
                      className="pl-select"
                      value={ui.hud_default_mode}
                      onChange={(ev) => patchUi({ hud_default_mode: ev.target.value as HudDisplayMode })}
                    >
                      <option value="hidden">{zh ? "默认隐藏" : "Hidden"}</option>
                      <option value="status_dot">{zh ? "极简状态点" : "Minimal Status Dot"}</option>
                      <option value="micro_pill">{zh ? "轻量胶囊（推荐）" : "Micro Pill (Recommended)"}</option>
                      <option value="detailed_bar">{zh ? "详细遥测条" : "Detailed Telemetry Bar"}</option>
                    </Select>
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "HUD 停靠位置" : "HUD Anchor"}</span>
                    <Select
                      className="pl-select"
                      value={ui.hud_position}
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

                <div className="pl-grid-2">
                  <RangeSlider
                    label={zh ? "HUD 不透明度" : "HUD Opacity"}
                    valueLabel={`${ui.hud_opacity_percent}%`}
                    value={ui.hud_opacity_percent}
                    min={30}
                    max={100}
                    onChange={(op) => patchUi({ hud_opacity_percent: op })}
                  />
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "启动器窗口模式" : "Window Mode"}</span>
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
                </div>
              </div>
            </section>
          )}

          {showCard("general-notifications", "general") && (
            <section className="pl-section">
              <SectionHeader
                title={zh ? "通知提醒" : "Notifications"}
                subtitle={zh ? "统一管理作为主控观看时与作为被控端时的系统通知及串流悬浮提示" : "Manage alerts for both outgoing controller sessions and incoming host events"}
                role="shared"
                timing="instant"
                zh={zh}
              />

              <div style={{ display: "grid", gap: "6px" }}>
                <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>
                  <Bell size={13} aria-hidden="true" />
                  <span>{zh ? "作为主控时（串流内悬浮提示 + 系统通知）" : "As Controller (In-Stream Toast & OS Alerts)"}</span>
                </div>
                <SwitchRow
                  label={zh ? "启用主控通知" : "Enable Controller Notifications"}
                  checked={notif.enabled}
                  onChange={(val) => patchNotifications({ enabled: val })}
                />
                {notif.enabled && (
                  <div style={{ display: "grid", paddingInlineStart: "14px", borderInlineStart: "2px solid var(--border-subtle)" }}>
                    <SwitchRow
                      label={zh ? "收到对端聊天消息时提醒" : "Incoming Chat Messages"}
                      hint={zh ? "聊天面板未展开时自动弹出通知" : "Shown when chat drawer is closed"}
                      checked={notif.notify_chat}
                      onChange={(val) => patchNotifications({ notify_chat: val })}
                    />
                    <SwitchRow
                      label={zh ? "文件传输完成时提醒" : "File Transfer Completed"}
                      checked={notif.notify_file_transfer}
                      onChange={(val) => patchNotifications({ notify_file_transfer: val })}
                    />
                    <SwitchRow
                      label={zh ? "串流意外断开时提醒" : "Unexpected Disconnect"}
                      checked={notif.notify_disconnect}
                      onChange={(val) => patchNotifications({ notify_disconnect: val })}
                    />
                  </div>
                )}
                <div
                  className="pl-grid-2 pl-row-divider"
                  style={{ paddingTop: "8px", marginTop: "4px", alignItems: "end" }}
                >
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
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", marginTop: "2px" }}>
                  <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {zh
                      ? "鼠标悬停或展开排查步骤时自动暂停倒计时，绝不挤压主画面区域。"
                      : "Countdown pauses automatically on hover or when troubleshooting details are expanded."}
                  </span>
                  <Button
                    type="button"
                    className="pl-btn"
                    style={{ padding: "3px 10px", minBlockSize: "28px", fontSize: "12px", flexShrink: 0 }}
                    onClick={() =>
                      toast.pushToast({
                        id: "toast-preview-sample",
                        tone: "info",
                        title: zh ? "悬浮通知预览" : "Floating Toast Preview",
                        message: zh
                          ? notif.toast_duration_secs === 0
                            ? "当前为手动关闭模式，点击右上角 × 关闭。"
                            : `此通知将在 ${notif.toast_duration_secs ?? 5} 秒后自动消失（悬停暂停）。`
                          : notif.toast_duration_secs === 0
                            ? "Sticky mode active — close manually with ×."
                            : `Auto-dismisses in ${notif.toast_duration_secs ?? 5}s (hover to pause).`,
                      })
                    }
                  >
                    {zh ? "预览弹窗" : "Preview Toast"}
                  </Button>
                </div>
              </div>

              {localHostRunning && hs ? (
                <div className="pl-row-divider" style={{ display: "grid", gap: "6px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>
                    <Bell size={13} aria-hidden="true" />
                    <span>{zh ? "作为被控时（本机桌面系统通知）" : "As Host (Native OS Desktop Alerts)"}</span>
                  </div>
                  <SwitchRow
                    label={zh ? "启用被控端系统通知" : "Enable Host Desktop Notifications"}
                    checked={hs.notifications_enabled ?? true}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ notifications_enabled: val })}
                  />
                  {(hs.notifications_enabled ?? true) && (
                    <div style={{ display: "grid", paddingInlineStart: "14px", borderInlineStart: "2px solid var(--border-subtle)" }}>
                      <SwitchRow
                        label={zh ? "有远程设备连入本机时提醒" : "Device Connected"}
                        checked={hs.notify_on_connect ?? true}
                        disabled={hostBusy}
                        onChange={(val) => void patchHost({ notify_on_connect: val })}
                      />
                      <SwitchRow
                        label={zh ? "远程设备断开连接时提醒" : "Device Disconnected"}
                        checked={hs.notify_on_disconnect ?? true}
                        disabled={hostBusy}
                        onChange={(val) => void patchHost({ notify_on_disconnect: val })}
                      />
                      <SwitchRow
                        label={zh ? "收到主控端聊天消息时提醒" : "Incoming Client Chat"}
                        checked={hs.notify_on_chat ?? true}
                        disabled={hostBusy}
                        onChange={(val) => void patchHost({ notify_on_chat: val })}
                      />
                      <SwitchRow
                        label={zh ? "收到远程传来的文件时提醒" : "File Received"}
                        checked={hs.notify_on_file_transfer ?? true}
                        disabled={hostBusy}
                        onChange={(val) => void patchHost({ notify_on_file_transfer: val })}
                      />
                    </div>
                  )}
                </div>
              ) : (
                <div className="pl-row-divider" style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                  {zh ? "开启本机被控服务后，可在此细调被控端设备连入/断开/文件接收桌面通知。" : "Enable Local Host to configure incoming connection & file desktop notifications."}
                </div>
              )}
            </section>
          )}

          {showCard("general-session", "general") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "会话行为与告警" : "Session Behavior & Warnings"} role="client" timing="next_connect" zh={zh} />
              <div style={{ display: "grid" }}>
                <SwitchRow
                  label={zh ? "串流期间阻止本机熄屏与休眠" : "Keep Display Awake While Streaming"}
                  checked={sess.keep_awake}
                  onChange={(val) => patchSession({ keep_awake: val })}
                />
                <SwitchRow
                  label={zh ? "断线自动重连" : "Auto-Reconnect on Drop"}
                  checked={sess.auto_reconnect}
                  onChange={(val) => patchSession({ auto_reconnect: val })}
                />
                {sess.auto_reconnect && (
                  <div className="pl-grid-2" style={{ padding: "6px 0 10px" }}>
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "最大重试次数" : "Max Attempts"}</span>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        min={1}
                        max={20}
                        value={reconnAttemptsDraft}
                        onChange={(ev) => {
                          setReconnAttemptsDraft(ev.target.value);
                          const n = Number(ev.target.value);
                          if (Number.isFinite(n) && n >= 1 && n <= 20) {
                            patchSession({ reconnect_max_attempts: Math.round(n) });
                          }
                        }}
                      />
                    </label>
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "重试间隔（秒）" : "Retry Interval (s)"}</span>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        min={1}
                        max={30}
                        value={reconnIntervalDraft}
                        onChange={(ev) => {
                          setReconnIntervalDraft(ev.target.value);
                          const n = Number(ev.target.value);
                          if (Number.isFinite(n) && n >= 1 && n <= 30) {
                            patchSession({ reconnect_interval_secs: Math.round(n) });
                          }
                        }}
                      />
                    </label>
                  </div>
                )}
                <SwitchRow
                  label={zh ? "默认仅观看模式" : "Default View-Only Mode"}
                  hint={zh ? "默认屏蔽向远端发送键鼠与手柄输入（可在单台主机配置中覆盖）" : "Blocks input by default (overridable per host)"}
                  checked={sess.view_only}
                  onChange={(val) => patchSession({ view_only: val })}
                />
                <SwitchRow
                  label={zh ? "结束串流后通知远端退出当前应用" : "Quit Launched App on Disconnect"}
                  checked={sess.quit_app_on_disconnect}
                  onChange={(val) => patchSession({ quit_app_on_disconnect: val })}
                />
                <SwitchRow
                  label={zh ? "显示连接质量与配置告警" : "Show Link Quality & Config Warnings"}
                  checked={ui.show_connection_warnings && ui.show_config_warnings}
                  onChange={(val) => patchUi({ show_connection_warnings: val, show_config_warnings: val })}
                />
              </div>
            </section>
          )}

          {showCard("general-backup", "general") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "配置备份与重置" : "Backup & Reset"} role="shared" zh={zh} />
              <fieldset
                disabled={backupBusy}
                aria-busy={backupBusy}
                style={{ display: "flex", flexWrap: "wrap", gap: "8px", border: 0, padding: 0, margin: 0, minInlineSize: 0 }}
              >
                <Button
                  type="button"
                  className="pl-btn"
                  onClick={() => void runBackup(async () => {
                    const raw = onExportClientJson ? await onExportClientJson() : JSON.stringify(settings, null, 2);
                    downloadSettings(raw, "client");
                  }, zh ? "已导出主控配置 JSON" : "Exported controller settings")}
                >
                  <Download size={13} aria-hidden="true" />
                  <span>{zh ? "导出主控配置" : "Export Controller"}</span>
                </Button>
                <Button type="button" className="pl-btn" onClick={() => clientImportRef.current?.click()}>
                  <Upload size={13} aria-hidden="true" />
                  <span>{zh ? "导入主控配置" : "Import Controller"}</span>
                </Button>
                <Input
                  ref={clientImportRef}
                  type="file"
                  accept="application/json,.json"
                  hidden
                  onChange={(ev) => {
                    const f = ev.target.files?.[0];
                    ev.target.value = "";
                    if (!f) return;
                    void runBackup(async () => {
                      const txt = await f.text();
                      if (onImportClientJson) await onImportClientJson(txt);
                      else onChange(JSON.parse(txt) as ClientSettings);
                    }, zh ? "主控配置已导入" : "Controller settings imported");
                  }}
                />
                {onResetClientDefault && (
                  <Button
                    type="button"
                    className={resetTarget === "client" ? "pl-btn pl-btn-danger" : "pl-btn"}
                    onClick={() => {
                      if (resetTarget !== "client") return setResetTarget("client");
                      void runBackup(onResetClientDefault, zh ? "已恢复主控默认配置" : "Controller settings reset");
                    }}
                  >
                    <RotateCcw size={13} aria-hidden="true" />
                    <span>{resetTarget === "client" ? (zh ? "再次点击确认重置" : "Confirm Reset") : zh ? "重置主控" : "Reset Controller"}</span>
                  </Button>
                )}
                {localHostRunning && adminAdapter.exportConfig && (
                  <Button
                    type="button"
                    className="pl-btn"
                    onClick={() => void runBackup(async () => {
                      downloadSettings(await adminAdapter.exportConfig!(), "host");
                    }, zh ? "已导出被控配置 JSON" : "Exported host settings")}
                  >
                    <Download size={13} aria-hidden="true" />
                    <span>{zh ? "导出被控配置" : "Export Host"}</span>
                  </Button>
                )}
                {localHostRunning && adminAdapter.importConfig && (
                  <>
                    <Button type="button" className="pl-btn" onClick={() => hostImportRef.current?.click()}>
                      <Upload size={13} aria-hidden="true" />
                      <span>{zh ? "导入被控配置" : "Import Host"}</span>
                    </Button>
                    <Input
                      ref={hostImportRef}
                      type="file"
                      accept="application/json,.json"
                      hidden
                      onChange={(ev) => {
                        const f = ev.target.files?.[0];
                        ev.target.value = "";
                        if (!f) return;
                        void runBackup(async () => {
                          const ov = await adminAdapter.importConfig!(await f.text());
                          setHostOverview(ov);
                          hydrateHostDrafts(ov);
                        }, zh ? "被控配置已导入" : "Host settings imported");
                      }}
                    />
                  </>
                )}
                {localHostRunning && adminAdapter.resetConfig && (
                  <Button
                    type="button"
                    className={resetTarget === "host" ? "pl-btn pl-btn-danger" : "pl-btn"}
                    onClick={() => {
                      if (resetTarget !== "host") return setResetTarget("host");
                      void runBackup(async () => {
                        const ov = await adminAdapter.resetConfig!();
                        setHostOverview(ov);
                        hydrateHostDrafts(ov);
                      }, zh ? "已恢复被控默认配置" : "Host settings reset");
                    }}
                  >
                    <RotateCcw size={13} aria-hidden="true" />
                    <span>{resetTarget === "host" ? (zh ? "确认重置被控" : "Confirm Host Reset") : zh ? "重置被控" : "Reset Host"}</span>
                  </Button>
                )}
              </fieldset>
            </section>
          )}

          {showCard("general-updates", "general") && (onCheckAppUpdate || adminAdapter.checkAppUpdate) && (
            <section className="pl-section" id="prismlink-updates-card" tabIndex={-1} ref={updatesRef}>
              <AppUpdateCard
                onResultReady={revealUpdateResult}
                currentVersion={appVersion}
                onCheckUpdate={
                  onCheckAppUpdate ??
                  ((includePre) => adminAdapter.checkAppUpdate!(includePre))
                }
                onOpenExternalUrl={onOpenExternalUrl}
                onNotify={(msg, sev) => {
                  if (sev === "error" && toast.hasProvider) {
                    toast.pushToast({
                      id: "app-update-error",
                      tone: "error",
                      title: zh ? "软件更新" : "Software Update",
                      message: msg,
                    });
                  } else if (sev === "error") {
                    setErrorMsg(msg);
                  } else {
                    flash(msg);
                  }
                }}
              />
            </section>
          )}

          {/* ================================================================ */}
          {/* GROUP 2: DISPLAY & VIDEO                                         */}
          {/* ================================================================ */}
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
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
                    {zh ? "帧率输出模式" : "Frame Rate Mode"}
                  </span>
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
                    onChange={(ev) =>
                      patchVideo({ target_display: ev.target.value ? ev.target.value : null })
                    }
                  >
                    <option value="">
                      {zh ? "跟随启动器当前屏幕（自动）" : "Follow Launcher Monitor (Auto)"}
                    </option>
                    <option value="primary">
                      {zh ? "系统主显示器" : "System Primary Display"}
                    </option>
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

          {showCard("display-host", "display") && (
            localHostRunning && hostOverview && hs ? (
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
                      disabled={hostBusy}
                      onChange={(ev) =>
                        void patchHost(
                          { selected_display_id: Number(ev.target.value) },
                          zh ? "已切换采集显示器" : "Capture display updated",
                        )
                      }
                    >
                      <option value={0}>{zh ? "主显示器（自动）" : "Primary Display (Auto)"}</option>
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
                      disabled={hostBusy}
                      onChange={(ev) =>
                        void patchHost({ forced_encoder: ev.target.value as ForcedEncoder })
                      }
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
                    disabled={hostBusy || !hostOverview.virtual_display_supported}
                    onChange={(val) =>
                      void patchHost(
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
                          disabled={hostBusy}
                          onChange={(ev) => {
                            const [w, h] = ev.target.value.split("x").map(Number);
                            void patchHost({ virtual_display_width: w, virtual_display_height: h });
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
                          disabled={hostBusy}
                          onChange={(ev) =>
                            void patchHost({ virtual_display_refresh_hz: Number(ev.target.value) })
                          }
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
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ hw_low_latency: val })}
                  />
                  <SwitchRow
                    label={zh ? "静帧自动降频节能" : "Static-Frame Downclocking"}
                    hint={zh ? "画面静止时降低编码功耗，光标或窗口变化时瞬时唤醒" : "Reduces idle encode load and wakes instantly on screen change"}
                    checked={hs.static_frame_downclock}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ static_frame_downclock: val })}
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
            )
          )}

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

                {localHostRunning && hs && (
                  <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
                    <div className="pl-grid-2">
                      {hostOverview?.platform_os === "linux" && (
                        <label style={{ display: "grid", gap: "5px" }}>
                          <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "Linux Wayland 捕获路由" : "Wayland Backend"}</span>
                          <Select
                            className="pl-select"
                            value={hs.wayland_backend}
                            disabled={hostBusy}
                            onChange={(ev) => void patchHost({ wayland_backend: ev.target.value })}
                          >
                            <option value="auto">{zh ? "自动（KDE → GNOME → Portal）" : "Auto (KDE → GNOME → Portal)"}</option>
                            <option value="kde">KDE Plasma 6</option>
                            <option value="gnome">GNOME Mutter</option>
                            <option value="portal">XDG Portal</option>
                          </Select>
                        </label>
                      )}
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "软编预设 (SW Preset)" : "SW Encoder Preset"}</span>
                        <Select
                          className="pl-select"
                          value={hs.sw_preset}
                          disabled={hostBusy}
                          onChange={(ev) => void patchHost({ sw_preset: ev.target.value as SwEncoderPreset })}
                        >
                          <option value="ultrafast">Ultrafast</option>
                          <option value="superfast">Superfast</option>
                          <option value="veryfast">Veryfast</option>
                        </Select>
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "软编码率控制" : "SW Rate Control"}</span>
                        <Select
                          className="pl-select"
                          value={hs.sw_rate_control}
                          disabled={hostBusy}
                          onChange={(ev) => void patchHost({ sw_rate_control: ev.target.value as SwRateControl })}
                        >
                          <option value="cbr">CBR</option>
                          <option value="vbr">VBR</option>
                          <option value="crf">CRF</option>
                        </Select>
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "软编线程数（0=自动）" : "SW Threads (0=Auto)"}</span>
                        <Input
                          type="number"
                          className="pl-input font-mono"
                          min={0}
                          max={64}
                          value={swThreadsDraft}
                          onChange={(ev) => setSwThreadsDraft(ev.target.value)}
                          onBlur={() => void patchHost({ sw_threads: Math.max(0, Number(swThreadsDraft) || 0) })}
                        />
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>CRF (14–36)</span>
                        <Input
                          type="number"
                          className="pl-input font-mono"
                          min={14}
                          max={36}
                          value={swCrfDraft}
                          onChange={(ev) => setSwCrfDraft(ev.target.value)}
                          onBlur={() => void patchHost({ sw_crf: Math.max(14, Math.min(36, Number(swCrfDraft) || 23)) })}
                        />
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>VBV Buffer (ms)</span>
                        <Input
                          type="number"
                          className="pl-input font-mono"
                          min={16}
                          max={200}
                          value={swVbvMsDraft}
                          onChange={(ev) => setSwVbvMsDraft(ev.target.value)}
                          onBlur={() => void patchHost({ sw_vbv_ms: Math.max(16, Math.min(200, Number(swVbvMsDraft) || 40)) })}
                        />
                      </label>
                    </div>
                  </div>
                )}
              </div>
            </details>
          )}

          {/* ================================================================ */}
          {/* GROUP 3: AUDIO & CAMERA                                          */}
          {/* ================================================================ */}
          {showCard("audio-client", "audio") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "扬声器与麦克风语音" : "Speakers & Full-Duplex Mic"} role="client" timing="next_connect" zh={zh} />

              <div className="pl-grid-2">
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "播放输出设备" : "Output Device"}</span>
                  <Select
                    className="pl-select"
                    value={a.output_device ?? ""}
                    onChange={(ev) => patchAudio({ output_device: ev.target.value || null })}
                  >
                    <option value="">{zh ? "跟随系统默认输出" : "System Default"}</option>
                    {audioDevices.outputs.map((devName) => (
                      <option key={devName} value={devName}>
                        {devName}
                      </option>
                    ))}
                  </Select>
                </label>

                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "声道布局" : "Channel Layout"}</span>
                  <Select
                    className="pl-select"
                    value={a.channel_layout}
                    onChange={(ev) => patchAudio({ channel_layout: ev.target.value })}
                  >
                    <option value="2.0">{zh ? "2.0 立体声" : "2.0 Stereo"}</option>
                    <option value="5.1">5.1 Surround</option>
                    <option value="7.1">7.1 Surround</option>
                  </Select>
                </label>
              </div>

              <RangeSlider
                label={zh ? "远端声音音量" : "Output Volume"}
                valueLabel={`${a.output_volume_percent}%`}
                value={a.output_volume_percent}
                min={0}
                max={200}
                onChange={(val) => patchAudio({ output_volume_percent: val })}
              />

              <SwitchRow
                label={zh ? "串流时静音远端主机扬声器" : "Mute Remote Host Speakers"}
                checked={a.mute_host_speakers}
                onChange={(val) => patchAudio({ mute_host_speakers: val })}
              />
              <SwitchRow
                label={zh ? "窗口失去焦点时静音远端声音" : "Mute Audio When Unfocused"}
                checked={a.mute_when_unfocused}
                onChange={(val) => patchAudio({ mute_when_unfocused: val })}
              />

              <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "麦克风输入设备" : "Microphone Device"}</span>
                    <Select
                      className="pl-select"
                      value={a.input_device ?? ""}
                      onChange={(ev) => patchAudio({ input_device: ev.target.value || null })}
                    >
                      <option value="">{zh ? "跟随系统默认麦克风" : "System Default"}</option>
                      {audioDevices.inputs.map((devName) => (
                        <option key={devName} value={devName}>
                          {devName}
                        </option>
                      ))}
                    </Select>
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "麦克风触发模式" : "Mic Input Mode"}</span>
                    <Select
                      className="pl-select"
                      value={a.input_mode}
                      onChange={(ev) => patchAudio({ input_mode: ev.target.value as MicInputMode })}
                    >
                      <option value="push_to_talk">{zh ? "按住说话 (PTT)" : "Push-to-Talk"}</option>
                      <option value="vad">{zh ? "人声自动激活 (VAD)" : "Voice Activity (VAD)"}</option>
                      <option value="open">{zh ? "持续收音" : "Open Mic"}</option>
                      <option value="muted">{zh ? "默认静音" : "Muted"}</option>
                    </Select>
                  </label>
                </div>

                {a.input_mode === "vad" && (
                  <RangeSlider
                    label={zh ? "人声激活阈值 (VAD Threshold)" : "Voice Activation Threshold (VAD)"}
                    valueLabel={`${Math.round(a.vad_threshold_db ?? -35)} dB`}
                    value={Math.max(-60, Math.min(-10, Math.round(a.vad_threshold_db ?? -35)))}
                    min={-60}
                    max={-10}
                    step={1}
                    hint={zh ? "数值越低越容易触发收音（如 -45 dB），越高越抗键盘与风扇底噪（如 -25 dB）" : "Lower values trigger more easily (-45 dB); higher values suppress keyboard and fan noise (-25 dB)"}
                    onChange={(val) => patchAudio({ vad_threshold_db: val })}
                  />
                )}

                <div className="pl-grid-2">
                  <RangeSlider
                    label={zh ? "麦克风增益" : "Mic Input Gain"}
                    valueLabel={`${a.input_gain_percent}%`}
                    value={a.input_gain_percent}
                    min={0}
                    max={200}
                    onChange={(val) => patchAudio({ input_gain_percent: val })}
                  />
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "降噪等级" : "Noise Suppression"}</span>
                    <Select
                      className="pl-select"
                      value={a.noise_suppression}
                      onChange={(ev) => patchAudio({ noise_suppression: ev.target.value as NoiseSuppressionLevel })}
                    >
                      <option value="off">{zh ? "关闭" : "Off"}</option>
                      <option value="low">{zh ? "轻度" : "Low"}</option>
                      <option value="medium">{zh ? "标准（推荐）" : "Medium"}</option>
                      <option value="high">{zh ? "强力降噪" : "High"}</option>
                    </Select>
                  </label>
                </div>

                <div>
                  <SwitchRow
                    label={zh ? "WebRTC AEC3 回声消除" : "WebRTC AEC3 Echo Cancellation"}
                    hint={zh ? "以下行系统音频作参考，避免公放或漏音回传到远端" : "Cancels host playback echo before uplink"}
                    checked={a.aec3_enabled}
                    onChange={(val) => patchAudio({ aec3_enabled: val })}
                  />
                  <SwitchRow
                    label={zh ? "自动增益控制 (AGC)" : "Automatic Gain Control (AGC)"}
                    hint={zh ? "自动均衡人声强弱，避免离麦远时声音过小" : "Automatically levels speech loudness"}
                    checked={a.agc_enabled}
                    onChange={(val) => patchAudio({ agc_enabled: val })}
                  />
                  <SwitchRow
                    label={zh ? "高通滤波 (HPF)" : "High-Pass Filter (HPF)"}
                    hint={zh ? "滤除机箱风扇、空调与喷麦低频底噪" : "Filters low-frequency fan, AC, and plosive rumble"}
                    checked={a.hpf_enabled}
                    onChange={(val) => patchAudio({ hpf_enabled: val })}
                  />
                </div>
              </div>
            </section>
          )}

          {showCard("audio-host", "audio") && (
            localHostRunning && hostOverview && hs ? (
              <section className="pl-section">
                <SectionHeader title={zh ? "本机音频采集与虚拟麦克风" : "Host Audio Capture & Virtual Mic"} role="host" zh={zh} />
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "系统音频捕获源" : "System Audio Capture Source"}</span>
                  <Select
                    className="pl-select"
                    value={hs.preferred_audio_device ?? ""}
                    disabled={hostBusy}
                    onChange={(ev) => void patchHost({ preferred_audio_device: ev.target.value || null })}
                  >
                    <option value="">{zh ? "跟随系统默认输出环回" : "System Default Loopback"}</option>
                    {hostOverview.audio_outputs.map((dev) => (
                      <option key={dev} value={dev}>
                        {dev}
                      </option>
                    ))}
                  </Select>
                </label>
                <div>
                  <SwitchRow
                    label={zh ? "有设备连入时自动静音本机扬声器" : "Mute Local Speakers While Controlled"}
                    checked={hs.mute_host_on_connect}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ mute_host_on_connect: val })}
                  />
                  <SwitchRow
                    label={zh ? "启用全双工虚拟麦克风（接收主控语音）" : "Enable Full-Duplex Virtual Microphone"}
                    hint={zh ? "Linux 通过 PipeWire 原生创建虚拟输入设备；Windows/macOS 复用虚拟声卡驱动" : "Creates PipeWire virtual source on Linux or uses virtual audio device on Win/macOS"}
                    checked={hs.virtual_mic_enabled}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ virtual_mic_enabled: val })}
                  />
                </div>
              </section>
            ) : (
              <HostStoppedNotice
                zh={zh}
                busy={localHostBusy}
                onEnable={onEnableLocalHost}
                description={zh ? "开启后可配置被控端采集声卡与虚拟麦克风。" : "Enable to configure Host audio capture and virtual microphone."}
              />
            )
          )}

          {showCard("audio-camera", "audio") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "摄像头透传与虚拟摄像头" : "Camera Uplink & Virtual Camera"} role="shared" zh={zh} />
              <SwitchRow
                label={zh ? "作为主控时向远端共享本机摄像头" : "Share Local Camera to Remote Host"}
                checked={cam.enabled}
                onChange={(val) => patchCamera({ enabled: val })}
              />
              {cam.enabled && (
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "选择摄像头" : "Camera Device"}</span>
                    <Select
                      className="pl-select"
                      value={cam.device}
                      onChange={(ev) => patchCamera({ device: ev.target.value })}
                    >
                      <option value="auto">{zh ? "自动检测" : "Auto Detect"}</option>
                      {cameras.map((c) => (
                        <option key={c.id} value={c.id}>
                          {c.name}
                        </option>
                      ))}
                    </Select>
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "摄像头分辨率" : "Camera Resolution"}</span>
                    <Select
                      className="pl-select"
                      value={`${cam.width}x${cam.height}`}
                      onChange={(ev) => {
                        const [w, h] = ev.target.value.split("x").map(Number);
                        patchCamera({ width: w, height: h });
                      }}
                    >
                      <option value="640x480">640×480</option>
                      <option value="1280x720">1280×720 (720p)</option>
                      <option value="1920x1080">1920×1080 (1080p)</option>
                    </Select>
                  </label>
                </div>
              )}
              {localHostRunning && hs && (
                <div className="pl-row-divider">
                  <SwitchRow
                    label={zh ? "作为被控时启用虚拟摄像头接收端" : "Enable Host Virtual Camera Receiver"}
                    checked={hs.virtual_camera_enabled}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ virtual_camera_enabled: val })}
                  />
                </div>
              )}
            </section>
          )}

          {/* ================================================================ */}
          {/* GROUP 4: INPUT & HOTKEYS                                         */}
          {/* ================================================================ */}
          {showCard("input-client", "input") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "键鼠与手柄操控" : "Keyboard, Mouse & Gamepad"} role="client" timing="next_connect" zh={zh} />
              <div className="pl-grid-2">
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "鼠标输入模式" : "Mouse Mode"}</span>
                  <Select
                    className="pl-select"
                    value={inp.mouse_mode}
                    onChange={(ev) => patchInput({ mouse_mode: ev.target.value as MouseMode })}
                  >
                    <option value="smart_hybrid">
                      {zh ? "智能混合（推荐：办公绝对定位 + 游戏自动锁鼠）" : "Smart Hybrid (Auto Office + Game Lock)"}
                    </option>
                    <option value="relative_game">{zh ? "原始相对位移（FPS 游戏锁定）" : "Raw Relative (FPS Gaming)"}</option>
                    <option value="absolute_desktop">{zh ? "绝对坐标映射（办公桌面）" : "Absolute Coordinates (Desktop)"}</option>
                  </Select>
                </label>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "系统热键透传范围" : "System Shortcut Capture"}</span>
                  <Select
                    className="pl-select"
                    value={inp.capture_system_shortcuts}
                    onChange={(ev) => patchInput({ capture_system_shortcuts: ev.target.value as ShortcutCaptureScope })}
                  >
                    <option value="fullscreen">{zh ? "仅全屏时透传（推荐）" : "Fullscreen Only (Recommended)"}</option>
                    <option value="always">{zh ? "窗口聚焦时始终透传" : "Always When Focused"}</option>
                    <option value="never">{zh ? "不拦截系统热键" : "Never"}</option>
                  </Select>
                </label>
              </div>
              <SwitchRow
                label={zh ? "全屏办公模式边缘锁边（MOBA / RTS 卷屏）" : "Confine Cursor to Window Edges in Fullscreen Office Mode"}
                hint={
                  zh
                    ? "全屏绝对定位时将鼠标限制在远控画面内，防止多屏滑出；可随时按鼠标切换热键直接切为游戏锁鼠"
                    : "Prevents cursor drift to adjacent monitors in fullscreen desktop/MOBA mode while preserving 1:1 pointer coordinates"
                }
                checked={Boolean(inp.confine_cursor_in_office_fullscreen)}
                onChange={(val) => patchInput({ confine_cursor_in_office_fullscreen: val })}
              />
              {macosAccessibility?.supported && inp.capture_system_shortcuts !== "never" && (
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: "12px",
                    padding: "9px 12px",
                    borderRadius: "8px",
                    border: macosAccessibility.granted
                      ? "1px solid color-mix(in srgb, var(--accent-success, #22c55e) 35%, transparent)"
                      : "1px solid color-mix(in srgb, var(--accent-warning, #f59e0b) 45%, transparent)",
                    background: macosAccessibility.granted
                      ? "color-mix(in srgb, var(--accent-success, #22c55e) 10%, transparent)"
                      : "color-mix(in srgb, var(--accent-warning, #f59e0b) 10%, transparent)",
                    fontSize: "12px",
                    lineHeight: 1.45,
                  }}
                >
                  <span>
                    {macosAccessibility.granted
                      ? zh
                        ? "已获得 macOS「辅助功能」权限：无边框全屏与独占全屏下均可拦截 Win/Cmd+Space、Cmd+Tab 等系统热键并直传远端。"
                        : "macOS Accessibility granted: Cmd/Win+Space, Cmd+Tab, and system chords will be intercepted and forwarded in borderless & fullscreen."
                      : zh
                        ? "macOS 默认会在系统层拦截 Win/Cmd+Space 与 Cmd+Tab。点击「授予辅助功能权限」将自动清理旧版残留记录并弹出系统设置，勾选后在后续固定签名版本升级中会自动保留。"
                        : "macOS intercepts Cmd/Win+Space and Cmd+Tab before apps see them. Click Grant Accessibility to automatically clear any stale TCC entry and open System Settings; future signed upgrades preserve authorization."}
                  </span>
                  {!macosAccessibility.granted && (
                    <div style={{ display: "flex", alignItems: "center", gap: "6px", flexShrink: 0, flexWrap: "wrap" }}>
                      {onRequestMacosAccessibility && (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-primary"
                          style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 10px" }}
                          onClick={onRequestMacosAccessibility}
                        >
                          {zh ? "授予辅助功能权限" : "Grant Accessibility"}
                        </Button>
                      )}
                      {onResetMacosAccessibility && (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-secondary"
                          style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 10px" }}
                          onClick={onResetMacosAccessibility}
                        >
                          {zh ? "重置旧版授权" : "Reset Stale TCC"}
                        </Button>
                      )}
                      {onCheckMacosAccessibility && (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-ghost"
                          style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 8px" }}
                          onClick={onCheckMacosAccessibility}
                        >
                          {zh ? "重新检测" : "Recheck"}
                        </Button>
                      )}
                    </div>
                  )}
                </div>
              )}
              <div>
                <SwitchRow
                  label={zh ? "翻转滚轮方向（自然滚动）" : "Reverse Scroll Direction"}
                  checked={inp.reverse_scroll}
                  onChange={(val) => patchInput({ reverse_scroll: val })}
                />
                <label style={{ display: "grid", gap: "6px", padding: "8px 0" }}>
                  <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12.5px", fontWeight: 530 }}>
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
                  label={zh ? "互换左右鼠标按键" : "Swap Primary / Secondary Mouse Buttons"}
                  checked={inp.swap_mouse_buttons}
                  onChange={(val) => patchInput({ swap_mouse_buttons: val })}
                />
                <SwitchRow
                  label={zh ? "互换 Command / Ctrl（跨 macOS / Windows 办公）" : "Swap Command / Ctrl"}
                  checked={inp.swap_cmd_ctrl}
                  onChange={(val) => patchInput({ swap_cmd_ctrl: val })}
                />
                <SwitchRow
                  label={zh ? "手柄 A/B 与 X/Y 互换（任天堂布局适配）" : "Swap Gamepad A/B & X/Y"}
                  checked={inp.gamepad_swap_ab_xy}
                  onChange={(val) => patchInput({ gamepad_swap_ab_xy: val })}
                />
                <SwitchRow
                  label={zh ? "后台窗口继续响应手柄输入" : "Process Gamepad Input in Background"}
                  checked={inp.gamepad_background_input}
                  onChange={(val) => patchInput({ gamepad_background_input: val })}
                />
              </div>

              <details className="pl-disclosure" open={isSearching ? true : undefined}>
                <summary>{zh ? "手柄调优与跨系统输入（震动、陀螺仪、死区、Option/Alt、触控屏）" : "Gamepad & Cross-OS Input (Rumble, Gyro, Deadzone, Option/Alt)"}</summary>
                <div className="pl-disclosure-body">
                  <SwitchRow
                    label={zh ? "手柄震动反馈（Rumble）" : "Gamepad Rumble Feedback"}
                    hint={zh ? "将远端游戏震动回传至本地手柄马达" : "Forwards remote rumble motors back to local controllers"}
                    checked={inp.gamepad_rumble}
                    onChange={(val) => patchInput({ gamepad_rumble: val })}
                  />
                  <SwitchRow
                    label={zh ? "手柄陀螺仪体感透传（Gyro）" : "Gamepad Gyroscope Passthrough"}
                    hint={zh ? "支持 DualSense / Switch Pro 体感瞄准（需被控端选择 DualSense 模拟）" : "Streams IMU gyroscope data for DualSense / Switch Pro motion aim"}
                    checked={inp.gamepad_gyro}
                    onChange={(val) => patchInput({ gamepad_gyro: val })}
                  />
                  <RangeSlider
                    label={zh ? "摇杆中心死区（Deadzone）" : "Thumbstick Center Deadzone"}
                    valueLabel={`${Math.round(inp.gamepad_deadzone_percent ?? 5)}%`}
                    value={Math.max(0, Math.min(30, Math.round(inp.gamepad_deadzone_percent ?? 5)))}
                    min={0}
                    max={30}
                    step={1}
                    hint={zh ? "消除老旧摇杆轻微漂移；默认 5%" : "Prevents slight stick drift near center (default 5%)"}
                    onChange={(val) => patchInput({ gamepad_deadzone_percent: val })}
                  />
                  <SwitchRow
                    label={zh ? "强制占用远端手柄 1 号槽位" : "Force Gamepad Slot 1"}
                    hint={zh ? "单人游戏避免被识别为 2P 控制器" : "Ensures single-player games bind your pad as Player 1"}
                    checked={inp.gamepad_force_slot1}
                    onChange={(val) => patchInput({ gamepad_force_slot1: val })}
                  />
                  <SwitchRow
                    label={zh ? "长按 Start 切换手柄模拟鼠标" : "Hold Start for Gamepad Mouse Mode"}
                    hint={zh ? "客厅沙发场景用右摇杆移动光标、A/B 当作左右键" : "Use thumbstick as cursor for launcher/desktop navigation"}
                    checked={inp.gamepad_start_mouse_mode}
                    onChange={(val) => patchInput({ gamepad_start_mouse_mode: val })}
                  />
                  <div className="pl-row-divider">
                    <SwitchRow
                      label={zh ? "互换 Option / Alt（跨 macOS / Windows 键位）" : "Swap Option / Alt (macOS ↔ Windows)"}
                      checked={inp.swap_opt_alt}
                      onChange={(val) => patchInput({ swap_opt_alt: val })}
                    />
                    <SwitchRow
                      label={zh ? "触控屏模拟触控板模式" : "Touchscreen Trackpad Mode"}
                      hint={zh ? "在二合一笔记本触控屏上用相对滑动控制光标而非绝对直点" : "Treats laptop touchscreens as relative trackpads instead of direct taps"}
                      checked={inp.touchscreen_trackpad}
                      onChange={(val) => patchInput({ touchscreen_trackpad: val })}
                    />
                  </div>
                </div>
              </details>
            </section>
          )}

          {showCard("input-hotkeys", "input") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "串流快捷键" : "In-Stream Hotkeys"} role="client" zh={zh} />
              <HotkeyRecorder
                value={settings.hotkeys}
                onChange={(nextHotkeys) => onChange({ ...settings, hotkeys: nextHotkeys })}
              />
            </section>
          )}

          {showCard("input-host", "input") && (
            localHostRunning && hs ? (
              <section className="pl-section">
                <SectionHeader title={zh ? "本机远程输入权限" : "Host Remote Input Permissions"} role="host" zh={zh} />
                <div>
                  <SwitchRow
                    label={zh ? "允许远程设备控制本机键鼠" : "Allow Remote Keyboard & Mouse"}
                    checked={hs.allow_keyboard_mouse}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ allow_keyboard_mouse: val })}
                  />
                  <SwitchRow
                    label={zh ? "允许远程设备注入虚拟手柄" : "Allow Remote Gamepad Injection"}
                    checked={hs.allow_gamepad}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ allow_gamepad: val })}
                  />
                </div>
                <details className="pl-disclosure" open={isSearching ? true : undefined}>
                  <summary>{zh ? "高级外设选项（虚拟手柄模拟类型）" : "Advanced Peripheral Options"}</summary>
                  <div className="pl-disclosure-body">
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "虚拟手柄模拟后端" : "Gamepad Emulation"}</span>
                      <Select
                        className="pl-select"
                        value={hs.gamepad_emulation === "xbox360" ? "xbox360" : "dualsense"}
                        disabled={hostBusy}
                        onChange={(ev) => void patchHost({ gamepad_emulation: ev.target.value })}
                      >
                        <option value="dualsense">DualSense / PS5 ({zh ? "陀螺仪 / 触控板" : "Gyro / Touchpad"})</option>
                        <option value="xbox360">Xbox 360 / XInput</option>
                      </Select>
                    </label>
                  </div>
                </details>
              </section>
            ) : (
              <HostStoppedNotice
                zh={zh}
                busy={localHostBusy}
                onEnable={onEnableLocalHost}
                description={zh ? "开启后可管理本机是否允许远程键鼠与虚拟手柄输入。" : "Enable to configure remote keyboard/mouse/gamepad permissions on this machine."}
              />
            )
          )}

          {/* ================================================================ */}
          {/* GROUP 5: COLLABORATION & FILES                                   */}
          {/* ================================================================ */}
          {showCard("collab-clipboard", "collab") && (
            <section className="pl-section">
              <SectionHeader
                title={zh ? "双向剪贴板同步" : "Bidirectional Clipboard Sync"}
                subtitle={zh ? "内置 SHA-256 防回环与延迟拉取，粘贴时才按需传输大图" : "Loop-proof SHA-256 sync with lazy fetch for images"}
                role="shared"
                zh={zh}
              />

              <div style={{ display: "grid", gap: "10px" }}>
                <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                  <RoleBadge role="client" zh={zh} />
                </div>
                <SwitchRow
                  label={zh ? "主控连接时启用剪贴板同步" : "Enable Clipboard Sync When Connecting"}
                  checked={clip.enabled}
                  onChange={(val) => patchClipboard({ enabled: val })}
                />
                {clip.enabled && (
                  <div className="pl-grid-2">
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "同步方向" : "Sync Direction"}</span>
                      <Select
                        className="pl-select"
                        value={clip.direction}
                        onChange={(ev) => patchClipboard({ direction: ev.target.value as ClipboardDirection })}
                      >
                        <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                        <option value="client_to_host">{zh ? "仅主控 → 被控" : "Controller → Host Only"}</option>
                        <option value="host_to_client">{zh ? "仅被控 → 主控" : "Host → Controller Only"}</option>
                      </Select>
                    </label>
                    <SwitchRow
                      label={zh ? "同步剪贴板图片" : "Sync Clipboard Images"}
                      checked={clip.sync_images}
                      onChange={(val) => patchClipboard({ sync_images: val })}
                    />
                  </div>
                )}
              </div>

              {localHostRunning && hs && (
                <div className="pl-row-divider" style={{ display: "grid", gap: "10px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                    <RoleBadge role="host" zh={zh} />
                  </div>
                  <SwitchRow
                    label={zh ? "允许远程设备读写本机剪贴板" : "Allow Remote Clipboard Access on This Host"}
                    checked={hs.clipboard_enabled}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ clipboard_enabled: val })}
                  />
                  {hs.clipboard_enabled && (
                    <div className="pl-grid-2">
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "被控端允许方向" : "Host Direction Policy"}</span>
                        <Select
                          className="pl-select"
                          value={hs.clipboard_direction}
                          disabled={hostBusy}
                          onChange={(ev) => void patchHost({ clipboard_direction: ev.target.value })}
                        >
                          <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                          <option value="client_to_host">{zh ? "仅允许接收" : "Receive Only"}</option>
                          <option value="host_to_client">{zh ? "仅允许发出" : "Send Only"}</option>
                        </Select>
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "单条内容上限 (MB)" : "Max Item Size (MB)"}</span>
                        <Input
                          type="number"
                          className="pl-input font-mono"
                          min={1}
                          max={64}
                          value={hs.clipboard_max_mb}
                          onChange={(ev) => {
                            const n = Number(ev.target.value);
                            if (Number.isFinite(n) && n >= 1 && n <= 64) {
                              void patchHost({ clipboard_max_mb: Math.round(n) });
                            }
                          }}
                        />
                      </label>
                    </div>
                  )}
                </div>
              )}
            </section>
          )}

          {showCard("collab-files", "collab") && (
            <section className="pl-section">
              <SectionHeader title={zh ? "文件传输与远程文件浏览" : "File Transfer & Remote File Browser"} role="shared" zh={zh} />

              <div style={{ display: "grid", gap: "10px" }}>
                <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                  <RoleBadge role="client" zh={zh} />
                </div>
                <SwitchRow
                  label={zh ? "允许在串流中收发文件" : "Enable File Transfer in Stream"}
                  checked={ft.enabled}
                  onChange={(val) => patchFile({ enabled: val })}
                />
                {ft.enabled && (
                  <div className="pl-grid-2">
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "收到远端文件时" : "When Receiving Files"}</span>
                      <Select
                        className="pl-select"
                        value={ft.receive_mode ?? "prompt"}
                        onChange={(ev) => patchFile({ receive_mode: ev.target.value as FileReceiveMode })}
                      >
                        <option value="prompt">{zh ? "弹窗询问确认" : "Prompt Before Saving"}</option>
                        <option value="auto_save">{zh ? "自动保存到目录" : "Auto-Save to Folder"}</option>
                      </Select>
                    </label>
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "默认保存目录" : "Save Directory"}</span>
                      <Input
                        type="text"
                        className="pl-input font-mono"
                        value={ft.default_save_dir}
                        onChange={(ev) => patchFile({ default_save_dir: ev.target.value })}
                      />
                    </label>
                  </div>
                )}
              </div>

              {localHostRunning && hs ? (
                <div className="pl-row-divider" style={{ display: "grid", gap: "10px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                    <RoleBadge role="host" zh={zh} />
                  </div>
                  <SwitchRow
                    label={zh ? "允许远程设备向本机传输文件" : "Allow Incoming File Transfers on Host"}
                    checked={hs.file_transfer_enabled}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ file_transfer_enabled: val })}
                  />
                  {hs.file_transfer_enabled && (
                    <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
                      <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "被控端接收目录" : "Host Save Directory"}</span>
                        <Input
                          type="text"
                          className="pl-input font-mono"
                          value={hostFileDirDraft}
                          onChange={(ev) => setHostFileDirDraft(ev.target.value)}
                        />
                      </label>
                      <label style={{ display: "grid", gap: "5px", inlineSize: "120px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "限速 (MB/s)" : "Limit (MB/s)"}</span>
                        <Input
                          type="number"
                          className="pl-input font-mono"
                          min={1}
                          max={250}
                          value={hostFileRateDraft}
                          onChange={(ev) => setHostFileRateDraft(ev.target.value)}
                        />
                      </label>
                      <Button
                        type="button"
                        className="pl-btn"
                        disabled={hostBusy}
                        onClick={() =>
                          void patchHost(
                            {
                              file_save_dir: hostFileDirDraft.trim(),
                              file_rate_limit_mbps: Math.max(1, Number(hostFileRateDraft) || 25),
                            },
                            zh ? "已保存被控传输设置" : "Saved Host file settings",
                          )
                        }
                      >
                        {zh ? "保存" : "Save"}
                      </Button>
                    </div>
                  )}

                  <div className="pl-row-divider" style={{ display: "grid", gap: "8px" }}>
                    <SwitchRow
                      label={zh ? "允许远程文件浏览器访问本机目录" : "Enable Remote File Browser"}
                      checked={hs.file_browser_enabled ?? true}
                      disabled={hostBusy}
                      onChange={(val) => void patchHost({ file_browser_enabled: val })}
                    />
                    {(hs.file_browser_enabled ?? true) && (
                      <>
                        <div style={{ display: "flex", gap: "8px", alignItems: "flex-end", flexWrap: "wrap" }}>
                          <label style={{ display: "grid", gap: "5px", flex: "1 1 240px" }}>
                            <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "远程文件浏览根目录（留空为当前用户主目录）" : "File Browser Root Directory"}</span>
                            <Input
                              type="text"
                              className="pl-input font-mono"
                              placeholder="~"
                              value={hostBrowserRootDraft}
                              onChange={(ev) => setHostBrowserRootDraft(ev.target.value)}
                            />
                          </label>
                          <Button
                            type="button"
                            className="pl-btn"
                            disabled={hostBusy}
                            onClick={() =>
                              void patchHost(
                                { file_browser_root: hostBrowserRootDraft.trim() || null },
                                zh ? "已更新浏览根目录" : "Updated root directory",
                              )
                            }
                          >
                            {zh ? "保存根目录" : "Save Root"}
                          </Button>
                        </div>
                        <SwitchRow
                          label={zh ? "允许远端通过文件浏览器删除本机文件" : "Allow Remote File Deletion"}
                          hint={zh ? "默认关闭，谨防误删" : "Off by default for safety"}
                          checked={hs.allow_file_browser_delete ?? false}
                          disabled={hostBusy}
                          onChange={(val) => void patchHost({ allow_file_browser_delete: val })}
                        />
                      </>
                    )}
                  </div>
                </div>
              ) : (
                <div className="pl-row-divider" style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                  {zh ? "开启本机被控后，可配置本机接收目录与远程文件浏览权限。" : "Enable Local Host to configure incoming file directory & browser permissions."}
                </div>
              )}
            </section>
          )}

          {/* ================================================================ */}
          {/* GROUP 6: NETWORK, SECURITY & ADVANCED                            */}
          {/* ================================================================ */}
          {showCard("network-discovery-relay", "network") && (
            <section className="pl-section">
              <SectionHeader
                title={zh ? "设备发现、中继与 Web 接入" : "Discovery, Relay & Web Lite"}
                role="shared"
                timing="apply_button"
                zh={zh}
              />

              <div>
                <SwitchRow
                  label={zh ? "主控自动发现局域网设备 (mDNS)" : "Auto-Discover LAN Hosts (Controller)"}
                  checked={ui.auto_discover_lan}
                  onChange={(val) => patchUi({ auto_discover_lan: val })}
                />
                {localHostRunning && hs && (
                  <>
                    <SwitchRow
                      label={zh ? "被控广播局域网 mDNS 服务" : "Advertise This Host via mDNS"}
                      checked={hs.enable_mdns}
                      disabled={hostBusy}
                      onChange={(val) => void patchHost({ enable_mdns: val })}
                    />
                    <SwitchRow
                      label={zh ? "被控自动集成 Tailscale LocalAPI 发现" : "Tailscale LocalAPI Auto-Discovery"}
                      checked={hs.enable_tailscale_discovery}
                      disabled={hostBusy}
                      onChange={(val) => void patchHost({ enable_tailscale_discovery: val })}
                    />
                    <SwitchRow
                      label={zh ? "启用内置 Web 精简主控网关 (str0m WebRTC)" : "Enable Built-in Web Lite Gateway"}
                      hint={zh ? "免安装客户端即可通过浏览器临时接入本机" : "Allows temporary browser access without native client"}
                      checked={hs.enable_webrtc_gateway}
                      disabled={hostBusy}
                      onChange={(val) => void patchHost({ enable_webrtc_gateway: val })}
                    />
                  </>
                )}
              </div>

              <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", flexWrap: "wrap", gap: "8px" }}>
                  <div style={{ fontSize: "12.5px", fontWeight: 600, color: "var(--text-secondary)" }}>
                    {zh ? "自建中继 / 打洞服务器 (可选)" : "Self-Hosted Relay / Traversal Server (Optional)"}
                  </div>
                </div>
                <SwitchRow
                  label={zh ? "主控与本机被控共用同一中继配置" : "Use same Relay for Controller & Host"}
                  hint={
                    zh
                      ? "推荐开启：一次填写并保存即可同时同步主控出站与本机被控注册中继；如需分别指向不同中继请关闭。"
                      : "Recommended: enter once and apply to both outgoing controller connections and this local host."
                  }
                  checked={shareRelayConfig}
                  onChange={(val) => {
                    shareRelayTouchedRef.current = true;
                    setShareRelayConfig(val);
                    if (val) {
                      setUnifiedRelayAddrDraft((sess.relay_server ?? hostRelayDraft ?? "").trim());
                      setUnifiedRelayKeyDraft((sess.relay_key ?? hostRelayKeyDraft ?? "").trim());
                    }
                  }}
                />

                {shareRelayConfig ? (
                  <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
                    <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                        {zh ? "统一中继服务器地址" : "Unified Relay Server"}
                      </span>
                      <Input
                        type="text"
                        className="pl-input font-mono"
                        placeholder="relay.example.com:48995"
                        value={unifiedRelayAddrDraft}
                        onChange={(ev) => setUnifiedRelayAddrDraft(ev.target.value)}
                      />
                    </label>
                    <label style={{ display: "grid", gap: "5px", flex: "1 1 180px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                        {zh ? "中继鉴权密钥（HMAC）" : "Relay Auth Key (HMAC)"}
                      </span>
                      <Input
                        type="password"
                        visibilityToggle={false}
                        nativeAppearance
                        className="pl-input font-mono"
                        placeholder={
                          hostOverview?.relay_key_configured && !unifiedRelayKeyDraft
                            ? zh
                              ? "已配置（留空保持不变）"
                              : "Configured (leave blank to keep)"
                            : zh
                              ? "HMAC 共享密钥"
                              : "HMAC shared key"
                        }
                        value={unifiedRelayKeyDraft}
                        onChange={(ev) => setUnifiedRelayKeyDraft(ev.target.value)}
                      />
                    </label>
                    <Button
                      type="button"
                      className="pl-btn pl-btn-primary"
                      disabled={hostBusy}
                      onClick={() => {
                        const addr = unifiedRelayAddrDraft.trim() || null;
                        const key = unifiedRelayKeyDraft.trim() || null;
                        patchSession({
                          relay_server: addr,
                          ...(key !== null || addr === null ? { relay_key: key } : {}),
                        });
                        if (localHostRunning && hs) {
                          void patchHost(
                            {
                              relay_server: addr,
                              ...(key ? { relay_key: key } : {}),
                            },
                            zh ? "已同步主控与本机被控中继配置" : "Synced relay config for Controller & Host",
                          );
                        } else {
                          flash(zh ? "已保存主控中继配置" : "Saved controller relay settings");
                        }
                      }}
                    >
                      {localHostRunning && hs
                        ? zh
                          ? "保存并同步主控与被控"
                          : "Apply to Controller & Host"
                        : zh
                          ? "保存中继配置"
                          : "Save Relay"}
                    </Button>
                  </div>
                ) : (
                  <>
                    <div className="pl-grid-2">
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                          {zh ? "主控默认中继地址" : "Controller Default Relay"}
                        </span>
                        <Input
                          type="text"
                          className="pl-input font-mono"
                          placeholder="relay.example.com:48995"
                          value={sess.relay_server ?? ""}
                          onChange={(ev) => patchSession({ relay_server: ev.target.value.trim() || null })}
                        />
                      </label>
                      <label style={{ display: "grid", gap: "5px" }}>
                        <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                          {zh ? "主控中继鉴权密钥" : "Controller Relay Key"}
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

                    {localHostRunning && hs && (
                      <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
                        <label style={{ display: "grid", gap: "5px", flex: "1 1 200px" }}>
                          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                            {zh ? "本机被控注册中继地址" : "Host Registered Relay"}
                          </span>
                          <Input
                            type="text"
                            className="pl-input font-mono"
                            placeholder="relay.example.com:48995"
                            value={hostRelayDraft}
                            onChange={(ev) => setHostRelayDraft(ev.target.value)}
                          />
                        </label>
                        <label style={{ display: "grid", gap: "5px", flex: "1 1 160px" }}>
                          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                            {zh ? "被控中继密钥（留空保持不变）" : "Host Relay Key"}
                          </span>
                          <Input
                            type="password"
                            visibilityToggle={false}
                            nativeAppearance
                            className="pl-input font-mono"
                            placeholder={hostOverview?.relay_key_configured ? "••••••••" : ""}
                            value={hostRelayKeyDraft}
                            onChange={(ev) => setHostRelayKeyDraft(ev.target.value)}
                          />
                        </label>
                        <Button
                          type="button"
                          className="pl-btn"
                          disabled={hostBusy}
                          onClick={() =>
                            void patchHost(
                              {
                                relay_server: hostRelayDraft.trim() || null,
                                ...(hostRelayKeyDraft.trim() ? { relay_key: hostRelayKeyDraft.trim() } : {}),
                              },
                              zh ? "已保存被控中继配置" : "Saved Host relay settings",
                            )
                          }
                        >
                          {zh ? "保存被控中继" : "Save Host Relay"}
                        </Button>
                      </div>
                    )}
                  </>
                )}
              </div>
            </section>
          )}

          {showCard("network-security", "network") && (
            localHostRunning && hostOverview && hs ? (
              <section className="pl-section">
                <SectionHeader title={zh ? "本机安全、隐私与自动解锁策略" : "Host Security, Privacy & Auto-Unlock"} role="host" timing="instant" zh={zh} />

                {/* Per-Device Auto-Unlock Callout */}
                <div
                  style={{
                    display: "grid",
                    gap: "10px",
                    padding: "13px 15px",
                    borderRadius: "var(--radius-md)",
                    border: "1px solid rgb(99 102 241 / 0.25)",
                    background: "var(--accent-soft)",
                  }}
                >
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
                    <div style={{ display: "grid", gap: "3px" }}>
                      <div style={{ display: "flex", alignItems: "center", gap: "7px", flexWrap: "wrap" }}>
                        <KeyRound size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                        <span style={{ fontSize: "13px", fontWeight: 600 }}>
                          {zh ? "自动登录 / 自动解锁（SDDM 与锁屏）已按单台设备独立授权" : "Auto-Unlock (SDDM & Lock Screen) Is Per-Device"}
                        </span>
                        {(() => {
                          const polkit = hostHealth.find((h) => h.component === "polkit-auto-unlock");
                          if (!polkit) return null;
                          return (
                            <span
                              className="pl-role-badge"
                              data-role={polkit.ok ? "host" : undefined}
                              style={polkit.ok ? undefined : { background: "var(--status-derp-soft)", color: "var(--status-derp)" }}
                            >
                              {polkit.ok ? (zh ? "Polkit 已就绪" : "Polkit Ready") : zh ? "缺少 Polkit 规则" : "Polkit Missing"}
                            </span>
                          );
                        })()}
                      </div>
                      <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                        {zh
                          ? "无全局一刀切开关：请分别为每台已配对信任设备授权，并在主控端对应主机卡片中同步开启。"
                          : "No global blanket switch: grant permission per paired device under Local Access, and enable it on the matching client host card."}
                      </div>
                    </div>
                    {onNavigateToTrustedDevices && (
                      <Button
                        type="button"
                        className="pl-btn pl-btn-primary"
                        style={{ fontSize: "12px" }}
                        onClick={onNavigateToTrustedDevices}
                      >
                        {zh ? "前往管理信任设备" : "Manage Trusted Devices"}
                      </Button>
                    )}
                  </div>

                  {hostOverview.platform_os === "linux" && (
                    <div
                      style={{
                        display: "grid",
                        gap: "6px",
                        padding: "9px 11px",
                        borderRadius: "var(--radius-sm)",
                        background: "var(--bg-surface)",
                        border: "1px solid var(--border-subtle)",
                        fontSize: "11.5px",
                      }}
                    >
                      <div style={{ fontWeight: 600, color: "var(--text-primary)" }}>
                        {zh ? "Linux SDDM 开机无人值守初始化命令（仅需执行一次）" : "Linux SDDM One-Time Unattended Setup"}
                      </div>
                      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px", flexWrap: "wrap" }}>
                        <code className="font-mono" style={{ fontSize: "11px", color: "var(--text-secondary)", wordBreak: "break-all" }}>
                          sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma
                        </code>
                        <Button
                          type="button"
                          className="pl-btn pl-btn-ghost"
                          style={{ padding: "2px 8px", minBlockSize: "24px", fontSize: "11px" }}
                          onClick={() =>
                            copySnippet(
                              "sddm-b",
                              'sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma',
                            )
                          }
                        >
                          {copiedKey === "sddm-b" ? <Check size={12} /> : <Copy size={12} />}
                          <span>{zh ? "复制" : "Copy"}</span>
                        </Button>
                      </div>
                    </div>
                  )}
                </div>

                {/* Unattended Password */}
                {adminAdapter.setUnattendedPassword && (
                  <div className="pl-row-divider" style={{ display: "grid", gap: "8px" }}>
                    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
                      <div>
                        <div style={{ fontSize: "13px", fontWeight: 560 }}>{zh ? "固定无人值守访问密码 (Argon2id)" : "Unattended Password (Argon2id)"}</div>
                        <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                          {hostOverview.unattended_password_configured
                            ? zh ? "已设置固定密码（仅保存哈希）" : "Configured (hashed with Argon2id)"
                            : zh ? "可设置至少 8 位的密码替代 PIN。仍需满足设备审批策略。" : "An optional 8+ character password replaces the PIN. Device approval still applies."}
                        </div>
                      </div>
                      <span className="pl-role-badge" data-role={hostOverview.unattended_password_configured ? "host" : undefined}>
                        {hostOverview.unattended_password_configured ? (zh ? "已配置" : "Active") : zh ? "未设置" : "Off"}
                      </span>
                    </div>
                    <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
                      <Input
                        type="password"
                        visibilityToggle={false}
                        nativeAppearance
                        className="pl-input font-mono"
                        style={{ flex: "1 1 200px" }}
                        placeholder={zh ? "输入新密码（至少 8 位）" : "New password (8+ chars)"}
                        value={unattendedPwDraft}
                        onChange={(ev) => setUnattendedPwDraft(ev.target.value)}
                      />
                      <Button
                        type="button"
                        className="pl-btn pl-btn-primary"
                        disabled={hostBusy || unattendedPwDraft.length < 8}
                        onClick={async () => {
                          setHostBusy(true);
                          try {
                            await adminAdapter.setUnattendedPassword!(unattendedPwDraft);
                            setUnattendedPwDraft("");
                            setHostOverview(await adminAdapter.getOverview());
                            flash(zh ? "已保存无人值守密码" : "Unattended password saved");
                          } catch (err) {
                            setErrorMsg(err instanceof Error ? err.message : String(err));
                          } finally {
                            setHostBusy(false);
                          }
                        }}
                      >
                        {zh ? "保存密码" : "Set Password"}
                      </Button>
                      {hostOverview.unattended_password_configured && (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-danger"
                          disabled={hostBusy}
                          onClick={async () => {
                            setHostBusy(true);
                            try {
                              await adminAdapter.setUnattendedPassword!(null);
                              setHostOverview(await adminAdapter.getOverview());
                              flash(zh ? "已清除无人值守密码" : "Unattended password cleared");
                            } catch (err) {
                              setErrorMsg(err instanceof Error ? err.message : String(err));
                            } finally {
                              setHostBusy(false);
                            }
                          }}
                        >
                          {zh ? "清除" : "Clear"}
                        </Button>
                      )}
                    </div>
                  </div>
                )}

                {/* Access & Privacy Switches */}
                <div className="pl-row-divider" style={{ display: "grid" }}>
                  <SwitchRow
                    label={zh ? "Web 连接需本机审批" : "Require approval for web sessions"}
                    hint={zh ? "仅适用于浏览器访问。原生设备默认为每次询问，可在「跨端协同 → 设备与权限」中调整。" : "Applies to browsers only. Native clients require approval by default. Manage them under Collaboration → Devices & permissions."}
                    checked={Boolean(hs.require_session_approval)}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ require_session_approval: val })}
                  />
                  <SwitchRow
                    label={zh ? "同 Tailscale 账号免 PIN 自动互信 (WhoIs)" : "Tailscale Same-Account WhoIs Auto-Trust"}
                    hint={zh ? "仅影响首次互信。已配对设备可直接重连，远控审批策略仍然生效。" : "Applies to initial trust only. Paired devices reconnect without a PIN. Remote approval rules still apply."}
                    checked={!hostOverview.require_pin_always}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ require_pin_always: !val })}
                  />
                  <SwitchRow
                    label={zh ? "断开连接后自动锁屏" : "Lock Host Screen on Disconnect"}
                    checked={hs.lock_on_disconnect}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ lock_on_disconnect: val })}
                  />
                  <SwitchRow
                    label={zh ? "隐私黑屏保护" : "Privacy Black Screen"}
                    checked={hs.privacy_black_screen}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ privacy_black_screen: val })}
                  />
                  <SwitchRow
                    label={zh ? "隐私模式同时锁定本机实体键鼠" : "Lock Local Physical Input in Privacy Mode"}
                    checked={Boolean(hs.privacy_lock_physical_input)}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ privacy_lock_physical_input: val })}
                  />
                  <SwitchRow
                    label={zh ? "允许远端执行重启 / 睡眠 / 锁屏电源指令" : "Allow Remote Power Actions"}
                    checked={hs.allow_remote_power ?? false}
                    disabled={hostBusy}
                    onChange={(val) => void patchHost({ allow_remote_power: val })}
                  />
                  <div className="pl-row-divider" style={{ display: "grid", gap: "8px", paddingTop: "8px" }}>
                    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                      <div>
                        <div style={{ fontSize: "13px", fontWeight: 530 }}>
                          {zh ? "最大并发连接客户端数" : "Max Concurrent Connected Clients"}
                        </div>
                        <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                          {zh
                            ? "所有并发控制端与观看端的会话总数上限（1–16）"
                            : "Total concurrent controller and observer sessions allowed (1–16)"}
                        </div>
                      </div>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        style={{ inlineSize: "76px", textAlign: "center" }}
                        min={1}
                        max={16}
                        value={hs.max_concurrent_sessions ?? 8}
                        disabled={hostBusy}
                        onChange={(ev) => {
                          const n = Math.max(1, Math.min(16, Math.round(Number(ev.target.value) || 1)));
                          void patchHost({ max_concurrent_sessions: n });
                        }}
                      />
                    </label>
                    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                      <div>
                        <div style={{ fontSize: "13px", fontWeight: 530 }}>
                          {zh ? "多控制端协作模式" : "Multi-Controller Control Mode"}
                        </div>
                        <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                          {zh
                            ? "「单控独占」仅 1 台主控操控；「多控共享」支持多台控制端同时键鼠操作并自动混音虚拟麦克风（热切换即时生效）"
                            : "Exclusive allows 1 active controller; Shared lets all non-view-only controllers operate and mix virtual mic voice simultaneously (live hot-switch)"}
                        </div>
                      </div>
                      <Select
                        className="pl-select"
                        style={{ inlineSize: "172px" }}
                        value={hs.control_mode === "shared" ? "shared" : "exclusive"}
                        disabled={hostBusy}
                        onChange={(ev) =>
                          void patchHost({
                            control_mode: ev.target.value === "shared" ? "shared" : "exclusive",
                          })
                        }
                      >
                        <option value="exclusive">{zh ? "单控独占（默认）" : "Exclusive (Default)"}</option>
                        <option value="shared">{zh ? "多控共享（同时控制）" : "Shared (Simultaneous)"}</option>
                      </Select>
                    </label>
                    <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
                      <div>
                        <div style={{ fontSize: "13px", fontWeight: 530 }}>
                          {zh ? "独立多视频流上限（1–4 路 GPU 硬编）" : "Max Independent Video Streams (1–4 GPU Encoders)"}
                        </div>
                        <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                          {zh
                            ? "相同分辨率/帧率/编码自动去重共享 1 路；不同配置自动独立硬编与 ABR；>1 时观看端也可自由调整各自画质"
                            : "Identical profiles share 1 encoder; distinct resolution/FPS/codec spawn independent encoders & ABR; observers can tune their own stream when >1"}
                        </div>
                      </div>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        style={{ inlineSize: "76px", textAlign: "center" }}
                        min={1}
                        max={4}
                        value={hs.max_video_streams ?? 3}
                        disabled={hostBusy}
                        onChange={(ev) => {
                          const n = Math.max(1, Math.min(4, Math.round(Number(ev.target.value) || 1)));
                          void patchHost({ max_video_streams: n });
                        }}
                      />
                    </label>
                    <SwitchRow
                      label={zh ? "允许观看端向当前主控端请求接管控制权（独占模式）" : "Allow Observers to Request Control Handoff (Exclusive)"}
                      hint={
                        zh
                          ? "请求将弹出 25 秒倒计时确认卡给当前主控端，超时默认拒绝"
                          : "Prompts the active controller with a 25s approval banner (defaults to deny on timeout)"
                      }
                      checked={hs.allow_control_handoff ?? true}
                      disabled={hostBusy || hs.control_mode === "shared"}
                      onChange={(val) => void patchHost({ allow_control_handoff: val })}
                    />
                    <SwitchRow
                      label={zh ? "主控端断开时自动递补给最早连入的观看端（独占模式）" : "Auto-Promote Earliest Observer on Controller Disconnect (Exclusive)"}
                      hint={
                        zh
                          ? "默认开启：主控退出后观看端立即无缝接管键鼠并恢复自己的分辨率/刷新率偏好；关闭则控权置空需手动点击接管"
                          : "Enabled by default: seamlessly promotes the next eligible observer and restores their preferred resolution/FPS on controller disconnect"
                      }
                      checked={hs.auto_promote_observer_on_disconnect ?? true}
                      disabled={hostBusy || hs.control_mode === "shared"}
                      onChange={(val) => void patchHost({ auto_promote_observer_on_disconnect: val })}
                    />
                  </div>
                </div>
              </section>
            ) : (
              <HostStoppedNotice
                zh={zh}
                busy={localHostBusy}
                onEnable={onEnableLocalHost}
                description={zh ? "开启后可管理无人值守密码、连接审批、隐私黑屏与自动解锁策略。" : "Enable to manage Host security, unattended password, and privacy policies."}
              />
            )
          )}

          {showCard("network-advanced", "network") && localHostRunning && hs && (
            <details className="pl-disclosure" open={isSearching ? true : undefined}>
              <summary>{zh ? "高级网络、服务端口、FEC / MTU 与日志级别" : "Advanced Ports, TLS, FEC / MTU & Logging"}</summary>
              <div className="pl-disclosure-body">
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "监听 IP" : "Bind IP"}</span>
                    <Input type="text" className="pl-input font-mono" value={bindIpDraft} onChange={(ev) => setBindIpDraft(ev.target.value)} />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>TCP Port</span>
                    <Input type="number" className="pl-input font-mono" value={tcpPortDraft} onChange={(ev) => setTcpPortDraft(ev.target.value)} />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>UDP Port</span>
                    <Input type="number" className="pl-input font-mono" value={udpPortDraft} onChange={(ev) => setUdpPortDraft(ev.target.value)} />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Web Port</span>
                    <Input type="number" className="pl-input font-mono" value={webPortDraft} onChange={(ev) => setWebPortDraft(ev.target.value)} />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Admin Loopback Port</span>
                    <Input type="number" className="pl-input font-mono" value={adminPortDraft} onChange={(ev) => setAdminPortDraft(ev.target.value)} />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "日志级别" : "Log Level"}</span>
                    <Select
                      className="pl-select"
                      value={hs.log_level}
                      disabled={hostBusy}
                      onChange={(ev) => void patchHost({ log_level: ev.target.value })}
                    >
                      <option value="error">error</option>
                      <option value="warn">warn</option>
                      <option value="info">info</option>
                      <option value="debug">debug</option>
                    </Select>
                  </label>
                </div>

                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Web TLS Cert</span>
                    <Input type="text" className="pl-input font-mono" value={tlsCertDraft} onChange={(ev) => setTlsCertDraft(ev.target.value)} placeholder="/path/to/cert.pem" />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>Web TLS Key</span>
                    <Input type="text" className="pl-input font-mono" value={tlsKeyDraft} onChange={(ev) => setTlsKeyDraft(ev.target.value)} placeholder="/path/to/key.pem" />
                  </label>
                </div>

                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                  <Button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={hostBusy}
                    onClick={() =>
                      void patchHost(
                        {
                          bind_ip: bindIpDraft.trim(),
                          tcp_port: Number(tcpPortDraft),
                          udp_port: Number(udpPortDraft),
                          web_port: Number(webPortDraft),
                          admin_port: Number(adminPortDraft),
                          web_tls_cert: tlsCertDraft.trim() || null,
                          web_tls_key: tlsKeyDraft.trim() || null,
                        },
                        zh ? "端口与监听配置已生效" : "Saved ports & TLS",
                      )
                    }
                  >
                    {zh ? "应用端口与监听变更" : "Apply Ports & TLS"}
                  </Button>
                </div>

                <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
                  <RangeSlider
                    label={zh ? "被控端允许最大码率上限" : "Host Max Bitrate Cap"}
                    valueLabel={`${hostBitrateDraft} Mbps`}
                    value={hostBitrateDraft}
                    min={5}
                    max={200}
                    onChange={(mbps) => {
                      setHostBitrateDraft(mbps);
                      void patchHost({ max_bitrate_kbps: mbps * 1000 });
                    }}
                  />
                  <div className="pl-grid-2">
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "RS-FEC 策略" : "RS-FEC Mode"}</span>
                      <Select
                        className="pl-select"
                        value={hs.fec_mode === "manual" ? "manual" : "auto"}
                        disabled={hostBusy}
                        onChange={(ev) => void patchHost({ fec_mode: ev.target.value })}
                      >
                        <option value="auto">{zh ? "三档自适应（推荐）" : "Adaptive (Recommended)"}</option>
                        <option value="manual">{zh ? "手动固定最小冗余" : "Manual Minimum Parity"}</option>
                      </Select>
                    </label>
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "最小 FEC 冗余 (%)" : "Min FEC Parity (%)"}</span>
                      <Input
                        type="number"
                        className="pl-input font-mono"
                        min={0}
                        max={50}
                        disabled={hostBusy || hs.fec_mode !== "manual"}
                        value={fecMinParityDraft}
                        onChange={(ev) => setFecMinParityDraft(ev.target.value)}
                        onBlur={() =>
                          void patchHost({
                            fec_min_parity_percent: Math.max(0, Math.min(50, Number(fecMinParityDraft) || 0)),
                          })
                        }
                      />
                    </label>
                    <label style={{ display: "grid", gap: "5px" }}>
                      <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "链路档位覆盖" : "Link Profile Override"}</span>
                      <Select
                        className="pl-select"
                        value={hs.link_profile_override}
                        disabled={hostBusy}
                        onChange={(ev) => void patchHost({ link_profile_override: ev.target.value })}
                      >
                        <option value="auto">{zh ? "自动探测（推荐）" : "Auto Probe"}</option>
                        <option value="lan">{zh ? "强制 LAN 档 (1420B)" : "Force LAN (1420B)"}</option>
                        <option value="tailscale_p2p">{zh ? "强制 P2P 档 (1180B)" : "Force P2P (1180B)"}</option>
                        <option value="tailscale_derp">{zh ? "强制 DERP 档 (1150B)" : "Force DERP (1150B)"}</option>
                      </Select>
                    </label>
                    <SwitchRow
                      label={zh ? "持久化 Tailscale WhoIs 互信到磁盘" : "Persist Tailscale WhoIs to Disk"}
                      checked={Boolean(hs.persist_tailscale_whois_trust)}
                      disabled={hostBusy}
                      onChange={(val) => void patchHost({ persist_tailscale_whois_trust: val })}
                    />
                  </div>
                </div>
              </div>
            </details>
          )}

          {showCard("network-apps-hooks", "network") && localHostRunning && hs && (
            <details className="pl-disclosure" open={isSearching ? true : undefined}>
              <summary>{zh ? "托管应用启动器与会话钩子脚本 (Apps & Prep/Undo)" : "Managed Apps & Session Hooks"}</summary>
              <div className="pl-disclosure-body">
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "连入前 Prep 命令" : "Global Prep Command"}</span>
                    <Input
                      type="text"
                      className="pl-input font-mono"
                      value={prepCmdDraft}
                      onChange={(ev) => setPrepCmdDraft(ev.target.value)}
                      placeholder="optional command"
                    />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "断开后 Undo 命令" : "Global Undo Command"}</span>
                    <Input
                      type="text"
                      className="pl-input font-mono"
                      value={undoCmdDraft}
                      onChange={(ev) => setUndoCmdDraft(ev.target.value)}
                      placeholder="optional command"
                    />
                  </label>
                </div>
                <div style={{ display: "flex", justifyContent: "flex-end" }}>
                  <Button
                    type="button"
                    className="pl-btn"
                    disabled={hostBusy}
                    onClick={() =>
                      void patchHost(
                        {
                          global_prep_cmd: prepCmdDraft.trim() || null,
                          global_undo_cmd: undoCmdDraft.trim() || null,
                        },
                        zh ? "已保存会话钩子" : "Saved lifecycle hooks",
                      )
                    }
                  >
                    {zh ? "保存钩子" : "Save Hooks"}
                  </Button>
                </div>

                <div className="pl-row-divider" style={{ display: "grid", gap: "8px" }}>
                  <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 600 }}>{zh ? "托管应用列表" : "Applications"}</span>
                    <Button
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
                      <Plus size={12} aria-hidden="true" />
                      <span>{zh ? "添加应用" : "Add App"}</span>
                    </Button>
                  </div>
                  {appsDraft.map((app, idx) => (
                    <div key={app.id} style={{ display: "flex", gap: "8px", alignItems: "center" }}>
                      <Input
                        type="text"
                        className="pl-input"
                        style={{ flex: "0 1 180px" }}
                        value={app.name}
                        onChange={(ev) =>
                          setAppsDraft((prev) => prev.map((it, i) => (i === idx ? { ...it, name: ev.target.value } : it)))
                        }
                      />
                      <Input
                        type="text"
                        className="pl-input font-mono"
                        style={{ flex: 1 }}
                        placeholder={zh ? "启动命令（Desktop 可留空）" : "Launch command"}
                        value={app.launch_cmd ?? ""}
                        onChange={(ev) =>
                          setAppsDraft((prev) =>
                            prev.map((it, i) => (i === idx ? { ...it, launch_cmd: ev.target.value || null } : it)),
                          )
                        }
                      />
                      {appsDraft.length > 1 && (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-danger"
                          aria-label={zh ? "删除应用" : "Remove app"}
                          onClick={() => setAppsDraft((prev) => prev.filter((_, i) => i !== idx))}
                        >
                          <Trash2 size={13} aria-hidden="true" />
                        </Button>
                      )}
                    </div>
                  ))}
                  <div style={{ display: "flex", justifyContent: "flex-end" }}>
                    <Button
                      type="button"
                      className="pl-btn pl-btn-primary"
                      disabled={hostBusy}
                      onClick={() => void patchHost({ apps: appsDraft }, zh ? "已保存应用列表" : "Saved apps")}
                    >
                      {zh ? "保存应用列表" : "Save Apps"}
                    </Button>
                  </div>
                </div>
              </div>
            </details>
          )}
        </div>
      </div>
    </div>
  );
};
