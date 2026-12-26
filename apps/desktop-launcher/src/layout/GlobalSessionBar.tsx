import React from "react";
import { X } from "lucide-react";
import { Button, usePrismUi } from "@prismlink/ui";
import type { PendingApprovalState } from "../hooks/useSessionLifecycle";
import type { LauncherActiveSessionInfo } from "../tauriBridge";

export interface GlobalSessionBarProps {
  zh: boolean;
  pendingApproval: PendingApprovalState | null;
  activeSessions: LauncherActiveSessionInfo[];
  onCancelPendingApproval: () => void;
  onFocusSession: (sessionId: string) => void;
  onDisconnectSession: (sessionId: string) => void;
}

export const GlobalSessionBar: React.FC<GlobalSessionBarProps> = ({
  zh,
  pendingApproval,
  activeSessions,
  onCancelPendingApproval,
  onFocusSession,
  onDisconnectSession,
}) => {
  const { t } = usePrismUi();
  if (!pendingApproval && activeSessions.length === 0) return null;
  return (
    <div style={{ padding: "12px 24px 0", display: "grid", gap: "8px", maxInlineSize: "1280px", inlineSize: "100%", marginInline: "auto" }}>
      {pendingApproval && (
        <div className="pl-global-bar" data-tone="approval" role="status">
          <div style={{ fontSize: "13px" }}>
            <strong>{pendingApproval.hostName}</strong> —{" "}
            {zh
              ? `正在等待被控端操作者审批本次接入请求（剩余 ${pendingApproval.remainingSecs} 秒）…`
              : `Waiting for host operator to approve this connection (${pendingApproval.remainingSecs}s left)…`}
          </div>
          <Button type="button" className="pl-btn" onClick={onCancelPendingApproval}>
            {t("pin.cancel")}
          </Button>
        </div>
      )}

      {activeSessions.length > 0 && (
        <div className="pl-global-bar" data-tone="sessions">
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px", fontSize: "12.5px" }}>
            <span className="pl-status-radar" data-live="true" style={{ color: "var(--status-lan)" }} aria-hidden="true" />
            <span style={{ fontWeight: 600 }}>
              {zh ? `活动远控会话 (${activeSessions.length})` : `Active Sessions (${activeSessions.length})`}
            </span>
            {activeSessions.map((s) => (
              <span
                key={s.sessionId}
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: "6px",
                  padding: "3px 9px",
                  borderRadius: "999px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-surface)",
                  fontSize: "12px",
                }}
              >
                <Button
                  type="button"
                  onClick={() => onFocusSession(s.sessionId)}
                  title={zh ? `点击切换回「${s.hostName}」远控窗口` : `Focus ${s.hostName} stream window`}
                  style={{
                    border: "none",
                    background: "transparent",
                    padding: 0,
                    color: "inherit",
                    font: "inherit",
                    fontWeight: 540,
                    cursor: "pointer",
                  }}
                >
                  {s.hostName}
                </Button>
                {s.state === "connecting" && (
                  <span style={{ fontSize: "10.5px", color: "var(--status-derp)", fontWeight: 600 }}>
                    {zh ? "连接中…" : "Connecting…"}
                  </span>
                )}
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  aria-label={zh ? `断开 ${s.hostName}` : `Disconnect ${s.hostName}`}
                  style={{ padding: "0 2px", minInlineSize: "18px", minBlockSize: "18px" }}
                  onClick={() => onDisconnectSession(s.sessionId)}
                >
                  <X size={11} aria-hidden="true" />
                </Button>
              </span>
            ))}
          </div>
        </div>
      )}
    </div>
  );
};
