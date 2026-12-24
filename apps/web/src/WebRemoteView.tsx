import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  ArrowUp,
  Camera,
  CameraOff,
  ChevronDown,
  ChevronUp,
  Clipboard,
  Download,
  Eye,
  FileText,
  FileUp,
  Folder,
  FolderPlus,
  Gamepad2,
  Globe,
  Image as ImageIcon,
  Keyboard,
  Lock,
  Maximize2,
  MessageSquare,
  Mic,
  MicOff,
  Monitor,
  Moon,
  MoreHorizontal,
  MousePointer,
  MousePointerClick,
  PenTool,
  Plug,
  Power,
  PowerOff,
  RefreshCw,
  RotateCcw,
  Send,
  Shield,
  ShieldAlert,
  ShieldCheck,
  SlidersHorizontal,
  Sparkles,
  Sun,
  SunMoon,
  Trash2,
  Type,
  Undo2,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import {
  Button,
  Card,
  Input,
  Select,
  Slider,
  Textarea,
  FileTransferPanel,
  PinSixBox,
  PresetSelector,
  PrismLinkLogo,
  type FileTransferItemDto,
  type HumanErrorGuide,
  type ScenePresetId,
  type ThemeMode,
  translateErrorToGuide,
  usePrismUi,
  useToast,
} from "@prismlink/ui";
import {
  PrismLinkWebRtcSession,
  mapBrowserGamepadToWire,
  type HostStatusInfo,
  type WebAnnotationEvent,
  type WebChatMessage,
  type WebControlState,
  type WebFileBrowserEntry,
  type WebHandoffRequest,
  type WebSessionPermissions,
} from "./webrtc";
import { isChatSubmitKey, onGroupKeyDown, setToolbarTabStop, useBarHeight } from "./webControls";

const transferMessages: Record<string, string> = {
  "Computing SHA-256…": "正在计算 SHA-256…",
  "Waiting for Host…": "等待被控端响应…",
  "Verifying…": "校验中…",
  "Sent to browser": "已交给浏览器下载",
  "No server digest": "被控端未提供校验值",
  "Disconnected": "连接已断开",
  "directory listing too large for browser": "文件列表过大，请使用原生客户端",
  "source file size changed": "源文件大小已改变，请重试",
  "file transfer disabled by host policy": "被控端已停用文件传输",
  "file upload blocked in view-only mode": "仅观看模式无法上传文件",
  "File request failed": "文件请求失败",
  "Host confirmation timed out": "等待被控端确认超时",
  "Host did not accept in time": "等待被控端接收超时",
  "Download timed out": "下载超时",
  "Download failed": "下载失败",
  "Upload failed": "上传失败",
  "Upload stalled": "上传超时",
  "Upload interrupted": "上传中断",
  "Cannot prepare upload": "无法读取或发送文件",
  "Cannot request download": "无法请求下载",
  "Invalid resume offset": "续传位置无效",
  "Invalid download chunk": "下载分块异常",
  "Download size mismatch": "下载文件大小不符",
  "Invalid download size (max 128 MiB)": "下载大小无效，单个文件上限为 128 MiB",
  "SHA-256 mismatch on download": "下载文件校验失败",
  "File transfer disabled": "文件传输已停用",
  "Rejected by Host": "被控端已拒绝",
  "file transfer permission revoked by host during upload": "被控端已撤销上传权限",
  "file transfer permission revoked by host during download": "被控端已撤销下载权限",
  "remote file browser disabled by host policy": "被控端已关闭文件浏览",
  "Timed out waiting for remote file browser response": "远端文件浏览超时",
  "Not connected to Host": "未连接到被控端",
};

function fileMessage(message: string, zh: boolean) {
  if (!zh) return message;
  if (message.startsWith("Saved: ")) return `已保存至 ${message.slice(7)}`;
  if (message.includes("exceeds WebRTC browser download cap")) return "浏览器单个文件下载上限为 128 MiB，请使用原生客户端";
  return transferMessages[message] ?? message;
}

interface RenderedStroke {
  strokeId: number;
  isLaser: boolean;
  colorCss: string;
  strokeWidth: number;
  points: Array<[number, number]>;
  createdMs: number;
}

function argbToCss(argb: number): string {
  const r = (argb >>> 16) & 0xff;
  const g = (argb >>> 8) & 0xff;
  const b = argb & 0xff;
  const a = ((argb >>> 24) & 0xff) / 255;
  return `rgba(${r}, ${g}, ${b}, ${a > 0 ? a : 1})`;
}

const WHITEBOARD_COLORS: Array<{ label: string; argb: number; css: string }> = [
  { label: "Red", argb: 0xffff3b30, css: "#ff3b30" },
  { label: "Amber", argb: 0xfff59e0b, css: "#f59e0b" },
  { label: "Emerald", argb: 0xff10b981, css: "#10b981" },
  { label: "Sky", argb: 0xff38bdf8, css: "#38bdf8" },
  { label: "White", argb: 0xffffffff, css: "#ffffff" },
];

function getVideoBoxMetrics(video: HTMLVideoElement, rect: DOMRect): { vx: number; vy: number; vw: number; vh: number } {
  if (rect.width <= 0 || rect.height <= 0) {
    return { vx: rect.left, vy: rect.top, vw: 1, vh: 1 };
  }
  let vx = rect.left;
  let vy = rect.top;
  let vw = rect.width;
  let vh = rect.height;
  if (video.videoWidth > 0 && video.videoHeight > 0) {
    const vidAspect = video.videoWidth / video.videoHeight;
    const boxAspect = rect.width / rect.height;
    if (vidAspect > boxAspect) {
      vh = rect.width / vidAspect;
      vy = rect.top + (rect.height - vh) / 2;
    } else {
      vw = rect.height * vidAspect;
      vx = rect.left + (rect.width - vw) / 2;
    }
  }
  return { vx, vy, vw: Math.max(1, vw), vh: Math.max(1, vh) };
}

/** Map client viewport point to normalized [0,1] video coordinates respecting `object-fit: contain`. */
function mapClientToVideoNorm(video: HTMLVideoElement, clientX: number, clientY: number): [number, number] {
  const rect = video.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return [0.5, 0.5];
  const { vx, vy, vw, vh } = getVideoBoxMetrics(video, rect);
  const nx = Math.max(0, Math.min(1, (clientX - vx) / vw));
  const ny = Math.max(0, Math.min(1, (clientY - vy) / vh));
  return [nx, ny];
}

function formatByteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

function presetToWebParams(preset: ScenePresetId): { codec: "h264" | "av1"; bitrateKbps: number } {
  switch (preset) {
    case "fps_competitive":
      return { codec: "h264", bitrateKbps: 30000 };
    case "sharp_office":
      return { codec: "av1", bitrateKbps: 25000 };
    case "mobile_saver":
      return { codec: "h264", bitrateKbps: 8000 };
  }
}

interface WebTelemetrySample {
  text: string;
  rttMs?: number;
  fps?: number;
}

interface WebTelemetryPillProps {
  connState: string;
  pointerLocked: boolean;
  cameraEnabled: boolean;
  viewOnly: boolean;
  hostForcedViewOnly: boolean;
  gamepadCount: number;
  zoomScale: number;
  zh: boolean;
  onResetZoom: () => void;
  subscribe: (listener: (sample: WebTelemetrySample) => void) => () => void;
  initialSample: WebTelemetrySample;
}

/** Isolated telemetry micro-pill so 500ms stats updates never re-render `<video>` or toolbar. */
const WebTelemetryPill: React.FC<WebTelemetryPillProps> = React.memo(
  ({
    connState,
    pointerLocked,
    cameraEnabled,
    viewOnly,
    hostForcedViewOnly,
    gamepadCount,
    zoomScale,
    zh,
    onResetZoom,
    subscribe,
    initialSample,
  }) => {
    const [sample, setSample] = useState<WebTelemetrySample>(initialSample);
    useEffect(() => subscribe(setSample), [subscribe]);
    const rttColor =
      sample.rttMs === undefined
        ? "var(--text-primary)"
        : sample.rttMs <= 15
          ? "var(--status-lan)"
          : sample.rttMs <= 45
            ? "var(--status-derp)"
            : "var(--status-danger)";
    const fpsColor =
      sample.fps === undefined
        ? "var(--text-primary)"
        : sample.fps >= 55
          ? "var(--text-primary)"
          : sample.fps >= 30
            ? "var(--status-derp)"
            : "var(--status-danger)";

    return (
      <div
        className="font-mono pl-web-telemetry"
        aria-live="off"
        style={{
          position: "fixed",
          insetBlockStart: "12px",
          insetInlineStart: "50%",
          transform: "translateX(-50%)",
          display: "inline-flex",
          alignItems: "center",
          gap: "8px",
          padding: "5px 13px",
          borderRadius: "999px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-hud-glass)",
          backdropFilter: "blur(16px)",
          boxShadow: "var(--shadow-card), var(--surface-highlight)",
          fontSize: "12px",
          color: "var(--text-primary)",
          opacity: pointerLocked ? 0.34 : 0.96,
          transition: "opacity 220ms ease",
          zIndex: 25,
          pointerEvents: zoomScale > 1.05 ? "auto" : "none",
        }}
      >
        <span
          className={connState === "connected" ? "pl-status-radar" : undefined}
          aria-hidden="true"
          style={{
            inlineSize: "7px",
            blockSize: "7px",
            borderRadius: "50%",
            background:
              connState === "connected"
                ? "var(--status-lan)"
                : connState === "connecting"
                  ? "var(--status-derp)"
                  : "var(--status-offline)",
          }}
        />
        {sample.rttMs !== undefined && sample.fps !== undefined ? (
          <span className="pl-web-stats">
            <span style={{ color: rttColor, fontWeight: 600 }}>{sample.rttMs.toFixed(1)}ms</span>
            <span style={{ color: "var(--text-muted)" }}>·</span>
            <span style={{ color: fpsColor, fontWeight: 600 }}>{sample.fps.toFixed(0)} FPS</span>
            <span style={{ color: "var(--text-muted)" }}>·</span>
            <span style={{ color: "var(--text-secondary)" }}>{sample.text}</span>
          </span>
        ) : (
          <span>{sample.text}</span>
        )}
        {gamepadCount > 0 && (
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "3px",
              padding: "1px 7px",
              borderRadius: "999px",
              background: "var(--accent-soft)",
              color: "var(--accent-primary)",
              fontWeight: 700,
              fontSize: "11px",
            }}
          >
            <Gamepad2 size={11} aria-hidden="true" />
            {gamepadCount}
          </span>
        )}
        {cameraEnabled && (
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "4px",
              padding: "1px 7px",
              borderRadius: "999px",
              background: "var(--status-danger-soft)",
              color: "var(--status-danger)",
              fontWeight: 700,
              fontSize: "11px",
            }}
          >
            <Camera size={11} aria-hidden="true" />
            <span>CAM</span>
          </span>
        )}
        {(viewOnly || hostForcedViewOnly) && (
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "4px",
              padding: "1px 7px",
              borderRadius: "999px",
              background: "var(--status-derp-soft)",
              color: "var(--status-derp)",
              fontWeight: 700,
              fontSize: "11px",
            }}
          >
            <Eye size={11} aria-hidden="true" />
            <span>
              {hostForcedViewOnly
                ? zh
                  ? "被控端强制仅观看"
                  : "HOST VIEW-ONLY"
                : zh
                  ? "仅观看"
                  : "VIEW"}
            </span>
          </span>
        )}
        {zoomScale > 1.05 && (
          <Button
            type="button"
            onClick={onResetZoom}
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "4px",
              border: "none",
              background: "var(--accent-soft)",
              color: "var(--accent-primary)",
              borderRadius: "999px",
              padding: "1px 8px",
              fontSize: "11px",
              fontWeight: 700,
              cursor: "pointer",
            }}
          >
            <span>{zoomScale.toFixed(1)}x</span>
            <RotateCcw size={10} aria-hidden="true" />
          </Button>
        )}
      </div>
    );
  },
);

type WebToolTab = "controls" | "files" | "text" | "chat";

const WebRemoteView: React.FC = () => {
  const { locale, setLocale, themeMode, setThemeMode, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const zhRef = useRef(zh);
  zhRef.current = zh;
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const toolsPopoverRef = useRef<HTMLDialogElement | null>(null);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const restoreToggleFocus = useRef(false);
  const sessionRef = useRef<PrismLinkWebRtcSession | null>(null);
  const connectingRef = useRef(false);
  const telemetryListenersRef = useRef<Set<(sample: WebTelemetrySample) => void>>(new Set());
  const telemetrySampleRef = useRef<WebTelemetrySample>({ text: zh ? "空闲 · WebRTC" : "Idle · WebRTC" });
  const [dockCollapsed, setDockCollapsed] = useState(false);
  const [dockHovered, setDockHovered] = useState(false);
  const [toolTab, setToolTab] = useState<WebToolTab>("controls");
  const [previewTools, setPreviewTools] = useState(false);
  const [pinHasError, setPinHasError] = useState(false);
  const toast = useToast();
  const insecureWarnShownRef = useRef(false);
  const activeToolTabRef = useRef<WebToolTab>(toolTab);
  activeToolTabRef.current = toolTab;
  const cycleTheme = () => {
    const order: ThemeMode[] = ["system", "dark", "light"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  };
  const publishTelemetry = useCallback((sample: WebTelemetrySample | string) => {
    const normalized: WebTelemetrySample = typeof sample === "string" ? { text: sample } : sample;
    telemetrySampleRef.current = normalized;
    telemetryListenersRef.current.forEach((fn) => fn(normalized));
  }, []);
  const subscribeTelemetry = useCallback((fn: (sample: WebTelemetrySample) => void) => {
    telemetryListenersRef.current.add(fn);
    fn(telemetrySampleRef.current);
    return () => {
      telemetryListenersRef.current.delete(fn);
    };
  }, []);

  const [hostInfo, setHostInfo] = useState<HostStatusInfo | null>(null);
  const [pin, setPin] = useState("");
  const [authMode, setAuthMode] = useState<"pin" | "password">("pin");
  const [pinAutoFocus, setPinAutoFocus] = useState(true);
  const [unattendedPassword, setUnattendedPassword] = useState("");
  const [preset, setPreset] = useState<ScenePresetId>("fps_competitive");
  const [connecting, setConnecting] = useState(false);
  const [connState, setConnState] = useState<string>("idle");
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);
  const [pointerLocked, setPointerLocked] = useState(false);
  const [inputMode, setInputMode] = useState<"direct" | "lock">("direct");
  const [fullscreen, setFullscreen] = useState(false);
  const [audioEnabled, setAudioEnabled] = useState(false);
  const [micEnabled, setMicEnabled] = useState(false);
  const [cameraEnabled, setCameraEnabled] = useState(false);
  const [viewOnly, setViewOnly] = useState(false);
  const [hostPerms, setHostPerms] = useState<WebSessionPermissions>({
    view_only: false,
    allow_keyboard_mouse: true,
    allow_clipboard: true,
    allow_file_transfer: true,
    allow_gamepad: true,
    allow_remote_power: false,
  });
  const [controlState, setControlState] = useState<WebControlState | null>(null);
  const [pendingHandoff, setPendingHandoff] = useState<(WebHandoffRequest & { expiresAt: number }) | null>(null);
  const [activeDisplayId, setActiveDisplayId] = useState<number>(0);
  const [privacyEnabled, setPrivacyEnabled] = useState(false);
  const [confirmPowerAction, setConfirmPowerAction] = useState<string | null>(null);
  const [gamepadCount, setGamepadCount] = useState(0);
  const [liveBitrateMbps, setLiveBitrateMbps] = useState(20);
  const [liveRes, setLiveRes] = useState("1920x1080@60");
  const [fileItems, setFileItems] = useState<FileTransferItemDto[]>([]);
  const [remotePath, setRemotePath] = useState("");
  const [remoteRootLabel, setRemoteRootLabel] = useState("Host");
  const [remoteEntries, setRemoteEntries] = useState<WebFileBrowserEntry[]>([]);
  const [remoteBrowserOpened, setRemoteBrowserOpened] = useState(false);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [remoteBrowserError, setRemoteBrowserError] = useState<string | null>(null);
  const [remoteBrowserLoading, setRemoteBrowserLoading] = useState(false);
  const remotePathRef = useRef("");
  const remoteBrowserOpenedRef = useRef(false);
  useEffect(() => {
    remotePathRef.current = remotePath;
    remoteBrowserOpenedRef.current = remoteBrowserOpened;
  }, [remotePath, remoteBrowserOpened]);
  const browserRevision = useRef(0);
  const listing = useRef<"idle" | "loading" | "refresh">("idle");
  const listFiles = useCallback(async (path: string) => {
    const revision = ++browserRevision.current;
    setRemoteBrowserLoading(true);
    setConfirmDeletePath(null);
    // A listing requested before an upload finished may not contain the file.
    // Fold overlapping completions into a single follow-up for the same directory.
    const refreshNeeded = () => listing.current === "refresh";
    let result;
    do {
      listing.current = "loading";
      result = await sessionRef.current?.listRemoteDir(path);
      if (revision !== browserRevision.current) return;
    } while (result?.ok && refreshNeeded());
    listing.current = "idle";
    setRemoteBrowserLoading(false);
    if (result?.ok) {
      setRemoteBrowserOpened(true);
      setRemotePath(result.currentPath);
      setRemoteRootLabel(result.rootLabel);
      setRemoteEntries(result.entries);
      setRemoteBrowserError(null);
    } else {
      setRemoteBrowserError(result?.error || "Not connected to Host");
    }
  }, []);
  const [newRemoteFolder, setNewRemoteFolder] = useState("");
  const resetBrowser = useCallback(() => {
    ++browserRevision.current;
    listing.current = "idle";
    setRemoteBrowserLoading(false);
    setRemoteBrowserOpened(false);
    setRemoteRootLabel("Host");
    setRemoteEntries([]);
    setRemotePath("");
    setRemoteBrowserError(null);
    setNewRemoteFolder("");
    setConfirmDeletePath(null);
    remoteBrowserOpenedRef.current = false;
    remotePathRef.current = "";
  }, []);
  const [manualText, setManualText] = useState("");
  const [remoteClip, setRemoteClip] = useState("");
  const [remoteClipImgUrl, setRemoteClipImgUrl] = useState<string | null>(null);
  const remoteClipImgUrlRef = useRef<string | null>(null);
  remoteClipImgUrlRef.current = remoteClipImgUrl;
  const lastCommittedLiveConfigRef = useRef<{ res: string; mbps: number } | null>(null);
  const [dragHovering, setDragHovering] = useState(false);

  // Session Chat state
  const [chatMessages, setChatMessages] = useState<WebChatMessage[]>([]);
  const [chatDraft, setChatDraft] = useState("");
  const [chatUnread, setChatUnread] = useState(0);
  const canSubmitChat = connState === "connected" && Boolean(chatDraft.trim());
  const submitChat = () => {
    if (!canSubmitChat || !sessionRef.current) return;
    sessionRef.current.sendChat(chatDraft);
    setChatDraft("");
  };

  // Whiteboard & Laser Pointer state
  const [whiteboardActive, setWhiteboardActive] = useState(false);
  const [wbTool, setWbTool] = useState<"pen" | "line" | "rect" | "laser">("pen");
  const [wbColorIdx, setWbColorIdx] = useState(0);
  const wbCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const wbStrokesRef = useRef<RenderedStroke[]>([]);
  const wbActivePointsRef = useRef<Array<[number, number]>>([]);
  const wbDrawingRef = useRef(false);
  const wbNextStrokeIdRef = useRef(1);
  const localWbStrokeIdsRef = useRef<Set<number>>(new Set());

  // Mobile touch gesture + pinch-zoom state
  const [zoomScale, setZoomScale] = useState(1);
  const [panOffset, setPanOffset] = useState<{ x: number; y: number }>({ x: 0, y: 0 });
  const touchStateRef = useRef<{
    startX: number;
    startY: number;
    startMs: number;
    moved: boolean;
    multi: boolean;
    pinchDist: number;
    pinchStartZoom: number;
    lastMidX: number;
    lastMidY: number;
    longPressTimer: number | null;
    longPressed: boolean;
  }>({
    startX: 0,
    startY: 0,
    startMs: 0,
    moved: false,
    multi: false,
    pinchDist: 0,
    pinchStartZoom: 1,
    lastMidX: 0,
    lastMidY: 0,
    longPressTimer: null,
    longPressed: false,
  });
  const lastDirectMoveMsRef = useRef(0);
  const pressedKeysRef = useRef<Set<string>>(new Set());
  const pressedButtonsRef = useRef<Set<number>>(new Set());

  const cancelTouchGesture = useCallback(() => {
    const ts = touchStateRef.current;
    if (ts.longPressTimer !== null) window.clearTimeout(ts.longPressTimer);
    ts.longPressTimer = null;
    ts.moved = true;
  }, []);

  const releaseAllHeldWebInputs = useCallback(() => {
    cancelTouchGesture();
    const sess = sessionRef.current;
    if (sess) {
      for (const code of pressedKeysRef.current) {
        sess.sendControl({ type: "key", code, pressed: false });
      }
      for (const btn of pressedButtonsRef.current) {
        sess.sendControl({ type: "mouse_btn", button: btn, pressed: false });
      }
    }
    pressedKeysRef.current.clear();
    pressedButtonsRef.current.clear();
  }, [cancelTouchGesture]);

  const hostViewOnly = hostPerms.view_only || controlState?.your_role === "observer";
  const effectiveViewOnly = viewOnly || hostViewOnly || !hostPerms.allow_keyboard_mouse;
  const filesEnabled = !viewOnly && !hostViewOnly && hostPerms.allow_file_transfer && connState === "connected";
  const insecure = typeof window !== "undefined" && !window.isSecureContext;

  const announce = useCallback(
    (msg: string) => {
      toast.pushToast({
        id: "web-remote-status",
        tone: "info",
        message: msg,
      });
    },
    [toast],
  );

  // Route WebRTC connection/auth errors into floating corner toasts without shifting layout.
  useEffect(() => {
    if (!errorGuide) return;
    setPinHasError(true);
    toast.pushToast({
      id: "web-remote-error-guide",
      guide: errorGuide,
      onGuidePrimaryAction: (kind) => {
        if (kind === "switch_saver") setPreset("mobile_saver");
      },
    });
    setErrorGuide(null);
  }, [errorGuide, toast]);

  // Show non-HTTPS advisory once on entering stream as a floating warn toast (never occupying canvas).
  useEffect(() => {
    if ((connState === "connected" || previewTools) && insecure && !insecureWarnShownRef.current) {
      insecureWarnShownRef.current = true;
      toast.pushToast({
        id: "web-insecure-context",
        tone: "warn",
        title: zh ? "非 HTTPS 安全上下文" : "Non-HTTPS Context",
        message: t("web.insecure_warn"),
      });
    }
    if (connState === "idle" && !previewTools) {
      insecureWarnShownRef.current = false;
    }
  }, [connState, insecure, previewTools, t, toast, zh]);

  // Read `#pin=XXXXXX` fragment on load (strip immediately from URL) & support preview hashes
  useEffect(() => {
    const hash = window.location.hash;
    const m = /^#pin=(\d{6})$/.exec(hash);
    if (m) {
      setPin(m[1]);
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    }
    void PrismLinkWebRtcSession.fetchStatus().then(setHostInfo);
    const isDevBuild = Boolean((import.meta as { env?: { DEV?: boolean } }).env?.DEV);
    if (isDevBuild && hash === "#preview=tools") {
      setPreviewTools(true);
      setToolTab("files");
      setCameraEnabled(true);
      publishTelemetry({
        text: "AV1 · 24.6 Mbps",
        rttMs: 1.8,
        fps: 60,
      });
      setRemoteBrowserOpened(true);
      setRemoteEntries([
        { name: "Documents", rel_path: "Documents", is_dir: true, size_bytes: 0, modified_unix_secs: 0 },
        { name: "architecture-v2.pdf", rel_path: "architecture-v2.pdf", is_dir: false, size_bytes: 2_450_000, modified_unix_secs: 0 },
      ]);
      setFileItems([
        {
          id: "preview-1",
          filename: "architecture-v2.pdf",
          direction: "upload",
          bytesTransferred: 2_450_000,
          totalBytes: 2_450_000,
          status: "completed",
          sha256Verified: true,
        },
      ]);
      window.setTimeout(() => {
        toolsPopoverRef.current?.showPopover?.();
      }, 60);
    }
  }, [publishTelemetry]);

  const scheduleWbRenderRef = useRef<() => void>(() => {});

  const resetSessionState = useCallback(() => {
    releaseAllHeldWebInputs();
    for (const { slot } of padSlots.current.values()) sessionRef.current?.detachGamepad(slot);
    padSlots.current.clear();
    if (videoRef.current) videoRef.current.srcObject = null;
    setUnattendedPassword("");
    setPin("");
    setPinHasError(false);
    setMicEnabled(false);
    setCameraEnabled(false);
    setViewOnly(false);
    setPrivacyEnabled(false);
    setConfirmPowerAction(null);
    setControlState(null);
    setPendingHandoff(null);
    setHostPerms({
      view_only: false,
      allow_keyboard_mouse: true,
      allow_clipboard: true,
      allow_file_transfer: true,
      allow_gamepad: true,
      allow_remote_power: false,
    });
    setWhiteboardActive(false);
    wbDrawingRef.current = false;
    wbActivePointsRef.current = [];
    wbStrokesRef.current = [];
    localWbStrokeIdsRef.current.clear();
    scheduleWbRenderRef.current();
    setZoomScale(1);
    setPanOffset({ x: 0, y: 0 });
    setFileItems([]);
    resetBrowser();
    setManualText("");
    setRemoteClip("");
    setRemoteClipImgUrl((prev) => {
      if (prev) URL.revokeObjectURL(prev);
      return null;
    });
    setChatMessages([]);
    setChatDraft("");
    setChatUnread(0);
    lastCommittedLiveConfigRef.current = null;
  }, [releaseAllHeldWebInputs, resetBrowser]);

  useEffect(() => {
    return () => {
      if (remoteClipImgUrlRef.current) {
        URL.revokeObjectURL(remoteClipImgUrlRef.current);
        remoteClipImgUrlRef.current = null;
      }
    };
  }, []);

  useEffect(() => {
    if (!confirmPowerAction) return;
    const timer = window.setTimeout(() => setConfirmPowerAction(null), 5000);
    return () => window.clearTimeout(timer);
  }, [confirmPowerAction]);

  useEffect(() => {
    setConfirmPowerAction(null);
  }, [toolTab]);

  useEffect(() => {
    const session = new PrismLinkWebRtcSession({
      onRemoteStream(stream) {
        const vid = videoRef.current;
        if (vid) {
          vid.srcObject = stream;
          void vid.play().catch(() =>
            announce(
              zhRef.current ? "请点击画面或声音按钮开启播放" : "Click video or Audio button to start playback",
            ),
          );
        }
      },
      onStateChange(state) {
        setConnState(state);
        if (state === "connected") {
          announce(zhRef.current ? "WebRTC 串流已建立" : "WebRTC stream connected");
        } else if (state === "failed" || state === "closed") {
          resetSessionState();
          publishTelemetry(`WebRTC · ${state.toUpperCase()}`);
        } else if (state !== "connecting" && state !== "new") {
          publishTelemetry(`WebRTC · ${state.toUpperCase()}`);
        }
      },
      onDisplays(displays) {
        setHostInfo((prev) => (prev ? { ...prev, displays } : prev));
      },
      onRemoteClipboardText(text) {
        setRemoteClip(text);
        if (navigator.clipboard?.writeText) {
          void navigator.clipboard
            .writeText(text)
            .then(() => announce(zhRef.current ? "已同步被控端文本剪贴板" : "Host clipboard synced"))
            .catch(() =>
              announce(
                zhRef.current
                  ? "收到被控端文本（请在文本/剪贴板面板查看）"
                  : "Received Host text (open Text/Clipboard tab)",
              ),
            );
        }
      },
      onRemoteClipboardImage(pngBytes) {
        const copy = new Uint8Array(pngBytes.byteLength);
        copy.set(pngBytes);
        const blob = new Blob([copy], { type: "image/png" });
        setRemoteClipImgUrl((prev) => {
          if (prev) URL.revokeObjectURL(prev);
          return URL.createObjectURL(blob);
        });
        if (typeof ClipboardItem !== "undefined" && navigator.clipboard?.write) {
          void navigator.clipboard
            .write([new ClipboardItem({ "image/png": blob })])
            .then(() => announce(zhRef.current ? "已同步被控端图片剪贴板" : "Host PNG clipboard synced"))
            .catch(() =>
              announce(
                zhRef.current
                  ? "收到图片剪贴板（请在文本/剪贴板面板查看）"
                  : "Received Host PNG (open Text/Clipboard tab)",
              ),
            );
        } else {
          announce(
            zhRef.current
              ? "收到图片剪贴板（请在文本/剪贴板面板查看）"
              : "Received Host PNG (open Text/Clipboard tab)",
          );
        }
      },
      onPermissionsUpdate(perms) {
        setHostPerms(perms);
        if (perms.view_only || !perms.allow_file_transfer) resetBrowser();
        if (perms.view_only) {
          announce(zhRef.current ? "被控端已切换为仅观看权限" : "Host enforced View-Only permissions");
        }
      },
      onDisplaySwitched(displayId) {
        setActiveDisplayId(displayId);
        announce(zhRef.current ? `已切换至显示器 #${displayId}` : `Switched to display #${displayId}`);
      },
      onPrivacyModeStatus(st) {
        setPrivacyEnabled(st.blackScreen);
        announce(
          st.detail ||
            (st.blackScreen
              ? zhRef.current
                ? "被控端隐私黑屏已开启"
                : "Privacy black screen active"
              : zhRef.current
                ? "被控端画面已恢复"
                : "Privacy restored"),
        );
      },
      onRemotePowerResult(res) {
        announce(
          res.message ||
            (res.accepted
              ? zhRef.current
                ? "远端电源指令已执行"
                : "Power action accepted"
              : zhRef.current
                ? "远端电源指令被拒绝"
                : "Power action denied"),
        );
      },
      onControlState(st) {
        setControlState(st);
        if (st.your_role === "observer") {
          resetBrowser();
          setPendingHandoff(null);
        }
      },
      onHandoffRequest(req) {
        setPendingHandoff({
          ...req,
          expiresAt: Date.now() + Math.max(5, req.timeout_secs) * 1000,
        });
      },
      onHandoffResult(res) {
        setPendingHandoff((prev) => (prev && prev.request_id === res.request_id ? null : prev));
        announce(
          res.approved
            ? zhRef.current
              ? `控制权已移交给 ${res.new_controller_name || "对端"}`
              : `Control transferred to ${res.new_controller_name || "peer"}`
            : zhRef.current
              ? `控制权请求未通过：${res.reason || "被拒绝或超时"}`
              : `Control request declined: ${res.reason || "denied or timed out"}`,
        );
      },
      onChatMessage(msg) {
        setChatMessages((prev) => [...prev.slice(-199), msg]);
        const pop = toolsPopoverRef.current;
        const isOpen = pop ? pop.matches(":popover-open") && activeToolTabRef.current === "chat" : false;
        if (!isOpen) {
          setChatUnread((c) => c + 1);
        }
      },
      onAnnotationEvent(ev) {
        const now = performance.now();
        if (ev.action === "clear") {
          wbStrokesRef.current = [];
          localWbStrokeIdsRef.current.clear();
        } else if (ev.action === "undo") {
          if (ev.stroke_id > 0) {
            localWbStrokeIdsRef.current.delete(ev.stroke_id);
            wbStrokesRef.current = wbStrokesRef.current.filter((s) => s.strokeId !== ev.stroke_id);
          } else {
            wbStrokesRef.current.pop();
          }
        } else if (ev.points.length > 0) {
          // Deduplicate echoed local strokes so host fan-out does not double-render our own lines.
          if (localWbStrokeIdsRef.current.has(ev.stroke_id)) {
            localWbStrokeIdsRef.current.delete(ev.stroke_id);
            return;
          }
          wbStrokesRef.current.push({
            strokeId: ev.stroke_id,
            isLaser: ev.action === "laser",
            colorCss: argbToCss(ev.color_argb),
            strokeWidth: ev.stroke_width,
            points: ev.points,
            createdMs: now,
          });
          if (wbStrokesRef.current.length > 200) {
            wbStrokesRef.current.splice(0, wbStrokesRef.current.length - 200);
          }
        }
        scheduleWbRenderRef.current();
      },
      onTelemetry(stats) {
        publishTelemetry({
          text: `${stats.codecLabel} · ${stats.bitrateMbps.toFixed(1)} Mbps`,
          rttMs: stats.rttMs,
          fps: stats.fps,
        });
      },
      onCameraStatus(active, detail) {
        setCameraEnabled(active);
        if (detail) announce(zhRef.current ? `摄像头：${detail}` : `Camera: ${detail}`);
      },
      onFileTransferUpdate(u) {
        setFileItems((prev) => {
          const id = String(u.transferId);
          const nextItem: FileTransferItemDto = {
            id,
            filename: u.filename,
            direction: u.direction ?? "upload",
            bytesTransferred: u.bytesTransferred,
            totalBytes: u.totalBytes,
            status: u.status,
            canCancel: u.canCancel,
            sha256Verified: u.sha256Verified,
            detail: u.detail,
          };
          const idx = prev.findIndex((x) => x.id === id);
          const copy = [...prev];
          if (idx >= 0) copy[idx] = nextItem;
          else copy.unshift(nextItem);
          // Keep every unfinished item. Retire old results on long sessions.
          const active = copy.filter(item => item.status === "active");
          const queued = copy.filter(item => item.status === "queued");
          const history = copy.filter(item => item.status !== "active" && item.status !== "queued");
          return [...active, ...queued, ...history.slice(0, 64)];
        });
        if (u.status === "failed" && u.detail) {
          announce(`${u.filename} · ${fileMessage(u.detail, zhRef.current)}`);
        }
        if (u.direction === "upload" && u.status === "completed") {
          if (listing.current !== "idle") listing.current = "refresh";
          else if (remoteBrowserOpenedRef.current) void listFiles(remotePathRef.current);
        }
      },
    });
    sessionRef.current = session;
    return () => {
      releaseAllHeldWebInputs();
      session.disconnect();
    };
  }, [announce, publishTelemetry, listFiles, resetBrowser, releaseAllHeldWebInputs, resetSessionState]);

  useLayoutEffect(() => {
    const bar = toolbarRef.current;
    if (!bar) return;
    if (restoreToggleFocus.current) {
      restoreToggleFocus.current = false;
      bar.querySelector<HTMLButtonElement>("[data-dock-toggle]")?.focus();
    }
    setToolbarTabStop(bar, document.activeElement);
  }, [connState, previewTools, dockCollapsed, effectiveViewOnly, hostPerms.allow_clipboard]);

  useBarHeight(toolbarRef, toolsPopoverRef, connState === "connected" || previewTools);

  const toggleDock = (event: React.MouseEvent<HTMLButtonElement>) => {
    restoreToggleFocus.current = event.detail === 0;
    setDockCollapsed(value => !value);
  };

  useEffect(() => {
    if (effectiveViewOnly || whiteboardActive || connState !== "connected") {
      releaseAllHeldWebInputs();
    }
  }, [connState, effectiveViewOnly, releaseAllHeldWebInputs, whiteboardActive]);

  useEffect(() => {
    const onPointerLock = () => {
      const locked = document.pointerLockElement === videoRef.current;
      setPointerLocked(locked);
      if (locked) {
        setInputMode("lock");
      } else {
        releaseAllHeldWebInputs();
      }
      announce(
        locked
          ? zhRef.current
            ? "鼠标已锁定（按 Esc 退出锁定）"
            : "Mouse locked (Esc to release)"
          : zhRef.current
            ? "鼠标已释放（办公直点模式）"
            : "Mouse released (Direct Office Mode)",
      );
    };
    const onFullscreen = () => setFullscreen(Boolean(document.fullscreenElement));
    const onWindowBlur = () => releaseAllHeldWebInputs();
    // A drag can finish over the toolbar or a popover outside the video.
    const onMouseUp = (ev: MouseEvent) => {
      const button = ev.button + 1;
      if (pressedButtonsRef.current.delete(button)) {
        sessionRef.current?.sendControl({ type: "mouse_btn", button, pressed: false });
      }
    };
    const onVisibilityChange = () => {
      if (document.hidden) releaseAllHeldWebInputs();
    };
    const isTypingInUi = (target: EventTarget | null) => {
      if (!(target instanceof HTMLElement)) return false;
      if (toolbarRef.current?.contains(target)) return true;
      const tag = target.tagName;
      if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || target.isContentEditable) {
        return true;
      }
      const openPopovers = document.querySelectorAll("dialog:popover-open");
      return openPopovers.length > 0;
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (effectiveViewOnly) return;
      const locked = document.pointerLockElement === videoRef.current;
      const directActive = !locked && inputMode === "direct" && connState === "connected" && !isTypingInUi(ev.target);
      if (!locked && !directActive) return;
      ev.preventDefault();
      pressedKeysRef.current.add(ev.code);
      sessionRef.current?.sendControl({ type: "key", code: ev.code, pressed: true });
    };
    const onKeyUp = (ev: KeyboardEvent) => {
      const wasHeld = pressedKeysRef.current.delete(ev.code);
      if (effectiveViewOnly && !wasHeld) return;
      const locked = document.pointerLockElement === videoRef.current;
      const directActive = !locked && inputMode === "direct" && connState === "connected" && !isTypingInUi(ev.target);
      if (!locked && !directActive && !wasHeld) return;
      ev.preventDefault();
      sessionRef.current?.sendControl({ type: "key", code: ev.code, pressed: false });
    };
    document.addEventListener("pointerlockchange", onPointerLock);
    document.addEventListener("fullscreenchange", onFullscreen);
    document.addEventListener("visibilitychange", onVisibilityChange);
    window.addEventListener("blur", onWindowBlur);
    window.addEventListener("mouseup", onMouseUp, true);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      document.removeEventListener("pointerlockchange", onPointerLock);
      document.removeEventListener("fullscreenchange", onFullscreen);
      document.removeEventListener("visibilitychange", onVisibilityChange);
      window.removeEventListener("blur", onWindowBlur);
      window.removeEventListener("mouseup", onMouseUp, true);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [announce, connState, effectiveViewOnly, inputMode, releaseAllHeldWebInputs]);

  // Keep stable local slots when a lower-index browser gamepad disappears.
  const padsEnabled = connState === "connected" && !viewOnly && !hostViewOnly && hostPerms.allow_gamepad;
  const padSlots = useRef(new Map<number, { slot: number; key: string; buttons: number; sentAt: number }>());
  const releasePads = useCallback(() => {
    for (const { slot } of padSlots.current.values()) sessionRef.current?.detachGamepad(slot);
    padSlots.current.clear();
  }, []);
  useEffect(() => {
    const slots = padSlots.current;
    const poll = () => {
      const pads = typeof navigator.getGamepads === "function" ? navigator.getGamepads() : [];
      let count = 0;
      for (const pad of pads) if (pad?.connected) count++;
      setGamepadCount(count);
      if (!padsEnabled || document.hidden) return;
      for (const [index, { slot }] of slots) {
        if (!pads[index]?.connected) {
          sessionRef.current?.detachGamepad(slot);
          slots.delete(index);
        }
      }
      const now = performance.now();
      for (let i = 0; i < pads.length; i++) {
        const p = pads[i];
        if (!p?.connected) continue;
        const prev = slots.get(i);
        if (!prev && slots.size >= 4) continue;
        const slot = prev?.slot ?? [0, 1, 2, 3].find(s => !Array.from(slots.values()).some(v => v.slot === s));
        if (slot === undefined) continue;
        const wire = mapBrowserGamepadToWire(p, slot);
        const key = `${wire.buttons}:${wire.lx}:${wire.ly}:${wire.rx}:${wire.ry}:${wire.lt}:${wire.rt}`;
        // Reassert unchanged state after packet loss or a late channel open.
        if (!prev || prev.key !== key || now - prev.sentAt >= 250) {
          slots.set(i, { slot, key, buttons: wire.buttons, sentAt: now });
          sessionRef.current?.sendGamepadState(wire, prev?.buttons !== wire.buttons);
        }
      }
    };
    const visibility = () => document.hidden ? releasePads() : poll();
    window.addEventListener("gamepadconnected", poll);
    window.addEventListener("gamepaddisconnected", poll);
    document.addEventListener("visibilitychange", visibility);
    poll();
    const timer = padsEnabled ? window.setInterval(poll, 16) : undefined;
    return () => {
      window.removeEventListener("gamepadconnected", poll);
      window.removeEventListener("gamepaddisconnected", poll);
      document.removeEventListener("visibilitychange", visibility);
      window.clearInterval(timer);
      releasePads();
    };
  }, [padsEnabled, releasePads]);

  // Whiteboard & Laser Pointer continuous render loop (2.5s laser decay)
  useEffect(() => {
    let rafId = 0;
    const render = () => {
      rafId = 0;
      const canvas = wbCanvasRef.current;
      const vid = videoRef.current;
      if (canvas && vid) {
        const dpr = window.devicePixelRatio || 1;
        const rect = canvas.getBoundingClientRect();
        const w = Math.max(1, Math.round(rect.width * dpr));
        const h = Math.max(1, Math.round(rect.height * dpr));
        if (canvas.width !== w || canvas.height !== h) {
          canvas.width = w;
          canvas.height = h;
        }
        const { vx, vy, vw, vh } = getVideoBoxMetrics(vid, rect);
        const offX = (vx - rect.left) * dpr;
        const offY = (vy - rect.top) * dpr;
        const vidW = vw * dpr;
        const vidH = vh * dpr;
        const ctx = canvas.getContext("2d");
        if (ctx) {
          ctx.clearRect(0, 0, w, h);
          const now = performance.now();
          wbStrokesRef.current = wbStrokesRef.current.filter(
            (s) => !s.isLaser || now - s.createdMs < 2500,
          );
          const drawPts = (pts: Array<[number, number]>, color: string, widthPx: number, alpha: number, laser: boolean) => {
            if (pts.length === 0) return;
            ctx.save();
            ctx.globalAlpha = alpha;
            ctx.strokeStyle = color;
            ctx.fillStyle = color;
            ctx.lineWidth = widthPx * dpr;
            ctx.lineCap = "round";
            ctx.lineJoin = "round";
            if (laser) {
              ctx.shadowColor = color;
              ctx.shadowBlur = 12 * dpr;
            }
            if (pts.length === 1) {
              ctx.beginPath();
              ctx.arc(offX + pts[0][0] * vidW, offY + pts[0][1] * vidH, widthPx * dpr * 1.4, 0, Math.PI * 2);
              ctx.fill();
            } else {
              ctx.beginPath();
              ctx.moveTo(offX + pts[0][0] * vidW, offY + pts[0][1] * vidH);
              for (let i = 1; i < pts.length; i++) {
                ctx.lineTo(offX + pts[i][0] * vidW, offY + pts[i][1] * vidH);
              }
              ctx.stroke();
            }
            ctx.restore();
          };
          for (const s of wbStrokesRef.current) {
            const alpha = s.isLaser ? Math.max(0, 1 - (now - s.createdMs) / 2500) : 0.92;
            drawPts(s.points, s.colorCss, s.strokeWidth, alpha, s.isLaser);
          }
          if (wbDrawingRef.current && wbActivePointsRef.current.length > 0) {
            const c = WHITEBOARD_COLORS[wbColorIdx] ?? WHITEBOARD_COLORS[0];
            drawPts(wbActivePointsRef.current, c.css, wbTool === "laser" ? 6 : 3.5, 0.95, wbTool === "laser");
          }
        }
      }
      if (wbDrawingRef.current || wbStrokesRef.current.some((s) => s.isLaser)) {
        rafId = window.requestAnimationFrame(render);
      }
    };
    const schedule = () => {
      if (!rafId) {
        rafId = window.requestAnimationFrame(render);
      }
    };
    scheduleWbRenderRef.current = schedule;
    schedule();
    return () => {
      if (rafId) window.cancelAnimationFrame(rafId);
    };
  }, [wbColorIdx, wbTool]);

  const handleConnect = async (overridePin?: string) => {
    if (connectingRef.current) return;
    const usePw = authMode === "password" && !overridePin;
    const code = (overridePin ?? pin).replace(/\D/g, "");
    if (!sessionRef.current) return;
    if (!usePw && code.length !== 6) return;
    if (usePw && unattendedPassword.length === 0) return;
    connectingRef.current = true;
    setConnecting(true);
    setErrorGuide(null);
    resetBrowser();
    setFileItems([]);
    setConnState("connecting");
    publishTelemetry(
      hostInfo?.require_session_approval
        ? zhRef.current
          ? "等待被控端审批…"
          : "Awaiting Host approval…"
        : zhRef.current
          ? "正在协商 WebRTC SDP…"
          : "Negotiating WebRTC SDP…",
    );
    const params = presetToWebParams(preset);
    try {
      await sessionRef.current.connect({
        pin: usePw ? "" : code,
        unattendedPassword: usePw ? unattendedPassword : undefined,
        codec: params.codec,
        bitrateKbps: params.bitrateKbps,
      });
      announce(zhRef.current ? "已连接到 PrismLink 被控端" : "Connected to PrismLink Host");
    } catch (err) {
      setConnState("idle");
      const msg = err instanceof Error ? err.message : String(err);
      setErrorGuide(translateErrorToGuide(msg, locale));
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  };

  const applyLiveStreamConfig = (resSpec: string, mbps: number) => {
    const prev = lastCommittedLiveConfigRef.current;
    if (prev && prev.res === resSpec && prev.mbps === mbps) {
      return;
    }
    lastCommittedLiveConfigRef.current = { res: resSpec, mbps };
    const [wh, f] = resSpec.split("@");
    const [w, h] = wh.split("x").map(Number);
    sessionRef.current?.sendControl({
      type: "reconfigure",
      width: w,
      height: h,
      fps: Number(f),
      bitrate_kbps: mbps * 1000,
    });
    announce(`Reconfigured stream: ${w}×${h}@${f} · ${mbps} Mbps`);
  };

  return (
    <main
      onDragOver={(ev) => {
        if (ev.dataTransfer?.types?.includes("Files")) {
          ev.preventDefault();
          if (!filesEnabled) return;
          setDragHovering(true);
        }
      }}
      onDragLeave={(ev) => {
        if (!(ev.relatedTarget instanceof Node) || !ev.currentTarget.contains(ev.relatedTarget)) setDragHovering(false);
      }}
      onDropCapture={() => setDragHovering(false)}
      onDrop={(ev) => {
        const files = ev.dataTransfer?.files;
        if (!files || files.length === 0) return;
        ev.preventDefault();
        if (!filesEnabled) return;
        const targetDir = remoteBrowserOpenedRef.current ? `@browse:${remotePathRef.current}` : "";
        for (let i = 0; i < files.length; i++) {
          const f = files.item(i);
          if (f) void sessionRef.current?.sendFile(f, targetDir);
        }
        announce(zh ? `正在上传 ${files.length} 个拖拽文件…` : `Uploading ${files.length} dropped file(s)…`);
      }}
      style={{
        position: "relative",
        inlineSize: "100%",
        blockSize: "100dvh",
        overflow: "hidden",
        display: "grid",
        placeItems: "center",
        background: connState === "connected" || previewTools ? "#050608" : "var(--bg-canvas)",
        touchAction: "none",
      }}
    >
      <video
        ref={videoRef}
        id="remote-video"
        tabIndex={0}
        autoPlay
        playsInline
        muted={!audioEnabled}
        aria-label={zh ? "远端桌面视频流" : "Remote desktop video stream"}
        onPointerDown={(ev) => {
          // Touch gestures already synthesize the remote click on touchend.
          // Cancel browser compatibility mouse events without suppressing a real mouse.
          if (ev.pointerType === "touch") ev.preventDefault();
        }}
        onContextMenu={(ev) => {
          if (connState === "connected") ev.preventDefault();
        }}
        onMouseMove={(ev) => {
          if (effectiveViewOnly || whiteboardActive) return;
          const vid = videoRef.current;
          if (!vid) return;
          if (document.pointerLockElement === vid) {
            if (ev.movementX !== 0 || ev.movementY !== 0) {
              sessionRef.current?.sendFastMouseRel(ev.movementX, ev.movementY);
            }
          } else if (inputMode === "direct" && connState === "connected") {
            const now = performance.now();
            if (now - lastDirectMoveMsRef.current >= 12) {
              lastDirectMoveMsRef.current = now;
              const [nx, ny] = mapClientToVideoNorm(vid, ev.clientX, ev.clientY);
              sessionRef.current?.sendControl({
                type: "mouse_abs",
                x: nx,
                y: ny,
                display_id: activeDisplayId,
              });
            }
          }
        }}
        onMouseDown={(ev) => {
          if (effectiveViewOnly || whiteboardActive) return;
          const vid = videoRef.current;
          if (!vid) return;
          vid.focus();
          if (document.pointerLockElement !== vid) {
            const [nx, ny] = mapClientToVideoNorm(vid, ev.clientX, ev.clientY);
            sessionRef.current?.sendControl({
              type: "mouse_abs",
              x: nx,
              y: ny,
              display_id: activeDisplayId,
            });
          }
          const btn = ev.button + 1;
          pressedButtonsRef.current.add(btn);
          sessionRef.current?.sendControl({
            type: "mouse_btn",
            button: btn,
            pressed: true,
          });
        }}
        onWheel={(ev) => {
          if (effectiveViewOnly || whiteboardActive) return;
          const vid = videoRef.current;
          if (!vid) return;
          if (document.pointerLockElement === vid || (inputMode === "direct" && connState === "connected")) {
            ev.preventDefault();
            // Normalize pixel/line/page wheel deltas to smooth fractional wheel detents
            const scale = ev.deltaMode === 1 ? 1 / 3 : ev.deltaMode === 2 ? 3 : 1 / 100;
            const dx = Math.max(-20, Math.min(20, ev.deltaX * scale));
            const dy = Math.max(-20, Math.min(20, -ev.deltaY * scale));
            if (Math.abs(dx) > 1e-4 || Math.abs(dy) > 1e-4) {
              sessionRef.current?.sendControl({
                type: "mouse_scroll",
                dx,
                dy,
              });
            }
          }
        }}
        onTouchStart={(ev) => {
          if (effectiveViewOnly || whiteboardActive || connState !== "connected") return;
          const vid = videoRef.current;
          if (!vid) return;
          const ts = touchStateRef.current;
          if (ts.longPressTimer !== null) {
            window.clearTimeout(ts.longPressTimer);
            ts.longPressTimer = null;
          }
          if (ev.touches.length === 1) {
            const t0 = ev.touches[0];
            ts.startX = t0.clientX;
            ts.startY = t0.clientY;
            ts.startMs = performance.now();
            ts.moved = false;
            ts.multi = false;
            ts.longPressed = false;
            const [nx, ny] = mapClientToVideoNorm(vid, t0.clientX, t0.clientY);
            sessionRef.current?.sendControl({ type: "mouse_abs", x: nx, y: ny, display_id: activeDisplayId });
            ts.longPressTimer = window.setTimeout(() => {
              if (!ts.moved && !ts.multi) {
                ts.longPressed = true;
                sessionRef.current?.sendControl({ type: "mouse_btn", button: 3, pressed: true });
                sessionRef.current?.sendControl({ type: "mouse_btn", button: 3, pressed: false });
              }
            }, 460);
          } else if (ev.touches.length >= 2) {
            ts.multi = true;
            const a = ev.touches[0];
            const b = ev.touches[1];
            ts.pinchDist = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
            ts.pinchStartZoom = zoomScale;
            ts.lastMidX = (a.clientX + b.clientX) / 2;
            ts.lastMidY = (a.clientY + b.clientY) / 2;
          }
        }}
        onTouchMove={(ev) => {
          if (effectiveViewOnly || whiteboardActive || connState !== "connected") return;
          const vid = videoRef.current;
          if (!vid) return;
          const ts = touchStateRef.current;
          if (ev.touches.length === 1 && !ts.multi) {
            const t0 = ev.touches[0];
            if (Math.hypot(t0.clientX - ts.startX, t0.clientY - ts.startY) > 10) {
              ts.moved = true;
              if (ts.longPressTimer !== null) {
                window.clearTimeout(ts.longPressTimer);
                ts.longPressTimer = null;
              }
            }
            const [nx, ny] = mapClientToVideoNorm(vid, t0.clientX, t0.clientY);
            sessionRef.current?.sendControl({ type: "mouse_abs", x: nx, y: ny, display_id: activeDisplayId });
          } else if (ev.touches.length >= 2) {
            ts.multi = true;
            const a = ev.touches[0];
            const b = ev.touches[1];
            const dist = Math.hypot(a.clientX - b.clientX, a.clientY - b.clientY);
            const midX = (a.clientX + b.clientX) / 2;
            const midY = (a.clientY + b.clientY) / 2;
            if (ts.pinchDist > 10 && Math.abs(dist - ts.pinchDist) > 16) {
              const nextZoom = Math.max(1, Math.min(3, ts.pinchStartZoom * (dist / ts.pinchDist)));
              setZoomScale(nextZoom);
              if (nextZoom <= 1.03) {
                setZoomScale(1);
                setPanOffset({ x: 0, y: 0 });
              }
            } else if (zoomScale > 1.03) {
              // 2-finger pan viewport when zoomed in
              const dx = midX - ts.lastMidX;
              const dy = midY - ts.lastMidY;
              ts.lastMidX = midX;
              ts.lastMidY = midY;
              const maxPanX = (vid.clientWidth * (zoomScale - 1)) / 2;
              const maxPanY = (vid.clientHeight * (zoomScale - 1)) / 2;
              setPanOffset((prev) => ({
                x: Math.max(-maxPanX, Math.min(maxPanX, prev.x + dx)),
                y: Math.max(-maxPanY, Math.min(maxPanY, prev.y + dy)),
              }));
            } else {
              const dy = midY - ts.lastMidY;
              if (Math.abs(dy) >= 18) {
                ts.lastMidY = midY;
                sessionRef.current?.sendControl({
                  type: "mouse_scroll",
                  dx: 0,
                  dy: dy > 0 ? 1 : -1,
                });
              }
            }
          }
        }}
        onTouchCancel={cancelTouchGesture}
        onTouchEnd={(ev) => {
          const ts = touchStateRef.current;
          if (ts.longPressTimer !== null) {
            window.clearTimeout(ts.longPressTimer);
            ts.longPressTimer = null;
          }
          if (
            ev.touches.length === 0 &&
            !ts.multi &&
            !ts.moved &&
            !ts.longPressed &&
            !effectiveViewOnly &&
            !whiteboardActive &&
            connState === "connected"
          ) {
            sessionRef.current?.sendControl({ type: "mouse_btn", button: 1, pressed: true });
            sessionRef.current?.sendControl({ type: "mouse_btn", button: 1, pressed: false });
          }
        }}
        style={{
          inlineSize: "100%",
          blockSize: "100%",
          objectFit: "contain",
          background: "#000",
          outline: "none",
          cursor: whiteboardActive ? "crosshair" : inputMode === "direct" ? "default" : "auto",
          transform: zoomScale > 1.02 ? `translate(${panOffset.x}px, ${panOffset.y}px) scale(${zoomScale})` : undefined,
          transformOrigin: "center center",
        }}
      />

      {/* Transparent Screen Whiteboard & Laser Pointer Overlay */}
      <canvas
        ref={wbCanvasRef}
        aria-label={zh ? "屏幕标注白板层" : "Screen whiteboard overlay"}
        onPointerDown={(ev) => {
          if (!whiteboardActive || effectiveViewOnly) return;
          const canvas = wbCanvasRef.current;
          const vid = videoRef.current;
          if (!canvas || !vid) return;
          canvas.setPointerCapture(ev.pointerId);
          const [nx, ny] = mapClientToVideoNorm(vid, ev.clientX, ev.clientY);
          wbDrawingRef.current = true;
          wbActivePointsRef.current = [[nx, ny]];
          scheduleWbRenderRef.current();
        }}
        onPointerMove={(ev) => {
          if (!whiteboardActive || !wbDrawingRef.current) return;
          const vid = videoRef.current;
          if (!vid) return;
          const [nx, ny] = mapClientToVideoNorm(vid, ev.clientX, ev.clientY);
          const pts = wbActivePointsRef.current;
          if (wbTool === "line" && pts.length >= 1) {
            wbActivePointsRef.current = [pts[0], [nx, ny]];
          } else if (wbTool === "rect" && pts.length >= 1) {
            const [x0, y0] = pts[0];
            wbActivePointsRef.current = [
              [x0, y0],
              [nx, y0],
              [nx, ny],
              [x0, ny],
              [x0, y0],
            ];
          } else if (pts.length < 400) {
            pts.push([nx, ny]);
          }
          scheduleWbRenderRef.current();
        }}
        onPointerUp={() => {
          if (!whiteboardActive || !wbDrawingRef.current) return;
          wbDrawingRef.current = false;
          const pts = wbActivePointsRef.current;
          wbActivePointsRef.current = [];
          if (pts.length === 0) return;
          const color = WHITEBOARD_COLORS[wbColorIdx] ?? WHITEBOARD_COLORS[0];
          const strokeId = wbNextStrokeIdRef.current++;
          const isLaser = wbTool === "laser";
          const width = isLaser ? 6 : 3.5;
          localWbStrokeIdsRef.current.add(strokeId);
          wbStrokesRef.current.push({
            strokeId,
            isLaser,
            colorCss: color.css,
            strokeWidth: width,
            points: pts,
            createdMs: performance.now(),
          });
          sessionRef.current?.sendAnnotation({
            stroke_id: strokeId,
            action: isLaser ? "laser" : "stroke",
            display_id: activeDisplayId,
            color_argb: color.argb,
            stroke_width: width,
            points: pts,
          });
          scheduleWbRenderRef.current();
        }}
        style={{
          position: "absolute",
          inset: 0,
          inlineSize: "100%",
          blockSize: "100%",
          pointerEvents: connState === "connected" && whiteboardActive ? "auto" : "none",
          zIndex: 18,
        }}
      />

      {connState === "connected" && whiteboardActive && (
        <div
          style={{
            position: "fixed",
            insetBlockStart: "56px",
            insetInlineStart: "50%",
            transform: "translateX(-50%)",
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            gap: "6px",
            padding: "6px 10px",
            borderRadius: "10px",
            border: "1px solid var(--accent-primary)",
            background: "var(--bg-hud-glass)",
            backdropFilter: "blur(16px)",
            boxShadow: "var(--shadow-card), var(--surface-highlight)",
            zIndex: 27,
          }}
        >
          {(
            [
              ["pen", zh ? "画笔" : "Pen"],
              ["line", zh ? "直线" : "Line"],
              ["rect", zh ? "矩形" : "Rect"],
              ["laser", zh ? "激光笔" : "Laser"],
            ] as const
          ).map(([toolId, label]) => (
            <Button
              key={toolId}
              type="button"
              className={wbTool === toolId ? "pl-btn pl-btn-primary" : "pl-btn"}
              style={{ padding: "3px 8px", fontSize: "11.5px" }}
              onClick={() => setWbTool(toolId)}
            >
              {toolId === "laser" && <Sparkles size={12} aria-hidden="true" />}
              <span>{label}</span>
            </Button>
          ))}
          <div style={{ display: "inline-flex", gap: "4px", alignItems: "center", marginInline: "4px" }}>
            {WHITEBOARD_COLORS.map((c, idx) => (
              <Button
                key={c.label}
                type="button"
                aria-label={c.label}
                onClick={() => setWbColorIdx(idx)}
                style={{
                  inlineSize: "18px",
                  blockSize: "18px",
                  borderRadius: "50%",
                  background: c.css,
                  border: wbColorIdx === idx ? "2px solid #fff" : "1px solid rgba(255,255,255,0.25)",
                  cursor: "pointer",
                  padding: 0,
                }}
              />
            ))}
          </div>
          <Button
            type="button"
            className="pl-btn"
            style={{ padding: "3px 8px", fontSize: "11.5px" }}
            onClick={() => {
              const popped = wbStrokesRef.current.pop();
              if (popped) localWbStrokeIdsRef.current.delete(popped.strokeId);
              scheduleWbRenderRef.current();
              sessionRef.current?.sendAnnotation({
                stroke_id: popped?.strokeId ?? 0,
                action: "undo",
                display_id: activeDisplayId,
                color_argb: 0,
                stroke_width: 0,
                points: [],
              });
            }}
          >
            <Undo2 size={12} aria-hidden="true" />
            <span>{zh ? "撤销" : "Undo"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-danger"
            style={{ padding: "3px 8px", fontSize: "11.5px" }}
            onClick={() => {
              wbStrokesRef.current = [];
              localWbStrokeIdsRef.current.clear();
              scheduleWbRenderRef.current();
              sessionRef.current?.sendAnnotation({
                stroke_id: 0,
                action: "clear",
                display_id: activeDisplayId,
                color_argb: 0,
                stroke_width: 0,
                points: [],
              });
            }}
          >
            <Trash2 size={12} aria-hidden="true" />
            <span>{zh ? "清屏" : "Clear"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            style={{ padding: "3px 7px", fontSize: "11.5px" }}
            aria-label={zh ? "关闭白板" : "Close whiteboard"}
            onClick={() => setWhiteboardActive(false)}
          >
            <X size={13} aria-hidden="true" />
          </Button>
        </div>
      )}

      {dragHovering && (
        <div
          style={{
            position: "fixed",
            inset: "18px",
            borderRadius: "16px",
            border: "2px dashed var(--accent-primary)",
            background: "rgba(56, 189, 248, 0.14)",
            display: "grid",
            placeItems: "center",
            pointerEvents: "none",
            zIndex: 35,
          }}
        >
          <div
            style={{
              padding: "14px 24px",
              borderRadius: "12px",
              background: "var(--bg-hud-glass)",
              backdropFilter: "blur(14px)",
              border: "1px solid var(--border-strong)",
              color: "var(--accent-primary)",
              fontSize: "15px",
              fontWeight: 600,
            }}
          >
            {zh ? "松开鼠标即可上传文件至被控端" : "Drop files to upload to Host"}
          </div>
        </div>
      )}

      {/* Idle Disconnected Inline-Pairing Prism-Glow Hero Card (no blocking modal over landing) */}
      {connState !== "connected" && !previewTools && (
        <section
          aria-label={zh ? "Web 远控准备就绪" : "PrismLink Web landing"}
          className="pl-view-enter pl-web-landing"
          style={{
            position: "fixed",
            inset: 0,
            display: "grid",
            placeItems: "center",
            background: "var(--hero-glow), var(--bg-canvas)",
            overflowY: "auto",
            zIndex: 19,
          }}
        >
          <Card
            className="pl-section"
            style={{
              maxInlineSize: "540px",
              inlineSize: "100%",
              gap: "20px",
              boxShadow: "var(--shadow-card), var(--surface-highlight)",
              borderColor: "var(--border-strong)",
            }}
          >
            {/* Header row: Brand + Theme & Locale */}
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
              <div style={{ display: "inline-flex", alignItems: "center", gap: "12px" }}>
                <PrismLinkLogo size={38} />
                <div>
                  <div style={{ display: "inline-flex", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
                    <h1 style={{ margin: 0, fontSize: "18px", fontWeight: 700, letterSpacing: "-0.02em" }}>
                      PrismLink Web
                    </h1>
                    <span
                      style={{
                        padding: "2px 7px",
                        borderRadius: "999px",
                        background: "var(--accent-soft)",
                        color: "var(--accent-text)",
                        fontWeight: 600,
                        fontSize: "10.5px",
                        letterSpacing: "0.06em",
                      }}
                    >
                      WEBRTC
                    </span>
                  </div>
                  <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-secondary)", marginBlockStart: "2px" }}>
                    {hostInfo ? `${hostInfo.host_name} · ${hostInfo.platform_os}` : zh ? "内置零中继 WebRTC 远控网关" : "Built-in Zero-Relay WebRTC Gateway"}
                  </div>
                </div>
              </div>
              <div style={{ display: "inline-flex", alignItems: "center", gap: "6px" }}>
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  onClick={cycleTheme}
                  aria-label={t("theme.label")}
                  style={{ padding: "5px 9px", fontSize: "12px" }}
                >
                  {themeMode === "system" ? (
                    <SunMoon size={14} aria-hidden="true" />
                  ) : themeMode === "dark" ? (
                    <Moon size={14} aria-hidden="true" />
                  ) : (
                    <Sun size={14} aria-hidden="true" />
                  )}
                  <span>
                    {themeMode === "system"
                      ? t("theme.system")
                      : themeMode === "dark"
                        ? t("theme.dark")
                        : t("theme.light")}
                  </span>
                </Button>
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  onClick={() => setLocale(zh ? "en" : "zh-CN")}
                  aria-label={t("lang.label")}
                  style={{ padding: "5px 9px", fontSize: "12px" }}
                >
                  <Globe size={14} aria-hidden="true" />
                  <span>{zh ? "EN" : "中文"}</span>
                </Button>
              </div>
            </div>

            {/* Host Capabilities & Transport Security Strip */}
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}>
              {hostInfo?.codecs?.map((codec) => (
                <span
                  key={codec}
                  className="font-mono"
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    padding: "2px 8px",
                    borderRadius: "6px",
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--border-subtle)",
                    fontSize: "11px",
                    fontWeight: 600,
                    color: "var(--text-secondary)",
                  }}
                >
                  {codec.toUpperCase()}
                </span>
              ))}
              {hostInfo?.displays && hostInfo.displays.length > 0 && (
                <span
                  className="font-mono"
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: "4px",
                    padding: "2px 8px",
                    borderRadius: "6px",
                    background: "var(--bg-elevated)",
                    border: "1px solid var(--border-subtle)",
                    fontSize: "11px",
                    color: "var(--text-secondary)",
                  }}
                >
                  <Monitor size={11} aria-hidden="true" />
                  <span>{hostInfo.displays.length} {zh ? "显示器" : hostInfo.displays.length > 1 ? "Displays" : "Display"}</span>
                </span>
              )}
              <span
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "4px",
                  padding: "2px 8px",
                  borderRadius: "6px",
                  background: insecure ? "var(--status-derp-soft)" : "var(--status-lan-soft)",
                  color: insecure ? "var(--status-derp)" : "var(--status-lan)",
                  fontSize: "11px",
                  fontWeight: 600,
                }}
              >
                {insecure ? <ShieldAlert size={11} aria-hidden="true" /> : <ShieldCheck size={11} aria-hidden="true" />}
                <span>{insecure ? (zh ? "非 HTTPS（麦克风/剪贴板受限）" : "HTTP (Mic/Clipboard limited)") : "HTTPS / DTLS-SRTP"}</span>
              </span>
            </div>

            {/* Inline Authentication Panel */}
            <div
              className="pl-web-auth"
              style={{
                display: "grid",
                gap: "12px",
                borderRadius: "var(--radius-lg)",
                background: "var(--bg-elevated)",
                border: "1px solid var(--border-subtle)",
              }}
            >
              {hostInfo?.unattended_password_accepted && (
                <div className="pl-segmented" role="tablist" onKeyDown={onGroupKeyDown} aria-label={zh ? "认证方式" : "Authentication mode"} style={{ display: "grid", gridTemplateColumns: "1fr 1fr" }}>
                  <Button
                    type="button"
                    role="tab"
                    className="pl-segmented-btn"
                    id="web-auth-pin"
                    aria-controls="web-auth-fields"
                    aria-selected={authMode === "pin"}
                    tabIndex={authMode === "pin" ? 0 : -1}
                    onClick={event => {
                      // Keep focus in the tab list during keyboard navigation.
                      setPinAutoFocus(event.detail > 0);
                      setAuthMode("pin");
                    }}
                  >
                    {zh ? "6 位一次性配对码" : "6-Digit PIN"}
                  </Button>
                  <Button
                    type="button"
                    role="tab"
                    className="pl-segmented-btn"
                    id="web-auth-password"
                    aria-controls="web-auth-fields"
                    aria-selected={authMode === "password"}
                    tabIndex={authMode === "password" ? 0 : -1}
                    onClick={() => setAuthMode("password")}
                  >
                    {zh ? "无人值守密码" : "Unattended Password"}
                  </Button>
                </div>
              )}

              <div
                id="web-auth-fields"
                role={hostInfo?.unattended_password_accepted ? "tabpanel" : undefined}
                aria-labelledby={hostInfo?.unattended_password_accepted ? `web-auth-${authMode}` : undefined}
                style={{ display: "grid", gap: "12px" }}
              >
                <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12.5px", color: "var(--text-secondary)" }}>
                  <Lock size={13} aria-hidden="true" style={{ color: "var(--accent-primary)", flexShrink: 0 }} />
                  <span>
                    {authMode === "password"
                      ? zh
                        ? "输入被控端配置的固定无人值守访问密码"
                        : "Enter the host's unattended access password"
                      : t("pin.subtitle")}
                  </span>
                </div>

                {authMode === "pin" ? (
                  <div style={{ display: "flex", justifyContent: "center", paddingBlock: "4px" }}>
                    <PinSixBox
                      autoFocus={pinAutoFocus}
                      value={pin}
                      onChange={(nextPin) => {
                        setPin(nextPin);
                        if (pinHasError) setPinHasError(false);
                      }}
                      onComplete={(six) => void handleConnect(six)}
                      disabled={connecting}
                      error={pinHasError}
                    />
                  </div>
                ) : (
                  <Input
                    type="password"
                    visibilityToggle={false}
                    nativeAppearance
                    className="pl-input"
                    value={unattendedPassword}
                    disabled={connecting}
                    placeholder={zh ? "输入无人值守访问密码…" : "Enter unattended password…"}
                    onChange={(ev) => setUnattendedPassword(ev.target.value)}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter" && unattendedPassword.length > 0 && !connecting) {
                        void handleConnect();
                      }
                    }}
                  />
                )}
              </div>

              {connecting && hostInfo?.require_session_approval && (
                <div
                  style={{
                    padding: "8px 10px",
                    borderRadius: "8px",
                    border: "1px solid var(--status-derp)",
                    background: "var(--status-derp-soft)",
                    fontSize: "12px",
                    color: "var(--text-primary)",
                  }}
                >
                  {zh
                    ? "正在等待被控端操作者点击「允许」或「仅观看」（最多 30 秒）…"
                    : "Waiting for host operator approval (up to 30s)…"}
                </div>
              )}
            </div>

            {/* Stream Profile & Primary Connect CTA */}
            <div style={{ display: "grid", gap: "12px" }}>
              <div className="pl-web-presets" style={{ display: "flex", justifyContent: "center" }}>
                <PresetSelector value={preset} onChange={setPreset} compact />
              </div>
              <Button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={
                  connecting ||
                  (authMode === "pin" ? pin.length !== 6 : unattendedPassword.length === 0)
                }
                onClick={() => void handleConnect()}
                style={{ inlineSize: "100%", padding: "10px 18px", fontSize: "13.5px", fontWeight: 600 }}
              >
                <Plug size={15} aria-hidden="true" />
                <span>{connecting ? t("pin.verifying") : t("hosts.connect")}</span>
              </Button>
            </div>
          </Card>
        </section>
      )}

      {/* Top-center minimalist magnetic micro-pill (memo-isolated from 500ms stats ticks) */}
      {(connState === "connected" || previewTools) && (
        <WebTelemetryPill
          connState={connState}
          pointerLocked={pointerLocked}
          cameraEnabled={cameraEnabled}
          viewOnly={viewOnly}
          hostForcedViewOnly={hostViewOnly}
          gamepadCount={gamepadCount}
          zoomScale={zoomScale}
          zh={zh}
          onResetZoom={() => {
            setZoomScale(1);
            setPanOffset({ x: 0, y: 0 });
          }}
          subscribe={subscribeTelemetry}
          initialSample={telemetrySampleRef.current}
        />
      )}

      {/* Multi-client Observer / Controller floating role bar */}
      {connState === "connected" &&
        controlState &&
        (controlState.your_role === "observer" || controlState.observer_count > 0) && (
          <div
            style={{
              position: "fixed",
              insetBlockStart: "52px",
              insetInlineStart: "50%",
              transform: "translateX(-50%)",
              display: "inline-flex",
              alignItems: "center",
              gap: "8px",
              padding: "5px 12px",
              borderRadius: "999px",
              border: `1px solid ${controlState.your_role === "observer" ? "var(--status-derp)" : "var(--accent-primary)"}`,
              background: "var(--bg-hud-glass)",
              backdropFilter: "blur(14px)",
              fontSize: "12px",
              zIndex: 26,
            }}
          >
            {controlState.your_role === "observer" ? (
              <>
                <span style={{ color: "var(--status-derp)", fontWeight: 600 }}>
                  {controlState.controller_session_id === "0"
                    ? zh
                      ? "控权空闲 · 仅观看"
                      : "Control Vacant · Observing"
                    : zh
                      ? `观看模式 · 当前由「${controlState.controller_name || "其他客户端"}」控制`
                      : `Observing · Controlled by ${controlState.controller_name || "another client"}`}
                </span>
                {controlState.handoff_available && (
                  <Button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    style={{ padding: "2px 10px", minBlockSize: "24px", fontSize: "11.5px" }}
                    onClick={() => {
                      sessionRef.current?.requestControlHandoff("");
                      announce(zh ? "已发送控制权接管请求" : "Control request sent");
                    }}
                  >
                    {controlState.controller_session_id === "0"
                      ? zh
                        ? "接管控制"
                        : "Take Control"
                      : zh
                        ? "请求控制"
                        : "Request Control"}
                  </Button>
                )}
              </>
            ) : (
              <>
                <span style={{ color: "var(--accent-text)", fontWeight: 600 }}>
                  {zh
                    ? `当前为主控端 · ${controlState.observer_count} 位观看者`
                    : `Active Controller · ${controlState.observer_count} viewer(s)`}
                </span>
                <Button
                  type="button"
                  className="pl-btn"
                  style={{ padding: "2px 9px", minBlockSize: "24px", fontSize: "11.5px" }}
                  onClick={() => sessionRef.current?.releaseControl()}
                >
                  {zh ? "释放控制权" : "Release"}
                </Button>
              </>
            )}
          </div>
        )}

      {/* Non-blocking Control Handoff Approval card for active Web controller */}
      {connState === "connected" && pendingHandoff && (
        <div
          role="alertdialog"
          aria-label={zh ? "控制权接管请求" : "Control Handoff Request"}
          style={{
            position: "fixed",
            insetBlockStart: "16px",
            insetInlineEnd: "16px",
            maxInlineSize: "340px",
            display: "grid",
            gap: "8px",
            padding: "12px 14px",
            borderRadius: "12px",
            border: "1.5px solid var(--accent-primary)",
            background: "var(--bg-hud-glass)",
            backdropFilter: "blur(16px)",
            boxShadow: "var(--shadow-card)",
            zIndex: 45,
          }}
        >
          <div style={{ fontWeight: 650, fontSize: "13px" }}>
            {zh ? "控制权接管请求" : "Control Handoff Request"}
          </div>
          <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? `「${pendingHandoff.requester_name || "其他客户端"}」请求接管此主机的控制权`
              : `${pendingHandoff.requester_name || "Another client"} is requesting control`}
          </div>
          <div style={{ display: "flex", gap: "8px", justifyContent: "flex-end" }}>
            <Button
              type="button"
              className="pl-btn pl-btn-danger"
              style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
              onClick={() => {
                sessionRef.current?.respondControlHandoff(pendingHandoff.request_id, false, "denied");
                setPendingHandoff(null);
              }}
            >
              {zh ? "拒绝" : "Deny"}
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-primary"
              style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
              onClick={() => {
                sessionRef.current?.respondControlHandoff(pendingHandoff.request_id, true, "approved");
                setPendingHandoff(null);
              }}
            >
              {zh ? "同意移交" : "Approve"}
            </Button>
          </div>
        </div>
      )}

      {/* Collapsible Grouped Frosted Pill Dock + Unified Tabbed Tools Popover */}
      {(connState === "connected" || previewTools) && (
        <div
          ref={toolbarRef}
          role="toolbar"
          onFocus={event => setToolbarTabStop(event.currentTarget, event.target)}
          onKeyDown={onGroupKeyDown}
          aria-label={zh ? "PrismLink Web 远控工具栏" : "PrismLink Web stream controls"}
          aria-controls="remote-video"
          onPointerEnter={() => setDockHovered(true)}
          onPointerLeave={() => setDockHovered(false)}
          style={{
            position: "fixed",
            insetBlockEnd: "16px",
            insetInlineStart: "50%",
            transform:
              pointerLocked && !dockHovered
                ? "translateX(-50%) translateY(6px) scale(0.97)"
                : "translateX(-50%) translateY(0) scale(1)",
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            gap: "6px",
            padding: "6px 10px",
            borderRadius: "14px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-hud-glass)",
            backdropFilter: "blur(16px)",
            boxShadow: "var(--shadow-card), var(--surface-highlight)",
            inlineSize: "max-content",
            maxInlineSize: "calc(100vw - 24px)",
            justifyContent: "center",
            opacity: pointerLocked && !dockHovered ? 0.3 : 0.96,
            transition: "opacity 220ms ease, transform 240ms var(--ease-spring)",
            zIndex: 25,
          }}
        >
          {dockCollapsed ? (
            <>
              <Button
                type="button"
                className="pl-btn"
                data-dock-toggle=""
                aria-expanded={false}
                onClick={toggleDock}
                aria-label={zh ? "展开工具栏" : "Expand controls"}
              >
                <ChevronUp size={14} aria-hidden="true" />
                <span>{zh ? "控制栏" : "Controls"}</span>
              </Button>
              <Button
                type="button"
                className="pl-btn pl-btn-danger"
                aria-label={t("web.disconnect")}
                onClick={() => {
                  sessionRef.current?.disconnect();
                  resetSessionState();
                  setPreviewTools(false);
                  setConnState("idle");
                  publishTelemetry(zh ? "空闲 · WebRTC" : "Idle · WebRTC");
                  announce(zh ? "已断开远控连接" : "Disconnected");
                }}
              >
                <PowerOff size={14} aria-hidden="true" />
              </Button>
            </>
          ) : (
            <>
              <Button
                type="button"
                className="pl-btn"
                aria-pressed={pointerLocked}
                disabled={effectiveViewOnly}
                onClick={() => {
                  if (document.pointerLockElement === videoRef.current) {
                    document.exitPointerLock();
                    setInputMode("direct");
                    announce(zh ? "已切换办公直点模式（无需锁鼠）" : "Direct Office Mode active");
                  } else if (inputMode === "direct" && videoRef.current?.requestPointerLock) {
                    setInputMode("lock");
                    void videoRef.current.requestPointerLock();
                  } else {
                    setInputMode("direct");
                  }
                }}
              >
                {pointerLocked ? (
                  <MousePointer size={14} aria-hidden="true" />
                ) : (
                  <MousePointerClick size={14} aria-hidden="true" />
                )}
                <span>{pointerLocked ? t("web.lock_mouse") : zh ? "办公直点" : "Office"}</span>
              </Button>

              <span aria-hidden="true" style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }} />

              <Button
                type="button"
                className="pl-btn"
                aria-pressed={audioEnabled}
                onClick={() => {
                  const next = !audioEnabled;
                  setAudioEnabled(next);
                  if (videoRef.current) videoRef.current.muted = !next;
                  announce(
                    next
                      ? zh
                        ? "下行声音已开启"
                        : "Audio enabled"
                      : zh
                        ? "下行声音已静音"
                        : "Audio muted",
                  );
                }}
              >
                {audioEnabled ? <Volume2 size={14} aria-hidden="true" /> : <VolumeX size={14} aria-hidden="true" />}
                <span>{t("web.audio")}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn"
                aria-pressed={micEnabled}
                onClick={async () => {
                  try {
                    const enabled = await sessionRef.current?.setMicrophoneEnabled(!micEnabled);
                    setMicEnabled(Boolean(enabled));
                    announce(
                      enabled
                        ? zh
                          ? "全双工麦克风已开启 (AEC)"
                          : "Microphone active (AEC)"
                        : zh
                          ? "麦克风已静音"
                          : "Microphone muted",
                    );
                  } catch (err) {
                    setMicEnabled(false);
                    announce(
                      err instanceof Error ? err.message : zh ? "麦克风不可用" : "Microphone unavailable",
                    );
                  }
                }}
              >
                {micEnabled ? <Mic size={14} aria-hidden="true" /> : <MicOff size={14} aria-hidden="true" />}
                <span>{t("web.mic")}</span>
              </Button>

              <span aria-hidden="true" style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }} />

              <Button
                type="button"
                className="pl-btn"
                disabled={!hostPerms.allow_clipboard}
                onClick={async () => {
                  try {
                    if (navigator.clipboard?.read) {
                      const items = await navigator.clipboard.read();
                      for (const item of items) {
                        if (item.types.includes("image/png")) {
                          const blob = await item.getType("image/png");
                          const buf = new Uint8Array(await blob.arrayBuffer());
                          sessionRef.current?.sendClipboardImage(buf);
                          announce(
                            zh
                              ? `已推送 PNG 图片剪贴板 (${formatByteSize(buf.length)})`
                              : "PNG image pushed to Host clipboard",
                          );
                          return;
                        }
                      }
                    }
                    const txt = await navigator.clipboard.readText();
                    if (!txt) {
                      announce(zh ? "系统剪贴板为空" : "Clipboard empty");
                      return;
                    }
                    sessionRef.current?.sendControl({ type: "clipboard", text: txt });
                    announce(zh ? "已同步剪贴板至被控端" : "Clipboard pushed to Host");
                  } catch {
                    announce(
                      zh
                        ? "非 HTTPS 下请打开工具面板中的「文本/剪贴板」标签页"
                        : "Use Text/Clipboard tab in non-HTTPS contexts",
                    );
                  }
                }}
              >
                <Clipboard size={14} aria-hidden="true" />
                <span>{t("web.push_clip")}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn"
                popoverTarget="web-tools-popover"
                popoverTargetAction="show"
                onClick={() => setToolTab("files")}
              >
                <FileUp size={14} aria-hidden="true" />
                <span>{zh ? "文件" : "Files"}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn"
                popoverTarget="web-tools-popover"
                onClick={() => {
                  if (toolTab === "chat") setChatUnread(0);
                }}
              >
                <MoreHorizontal size={14} aria-hidden="true" />
                <span>
                  {chatUnread > 0
                    ? `${zh ? "更多" : "More"} (${chatUnread})`
                    : zh
                      ? "更多"
                      : "More"}
                </span>
              </Button>

              <span aria-hidden="true" style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }} />

              <Button
                type="button"
                className="pl-btn pl-btn-danger"
                onClick={() => {
                  sessionRef.current?.disconnect();
                  resetSessionState();
                  setPreviewTools(false);
                  setConnState("idle");
                  publishTelemetry(zh ? "空闲 · WebRTC" : "Idle · WebRTC");
                  announce(zh ? "已断开远控连接" : "Disconnected");
                }}
              >
                <PowerOff size={14} aria-hidden="true" />
                <span>{t("web.disconnect")}</span>
              </Button>

              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={zh ? "折叠工具栏" : "Collapse toolbar"}
                data-dock-toggle=""
                aria-expanded={true}
                onClick={toggleDock}
                style={{ padding: "4px", minInlineSize: "26px" }}
              >
                <ChevronDown size={14} aria-hidden="true" />
              </Button>
            </>
          )}
        </div>
      )}

      {/* Unified Side-Docked Auto-Dismiss Tools Popover (never stacks across Files / Controls / Clipboard / Chat) */}
      <dialog
        ref={toolsPopoverRef}
        id="web-tools-popover"
        className="pl-dialog pl-popover"
        popover="auto"
        onToggle={event => {
          if (event.newState !== "open") {
            setConfirmPowerAction(null);
            return;
          }
          event.currentTarget.scrollTop = 0;
          event.currentTarget.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus();
        }}
        aria-labelledby="web-tools-title"
        style={{
          overflowY: "auto",
          boxShadow: "var(--shadow-card), var(--surface-highlight)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <h3 id="web-tools-title" style={{ margin: 0, fontSize: "14px", fontWeight: 600, display: "inline-flex", alignItems: "center", gap: "7px" }}>
            <SlidersHorizontal size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
            <span>{zh ? "远控工具箱" : "Stream Toolbox"}</span>
          </h3>
          <div style={{ display: "inline-flex", alignItems: "center", gap: "4px" }}>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              onClick={cycleTheme}
              aria-label={t("theme.label")}
              style={{ padding: "4px 7px", fontSize: "11.5px" }}
            >
              {themeMode === "system" ? (
                <SunMoon size={13} aria-hidden="true" />
              ) : themeMode === "dark" ? (
                <Moon size={13} aria-hidden="true" />
              ) : (
                <Sun size={13} aria-hidden="true" />
              )}
              <span>{themeMode === "system" ? t("theme.system") : themeMode === "dark" ? t("theme.dark") : t("theme.light")}</span>
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              onClick={() => setLocale(zh ? "en" : "zh-CN")}
              style={{ padding: "4px 7px", fontSize: "11.5px" }}
            >
              <Globe size={13} aria-hidden="true" />
              <span>{zh ? "EN" : "中文"}</span>
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              popoverTarget="web-tools-popover"
              popoverTargetAction="hide"
              aria-label={t("common.close")}
              style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
            >
              <X size={15} aria-hidden="true" />
            </Button>
          </div>
        </div>

        <div className="pl-tablist" role="tablist" onKeyDown={onGroupKeyDown} aria-label={zh ? "远控工具标签" : "Stream tool tabs"}>
          <Button
            type="button"
            role="tab"
            className="pl-tab"
            id="web-tab-controls"
            aria-controls="web-tool-panel"
            aria-selected={toolTab === "controls"}
            tabIndex={toolTab === "controls" ? 0 : -1}
            onClick={() => setToolTab("controls")}
          >
            <SlidersHorizontal size={12} aria-hidden="true" />
            <span>{zh ? "控制与画质" : "Controls"}</span>
          </Button>
          <Button
            type="button"
            role="tab"
            className="pl-tab"
            id="web-tab-files"
            aria-controls="web-tool-panel"
            aria-selected={toolTab === "files"}
            tabIndex={toolTab === "files" ? 0 : -1}
            onClick={() => setToolTab("files")}
          >
            <FileUp size={12} aria-hidden="true" />
            <span>{zh ? "文件" : "Files"}</span>
          </Button>
          <Button
            type="button"
            role="tab"
            className="pl-tab"
            id="web-tab-text"
            aria-controls="web-tool-panel"
            aria-selected={toolTab === "text"}
            tabIndex={toolTab === "text" ? 0 : -1}
            onClick={() => setToolTab("text")}
          >
            <Type size={12} aria-hidden="true" />
            <span>{zh ? "剪贴板" : "Clipboard"}</span>
          </Button>
          <Button
            type="button"
            role="tab"
            className="pl-tab"
            id="web-tab-chat"
            aria-controls="web-tool-panel"
            aria-selected={toolTab === "chat"}
            tabIndex={toolTab === "chat" ? 0 : -1}
            onClick={() => {
              setToolTab("chat");
              setChatUnread(0);
            }}
          >
            <MessageSquare size={12} aria-hidden="true" />
            <span>{chatUnread > 0 ? `${zh ? "聊天" : "Chat"} (${chatUnread})` : zh ? "聊天" : "Chat"}</span>
          </Button>
        </div>

        {toolTab === "controls" && (
          <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-controls" style={{ display: "grid", gap: "12px" }}>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
              <Button
                type="button"
                className="pl-btn"
                aria-pressed={viewOnly || hostViewOnly}
                disabled={hostViewOnly}
                onClick={() => {
                  const next = !viewOnly;
                  // Once view_only arrives, older hosts ignore input releases.
                  if (next) {
                    releaseAllHeldWebInputs();
                    releasePads();
                  }
                  setViewOnly(next);
                  if (next) resetBrowser();
                  sessionRef.current?.sendControl({ type: "view_only", enabled: next });
                  announce(
                    next
                      ? zh
                        ? "已开启仅观看模式"
                        : "View-Only enabled"
                      : zh
                        ? "已关闭仅观看模式"
                        : "View-Only disabled",
                  );
                }}
              >
                <Eye size={13} aria-hidden="true" />
                <span>{zh ? "仅观看" : "View-Only"}</span>
              </Button>
              <Button
                type="button"
                className="pl-btn"
                aria-pressed={cameraEnabled}
                onClick={async () => {
                  const res = await sessionRef.current?.setCameraEnabled(!cameraEnabled);
                  setCameraEnabled(Boolean(res?.active));
                  announce(
                    res?.active
                      ? zh
                        ? `摄像头上行已开启 (${res.source === "webcam" ? "实体摄像头" : "彩条测试源"})`
                        : `Camera uplink active (${res.source})`
                      : zh
                        ? "摄像头上行已关闭"
                        : "Camera uplink stopped",
                  );
                }}
              >
                {cameraEnabled ? <Camera size={13} aria-hidden="true" /> : <CameraOff size={13} aria-hidden="true" />}
                <span>{zh ? "摄像头" : "Camera"}</span>
              </Button>
              <Button
                type="button"
                className="pl-btn"
                aria-pressed={whiteboardActive}
                disabled={effectiveViewOnly}
                onClick={() => {
                  if (document.pointerLockElement === videoRef.current) {
                    document.exitPointerLock();
                  }
                  setWhiteboardActive((v) => !v);
                  toolsPopoverRef.current?.hidePopover?.();
                }}
              >
                <PenTool size={13} aria-hidden="true" />
                <span>{zh ? "白板标注" : "Whiteboard"}</span>
              </Button>
              {hostInfo?.privacy_supported && (
                <Button
                  type="button"
                  className="pl-btn"
                  aria-pressed={privacyEnabled}
                  disabled={effectiveViewOnly}
                  onClick={() => sessionRef.current?.setPrivacyMode(!privacyEnabled, false)}
                >
                  <Shield size={13} aria-hidden="true" />
                  <span>{zh ? "隐私黑屏" : "Privacy"}</span>
                </Button>
              )}
              <Button
                type="button"
                className="pl-btn"
                aria-pressed={fullscreen}
                onClick={async () => {
                  if (document.fullscreenElement) await document.exitFullscreen();
                  else await document.documentElement.requestFullscreen();
                }}
              >
                <Maximize2 size={13} aria-hidden="true" />
                <span>{t("web.fullscreen")}</span>
              </Button>
            </div>

            <div style={{ display: "grid", gap: "8px" }}>
              <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
                <Keyboard size={13} aria-hidden="true" />
                <span>{zh ? "一键向被控端发送系统组合键" : "Send Special Key Combinations"}</span>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                {(
                  [
                    ["ctrl_alt_del", "Ctrl+Alt+Del"],
                    ["alt_f4", "Alt+F4"],
                    ["win_key", "Win / Super"],
                    ["esc", "Esc"],
                  ] as const
                ).map(([action, label]) => (
                  <Button
                    key={action}
                    type="button"
                    className="pl-btn"
                    disabled={effectiveViewOnly}
                    onClick={() => {
                      sessionRef.current?.sendControl({ type: "special_key", action });
                      announce(zh ? `已发送 ${label}` : `Sent ${label}`);
                    }}
                  >
                    {label}
                  </Button>
                ))}
              </div>
            </div>

            {hostInfo?.displays && hostInfo.displays.length > 0 && (
              <div style={{ display: "grid", gap: "6px" }}>
                <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
                  <Monitor size={13} aria-hidden="true" />
                  <span>{zh ? "切换远端显示器" : "Switch Remote Display"}</span>
                </div>
                <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                  {hostInfo.displays.map((d) => (
                    <Button
                      key={d.display_id}
                      type="button"
                      className={activeDisplayId === d.display_id ? "pl-btn pl-btn-primary" : "pl-btn"}
                      style={{ fontSize: "11.5px", padding: "4px 9px" }}
                      disabled={effectiveViewOnly}
                      onClick={() => sessionRef.current?.switchDisplay(d.display_id)}
                    >
                      {d.name || `${zh ? "显示器" : "Display"} ${d.display_id}`} · {d.width}×{d.height}
                    </Button>
                  ))}
                </div>
              </div>
            )}

            <div style={{ display: "grid", gap: "6px" }}>
              <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
                <Power size={13} aria-hidden="true" />
                <span>{zh ? "远端电源操作（需被控端开启授权，二次点击确认）" : "Remote Power (requires Host permission, click twice to confirm)"}</span>
              </div>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
                {(
                  [
                    ["lock", zh ? "锁屏" : "Lock"],
                    ["sleep", zh ? "休眠" : "Sleep"],
                    ["restart", zh ? "重启" : "Restart"],
                    ["shutdown", zh ? "关机" : "Shutdown"],
                  ] as const
                ).map(([action, label]) => {
                  const armed = confirmPowerAction === action;
                  return (
                    <Button
                      key={action}
                      type="button"
                      className={armed ? "pl-btn pl-btn-danger" : "pl-btn"}
                      style={{ fontSize: "11.5px", padding: "4px 9px" }}
                      disabled={effectiveViewOnly || !hostPerms.allow_remote_power}
                      onClick={() => {
                        if (!armed) {
                          setConfirmPowerAction(action);
                          return;
                        }
                        setConfirmPowerAction(null);
                        sessionRef.current?.sendRemotePower(action, false);
                      }}
                    >
                      {armed ? (zh ? `确认${label}?` : `Confirm ${label}?`) : label}
                    </Button>
                  );
                })}
              </div>
            </div>

            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                {zh ? "动态分辨率与帧率" : "Live Resolution & FPS"}
              </span>
              <Select
                className="pl-select"
                value={liveRes}
                onChange={(ev) => {
                  setLiveRes(ev.target.value);
                  applyLiveStreamConfig(ev.target.value, liveBitrateMbps);
                }}
              >
                <option value="1280x720@30">720p (16:9) @ 30 FPS</option>
                <option value="1280x720@60">720p (16:9) @ 60 FPS</option>
                <option value="1280x800@60">1280×800 (16:10) @ 60 FPS</option>
                <option value="1920x1080@30">1080p (16:9) @ 30 FPS</option>
                <option value="1920x1080@60">1080p (16:9) @ 60 FPS</option>
                <option value="1920x1200@60">1920×1200 (16:10) @ 60 FPS</option>
                <option value="2560x1080@60">2560×1080 (21:9) @ 60 FPS</option>
                <option value="2560x1440@60">1440p (16:9) @ 60 FPS</option>
              </Select>
            </label>

            <label style={{ display: "grid", gap: "6px" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12px" }}>
                <span style={{ color: "var(--text-secondary)" }}>{zh ? "实时目标码率" : "Live Target Bitrate"}</span>
                <span className="font-mono" style={{ color: "var(--accent-primary)" }}>{liveBitrateMbps} Mbps</span>
              </div>
              <Slider
                className="pl-range"
                min={2}
                max={60}
                value={liveBitrateMbps}
                aria-valuetext={`${liveBitrateMbps} Mbps`}
                style={
                  {
                    "--range-val": liveBitrateMbps,
                    "--range-min": 2,
                    "--range-max": 60,
                  } as React.CSSProperties
                }
                onChange={(ev) => setLiveBitrateMbps(Number(ev.target.value))}
                onPointerUp={() => applyLiveStreamConfig(liveRes, liveBitrateMbps)}
                onKeyUp={() => applyLiveStreamConfig(liveRes, liveBitrateMbps)}
                onBlur={() => applyLiveStreamConfig(liveRes, liveBitrateMbps)}
              />
            </label>
          </div>
        )}

        {toolTab === "files" && (
          <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-files" style={{ display: "grid", gap: "10px" }}>
            <div
              style={{
                display: "grid",
                gap: "8px",
                padding: "10px 12px",
                borderRadius: "10px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
              }}
            >
              <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "6px", justifyContent: "space-between" }}>
                <div className="font-mono" style={{ fontSize: "12px", color: "var(--text-secondary)", overflowWrap: "anywhere" }}>
                  {remotePath ? `/${remotePath}` : `/ (${remoteRootLabel})`}
                </div>
                <div style={{ display: "flex", gap: "6px", flexWrap: "wrap" }}>
                  {remotePath && (
                    <Button
                      type="button"
                      className="pl-btn"
                      style={{ padding: "3px 8px", fontSize: "11.5px" }}
                      disabled={!filesEnabled}
                      onClick={() => {
                        const parent = remotePath.includes("/") ? remotePath.slice(0, remotePath.lastIndexOf("/")) : "";
                        void listFiles(parent);
                      }}
                    >
                      <ArrowUp size={12} aria-hidden="true" />
                      <span>..</span>
                    </Button>
                  )}
                  <Button
                    type="button"
                    className="pl-btn"
                    style={{ padding: "3px 8px", fontSize: "11.5px" }}
                    disabled={!filesEnabled}
                    onClick={() => void listFiles(remotePath)}
                  >
                    <RefreshCw size={12} aria-hidden="true" />
                    <span>{remoteBrowserLoading ? (zh ? "加载中…" : "Loading…") : zh ? "刷新" : "Refresh"}</span>
                  </Button>
                </div>
              </div>

              <div style={{ display: "flex", gap: "6px" }}>
                <Input
                  type="text"
                  className="pl-input"
                  disabled={!filesEnabled}
                  value={newRemoteFolder}
                  onChange={(ev) => setNewRemoteFolder(ev.target.value)}
                  aria-label={zh ? "新建远端文件夹名称" : "New remote folder name"}
                  placeholder={zh ? "在当前远端目录新建文件夹…" : "New remote folder name…"}
                  style={{ flex: 1, padding: "4px 8px", fontSize: "12px" }}
                />
                <Button
                  type="button"
                  className="pl-btn"
                  style={{ padding: "4px 10px", fontSize: "12px" }}
                  disabled={!filesEnabled || !newRemoteFolder.trim() || remoteBrowserLoading}
                  onClick={async () => {
                    const name = newRemoteFolder.trim().replace(/^\/+|\/+$/g, "");
                    if (!name) return;
                    const target = remotePath ? `${remotePath}/${name}` : name;
                    const revision = browserRevision.current;
                    const res = await sessionRef.current?.remoteMkdir(target);
                    if (revision !== browserRevision.current) return;
                    if (res?.ok) {
                      setNewRemoteFolder(value => value === newRemoteFolder ? "" : value);
                      setRemoteBrowserError(null);
                      void listFiles(remotePath);
                    } else if (res) {
                      setRemoteBrowserError(res.error ?? (zh ? "新建文件夹失败" : "Mkdir failed"));
                    }
                  }}
                >
                  <FolderPlus size={12} aria-hidden="true" />
                  <span>{zh ? "新建" : "Mkdir"}</span>
                </Button>
              </div>

              {remoteBrowserError && (
                <div role="alert" style={{ fontSize: "11.5px", color: "var(--status-danger)", overflowWrap: "anywhere" }}>
                  {fileMessage(remoteBrowserError, zh)}
                </div>
              )}

              {remoteEntries.length > 0 && (
                <div style={{ maxBlockSize: "190px", overflowY: "auto", display: "grid", gap: "4px" }}>
                  {remoteEntries.map((ent) => (
                    <div
                      key={ent.rel_path}
                      className="pl-web-file-row"
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: "8px",
                        padding: "5px 8px",
                        borderRadius: "7px",
                        background: "var(--bg-surface-hover)",
                        fontSize: "12px",
                      }}
                    >
                      {ent.is_dir ? (
                        <Button
                          type="button"
                          className="pl-btn pl-btn-ghost"
                          style={{ padding: "2px 4px", fontSize: "12px", fontWeight: 600 }}
                          disabled={!filesEnabled}
                          onClick={() => void listFiles(ent.rel_path)}
                        >
                          <Folder size={13} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                          <span title={ent.name} style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>{ent.name}</span>
                        </Button>
                      ) : (
                        <span
                          className="font-mono"
                          style={{
                            display: "inline-flex",
                            alignItems: "center",
                            gap: "6px",
                            overflow: "hidden",
                            textOverflow: "ellipsis",
                            whiteSpace: "nowrap",
                          }}
                        >
                          <FileText size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} aria-hidden="true" />
                          <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ent.name}</span>
                          <span style={{ color: "var(--text-secondary)", fontSize: "11px", flexShrink: 0 }}>
                            {formatByteSize(ent.size_bytes)}
                          </span>
                        </span>
                      )}
                      <div style={{ display: "flex", gap: "4px", flexShrink: 0 }}>
                        {!ent.is_dir && (
                          <Button
                            type="button"
                            className="pl-btn"
                            disabled={!filesEnabled}
                            style={{ padding: "2px 7px", fontSize: "11px" }}
                            onClick={() => {
                              sessionRef.current?.downloadRemoteFile(ent.rel_path);
                              announce(zh ? `正在下载 ${ent.name}` : `Downloading ${ent.name}`);
                            }}
                          >
                            <Download size={11} aria-hidden="true" />
                            <span>{zh ? "下载" : "Pull"}</span>
                          </Button>
                        )}
                        {hostInfo?.allow_file_browser_delete !== false && (
                          <Button
                            type="button"
                            disabled={!filesEnabled || remoteBrowserLoading}
                            className={confirmDeletePath === ent.rel_path ? "pl-btn pl-btn-danger" : "pl-btn pl-btn-ghost"}
                            style={{
                              padding: "2px 7px",
                              fontSize: "11px",
                              color: confirmDeletePath === ent.rel_path ? undefined : "var(--status-danger)",
                            }}
                            onClick={async () => {
                              if (confirmDeletePath !== ent.rel_path) {
                                setConfirmDeletePath(ent.rel_path);
                                return;
                              }
                              setConfirmDeletePath(null);
                              const revision = browserRevision.current;
                              const res = await sessionRef.current?.remoteDelete(ent.rel_path);
                              if (revision !== browserRevision.current) return;
                              if (res?.ok) {
                                setRemoteBrowserError(null);
                                void listFiles(remotePath);
                              } else if (res) {
                                setRemoteBrowserError(res.error ?? (zh ? "删除被拒绝" : "Delete denied"));
                              }
                            }}
                          >
                            <Trash2 size={11} aria-hidden="true" />
                            <span>
                              {confirmDeletePath === ent.rel_path
                                ? zh
                                  ? "确认?"
                                  : "Confirm?"
                                : zh
                                  ? "删"
                                  : "Del"}
                            </span>
                          </Button>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
            </div>

            <FileTransferPanel
              disabled={!filesEnabled}
              items={fileItems.map(item => item.detail ? { ...item, detail: fileMessage(item.detail, zh) } : item)}
              compact
              onSelectFiles={(files) => {
                const targetDir = remoteBrowserOpened ? `@browse:${remotePath}` : "";
                for (const f of files) {
                  void sessionRef.current?.sendFile(f, targetDir);
                }
              }}
              onCancelTransfer={(id) => sessionRef.current?.cancelFileTransfer(Number(id))}
            />
          </div>
        )}

        {toolTab === "text" && (
          <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-text" style={{ display: "grid", gap: "10px" }}>
            <Textarea
              rows={4}
              value={manualText}
              onChange={(ev) => setManualText(ev.target.value)}
              aria-label={zh ? "剪贴板文本" : "Clipboard text"}
              placeholder={zh ? "输入 UTF-8 文本…" : "Enter UTF-8 text…"}
              style={{
                width: "100%",
                padding: "8px 10px",
                borderRadius: "8px",
                border: "1px solid var(--border-strong)",
                background: "var(--bg-input)",
                color: "var(--text-primary)",
                fontFamily: "var(--font-mono)",
                fontSize: "12.5px",
              }}
            />
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
              <label className="pl-btn" style={{ cursor: hostPerms.allow_clipboard ? "pointer" : "not-allowed", opacity: hostPerms.allow_clipboard ? 1 : 0.5 }}>
                <ImageIcon size={13} aria-hidden="true" />
                <span>{zh ? "推送 PNG 图片" : "Push PNG"}</span>
                <Input
                  type="file"
                  accept="image/png"
                  disabled={!hostPerms.allow_clipboard}
                  style={{ display: "none" }}
                  onChange={async (ev) => {
                    const f = ev.target.files?.[0];
                    ev.target.value = "";
                    if (!f) return;
                    const buf = new Uint8Array(await f.arrayBuffer());
                    sessionRef.current?.sendClipboardImage(buf);
                    announce(
                      zh
                        ? `已推送图片至被控端剪贴板 (${formatByteSize(buf.length)})`
                        : "PNG pushed to Host clipboard",
                    );
                  }}
                />
              </label>
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
                <Button
                  type="button"
                  className="pl-btn"
                  disabled={!hostPerms.allow_clipboard}
                  onClick={() => {
                    if (!manualText) return;
                    sessionRef.current?.sendControl({ type: "clipboard", text: manualText });
                    announce(zh ? "已同步到被控端剪贴板" : "Synced to Host clipboard");
                  }}
                >
                  {t("web.sync_clip_btn")}
                </Button>
                <Button
                  type="button"
                  className="pl-btn pl-btn-primary"
                  disabled={effectiveViewOnly}
                  onClick={() => {
                    if (!manualText) return;
                    sessionRef.current?.sendControl({ type: "asr_text", text: manualText });
                    setManualText("");
                    announce(zh ? "已注入 UTF-8 文本到被控端焦点" : "Injected UTF-8 into Host focus");
                  }}
                >
                  {t("web.inject_btn")}
                </Button>
              </div>
            </div>
            {remoteClipImgUrl && (
              <div style={{ display: "grid", gap: "6px" }}>
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: "11.5px", color: "var(--text-secondary)" }}>
                  <span>{zh ? "收到被控端图片剪贴板" : "Received Host PNG Clipboard"}</span>
                  <a href={remoteClipImgUrl} download="prismlink-clipboard.png" className="pl-btn" style={{ padding: "2px 8px", fontSize: "11px" }}>
                    {zh ? "下载 PNG" : "Save PNG"}
                  </a>
                </div>
                <img
                  src={remoteClipImgUrl}
                  alt={zh ? "远端图片剪贴板预览" : "Remote clipboard preview"}
                  style={{ maxInlineSize: "100%", maxBlockSize: "140px", objectFit: "contain", borderRadius: "8px", border: "1px solid var(--border-subtle)" }}
                />
              </div>
            )}
            {remoteClip && (
              <pre
                className="font-mono"
                style={{
                  margin: 0,
                  padding: "8px",
                  borderRadius: "8px",
                  background: "var(--bg-input)",
                  border: "1px solid var(--border-subtle)",
                  fontSize: "12px",
                  maxBlockSize: "90px",
                  overflow: "auto",
                  whiteSpace: "pre-wrap",
                }}
              >
                {remoteClip}
              </pre>
            )}
          </div>
        )}

        {toolTab === "chat" && (
          <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-chat" style={{ display: "grid", gap: "10px" }}>
            <div
              style={{
                display: "grid",
                gap: "6px",
                maxBlockSize: "260px",
                minBlockSize: "120px",
                overflowY: "auto",
                padding: "8px",
                borderRadius: "8px",
                background: "var(--bg-input)",
                border: "1px solid var(--border-subtle)",
              }}
            >
              {chatMessages.length === 0 ? (
                <div style={{ fontSize: "12px", color: "var(--text-secondary)", textAlign: "center", padding: "24px 0" }}>
                  {zh ? "暂无聊天消息，可与被控端操作者实时沟通" : "No messages yet. Chat directly with the host operator."}
                </div>
              ) : (
                chatMessages.map((m) => (
                  <div
                    key={m.id}
                    style={{
                      display: "grid",
                      gap: "3px",
                      padding: "8px 10px",
                      borderRadius: "10px",
                      maxInlineSize: "88%",
                      justifySelf: m.fromHost ? "start" : "end",
                      border: m.fromHost ? "1px solid var(--border-subtle)" : "1px solid var(--accent-primary)",
                      background: m.fromHost ? "var(--bg-elevated)" : "var(--accent-soft)",
                      fontSize: "12.5px",
                    }}
                  >
                    <div
                      style={{
                        fontSize: "11px",
                        color: m.fromHost ? "var(--status-lan)" : "var(--accent-text)",
                        fontWeight: 600,
                      }}
                    >
                      {m.fromHost ? (zh ? `被控端 · ${m.sender}` : `Host · ${m.sender}`) : m.sender}
                    </div>
                    <div style={{ whiteSpace: "pre-wrap", wordBreak: "break-word", lineHeight: 1.45 }}>{m.text}</div>
                  </div>
                ))
              )}
            </div>
            <div style={{ display: "flex", gap: "6px" }}>
              <Input
                type="text"
                className="pl-input"
                value={chatDraft}
                onChange={(ev) => setChatDraft(ev.target.value)}
                aria-label={zh ? "聊天消息" : "Chat message"}
                placeholder={zh ? "输入消息并回车发送…" : "Message (Enter to send)"}
                style={{ flex: 1, fontSize: "12.5px" }}
                onKeyDown={(ev) => {
                  if (isChatSubmitKey(ev.nativeEvent)) submitChat();
                }}
              />
              <Button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={!canSubmitChat}
                onClick={submitChat}
              >
                <Send size={13} aria-hidden="true" />
                <span>{zh ? "发送" : "Send"}</span>
              </Button>
            </div>
          </div>
        )}
      </dialog>
    </main>
  );
};

export default WebRemoteView;
