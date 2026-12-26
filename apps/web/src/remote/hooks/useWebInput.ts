import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { PrismLinkWebRtcSession } from "../../webrtc";
import { mapClientToVideoNorm, type WebInputMode } from "../types";

export interface UseWebInputOptions {
  sessionRef: React.RefObject<PrismLinkWebRtcSession | null>;
  videoRef: React.RefObject<HTMLVideoElement | null>;
  toolbarRef: React.RefObject<HTMLDivElement | null>;
  connState: string;
  effectiveViewOnly: boolean;
  whiteboardActive: boolean;
  hasPendingHandoff: boolean;
  activeDisplayId: number;
  zh: boolean;
  announce: (msg: string) => void;
}

export function useWebInput({
  sessionRef,
  videoRef,
  toolbarRef,
  connState,
  effectiveViewOnly,
  whiteboardActive,
  hasPendingHandoff,
  activeDisplayId,
  zh,
  announce,
}: UseWebInputOptions) {
  const zhRef = useRef(zh);
  zhRef.current = zh;

  const [pointerLocked, setPointerLocked] = useState(false);
  const [inputMode, setInputMode] = useState<WebInputMode>("direct");
  const [fullscreen, setFullscreen] = useState(false);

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
  }, [cancelTouchGesture, sessionRef]);

  const resetZoom = useCallback(() => {
    setZoomScale(1);
    setPanOffset({ x: 0, y: 0 });
  }, []);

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
      try {
        if (document.querySelector(":popover-open, dialog[open]")) {
          return true;
        }
      } catch {
        if (document.querySelector("dialog[open]")) {
          return true;
        }
      }
      return false;
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (effectiveViewOnly || whiteboardActive || hasPendingHandoff || ev.isComposing || ev.keyCode === 229) return;
      const locked = document.pointerLockElement === videoRef.current;
      const directActive = !locked && inputMode === "direct" && connState === "connected" && !isTypingInUi(ev.target);
      if (!locked && !directActive) return;
      ev.preventDefault();
      pressedKeysRef.current.add(ev.code);
      sessionRef.current?.sendControl({ type: "key", code: ev.code, pressed: true });
    };
    const onKeyUp = (ev: KeyboardEvent) => {
      const wasHeld = pressedKeysRef.current.delete(ev.code);
      if (
        (effectiveViewOnly || whiteboardActive || hasPendingHandoff || ev.isComposing || ev.keyCode === 229) &&
        !wasHeld
      ) {
        return;
      }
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
  }, [
    announce,
    connState,
    effectiveViewOnly,
    hasPendingHandoff,
    inputMode,
    releaseAllHeldWebInputs,
    sessionRef,
    toolbarRef,
    videoRef,
    whiteboardActive,
  ]);

  const togglePointerLock = () => {
    if (document.pointerLockElement === videoRef.current) {
      document.exitPointerLock();
      setInputMode("direct");
      announce(zhRef.current ? "已切换办公直点模式（无需锁鼠）" : "Direct Office Mode active");
    } else if (inputMode === "direct" && videoRef.current?.requestPointerLock) {
      setInputMode("lock");
      void videoRef.current.requestPointerLock();
    } else {
      setInputMode("direct");
    }
  };

  const exitPointerLockIfActive = () => {
    if (document.pointerLockElement === videoRef.current) {
      document.exitPointerLock();
    }
  };

  const toggleFullscreen = async () => {
    if (document.fullscreenElement) await document.exitFullscreen();
    else await document.documentElement.requestFullscreen();
  };

  const videoHandlers: Pick<
    React.VideoHTMLAttributes<HTMLVideoElement>,
    | "onPointerDown"
    | "onContextMenu"
    | "onMouseMove"
    | "onMouseDown"
    | "onWheel"
    | "onTouchStart"
    | "onTouchMove"
    | "onTouchCancel"
    | "onTouchEnd"
  > = {
    onPointerDown: (ev) => {
      // Touch gestures already synthesize the remote click on touchend.
      // Cancel browser compatibility mouse events without suppressing a real mouse.
      if (ev.pointerType === "touch") ev.preventDefault();
    },
    onContextMenu: (ev) => {
      if (connState === "connected") ev.preventDefault();
    },
    onMouseMove: (ev) => {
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
    },
    onMouseDown: (ev) => {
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
    },
    onWheel: (ev) => {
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
    },
    onTouchStart: (ev) => {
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
    },
    onTouchMove: (ev) => {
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
    },
    onTouchCancel: cancelTouchGesture,
    onTouchEnd: (ev) => {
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
    },
  };

  return {
    pointerLocked,
    inputMode,
    fullscreen,
    zoomScale,
    panOffset,
    resetZoom,
    releaseAllHeldWebInputs,
    togglePointerLock,
    exitPointerLockIfActive,
    toggleFullscreen,
    videoHandlers,
  };
}
