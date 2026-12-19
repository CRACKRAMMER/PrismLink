import { Button } from "../controls";
import React, { useRef, useState } from "react";
import { AlertTriangle, Check, Copy, X } from "lucide-react";
import { usePrismUi } from "../i18n";
import type { HumanErrorGuide } from "../types";

export interface ErrorGuideCardProps {
  guide: HumanErrorGuide;
  onPrimaryAction?: (kind: NonNullable<HumanErrorGuide["primaryActionKind"]>) => void;
  onDismiss?: () => void;
}

export const ErrorGuideCard: React.FC<ErrorGuideCardProps> = ({
  guide,
  onPrimaryAction,
  onDismiss,
}) => {
  const { t } = usePrismUi();
  const [copyState, setCopyState] = useState<"idle" | "copied" | "failed">("idle");
  const [liveMsg, setLiveMsg] = useState("");
  const lastMsgRef = useRef("");
  const timerRef = useRef<number | null>(null);

  const isWarn = guide.severity === "warn";
  const accent = isWarn ? "var(--status-derp)" : "var(--status-danger)";
  const accentBg = isWarn ? "var(--status-derp-soft)" : "var(--status-danger-soft)";

  const handleCopy = async () => {
    if (!guide.fixCommand) return;
    if (timerRef.current) window.clearTimeout(timerRef.current);
    let ok = false;
    try {
      await navigator.clipboard.writeText(guide.fixCommand);
      ok = true;
    } catch {
      ok = false;
    }
    setCopyState(ok ? "copied" : "failed");
    let msg = ok ? t("admin.pin.copied") : t("common.copy_failed");
    if (msg === lastMsgRef.current) msg += "\u00A0";
    lastMsgRef.current = msg;
    setLiveMsg(msg);
    timerRef.current = window.setTimeout(() => {
      setCopyState("idle");
      setLiveMsg("");
    }, 2200);
  };

  return (
    <section
      role="alert"
      style={{
        display: "grid",
        gap: "12px",
        padding: "16px 18px",
        borderRadius: "12px",
        border: `1px solid ${accent}`,
        background: "var(--bg-surface)",
        boxShadow: "var(--shadow-card)",
      }}
    >
      <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "12px" }}>
        <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              justifyContent: "center",
              inlineSize: "30px",
              blockSize: "30px",
              borderRadius: "8px",
              background: accentBg,
              color: accent,
              flexShrink: 0,
            }}
          >
            <AlertTriangle size={16} aria-hidden="true" />
          </span>
          <div>
            <div style={{ fontWeight: 600, fontSize: "14px", color: "var(--text-primary)" }}>
              {guide.title}
            </div>
            <div style={{ fontSize: "12.5px", color: "var(--text-secondary)", marginTop: "2px" }}>
              {guide.summary}
            </div>
          </div>
        </div>
        {onDismiss && (
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            aria-label={t("common.close")}
            onClick={onDismiss}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </Button>
        )}
      </div>

      {guide.fixSteps.length > 0 && (
        <ul
          style={{
            margin: 0,
            paddingInlineStart: "20px",
            display: "grid",
            gap: "4px",
            fontSize: "12.5px",
            color: "var(--text-secondary)",
          }}
        >
          {guide.fixSteps.map((step, i) => (
            <li key={i}>{step}</li>
          ))}
        </ul>
      )}

      {guide.fixCommand && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "10px",
            padding: "8px 10px",
            borderRadius: "8px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-input)",
          }}
        >
          <code
            className="font-mono"
            style={{
              fontSize: "12px",
              color: "var(--text-primary)",
              overflowX: "auto",
              whiteSpace: "nowrap",
            }}
          >
            {guide.fixCommand}
          </code>
          <span style={{ display: "inline-flex", alignItems: "center", gap: "6px", flexShrink: 0 }}>
            <Button
              type="button"
              className="pl-btn"
              aria-label={t("admin.health.copy_cmd")}
              onClick={handleCopy}
              style={{ padding: "4px 9px", minBlockSize: "28px", fontSize: "12px" }}
            >
              {copyState === "copied" ? <Check size={13} aria-hidden="true" /> : <Copy size={13} aria-hidden="true" />}
              <span>{copyState === "copied" ? t("admin.pin.copied") : t("admin.health.copy_cmd")}</span>
            </Button>
            <span
              role="status"
              className="pl-live-toast"
              data-visible={liveMsg ? "true" : "false"}
              style={{ fontSize: "11px", color: "var(--text-muted)" }}
            >
              {liveMsg}
            </span>
          </span>
        </div>
      )}

      {guide.primaryActionLabel && guide.primaryActionKind && onPrimaryAction && (
        <div style={{ display: "flex", justifyContent: "flex-end" }}>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            onClick={() => onPrimaryAction(guide.primaryActionKind!)}
          >
            {guide.primaryActionLabel}
          </Button>
        </div>
      )}
    </section>
  );
};
