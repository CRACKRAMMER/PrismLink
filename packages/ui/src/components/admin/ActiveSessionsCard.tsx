import React from "react";
import { Check, PowerOff } from "lucide-react";
import { Button } from "../../controls";
import { usePrismUi } from "../../i18n";
import type { ActiveSessionInfo } from "../../types";

export interface ActiveSessionsCardProps {
  zh: boolean;
  sessions: ActiveSessionInfo[];
  busy: boolean;
  canGrantControl: boolean;
  onGrantControl?: (session: ActiveSessionInfo) => void;
  onDisconnect: (sessionId: string) => void;
}

export const ActiveSessionsCard: React.FC<ActiveSessionsCardProps> = ({
  zh,
  sessions,
  busy,
  canGrantControl,
  onGrantControl,
  onDisconnect,
}) => {
  const { t } = usePrismUi();
  return (
    <section className="pl-section">
      <h3 className="pl-section-title">{t("admin.sessions.heading")}</h3>
      {sessions.length > 0 ? (
        <div style={{ display: "grid", gap: "8px" }}>
          {sessions.map((sess) => (
            <div
              key={sess.session_id}
              style={{
                display: "grid",
                gap: "8px",
                padding: "10px 12px",
                borderRadius: "9px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
              }}
            >
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
                <div>
                  <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                    <span style={{ fontWeight: 600, fontSize: "13px" }}>{sess.client_name}</span>
                    <span
                      className="font-mono"
                      style={{
                        padding: "1px 6px",
                        borderRadius: "999px",
                        fontSize: "10.5px",
                        fontWeight: 600,
                        background:
                          sess.transport === "webrtc-str0m" ? "var(--status-p2p-soft)" : "var(--accent-soft)",
                        color: sess.transport === "webrtc-str0m" ? "var(--status-p2p)" : "var(--accent-text)",
                      }}
                    >
                      {sess.transport === "webrtc-str0m" ? "WebRTC" : "Native"}
                    </span>
                    {sess.is_controller !== undefined && (
                      <span
                        style={{
                          padding: "1px 7px",
                          borderRadius: "999px",
                          fontSize: "10.5px",
                          fontWeight: 620,
                          background: sess.is_controller ? "var(--status-lan-soft)" : "var(--status-derp-soft)",
                          color: sess.is_controller ? "var(--status-lan)" : "var(--status-derp)",
                        }}
                      >
                        {sess.is_controller
                          ? zh
                            ? "主控端"
                            : "Controller"
                          : zh
                            ? "观看中"
                            : "Observer"}
                      </span>
                    )}
                  </div>
                  <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {sess.link_profile} · {sess.peer_addr}
                  </div>
                </div>
                <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                  {!sess.is_controller && canGrantControl && onGrantControl && (
                    <Button
                      type="button"
                      className="pl-btn pl-btn-primary"
                      disabled={busy}
                      onClick={() => onGrantControl(sess)}
                    >
                      <Check size={13} aria-hidden="true" />
                      <span>{zh ? "设为控端" : "Grant Control"}</span>
                    </Button>
                  )}
                  <Button
                    type="button"
                    className="pl-btn pl-btn-danger"
                    disabled={busy}
                    onClick={() => onDisconnect(sess.session_id)}
                  >
                    <PowerOff size={13} aria-hidden="true" />
                    <span>{t("admin.sessions.disconnect")}</span>
                  </Button>
                </div>
              </div>
            </div>
          ))}
        </div>
      ) : (
        <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>{t("admin.sessions.none")}</div>
      )}
    </section>
  );
};
