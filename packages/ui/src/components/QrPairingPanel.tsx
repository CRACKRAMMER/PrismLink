import { Button } from "../controls";
import React, { useEffect, useRef, useState } from "react";
import { Check, Copy, Globe, QrCode, RefreshCw, Smartphone } from "lucide-react";
import QRCode from "qrcode";
import { usePrismUi } from "../i18n";
import type { PinStatusSnapshot } from "../types";

export interface QrPairingPanelProps {
  status: PinStatusSnapshot | null;
  busy?: boolean;
  onGenerate: () => void;
  /** Optional hook invoked before writing sensitive pairing URIs to the OS clipboard (e.g. anti-sync suppression). */
  onBeforeCopy?: (payload: string) => Promise<void> | void;
}

export const QrPairingPanel: React.FC<QrPairingPanelProps> = ({
  status,
  busy = false,
  onGenerate,
  onBeforeCopy,
}) => {
  const { t, locale } = usePrismUi();
  const [qrMode, setQrMode] = useState<"native" | "web">("native");
  const [qrSvg, setQrSvg] = useState<string>("");
  const [copied, setCopied] = useState(false);
  const [liveStatus, setLiveStatus] = useState("");
  const lastAnnounceRef = useRef("");

  const hasWebQr = Boolean(status?.web_qr_payload);
  const activeMode = qrMode === "web" && hasWebQr ? "web" : "native";
  const activePayload =
    activeMode === "web" ? (status?.web_qr_payload ?? "") : (status?.qr_payload ?? "");

  useEffect(() => {
    let cancelled = false;
    if (!status?.active || !activePayload) {
      setQrSvg("");
      return;
    }
    QRCode.toString(activePayload, {
      type: "svg",
      margin: 2,
      errorCorrectionLevel: "M",
      color: { dark: "#09090B", light: "#FFFFFF" },
    })
      .then((svg) => {
        if (!cancelled) setQrSvg(svg);
      })
      .catch(() => {
        if (!cancelled) setQrSvg("");
      });
    return () => {
      cancelled = true;
    };
  }, [status?.active, activePayload]);

  const handleCopy = async () => {
    if (!activePayload) return;
    try {
      await onBeforeCopy?.(activePayload);
      await navigator.clipboard.writeText(activePayload);
      setCopied(true);
      let msg = t("admin.pin.copied");
      if (msg === lastAnnounceRef.current) msg += "\u00A0";
      lastAnnounceRef.current = msg;
      setLiveStatus(msg);
      window.setTimeout(() => {
        setCopied(false);
        setLiveStatus("");
      }, 2000);
    } catch {
      setLiveStatus(t("common.copy_failed"));
    }
  };

  const ttlTotal = Math.max(1, status?.total_ttl_secs ?? 60);
  const ttlRem = Math.min(ttlTotal, Math.max(0, status?.remaining_secs ?? 0));
  const progress = status?.active ? ttlRem / ttlTotal : 0;
  const radius = 16;
  const circumference = 2 * Math.PI * radius;
  const dashOffset = circumference * (1 - progress);

  const formattedPin =
    status?.active && status.pin && status.pin.length === 6
      ? `${status.pin.slice(0, 3)} ${status.pin.slice(3)}`
      : "— — —  — — —";

  return (
    <section
      className="pl-pairing"
      style={{
        display: "grid",
        gridTemplateColumns: "minmax(0, 1fr)",
        gap: "16px",
        padding: "20px",
        borderRadius: "12px",
        border: "1px solid var(--border-subtle)",
        background: "var(--bg-surface)",
        boxShadow: "var(--shadow-card)",
      }}
    >
      <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <QrCode size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
          <h3 style={{ margin: 0, fontSize: "14.5px", fontWeight: 600 }}>
            {t("admin.pin.heading")}
          </h3>
        </div>
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={busy}
          onClick={onGenerate}
        >
          <RefreshCw size={14} aria-hidden="true" />
          <span>{status?.active ? t("admin.pin.refresh") : t("admin.pin.generate")}</span>
        </Button>
      </div>

      {/* Large 6-digit PIN + 60s countdown ring */}
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "16px",
          padding: "14px 16px",
          borderRadius: "10px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-input)",
        }}
      >
        <div>
          <div
            className="font-mono"
            style={{
              fontSize: "clamp(19px, 11cqi, 30px)",
              whiteSpace: "nowrap",
              fontWeight: 700,
              letterSpacing: "0.14em",
              color: status?.active ? "var(--text-primary)" : "var(--text-muted)",
              lineHeight: 1.15,
            }}
          >
            {formattedPin}
          </div>
          <div style={{ fontSize: "12px", color: "var(--text-secondary)", marginTop: "6px" }}>
            {status?.active
              ? t("admin.pin.ttl", { sec: ttlRem })
              : status?.consumed
                ? t("admin.pin.consumed")
                : t("admin.pin.expired")}
          </div>
        </div>

        <svg
          width="42"
          height="42"
          viewBox="0 0 42 42"
          aria-hidden="true"
          style={{ flexShrink: 0 }}
        >
          <circle
            cx="21"
            cy="21"
            r={radius}
            fill="none"
            stroke="var(--border-strong)"
            strokeWidth="3"
          />
          <circle
            cx="21"
            cy="21"
            r={radius}
            fill="none"
            stroke={ttlRem <= 10 && status?.active ? "var(--status-derp)" : "var(--accent-primary)"}
            strokeWidth="3"
            strokeLinecap="round"
            strokeDasharray={circumference}
            strokeDashoffset={dashOffset}
            transform="rotate(-90 21 21)"
          />
          <text
            x="21"
            y="25"
            textAnchor="middle"
            fill="var(--text-primary)"
            fontSize="11"
            fontFamily="var(--font-mono)"
            fontWeight="600"
          >
            {status?.active ? ttlRem : 0}
          </text>
        </svg>
      </div>

      {/* Dual-mode QR toggle + SVG QR card */}
      {status?.active && qrSvg && (
        <div style={{ display: "grid", gap: "12px", justifyItems: "center" }}>
          {hasWebQr && (
            <div
              role="group"
              aria-label={locale === "zh-CN" ? "二维码类型" : "QR code type"}
              style={{
                display: "inline-flex",
                flexWrap: "wrap",
                justifyContent: "center",
                gap: "4px",
                padding: "3px",
                borderRadius: "9px",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-sidebar)",
              }}
            >
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-pressed={activeMode === "native"}
                onClick={() => setQrMode("native")}
                style={{ minBlockSize: "28px", padding: "4px 10px", fontSize: "12px" }}
              >
                <Smartphone size={13} aria-hidden="true" />
                <span>{t("admin.pin.qr_native")}</span>
              </Button>
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-pressed={activeMode === "web"}
                onClick={() => setQrMode("web")}
                style={{ minBlockSize: "28px", padding: "4px 10px", fontSize: "12px" }}
              >
                <Globe size={13} aria-hidden="true" />
                <span>{t("admin.pin.qr_web")}</span>
              </Button>
            </div>
          )}

          <div
            style={{
              padding: "10px",
              borderRadius: "12px",
              background: "#FFFFFF",
              border: "1px solid var(--border-subtle)",
              inlineSize: "184px",
              blockSize: "184px",
            }}
            dangerouslySetInnerHTML={{ __html: qrSvg }}
          />

          <div
            style={{
              display: "flex",
              alignItems: "center",
              gap: "8px",
              inlineSize: "100%",
              justifyContent: "center",
            }}
          >
            <Button type="button" className="pl-btn" onClick={handleCopy}>
              {copied ? <Check size={14} aria-hidden="true" /> : <Copy size={14} aria-hidden="true" />}
              <span>{copied ? t("admin.pin.copied") : t("admin.pin.copy_uri")}</span>
            </Button>
            <span
              role="status"
              className="pl-live-toast"
              data-visible={liveStatus ? "true" : "false"}
              style={{ fontSize: "12px", color: "var(--text-muted)" }}
            >
              {liveStatus}
            </span>
          </div>
        </div>
      )}
    </section>
  );
};
