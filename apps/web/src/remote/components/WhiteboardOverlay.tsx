import React from "react";
import { Sparkles, Trash2, Undo2, X } from "lucide-react";
import { Button } from "@prismlink/ui";
import { WHITEBOARD_COLORS, type WhiteboardTool } from "../types";

export interface WhiteboardOverlayProps {
  canvasRef: React.RefObject<HTMLCanvasElement | null>;
  connState: string;
  active: boolean;
  tool: WhiteboardTool;
  colorIdx: number;
  zh: boolean;
  onSelectTool: (tool: WhiteboardTool) => void;
  onSelectColor: (idx: number) => void;
  onPointerDown: (ev: React.PointerEvent<HTMLCanvasElement>) => void;
  onPointerMove: (ev: React.PointerEvent<HTMLCanvasElement>) => void;
  onPointerUp: () => void;
  onUndo: () => void;
  onClear: () => void;
  onClose: () => void;
}

export const WhiteboardOverlay: React.FC<WhiteboardOverlayProps> = ({
  canvasRef,
  connState,
  active,
  tool,
  colorIdx,
  zh,
  onSelectTool,
  onSelectColor,
  onPointerDown,
  onPointerMove,
  onPointerUp,
  onUndo,
  onClear,
  onClose,
}) => (
  <>
    {/* Transparent Screen Whiteboard & Laser Pointer Overlay */}
    <canvas
      ref={canvasRef}
      aria-label={zh ? "屏幕标注白板层" : "Screen whiteboard overlay"}
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
      style={{
        position: "absolute",
        inset: 0,
        inlineSize: "100%",
        blockSize: "100%",
        pointerEvents: connState === "connected" && active ? "auto" : "none",
        zIndex: 18,
      }}
    />

    {connState === "connected" && active && (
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
            className={tool === toolId ? "pl-btn pl-btn-primary" : "pl-btn"}
            style={{ padding: "3px 8px", fontSize: "11.5px" }}
            onClick={() => onSelectTool(toolId)}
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
              onClick={() => onSelectColor(idx)}
              style={{
                inlineSize: "18px",
                blockSize: "18px",
                borderRadius: "50%",
                background: c.css,
                border: colorIdx === idx ? "2px solid #fff" : "1px solid rgba(255,255,255,0.25)",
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
          onClick={onUndo}
        >
          <Undo2 size={12} aria-hidden="true" />
          <span>{zh ? "撤销" : "Undo"}</span>
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-danger"
          style={{ padding: "3px 8px", fontSize: "11.5px" }}
          onClick={onClear}
        >
          <Trash2 size={12} aria-hidden="true" />
          <span>{zh ? "清屏" : "Clear"}</span>
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          style={{ padding: "3px 7px", fontSize: "11.5px" }}
          aria-label={zh ? "关闭白板" : "Close whiteboard"}
          onClick={onClose}
        >
          <X size={13} aria-hidden="true" />
        </Button>
      </div>
    )}
  </>
);
