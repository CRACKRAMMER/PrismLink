import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import type { PrismLinkWebRtcSession, WebAnnotationEvent } from "../../webrtc";
import {
  WHITEBOARD_COLORS,
  argbToCss,
  getVideoBoxMetrics,
  mapClientToVideoNorm,
  type RenderedStroke,
  type WhiteboardTool,
} from "../types";

export interface UseWhiteboardOptions {
  sessionRef: React.RefObject<PrismLinkWebRtcSession | null>;
  videoRef: React.RefObject<HTMLVideoElement | null>;
  activeDisplayId: number;
  effectiveViewOnly: boolean;
}

export function useWhiteboard({
  sessionRef,
  videoRef,
  activeDisplayId,
  effectiveViewOnly,
}: UseWhiteboardOptions) {
  const [whiteboardActive, setWhiteboardActive] = useState(false);
  const [wbTool, setWbTool] = useState<WhiteboardTool>("pen");
  const [wbColorIdx, setWbColorIdx] = useState(0);
  const wbCanvasRef = useRef<HTMLCanvasElement | null>(null);
  const wbStrokesRef = useRef<RenderedStroke[]>([]);
  const wbActivePointsRef = useRef<Array<[number, number]>>([]);
  const wbDrawingRef = useRef(false);
  const wbNextStrokeIdRef = useRef(1);
  const localWbStrokeIdsRef = useRef<Set<number>>(new Set());
  const scheduleWbRenderRef = useRef<() => void>(() => {});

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
          const drawPts = (
            pts: Array<[number, number]>,
            color: string,
            widthPx: number,
            alpha: number,
            laser: boolean,
          ) => {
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
  }, [videoRef, wbColorIdx, wbTool]);

  const handleAnnotationEvent = useCallback((ev: WebAnnotationEvent) => {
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
  }, []);

  const resetWhiteboard = useCallback(() => {
    setWhiteboardActive(false);
    wbDrawingRef.current = false;
    wbActivePointsRef.current = [];
    wbStrokesRef.current = [];
    localWbStrokeIdsRef.current.clear();
    scheduleWbRenderRef.current();
  }, []);

  const onPointerDown = (ev: React.PointerEvent<HTMLCanvasElement>) => {
    if (!whiteboardActive || effectiveViewOnly) return;
    const canvas = wbCanvasRef.current;
    const vid = videoRef.current;
    if (!canvas || !vid) return;
    canvas.setPointerCapture(ev.pointerId);
    const [nx, ny] = mapClientToVideoNorm(vid, ev.clientX, ev.clientY);
    wbDrawingRef.current = true;
    wbActivePointsRef.current = [[nx, ny]];
    scheduleWbRenderRef.current();
  };

  const onPointerMove = (ev: React.PointerEvent<HTMLCanvasElement>) => {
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
  };

  const onPointerUp = () => {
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
  };

  const undoStroke = () => {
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
  };

  const clearStrokes = () => {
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
  };

  return {
    whiteboardActive,
    setWhiteboardActive,
    wbTool,
    setWbTool,
    wbColorIdx,
    setWbColorIdx,
    wbCanvasRef,
    handleAnnotationEvent,
    resetWhiteboard,
    onPointerDown,
    onPointerMove,
    onPointerUp,
    undoStroke,
    clearStrokes,
  };
}
