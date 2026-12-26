import React from "react";
import { Button } from "@prismlink/ui";
import type { WebControlState } from "../../webrtc";

export interface ControlRoleBarProps {
  controlState: WebControlState;
  zh: boolean;
  onRequestHandoff: () => void;
  onReleaseControl: () => void;
}

export const ControlRoleBar: React.FC<ControlRoleBarProps> = ({
  controlState,
  zh,
  onRequestHandoff,
  onReleaseControl,
}) => (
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
            onClick={onRequestHandoff}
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
          onClick={onReleaseControl}
        >
          {zh ? "释放控制权" : "Release"}
        </Button>
      </>
    )}
  </div>
);
