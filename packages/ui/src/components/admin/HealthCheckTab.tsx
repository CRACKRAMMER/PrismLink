import React from "react";
import { Check, CheckCircle2, Copy, RefreshCw, TriangleAlert } from "lucide-react";
import { Button } from "../../controls";
import { usePrismUi } from "../../i18n";
import type { AdminHealthItem, HostAdminAdapter } from "../../types";
import { AppUpdateCard } from "../AppUpdateCard";

export interface HealthCheckTabProps {
  health: AdminHealthItem[];
  mode: "full" | "ops";
  adapter: HostAdminAdapter;
  copiedCmdId: string | null;
  onCopyCommand: (id: string, cmd: string) => void;
  onRecheck: () => void;
  onNotify: (msg: string) => void;
  onError: (msg: string) => void;
}

export const HealthCheckTab: React.FC<HealthCheckTabProps> = ({
  health,
  mode,
  adapter,
  copiedCmdId,
  onCopyCommand,
  onRecheck,
  onNotify,
  onError,
}) => {
  const { t } = usePrismUi();
  return (
    <div role="tabpanel" aria-labelledby="admin-tab-health" style={{ display: "grid", gap: "12px" }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
        <h3 style={{ margin: 0, fontSize: "15px", fontWeight: 600 }}>{t("admin.health.heading")}</h3>
        <Button type="button" className="pl-btn" onClick={onRecheck}>
          <RefreshCw size={14} aria-hidden="true" />
          <span>{t("admin.health.recheck")}</span>
        </Button>
      </div>

      <div style={{ display: "grid", gap: "10px" }}>
        {health.map((item) => {
          const color = item.ok
            ? "var(--status-lan)"
            : item.severity === "error"
              ? "var(--status-danger)"
              : "var(--status-derp)";
          const bg = item.ok
            ? "var(--status-lan-soft)"
            : item.severity === "error"
              ? "var(--status-danger-soft)"
              : "var(--status-derp-soft)";
          return (
            <article key={item.component} className="pl-section" style={{ gap: "10px", padding: "16px 18px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
                <span
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    justifyContent: "center",
                    inlineSize: "28px",
                    blockSize: "28px",
                    borderRadius: "8px",
                    background: bg,
                    color,
                    flexShrink: 0,
                  }}
                >
                  {item.ok ? <CheckCircle2 size={15} aria-hidden="true" /> : <TriangleAlert size={15} aria-hidden="true" />}
                </span>
                <div>
                  <div style={{ fontWeight: 600, fontSize: "13.5px" }}>{item.title}</div>
                  <div style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>{item.detail}</div>
                </div>
              </div>
              {item.fix_guide && <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>{item.fix_guide}</div>}
              {item.fix_command && (
                <div
                  style={{
                    display: "flex",
                    alignItems: "center",
                    justifyContent: "space-between",
                    gap: "8px",
                    padding: "8px 10px",
                    borderRadius: "8px",
                    background: "var(--bg-input)",
                    border: "1px solid var(--border-subtle)",
                  }}
                >
                  <code className="font-mono" style={{ fontSize: "12px", overflowX: "auto" }}>
                    {item.fix_command}
                  </code>
                  <Button
                    type="button"
                    className="pl-btn"
                    onClick={() => onCopyCommand(item.component, item.fix_command!)}
                    style={{ padding: "4px 9px", minBlockSize: "28px", fontSize: "12px", flexShrink: 0 }}
                  >
                    {copiedCmdId === item.component ? (
                      <Check size={13} aria-hidden="true" />
                    ) : (
                      <Copy size={13} aria-hidden="true" />
                    )}
                    <span>{copiedCmdId === item.component ? t("admin.pin.copied") : t("admin.health.copy_cmd")}</span>
                  </Button>
                </div>
              )}
            </article>
          );
        })}
      </div>

      {mode === "full" && adapter.checkAppUpdate && (
        <section className="pl-section" style={{ marginTop: "12px" }}>
          <AppUpdateCard
            onCheckUpdate={(includePre) => adapter.checkAppUpdate!(includePre)}
            onNotify={(msg, severity) => (severity === "error" ? onError(msg) : onNotify(msg))}
          />
        </section>
      )}
    </div>
  );
};
