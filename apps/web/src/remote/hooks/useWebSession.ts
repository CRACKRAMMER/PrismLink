import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import {
  translateErrorToGuide,
  type FileTransferItemDto,
  type HumanErrorGuide,
  type Locale,
  type ScenePresetId,
  type useToast,
} from "@prismlink/ui";
import {
  PrismLinkWebRtcSession,
  type HostStatusInfo,
  type WebAnnotationEvent,
  type WebChatMessage,
  type WebControlState,
  type WebFileBrowserEntry,
  type WebSessionPermissions,
} from "../../webrtc";
import {
  DEFAULT_HOST_PERMS,
  fileMessage,
  formatByteSize,
  presetToWebParams,
  type PendingHandoff,
  type WebAuthMode,
  type WebTelemetrySample,
  type WebToolTab,
} from "../types";

export interface UseWebSessionOptions {
  sessionRef: React.MutableRefObject<PrismLinkWebRtcSession | null>;
  videoRef: React.RefObject<HTMLVideoElement | null>;
  toolsPopoverRef: React.RefObject<HTMLDialogElement | null>;
  toolTab: WebToolTab;
  setToolTab: React.Dispatch<React.SetStateAction<WebToolTab>>;
  previewTools: boolean;
  setPreviewTools: React.Dispatch<React.SetStateAction<boolean>>;
  locale: Locale;
  zh: boolean;
  t: (key: string, vars?: Record<string, string | number>) => string;
  toast: ReturnType<typeof useToast>;
  onResetRef: React.RefObject<() => void>;
  onReleaseInputsRef: React.RefObject<() => void>;
  onReleasePadsRef: React.RefObject<() => void>;
  onAnnotationRef: React.RefObject<(ev: WebAnnotationEvent) => void>;
}

export function useWebSession({
  sessionRef,
  videoRef,
  toolsPopoverRef,
  toolTab,
  setToolTab,
  previewTools,
  setPreviewTools,
  locale,
  zh,
  t,
  toast,
  onResetRef,
  onReleaseInputsRef,
  onReleasePadsRef,
  onAnnotationRef,
}: UseWebSessionOptions) {
  const zhRef = useRef(zh);
  zhRef.current = zh;
  const activeToolTabRef = useRef<WebToolTab>(toolTab);
  activeToolTabRef.current = toolTab;
  const connectingRef = useRef(false);
  const insecureWarnShownRef = useRef(false);

  // Telemetry pub/sub (keeps 500ms stats ticks isolated to TelemetryPill)
  const telemetryListenersRef = useRef<Set<(sample: WebTelemetrySample) => void>>(new Set());
  const telemetrySampleRef = useRef<WebTelemetrySample>({ text: zh ? "空闲 · WebRTC" : "Idle · WebRTC" });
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

  // Connection & authentication state
  const [hostInfo, setHostInfo] = useState<HostStatusInfo | null>(null);
  const [pin, setPin] = useState("");
  const [authMode, setAuthMode] = useState<WebAuthMode>("pin");
  const [pinAutoFocus, setPinAutoFocus] = useState(true);
  const [pinHasError, setPinHasError] = useState(false);
  const [unattendedPassword, setUnattendedPassword] = useState("");
  const [preset, setPreset] = useState<ScenePresetId>("fps_competitive");
  const [connecting, setConnecting] = useState(false);
  const [connState, setConnState] = useState<string>("idle");
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);

  // Media, permissions & multi-client control state
  const [audioEnabled, setAudioEnabled] = useState(false);
  const [micEnabled, setMicEnabled] = useState(false);
  const [cameraEnabled, setCameraEnabled] = useState(false);
  const [viewOnly, setViewOnly] = useState(false);
  const [hostPerms, setHostPerms] = useState<WebSessionPermissions>(DEFAULT_HOST_PERMS);
  const [controlState, setControlState] = useState<WebControlState | null>(null);
  const [pendingHandoff, setPendingHandoff] = useState<PendingHandoff | null>(null);
  const [handoffNowMs, setHandoffNowMs] = useState<number>(() => Date.now());
  const [activeDisplayId, setActiveDisplayId] = useState<number>(0);
  const [privacyEnabled, setPrivacyEnabled] = useState(false);
  const [confirmPowerAction, setConfirmPowerAction] = useState<string | null>(null);
  const [liveBitrateMbps, setLiveBitrateMbps] = useState(20);
  const [liveRes, setLiveRes] = useState("1920x1080@60");
  const lastCommittedLiveConfigRef = useRef<{ res: string; mbps: number } | null>(null);

  // File browser & transfers state
  const [fileItems, setFileItems] = useState<FileTransferItemDto[]>([]);
  const [remotePath, setRemotePath] = useState("");
  const [remoteRootLabel, setRemoteRootLabel] = useState("Host");
  const [remoteEntries, setRemoteEntries] = useState<WebFileBrowserEntry[]>([]);
  const [remoteBrowserOpened, setRemoteBrowserOpened] = useState(false);
  const [confirmDeletePath, setConfirmDeletePath] = useState<string | null>(null);
  const [remoteBrowserError, setRemoteBrowserError] = useState<string | null>(null);
  const [remoteBrowserLoading, setRemoteBrowserLoading] = useState(false);
  const [newRemoteFolder, setNewRemoteFolder] = useState("");
  const [dragHovering, setDragHovering] = useState(false);
  const remotePathRef = useRef("");
  const remoteBrowserOpenedRef = useRef(false);
  const browserRevision = useRef(0);
  const listing = useRef<"idle" | "loading" | "refresh">("idle");

  // Clipboard state
  const [manualText, setManualText] = useState("");
  const [remoteClip, setRemoteClip] = useState("");
  const [remoteClipImgUrl, setRemoteClipImgUrl] = useState<string | null>(null);
  const remoteClipImgUrlRef = useRef<string | null>(null);
  remoteClipImgUrlRef.current = remoteClipImgUrl;

  // Session Chat state
  const [chatMessages, setChatMessages] = useState<WebChatMessage[]>([]);
  const [chatDraft, setChatDraft] = useState("");
  const [chatUnread, setChatUnread] = useState(0);

  const hostViewOnly = hostPerms.view_only || controlState?.your_role === "observer";
  const effectiveViewOnly = viewOnly || hostViewOnly || !hostPerms.allow_keyboard_mouse;
  const filesEnabled = !viewOnly && !hostViewOnly && hostPerms.allow_file_transfer && connState === "connected";
  const insecure = typeof window !== "undefined" && !window.isSecureContext;
  const canSubmitChat = connState === "connected" && Boolean(chatDraft.trim());

  useEffect(() => {
    if (!confirmDeletePath) return;
    const timer = window.setTimeout(() => setConfirmDeletePath(null), 5000);
    return () => window.clearTimeout(timer);
  }, [confirmDeletePath]);

  useEffect(() => {
    if (!pendingHandoff) return;
    setHandoffNowMs(Date.now());
    const timer = window.setInterval(() => {
      const now = Date.now();
      setHandoffNowMs(now);
      if (now >= pendingHandoff.expiresAt) {
        setPendingHandoff(null);
      }
    }, 250);
    return () => window.clearInterval(timer);
  }, [pendingHandoff]);

  useEffect(() => {
    remotePathRef.current = remotePath;
    remoteBrowserOpenedRef.current = remoteBrowserOpened;
  }, [remotePath, remoteBrowserOpened]);

  const listFiles = useCallback(
    async (path: string) => {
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
    },
    [sessionRef],
  );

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
        {
          name: "architecture-v2.pdf",
          rel_path: "architecture-v2.pdf",
          is_dir: false,
          size_bytes: 2_450_000,
          modified_unix_secs: 0,
        },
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
  }, [publishTelemetry, setPreviewTools, setToolTab, toolsPopoverRef]);

  const resetSessionState = useCallback(() => {
    onResetRef.current();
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
    setHostPerms({ ...DEFAULT_HOST_PERMS });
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
  }, [onResetRef, resetBrowser, videoRef]);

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
        setChatMessages((prev) => {
          if (prev.some((existing) => existing.id === msg.id)) return prev;
          return [...prev.slice(-199), msg];
        });
        const pop = toolsPopoverRef.current;
        const isOpen = pop ? pop.matches(":popover-open") && activeToolTabRef.current === "chat" : false;
        if (!isOpen && !msg.isSelf) {
          setChatUnread((c) => c + 1);
        }
      },
      onAnnotationEvent(ev) {
        onAnnotationRef.current(ev);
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
          const active = copy.filter((item) => item.status === "active");
          const queued = copy.filter((item) => item.status === "queued");
          const history = copy.filter((item) => item.status !== "active" && item.status !== "queued");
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
      onReleaseInputsRef.current();
      session.disconnect();
    };
  }, [
    announce,
    listFiles,
    onAnnotationRef,
    onReleaseInputsRef,
    publishTelemetry,
    resetBrowser,
    resetSessionState,
    sessionRef,
    toolsPopoverRef,
    videoRef,
  ]);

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
      if (err instanceof DOMException && err.name === "AbortError") {
        announce(zhRef.current ? "已取消连接" : "Connection cancelled");
      } else {
        const msg = err instanceof Error ? err.message : String(err);
        setErrorGuide(translateErrorToGuide(msg, locale));
      }
    } finally {
      connectingRef.current = false;
      setConnecting(false);
    }
  };

  const handleCancelConnect = () => {
    sessionRef.current?.disconnect();
    connectingRef.current = false;
    setConnecting(false);
    setConnState("idle");
    setErrorGuide(null);
    publishTelemetry(zhRef.current ? "空闲 · WebRTC" : "Idle · WebRTC");
  };

  const handleDisconnect = () => {
    sessionRef.current?.disconnect();
    resetSessionState();
    setPreviewTools(false);
    setConnState("idle");
    publishTelemetry(zh ? "空闲 · WebRTC" : "Idle · WebRTC");
    announce(zh ? "已断开远控连接" : "Disconnected");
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

  const toggleAudio = () => {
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
  };

  const toggleMic = async () => {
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
      announce(err instanceof Error ? err.message : zh ? "麦克风不可用" : "Microphone unavailable");
    }
  };

  const toggleCamera = async () => {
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
  };

  const toggleViewOnly = () => {
    const next = !viewOnly;
    // Once view_only arrives, older hosts ignore input releases.
    if (next) {
      onReleaseInputsRef.current();
      onReleasePadsRef.current();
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
  };

  const togglePrivacy = () => {
    sessionRef.current?.setPrivacyMode(!privacyEnabled, false);
  };

  const sendSpecialKey = (action: "ctrl_alt_del" | "alt_f4" | "win_key" | "esc", label: string) => {
    sessionRef.current?.sendControl({ type: "special_key", action });
    announce(zh ? `已发送 ${label}` : `Sent ${label}`);
  };

  const switchDisplay = (displayId: number) => {
    sessionRef.current?.switchDisplay(displayId);
  };

  const handlePowerAction = (action: "lock" | "sleep" | "restart" | "shutdown") => {
    if (confirmPowerAction !== action) {
      setConfirmPowerAction(action);
      return;
    }
    setConfirmPowerAction(null);
    sessionRef.current?.sendRemotePower(action, false);
  };

  const pushSystemClipboard = async () => {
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
  };

  const pushPngFile = async (file: File) => {
    const buf = new Uint8Array(await file.arrayBuffer());
    sessionRef.current?.sendClipboardImage(buf);
    announce(
      zh
        ? `已推送图片至被控端剪贴板 (${formatByteSize(buf.length)})`
        : "PNG pushed to Host clipboard",
    );
  };

  const syncManualClipboard = () => {
    if (!manualText) return;
    sessionRef.current?.sendControl({ type: "clipboard", text: manualText });
    announce(zh ? "已同步到被控端剪贴板" : "Synced to Host clipboard");
  };

  const injectManualText = () => {
    if (!manualText) return;
    sessionRef.current?.sendControl({ type: "asr_text", text: manualText });
    setManualText("");
    announce(zh ? "已注入 UTF-8 文本到被控端焦点" : "Injected UTF-8 into Host focus");
  };

  const mkdirRemote = async () => {
    if (!filesEnabled || remoteBrowserLoading) return;
    const name = newRemoteFolder.trim().replace(/^\/+|\/+$/g, "");
    if (!name) return;
    const target = remotePath ? `${remotePath}/${name}` : name;
    const revision = browserRevision.current;
    const submitted = newRemoteFolder;
    const res = await sessionRef.current?.remoteMkdir(target);
    if (revision !== browserRevision.current) return;
    if (res?.ok) {
      setNewRemoteFolder((value) => (value === submitted ? "" : value));
      setRemoteBrowserError(null);
      void listFiles(remotePath);
    } else if (res) {
      setRemoteBrowserError(res.error ?? (zh ? "新建文件夹失败" : "Mkdir failed"));
    }
  };

  const deleteRemote = async (relPath: string) => {
    if (confirmDeletePath !== relPath) {
      setConfirmDeletePath(relPath);
      return;
    }
    setConfirmDeletePath(null);
    const revision = browserRevision.current;
    const res = await sessionRef.current?.remoteDelete(relPath);
    if (revision !== browserRevision.current) return;
    if (res?.ok) {
      setRemoteBrowserError(null);
      void listFiles(remotePath);
    } else if (res) {
      setRemoteBrowserError(res.error ?? (zh ? "删除被拒绝" : "Delete denied"));
    }
  };

  const downloadRemote = (relPath: string, name: string) => {
    sessionRef.current?.downloadRemoteFile(relPath);
    announce(zh ? `正在下载 ${name}` : `Downloading ${name}`);
  };

  const uploadSelectedFiles = (files: File[]) => {
    const targetDir = remoteBrowserOpened ? `@browse:${remotePath}` : "";
    for (const f of files) {
      void sessionRef.current?.sendFile(f, targetDir);
    }
  };

  const uploadDroppedFiles = (files: FileList) => {
    const targetDir = remoteBrowserOpenedRef.current ? `@browse:${remotePathRef.current}` : "";
    for (let i = 0; i < files.length; i++) {
      const f = files.item(i);
      if (f) void sessionRef.current?.sendFile(f, targetDir);
    }
    announce(zh ? `正在上传 ${files.length} 个拖拽文件…` : `Uploading ${files.length} dropped file(s)…`);
  };

  const cancelTransfer = (id: string) => {
    sessionRef.current?.cancelFileTransfer(Number(id));
  };

  const submitChat = () => {
    if (!canSubmitChat || !sessionRef.current) return;
    sessionRef.current.sendChat(chatDraft);
    setChatDraft("");
  };

  const requestControlHandoff = () => {
    sessionRef.current?.requestControlHandoff("");
    announce(zh ? "已发送控制权接管请求" : "Control request sent");
  };

  const releaseControl = () => {
    sessionRef.current?.releaseControl();
  };

  const respondControlHandoff = (requestId: number, approve: boolean) => {
    sessionRef.current?.respondControlHandoff(requestId, approve, approve ? "approved" : "denied");
    setPendingHandoff(null);
  };

  return {
    telemetrySampleRef,
    publishTelemetry,
    subscribeTelemetry,
    announce,
    hostInfo,
    pin,
    setPin,
    authMode,
    setAuthMode,
    pinAutoFocus,
    setPinAutoFocus,
    pinHasError,
    setPinHasError,
    unattendedPassword,
    setUnattendedPassword,
    preset,
    setPreset,
    connecting,
    connState,
    audioEnabled,
    micEnabled,
    cameraEnabled,
    viewOnly,
    hostPerms,
    controlState,
    pendingHandoff,
    handoffNowMs,
    activeDisplayId,
    privacyEnabled,
    confirmPowerAction,
    setConfirmPowerAction,
    liveBitrateMbps,
    setLiveBitrateMbps,
    liveRes,
    setLiveRes,
    fileItems,
    remotePath,
    remoteRootLabel,
    remoteEntries,
    confirmDeletePath,
    remoteBrowserError,
    remoteBrowserLoading,
    newRemoteFolder,
    setNewRemoteFolder,
    dragHovering,
    setDragHovering,
    manualText,
    setManualText,
    remoteClip,
    remoteClipImgUrl,
    chatMessages,
    chatDraft,
    setChatDraft,
    chatUnread,
    setChatUnread,
    hostViewOnly,
    effectiveViewOnly,
    filesEnabled,
    insecure,
    canSubmitChat,
    handleConnect,
    handleCancelConnect,
    handleDisconnect,
    applyLiveStreamConfig,
    toggleAudio,
    toggleMic,
    toggleCamera,
    toggleViewOnly,
    togglePrivacy,
    sendSpecialKey,
    switchDisplay,
    handlePowerAction,
    pushSystemClipboard,
    pushPngFile,
    syncManualClipboard,
    injectManualText,
    listFiles,
    mkdirRemote,
    deleteRemote,
    downloadRemote,
    uploadSelectedFiles,
    uploadDroppedFiles,
    cancelTransfer,
    submitChat,
    requestControlHandoff,
    releaseControl,
    respondControlHandoff,
  };
}

export type WebSessionController = ReturnType<typeof useWebSession>;
