import React, { useCallback, useEffect, useRef, useState } from "react";
import {
  Camera,
  CameraOff,
  Clipboard,
  Eye,
  FileUp,
  Globe,
  Keyboard,
  Maximize2,
  Mic,
  MicOff,
  MousePointer,
  Plug,
  PowerOff,
  SlidersHorizontal,
  Type,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import {
  ErrorGuideCard,
  FileTransferPanel,
  PinSixBox,
  PresetSelector,
  PrismLinkLogo,
  type FileTransferItemDto,
  type HumanErrorGuide,
  type ScenePresetId,
  translateErrorToGuide,
  usePrismUi,
} from "@prismlink/ui";
import { PrismLinkWebRtcSession, type HostStatusInfo } from "./webrtc";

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

const WebRemoteView: React.FC = () => {
  const { locale, setLocale, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const videoRef = useRef<HTMLVideoElement | null>(null);
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const sessionRef = useRef<PrismLinkWebRtcSession | null>(null);

  const [hostInfo, setHostInfo] = useState<HostStatusInfo | null>(null);
  const [pin, setPin] = useState("");
  const [preset, setPreset] = useState<ScenePresetId>("fps_competitive");
  const [connecting, setConnecting] = useState(false);
  const [connState, setConnState] = useState<string>("idle");
  const [telemetry, setTelemetry] = useState("IDLE · WebRTC");
  const [errorGuide, setErrorGuide] = useState<HumanErrorGuide | null>(null);
  const [pointerLocked, setPointerLocked] = useState(false);
  const [fullscreen, setFullscreen] = useState(false);
  const [audioEnabled, setAudioEnabled] = useState(false);
  const [micEnabled, setMicEnabled] = useState(false);
  const [cameraEnabled, setCameraEnabled] = useState(false);
  const [viewOnly, setViewOnly] = useState(false);
  const [liveBitrateMbps, setLiveBitrateMbps] = useState(20);
  const [liveRes, setLiveRes] = useState("1920x1080@60");
  const [fileItems, setFileItems] = useState<FileTransferItemDto[]>([]);
  const [manualText, setManualText] = useState("");
  const [remoteClip, setRemoteClip] = useState("");
  const [liveStatus, setLiveStatus] = useState("");
  const lastAnnounceRef = useRef("");
  const statusTimerRef = useRef<number | null>(null);

  const insecure = typeof window !== "undefined" && !window.isSecureContext;

  const announce = useCallback((msg: string) => {
    if (statusTimerRef.current) window.clearTimeout(statusTimerRef.current);
    let text = msg;
    if (text === lastAnnounceRef.current) text += "\u00A0";
    lastAnnounceRef.current = text;
    setLiveStatus(text);
    statusTimerRef.current = window.setTimeout(() => setLiveStatus(""), 2800);
  }, []);

  // Read `#pin=XXXXXX` fragment on load (strip immediately from URL) & support preview hashes
  useEffect(() => {
    const hash = window.location.hash;
    const m = /^#pin=(\d{6})$/.exec(hash);
    if (m) {
      setPin(m[1]);
      window.history.replaceState(null, "", window.location.pathname + window.location.search);
    }
    void PrismLinkWebRtcSession.fetchStatus().then(setHostInfo);
    if (hash === "#preview=tools") {
      setCameraEnabled(true);
      setFileItems([
        {
          id: "preview-1",
          filename: "phase7-report.pdf",
          direction: "upload",
          bytesTransferred: 2_450_000,
          totalBytes: 2_450_000,
          status: "completed",
          sha256Verified: true,
        },
      ]);
      window.setTimeout(() => {
        const el = document.getElementById("web-files-drawer") as (HTMLDialogElement & { showPopover?: () => void }) | null;
        el?.showPopover?.();
      }, 60);
    } else if (dialogRef.current && !dialogRef.current.open) {
      dialogRef.current.showModal();
    }
  }, []);

  useEffect(() => {
    const session = new PrismLinkWebRtcSession({
      onRemoteStream(stream) {
        const vid = videoRef.current;
        if (vid) {
          vid.srcObject = stream;
          void vid.play().catch(() => announce("Click video or Audio button to start playback"));
        }
      },
      onStateChange(state) {
        setConnState(state);
        if (state === "connected") {
          announce("WebRTC stream connected");
        } else if (state !== "connecting" && state !== "new") {
          setTelemetry(`WebRTC · ${state.toUpperCase()}`);
        }
      },
      onRemoteClipboardText(text) {
        setRemoteClip(text);
        if (navigator.clipboard?.writeText) {
          void navigator.clipboard
            .writeText(text)
            .then(() => announce("Host clipboard synced"))
            .catch(() => announce("Received Host text (open Text/Paste drawer)"));
        }
      },
      onTelemetry(stats) {
        setTelemetry(
          `${stats.codecLabel} · ${stats.rttMs.toFixed(1)}ms · ${stats.fps.toFixed(0)} FPS · ${stats.bitrateMbps.toFixed(1)} Mbps`,
        );
      },
      onCameraStatus(active, detail) {
        setCameraEnabled(active);
        if (detail) announce(`Camera: ${detail}`);
      },
      onFileTransferUpdate(u) {
        setFileItems((prev) => {
          const id = String(u.transferId);
          const nextItem: FileTransferItemDto = {
            id,
            filename: u.filename,
            direction: "upload",
            bytesTransferred: u.bytesTransferred,
            totalBytes: u.totalBytes,
            status: u.status,
            sha256Verified: u.sha256Verified,
            detail: u.detail,
          };
          const idx = prev.findIndex((x) => x.id === id);
          if (idx >= 0) {
            const copy = [...prev];
            copy[idx] = nextItem;
            return copy;
          }
          return [nextItem, ...prev];
        });
      },
    });
    sessionRef.current = session;
    return () => {
      session.disconnect();
    };
  }, [announce]);

  useEffect(() => {
    const bar = toolbarRef.current;
    if (!bar || "focusGroup" in HTMLElement.prototype) return;
    const items = Array.from(bar.querySelectorAll<HTMLButtonElement>("button"));
    items.forEach((b, idx) => {
      b.tabIndex = idx === 0 ? 0 : -1;
    });
    const onFocusIn = (ev: FocusEvent) => {
      const target = ev.target as HTMLButtonElement;
      if (items.includes(target)) {
        items.forEach((b) => {
          b.tabIndex = b === target ? 0 : -1;
        });
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      const idx = items.indexOf(document.activeElement as HTMLButtonElement);
      if (idx < 0) return;
      let next = idx;
      if (ev.key === "ArrowRight") next = (idx + 1) % items.length;
      else if (ev.key === "ArrowLeft") next = (idx - 1 + items.length) % items.length;
      else if (ev.key === "Home") next = 0;
      else if (ev.key === "End") next = items.length - 1;
      else return;
      ev.preventDefault();
      items[next]?.focus();
    };
    bar.addEventListener("focusin", onFocusIn);
    bar.addEventListener("keydown", onKeyDown);
    return () => {
      bar.removeEventListener("focusin", onFocusIn);
      bar.removeEventListener("keydown", onKeyDown);
    };
  }, []);

  useEffect(() => {
    const onPointerLock = () => {
      const locked = document.pointerLockElement === videoRef.current;
      setPointerLocked(locked);
      announce(locked ? "Mouse locked (Esc to release)" : "Mouse released");
    };
    const onFullscreen = () => setFullscreen(Boolean(document.fullscreenElement));
    const onKeyDown = (ev: KeyboardEvent) => {
      if (viewOnly || document.pointerLockElement !== videoRef.current) return;
      ev.preventDefault();
      sessionRef.current?.sendControl({ type: "key", code: ev.code, pressed: true });
    };
    const onKeyUp = (ev: KeyboardEvent) => {
      if (viewOnly || document.pointerLockElement !== videoRef.current) return;
      ev.preventDefault();
      sessionRef.current?.sendControl({ type: "key", code: ev.code, pressed: false });
    };
    document.addEventListener("pointerlockchange", onPointerLock);
    document.addEventListener("fullscreenchange", onFullscreen);
    window.addEventListener("keydown", onKeyDown);
    window.addEventListener("keyup", onKeyUp);
    return () => {
      document.removeEventListener("pointerlockchange", onPointerLock);
      document.removeEventListener("fullscreenchange", onFullscreen);
      window.removeEventListener("keydown", onKeyDown);
      window.removeEventListener("keyup", onKeyUp);
    };
  }, [announce, viewOnly]);

  const handleConnect = async (overridePin?: string) => {
    const code = (overridePin ?? pin).replace(/\D/g, "");
    if (code.length !== 6 || !sessionRef.current) return;
    setConnecting(true);
    setErrorGuide(null);
    setConnState("connecting");
    setTelemetry("Negotiating WebRTC SDP…");
    const params = presetToWebParams(preset);
    try {
      await sessionRef.current.connect({
        pin: code,
        codec: params.codec,
        bitrateKbps: params.bitrateKbps,
      });
      dialogRef.current?.close();
      announce("Connected to PrismLink Host");
    } catch (err) {
      setConnState("idle");
      const msg = err instanceof Error ? err.message : String(err);
      setErrorGuide(translateErrorToGuide(msg, locale));
    } finally {
      setConnecting(false);
    }
  };

  const applyLiveStreamConfig = (resSpec: string, mbps: number) => {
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
      style={{
        position: "relative",
        inlineSize: "100%",
        blockSize: "100dvh",
        overflow: "hidden",
        display: "grid",
        placeItems: "center",
        background: "#050608",
      }}
    >
      <video
        ref={videoRef}
        id="remote-video"
        autoPlay
        playsInline
        muted={!audioEnabled}
        aria-label="Remote desktop video stream"
        onMouseMove={(ev) => {
          if (!viewOnly && document.pointerLockElement === videoRef.current) {
            if (ev.movementX !== 0 || ev.movementY !== 0) {
              sessionRef.current?.sendControl({
                type: "mouse_rel",
                dx: ev.movementX,
                dy: ev.movementY,
              });
            }
          }
        }}
        onMouseDown={(ev) => {
          if (viewOnly) return;
          const vid = videoRef.current;
          if (!vid) return;
          if (document.pointerLockElement !== vid) {
            const rect = vid.getBoundingClientRect();
            const nx = rect.width > 0 ? (ev.clientX - rect.left) / rect.width : 0.5;
            const ny = rect.height > 0 ? (ev.clientY - rect.top) / rect.height : 0.5;
            sessionRef.current?.sendControl({ type: "mouse_abs", x: nx, y: ny });
          }
          sessionRef.current?.sendControl({
            type: "mouse_btn",
            button: ev.button + 1,
            pressed: true,
          });
        }}
        onMouseUp={(ev) => {
          if (viewOnly) return;
          sessionRef.current?.sendControl({
            type: "mouse_btn",
            button: ev.button + 1,
            pressed: false,
          });
        }}
        onWheel={(ev) => {
          if (!viewOnly && document.pointerLockElement === videoRef.current) {
            sessionRef.current?.sendControl({
              type: "mouse_scroll",
              dx: Math.sign(ev.deltaX),
              dy: -Math.sign(ev.deltaY),
            });
          }
        }}
        style={{
          inlineSize: "100%",
          blockSize: "100%",
          objectFit: "contain",
          background: "#000",
        }}
      />

      {insecure && (
        <aside
          style={{
            position: "fixed",
            insetBlockStart: "12px",
            insetInlineStart: "12px",
            maxInlineSize: "min(36rem, calc(100vw - 16rem))",
            padding: "8px 12px",
            borderRadius: "10px",
            border: "1px solid var(--status-derp)",
            background: "var(--bg-hud-glass)",
            backdropFilter: "blur(10px)",
            color: "var(--status-derp)",
            fontSize: "12px",
            zIndex: 20,
          }}
        >
          {t("web.insecure_warn")}
        </aside>
      )}

      {/* Top-center minimalist magnetic micro-pill with Red ● CAM privacy indicator & VIEW badge */}
      <div
        className="font-mono"
        aria-live="off"
        style={{
          position: "fixed",
          insetBlockStart: "12px",
          insetInlineStart: "50%",
          transform: "translateX(-50%)",
          display: "inline-flex",
          alignItems: "center",
          gap: "8px",
          padding: "5px 12px",
          borderRadius: "999px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-hud-glass)",
          backdropFilter: "blur(12px)",
          fontSize: "12px",
          color: "var(--text-primary)",
          opacity: pointerLocked ? 0.35 : 0.95,
          zIndex: 25,
          pointerEvents: "none",
        }}
      >
        <span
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
        <span>{telemetry}</span>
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
            ● CAM
          </span>
        )}
        {viewOnly && (
          <span
            style={{
              padding: "1px 7px",
              borderRadius: "999px",
              background: "var(--status-derp-soft)",
              color: "var(--status-derp)",
              fontWeight: 700,
              fontSize: "11px",
            }}
          >
            VIEW
          </span>
        )}
      </div>

      {/* Bottom WAI-ARIA Toolbar Dock */}
      <div
        ref={toolbarRef}
        role="toolbar"
        {...({ focusgroup: "toolbar wrap" } as Record<string, string>)}
        aria-label="PrismLink Web stream controls"
        aria-controls="remote-video"
        style={{
          position: "fixed",
          insetBlockEnd: "16px",
          insetInlineStart: "50%",
          transform: "translateX(-50%)",
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          gap: "6px",
          padding: "6px 10px",
          borderRadius: "12px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-hud-glass)",
          backdropFilter: "blur(14px)",
          inlineSize: "max-content",
          maxInlineSize: "calc(100vw - 24px)",
          justifyContent: "center",
          zIndex: 25,
        }}
      >
        <div role="group" aria-label="Session" style={{ display: "inline-flex", gap: "4px" }}>
          <button
            type="button"
            className="pl-btn"
            onClick={() => {
              setErrorGuide(null);
              if (dialogRef.current && !dialogRef.current.open) dialogRef.current.showModal();
            }}
          >
            <Plug size={14} aria-hidden="true" />
            <span>{t("hosts.connect")}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            aria-pressed={pointerLocked}
            disabled={viewOnly}
            onClick={() => {
              if (document.pointerLockElement === videoRef.current) {
                document.exitPointerLock();
              } else if (videoRef.current?.requestPointerLock) {
                void videoRef.current.requestPointerLock();
              }
            }}
          >
            <MousePointer size={14} aria-hidden="true" />
            <span>{t("web.lock_mouse")}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            aria-pressed={viewOnly}
            onClick={() => {
              const next = !viewOnly;
              setViewOnly(next);
              sessionRef.current?.sendControl({ type: "view_only", enabled: next });
              announce(next ? (zh ? "已开启仅观看模式" : "View-Only enabled") : zh ? "已恢复远端控制" : "Input control restored");
            }}
          >
            <Eye size={14} aria-hidden="true" />
            <span>{zh ? "仅观看" : "View-Only"}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            aria-pressed={fullscreen}
            onClick={async () => {
              if (document.fullscreenElement) await document.exitFullscreen();
              else await document.documentElement.requestFullscreen();
            }}
          >
            <Maximize2 size={14} aria-hidden="true" />
            <span>{t("web.fullscreen")}</span>
          </button>
        </div>

        <span
          role="separator"
          aria-orientation="vertical"
          style={{ inlineSize: "1px", blockSize: "20px", borderInlineStart: "1px solid var(--border-subtle)" }}
        />

        <div role="group" aria-label="Media and Collaboration" style={{ display: "inline-flex", gap: "4px" }}>
          <button
            type="button"
            className="pl-btn"
            aria-pressed={audioEnabled}
            onClick={() => {
              const next = !audioEnabled;
              setAudioEnabled(next);
              if (videoRef.current) videoRef.current.muted = !next;
              announce(next ? "Audio enabled" : "Audio muted");
            }}
          >
            {audioEnabled ? <Volume2 size={14} aria-hidden="true" /> : <VolumeX size={14} aria-hidden="true" />}
            <span>{t("web.audio")}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            aria-pressed={micEnabled}
            onClick={async () => {
              try {
                const enabled = await sessionRef.current?.setMicrophoneEnabled(!micEnabled);
                setMicEnabled(Boolean(enabled));
                announce(enabled ? "Microphone active (AEC)" : "Microphone muted");
              } catch (err) {
                setMicEnabled(false);
                announce(err instanceof Error ? err.message : "Microphone unavailable");
              }
            }}
          >
            {micEnabled ? <Mic size={14} aria-hidden="true" /> : <MicOff size={14} aria-hidden="true" />}
            <span>{t("web.mic")}</span>
          </button>
          <button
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
            {cameraEnabled ? <Camera size={14} aria-hidden="true" /> : <CameraOff size={14} aria-hidden="true" />}
            <span>{zh ? "摄像头" : "Camera"}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            {...({ popovertarget: "web-files-drawer" } as Record<string, string>)}
          >
            <FileUp size={14} aria-hidden="true" />
            <span>{zh ? "文件传输" : "Files"}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            {...({ popovertarget: "web-keys-drawer" } as Record<string, string>)}
          >
            <SlidersHorizontal size={14} aria-hidden="true" />
            <span>{zh ? "组合键/画质" : "Keys / Quality"}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            onClick={async () => {
              try {
                const txt = await navigator.clipboard.readText();
                if (!txt) {
                  announce("Clipboard empty");
                  return;
                }
                sessionRef.current?.sendControl({ type: "clipboard", text: txt });
                announce("Clipboard pushed to Host");
              } catch {
                announce("Use Text / Paste drawer in non-HTTPS");
              }
            }}
          >
            <Clipboard size={14} aria-hidden="true" />
            <span>{t("web.push_clip")}</span>
          </button>
          <button
            type="button"
            className="pl-btn"
            {...({ popovertarget: "web-text-drawer" } as Record<string, string>)}
          >
            <Type size={14} aria-hidden="true" />
            <span>{t("web.text_drawer")}</span>
          </button>
        </div>

        <span
          role="separator"
          aria-orientation="vertical"
          style={{ inlineSize: "1px", blockSize: "20px", borderInlineStart: "1px solid var(--border-subtle)" }}
        />

        <button
          type="button"
          className="pl-btn pl-btn-danger"
          onClick={() => {
            sessionRef.current?.disconnect();
            if (videoRef.current) videoRef.current.srcObject = null;
            setMicEnabled(false);
            setCameraEnabled(false);
            setConnState("idle");
            setTelemetry("IDLE · WebRTC");
            announce("Disconnected");
          }}
        >
          <PowerOff size={14} aria-hidden="true" />
          <span>{t("web.disconnect")}</span>
        </button>
      </div>

      {/* Outside-toolbar live region */}
      <p
        role="status"
        className="pl-live-toast font-mono"
        data-visible={liveStatus ? "true" : "false"}
        style={{
          position: "fixed",
          insetBlockEnd: "74px",
          insetInlineStart: "50%",
          transform: "translateX(-50%)",
          margin: 0,
          padding: "5px 12px",
          borderRadius: "8px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-hud-glass)",
          color: "var(--accent-primary)",
          fontSize: "12px",
          zIndex: 26,
        }}
      >
        {liveStatus}
      </p>

      {/* Native Modal <dialog>: 6-Box PIN Connect */}
      <dialog ref={dialogRef} className="pl-dialog" aria-labelledby="web-pair-title">
        <div style={{ display: "grid", gap: "18px", padding: "22px 24px" }}>
          <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
            <div style={{ display: "inline-flex", alignItems: "center", gap: "8px" }}>
              <PrismLinkLogo size={24} />
              <span
                style={{
                  padding: "3px 8px",
                  borderRadius: "var(--radius-md)",
                  background: "var(--accent-soft)",
                  color: "var(--accent-text)",
                  fontWeight: 700,
                  fontSize: "11px",
                  letterSpacing: "0.08em",
                }}
              >
                PRISMLINK WEB
              </span>
            </div>
            <div style={{ display: "flex", alignItems: "center", gap: "4px" }}>
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                onClick={() => setLocale(locale === "zh-CN" ? "en" : "zh-CN")}
                style={{ padding: "4px 8px", fontSize: "12px" }}
              >
                <Globe size={13} aria-hidden="true" />
                <span>{locale === "zh-CN" ? "EN" : "中文"}</span>
              </button>
              <button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={t("common.close")}
                onClick={() => dialogRef.current?.close()}
                style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
              >
                <X size={15} aria-hidden="true" />
              </button>
            </div>
          </div>

          <div>
            <h2 id="web-pair-title" style={{ margin: 0, fontSize: "18px", fontWeight: 650 }}>
              {t("web.connect_title")}
            </h2>
            <p style={{ margin: "4px 0 0", fontSize: "12.5px", color: "var(--text-secondary)" }}>
              {hostInfo
                ? `${hostInfo.host_name} (${hostInfo.platform_os}) · ${hostInfo.codecs.join(", ")}`
                : t("web.connect_sub")}
            </p>
          </div>

          <div style={{ display: "grid", gap: "10px" }}>
            <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{t("pin.subtitle")}</div>
            <PinSixBox
              value={pin}
              onChange={setPin}
              onComplete={(six) => void handleConnect(six)}
              disabled={connecting}
              error={Boolean(errorGuide)}
            />
          </div>

          <div style={{ display: "flex", justifyContent: "center" }}>
            <PresetSelector value={preset} onChange={setPreset} compact />
          </div>

          {errorGuide && (
            <ErrorGuideCard
              guide={errorGuide}
              onDismiss={() => setErrorGuide(null)}
              onPrimaryAction={(kind) => {
                if (kind === "switch_saver") setPreset("mobile_saver");
                setErrorGuide(null);
              }}
            />
          )}

          <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
            <button type="button" className="pl-btn" onClick={() => dialogRef.current?.close()}>
              {t("pin.cancel")}
            </button>
            <button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={connecting || pin.length !== 6}
              onClick={() => void handleConnect()}
            >
              {connecting ? t("pin.verifying") : t("pin.submit")}
            </button>
          </div>
        </div>
      </dialog>

      {/* Popover 1: File Transfer Panel */}
      <dialog
        id="web-files-drawer"
        className="pl-dialog pl-popover"
        {...({ popover: "manual" } as Record<string, string>)}
        aria-labelledby="web-files-title"
        style={{ padding: "18px 20px" }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <h3 id="web-files-title" style={{ margin: 0, fontSize: "14.5px", fontWeight: 600 }}>
            {zh ? "文件传输（24 KB 限速 + SHA-256 校验）" : "File Transfer (24 KB Paced + SHA-256)"}
          </h3>
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            {...({ popovertarget: "web-files-drawer", popovertargetaction: "hide" } as Record<string, string>)}
            aria-label={t("common.close")}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <FileTransferPanel
          items={fileItems}
          compact
          onSelectFiles={(files) => {
            for (const f of files) {
              void sessionRef.current?.sendFile(f);
            }
          }}
          onCancelTransfer={(id) => sessionRef.current?.cancelFileTransfer(Number(id))}
        />
      </dialog>

      {/* Popover 2: Special Keys & Live Quality Reconfigure */}
      <dialog
        id="web-keys-drawer"
        className="pl-dialog pl-popover"
        {...({ popover: "manual" } as Record<string, string>)}
        aria-labelledby="web-keys-title"
        style={{ padding: "18px 20px" }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <h3 id="web-keys-title" style={{ margin: 0, fontSize: "14.5px", fontWeight: 600 }}>
            {zh ? "特殊系统组合键与实时画质热调" : "Special Keys & Live Stream Quality"}
          </h3>
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            {...({ popovertarget: "web-keys-drawer", popovertargetaction: "hide" } as Record<string, string>)}
            aria-label={t("common.close")}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </button>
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
              <button
                key={action}
                type="button"
                className="pl-btn"
                disabled={viewOnly}
                onClick={() => {
                  sessionRef.current?.sendControl({ type: "special_key", action });
                  announce(`Sent ${label}`);
                }}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        <label style={{ display: "grid", gap: "6px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "动态分辨率与帧率" : "Live Resolution & FPS"}
          </span>
          <select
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
          </select>
        </label>

        <label style={{ display: "grid", gap: "6px" }}>
          <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12px" }}>
            <span style={{ color: "var(--text-secondary)" }}>{zh ? "实时目标码率" : "Live Target Bitrate"}</span>
            <span className="font-mono" style={{ color: "var(--accent-primary)" }}>{liveBitrateMbps} Mbps</span>
          </div>
          <input
            type="range"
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
            onChange={(ev) => {
              const v = Number(ev.target.value);
              setLiveBitrateMbps(v);
              applyLiveStreamConfig(liveRes, v);
            }}
          />
        </label>
      </dialog>

      {/* Popover 3: Manual Clipboard / UTF-8 Text Injection */}
      <dialog
        id="web-text-drawer"
        className="pl-dialog pl-popover"
        {...({ popover: "manual" } as Record<string, string>)}
        aria-labelledby="web-drawer-title"
        style={{ padding: "18px 20px" }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <h3 id="web-drawer-title" style={{ margin: 0, fontSize: "14.5px", fontWeight: 600 }}>
            {t("web.text_drawer")}
          </h3>
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            {...({
              popovertarget: "web-text-drawer",
              popovertargetaction: "hide",
            } as Record<string, string>)}
            aria-label={t("common.close")}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </button>
        </div>
        <textarea
          rows={4}
          value={manualText}
          onChange={(ev) => setManualText(ev.target.value)}
          placeholder="UTF-8…"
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
        <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
          <button
            type="button"
            className="pl-btn"
            onClick={() => {
              if (!manualText) return;
              sessionRef.current?.sendControl({ type: "clipboard", text: manualText });
              announce("Synced to Host clipboard");
            }}
          >
            {t("web.sync_clip_btn")}
          </button>
          <button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={viewOnly}
            onClick={() => {
              if (!manualText) return;
              sessionRef.current?.sendControl({ type: "asr_text", text: manualText });
              setManualText("");
              announce("Injected UTF-8 into Host focus");
            }}
          >
            {t("web.inject_btn")}
          </button>
        </div>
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
      </dialog>
    </main>
  );
};

export default WebRemoteView;
