import React, { useLayoutEffect, useRef, useState } from "react";
import { type ThemeMode, usePrismUi, useToast } from "@prismlink/ui";
import type { PrismLinkWebRtcSession, WebAnnotationEvent } from "./webrtc";
import { setToolbarTabStop, useBarHeight } from "./webControls";
import type { WebToolTab } from "./remote/types";
import { useWebSession } from "./remote/hooks/useWebSession";
import { useWebInput } from "./remote/hooks/useWebInput";
import { useWebGamepads } from "./remote/hooks/useWebGamepads";
import { useWhiteboard } from "./remote/hooks/useWhiteboard";
import { TelemetryPill } from "./remote/components/TelemetryPill";
import { LandingAuthCard } from "./remote/components/LandingAuthCard";
import { WhiteboardOverlay } from "./remote/components/WhiteboardOverlay";
import { ControlRoleBar } from "./remote/components/ControlRoleBar";
import { HandoffDialog } from "./remote/components/HandoffDialog";
import { StreamDock } from "./remote/components/StreamDock";
import { ToolboxPopover } from "./remote/components/ToolboxPopover";

const WebRemoteView: React.FC = () => {
  const { locale, setLocale, themeMode, setThemeMode, t } = usePrismUi();
  const zh = locale === "zh-CN";
  const toast = useToast();

  const videoRef = useRef<HTMLVideoElement | null>(null);
  const toolsPopoverRef = useRef<HTMLDialogElement | null>(null);
  const toolbarRef = useRef<HTMLDivElement | null>(null);
  const restoreToggleFocus = useRef(false);
  const sessionRef = useRef<PrismLinkWebRtcSession | null>(null);
  const onResetRef = useRef<() => void>(() => {});
  const onReleaseInputsRef = useRef<() => void>(() => {});
  const onReleasePadsRef = useRef<() => void>(() => {});
  const onAnnotationRef = useRef<(ev: WebAnnotationEvent) => void>(() => {});

  const [dockCollapsed, setDockCollapsed] = useState(false);
  const [dockHovered, setDockHovered] = useState(false);
  const [toolTab, setToolTab] = useState<WebToolTab>("controls");
  const [previewTools, setPreviewTools] = useState(false);

  const cycleTheme = () => {
    const order: ThemeMode[] = ["system", "dark", "light"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  };
  const toggleLocale = () => setLocale(zh ? "en" : "zh-CN");

  const session = useWebSession({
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
  });

  const whiteboard = useWhiteboard({
    sessionRef,
    videoRef,
    activeDisplayId: session.activeDisplayId,
    effectiveViewOnly: session.effectiveViewOnly,
  });

  const input = useWebInput({
    sessionRef,
    videoRef,
    toolbarRef,
    connState: session.connState,
    effectiveViewOnly: session.effectiveViewOnly,
    whiteboardActive: whiteboard.whiteboardActive,
    hasPendingHandoff: Boolean(session.pendingHandoff),
    activeDisplayId: session.activeDisplayId,
    zh,
    announce: session.announce,
  });

  const padsEnabled =
    session.connState === "connected" && !session.viewOnly && !session.hostViewOnly && session.hostPerms.allow_gamepad;
  const gamepads = useWebGamepads({ sessionRef, padsEnabled });

  // Wire cross-hook cleanups & annotation dispatch via latest refs so the WebRTC session effect stays stable.
  onAnnotationRef.current = whiteboard.handleAnnotationEvent;
  onReleaseInputsRef.current = input.releaseAllHeldWebInputs;
  onReleasePadsRef.current = gamepads.releasePads;
  onResetRef.current = () => {
    input.releaseAllHeldWebInputs();
    gamepads.releasePads();
    whiteboard.resetWhiteboard();
    input.resetZoom();
  };

  const showStreamUi = session.connState === "connected" || previewTools;

  useLayoutEffect(() => {
    const bar = toolbarRef.current;
    if (!bar) return;
    if (restoreToggleFocus.current) {
      restoreToggleFocus.current = false;
      bar.querySelector<HTMLButtonElement>("[data-dock-toggle]")?.focus();
    }
    setToolbarTabStop(bar, document.activeElement);
  }, [session.connState, previewTools, dockCollapsed, session.effectiveViewOnly, session.hostPerms.allow_clipboard]);

  useBarHeight(toolbarRef, toolsPopoverRef, showStreamUi);

  const toggleDock = (event: React.MouseEvent<HTMLButtonElement>) => {
    restoreToggleFocus.current = event.detail === 0;
    setDockCollapsed((value) => !value);
  };

  return (
    <main
      onDragOver={(ev) => {
        if (ev.dataTransfer?.types?.includes("Files")) {
          ev.preventDefault();
          if (!session.filesEnabled) return;
          session.setDragHovering(true);
        }
      }}
      onDragLeave={(ev) => {
        if (!(ev.relatedTarget instanceof Node) || !ev.currentTarget.contains(ev.relatedTarget)) {
          session.setDragHovering(false);
        }
      }}
      onDropCapture={() => session.setDragHovering(false)}
      onDrop={(ev) => {
        const files = ev.dataTransfer?.files;
        if (!files || files.length === 0) return;
        ev.preventDefault();
        if (!session.filesEnabled) return;
        session.uploadDroppedFiles(files);
      }}
      style={{
        position: "relative",
        inlineSize: "100%",
        blockSize: "100dvh",
        overflow: "hidden",
        display: "grid",
        placeItems: "center",
        background: showStreamUi ? "#050608" : "var(--bg-canvas)",
        touchAction: "none",
      }}
    >
      <video
        ref={videoRef}
        id="remote-video"
        tabIndex={0}
        autoPlay
        playsInline
        muted={!session.audioEnabled}
        aria-label={zh ? "远端桌面视频流" : "Remote desktop video stream"}
        {...input.videoHandlers}
        style={{
          inlineSize: "100%",
          blockSize: "100%",
          objectFit: "contain",
          background: "#000",
          outline: "none",
          cursor: whiteboard.whiteboardActive ? "crosshair" : input.inputMode === "direct" ? "default" : "auto",
          transform:
            input.zoomScale > 1.02
              ? `translate(${input.panOffset.x}px, ${input.panOffset.y}px) scale(${input.zoomScale})`
              : undefined,
          transformOrigin: "center center",
        }}
      />

      <WhiteboardOverlay
        canvasRef={whiteboard.wbCanvasRef}
        connState={session.connState}
        active={whiteboard.whiteboardActive}
        tool={whiteboard.wbTool}
        colorIdx={whiteboard.wbColorIdx}
        zh={zh}
        onSelectTool={whiteboard.setWbTool}
        onSelectColor={whiteboard.setWbColorIdx}
        onPointerDown={whiteboard.onPointerDown}
        onPointerMove={whiteboard.onPointerMove}
        onPointerUp={whiteboard.onPointerUp}
        onUndo={whiteboard.undoStroke}
        onClear={whiteboard.clearStrokes}
        onClose={() => whiteboard.setWhiteboardActive(false)}
      />

      {session.dragHovering && (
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

      {!showStreamUi && (
        <LandingAuthCard
          hostInfo={session.hostInfo}
          insecure={session.insecure}
          zh={zh}
          themeMode={themeMode}
          onCycleTheme={cycleTheme}
          onToggleLocale={toggleLocale}
          t={t}
          authMode={session.authMode}
          onSelectPinAuth={(autoFocus) => {
            session.setPinAutoFocus(autoFocus);
            session.setAuthMode("pin");
          }}
          onSelectPasswordAuth={() => session.setAuthMode("password")}
          pin={session.pin}
          pinAutoFocus={session.pinAutoFocus}
          pinHasError={session.pinHasError}
          onChangePin={(nextPin) => {
            session.setPin(nextPin);
            if (session.pinHasError) session.setPinHasError(false);
          }}
          unattendedPassword={session.unattendedPassword}
          onChangePassword={session.setUnattendedPassword}
          preset={session.preset}
          onChangePreset={session.setPreset}
          connecting={session.connecting}
          onConnect={(overridePin) => void session.handleConnect(overridePin)}
          onCancelConnect={session.handleCancelConnect}
        />
      )}

      {showStreamUi && (
        <TelemetryPill
          connState={session.connState}
          pointerLocked={input.pointerLocked}
          cameraEnabled={session.cameraEnabled}
          viewOnly={session.viewOnly}
          hostForcedViewOnly={session.hostViewOnly}
          gamepadCount={gamepads.gamepadCount}
          zoomScale={input.zoomScale}
          zh={zh}
          onResetZoom={input.resetZoom}
          subscribe={session.subscribeTelemetry}
          initialSample={session.telemetrySampleRef.current}
        />
      )}

      {session.connState === "connected" &&
        session.controlState &&
        (session.controlState.your_role === "observer" || session.controlState.observer_count > 0) && (
          <ControlRoleBar
            controlState={session.controlState}
            zh={zh}
            onRequestHandoff={session.requestControlHandoff}
            onReleaseControl={session.releaseControl}
          />
        )}

      {session.connState === "connected" && session.pendingHandoff && (
        <HandoffDialog
          pendingHandoff={session.pendingHandoff}
          nowMs={session.handoffNowMs}
          pointerLocked={input.pointerLocked}
          zh={zh}
          onRespond={session.respondControlHandoff}
        />
      )}

      {showStreamUi && (
        <StreamDock
          toolbarRef={toolbarRef}
          dockCollapsed={dockCollapsed}
          dockHovered={dockHovered}
          pointerLocked={input.pointerLocked}
          effectiveViewOnly={session.effectiveViewOnly}
          audioEnabled={session.audioEnabled}
          micEnabled={session.micEnabled}
          allowClipboard={session.hostPerms.allow_clipboard}
          chatUnread={session.chatUnread}
          zh={zh}
          t={t}
          onHoverChange={setDockHovered}
          onToggleDock={toggleDock}
          onTogglePointerLock={input.togglePointerLock}
          onToggleAudio={session.toggleAudio}
          onToggleMic={() => void session.toggleMic()}
          onPushClipboard={() => void session.pushSystemClipboard()}
          onOpenFilesTab={() => setToolTab("files")}
          onToggleMorePopover={() => {
            if (toolTab === "chat") session.setChatUnread(0);
          }}
          onDisconnect={session.handleDisconnect}
        />
      )}

      <ToolboxPopover
        toolsPopoverRef={toolsPopoverRef}
        toolTab={toolTab}
        onSelectTab={(tab) => {
          setToolTab(tab);
          if (tab === "chat") session.setChatUnread(0);
        }}
        zh={zh}
        t={t}
        themeMode={themeMode}
        onCycleTheme={cycleTheme}
        onToggleLocale={toggleLocale}
        session={session}
        whiteboardActive={whiteboard.whiteboardActive}
        fullscreen={input.fullscreen}
        onToggleWhiteboard={() => {
          input.exitPointerLockIfActive();
          whiteboard.setWhiteboardActive((v) => !v);
          toolsPopoverRef.current?.hidePopover?.();
        }}
        onToggleFullscreen={() => void input.toggleFullscreen()}
      />
    </main>
  );
};

export default WebRemoteView;
