import React from "react";
import { Button } from "../../controls";
import type { PendingApprovalInfo } from "../../types";

export interface ApprovalsBannerProps {
  zh: boolean;
  approvals: PendingApprovalInfo[];
  busy: boolean;
  onDecide: (request: PendingApprovalInfo, choice: "control" | "view" | "reject") => void;
}

export const ApprovalsBanner: React.FC<ApprovalsBannerProps> = ({
  zh,
  approvals,
  busy,
  onDecide,
}) => {
  if (approvals.length === 0) return null;
  return (
    <section
      className="pl-section"
      style={{ borderColor: "var(--status-derp)", background: "var(--status-derp-soft)" }}
    >
      <h3 className="pl-section-title" style={{ color: "var(--status-derp)" }}>
        {zh ? `待审批接入请求 (${approvals.length})` : `Pending Connection Approvals (${approvals.length})`}
      </h3>
      <div style={{ display: "grid", gap: "8px" }}>
        {approvals.map((ap) => (
          <div
            key={ap.request_id}
            style={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "8px",
              padding: "10px 12px",
              borderRadius: "9px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-surface)",
            }}
          >
            <div>
              <div style={{ fontWeight: 600, fontSize: "13px" }}>{ap.client_name}</div>
              <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                {ap.peer_addr} · {ap.remaining_secs}s
              </div>
            </div>
            <div style={{ display: "flex", gap: "6px", flexWrap: "wrap" }}>
              <Button
                type="button"
                className="pl-btn pl-btn-primary"
                disabled={busy}
                onClick={() => onDecide(ap, "control")}
              >
                {zh ? "按已授权权限接入" : "Accept within policy"}
              </Button>
              <Button
                type="button"
                className="pl-btn"
                disabled={busy}
                onClick={() => onDecide(ap, "view")}
              >
                {zh ? "仅观看" : "View-Only"}
              </Button>
              <Button
                type="button"
                className="pl-btn pl-btn-danger"
                disabled={busy}
                onClick={() => onDecide(ap, "reject")}
              >
                {zh ? "拒绝" : "Reject"}
              </Button>
            </div>
          </div>
        ))}
      </div>
    </section>
  );
};
