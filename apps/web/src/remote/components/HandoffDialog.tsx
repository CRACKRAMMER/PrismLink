import React from "react";
import { Button } from "@prismlink/ui";
import type { PendingHandoff } from "../types";

export interface HandoffDialogProps {
  pendingHandoff: PendingHandoff;
  nowMs: number;
  pointerLocked: boolean;
  zh: boolean;
  onRespond: (requestId: number, approve: boolean) => void;
}

/** Non-blocking Control Handoff Approval card anchored top-center (zero collision with top-right ToastViewport). */
export const HandoffDialog: React.FC<HandoffDialogProps> = ({
  pendingHandoff,
  nowMs,
  pointerLocked,
  zh,
  onRespond,
}) => {
  const remMs = Math.max(0, pendingHandoff.expiresAt - nowMs);
  const remSecs = Math.ceil(remMs / 1000);
  const pct = Math.max(0, Math.min(100, (remMs / 25000) * 100));

  return (
    <div
      role="alertdialog"
      aria-label={zh ? "控制权接管请求" : "Control Handoff Request"}
      style={{
        position: "fixed",
        insetBlockStart: "56px",
        insetInlineStart: "50%",
        transform: "translateX(-50%)",
        inlineSize: "min(360px, calc(100vw - 24px))",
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
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
        <span style={{ fontWeight: 650, fontSize: "13px" }}>
          {zh ? "控制权接管请求" : "Control Handoff Request"}
        </span>
        <span className="font-mono tabular-nums" style={{ fontSize: "11.5px", fontWeight: 600, color: "var(--status-derp)" }}>
          {remSecs}s
        </span>
      </div>
      <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
        {zh
          ? `「${pendingHandoff.requester_name || "其他客户端"}」请求接管此主机的控制权`
          : `${pendingHandoff.requester_name || "Another client"} is requesting control`}
      </div>
      {pointerLocked && (
        <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>
          {zh ? "鼠标当前已锁定：按 Esc 释放光标后即可点击审批。" : "Pointer is locked: press Esc to release cursor and click."}
        </div>
      )}
      <div style={{ blockSize: "4px", borderRadius: "999px", background: "var(--bg-elevated)", overflow: "hidden" }}>
        <div style={{ inlineSize: `${pct}%`, blockSize: "100%", background: "var(--accent-primary)", transition: "inline-size 200ms linear" }} />
      </div>
      <div style={{ display: "flex", gap: "8px", justifyContent: "flex-end" }}>
        <Button
          type="button"
          className="pl-btn pl-btn-danger"
          style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
          onClick={() => onRespond(pendingHandoff.request_id, false)}
        >
          {zh ? "拒绝" : "Deny"}
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          style={{ padding: "4px 10px", minBlockSize: "28px", fontSize: "12px" }}
          onClick={() => onRespond(pendingHandoff.request_id, true)}
        >
          {zh ? "同意移交" : "Approve"}
        </Button>
      </div>
    </div>
  );
};
