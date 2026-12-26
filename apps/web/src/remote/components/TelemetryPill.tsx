import React, { useEffect, useState } from "react";
import { Camera, Eye, Gamepad2, RotateCcw } from "lucide-react";
import { Button } from "@prismlink/ui";
import type { WebTelemetrySample } from "../types";

export interface TelemetryPillProps {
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
export const TelemetryPill: React.FC<TelemetryPillProps> = React.memo(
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
