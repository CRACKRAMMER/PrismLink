import React, { useRef } from "react";
import { Image as ImageIcon } from "lucide-react";
import { Button, Textarea } from "@prismlink/ui";

export interface WebClipboardTabProps {
  zh: boolean;
  t: (key: string) => string;
  allowClipboard: boolean;
  effectiveViewOnly: boolean;
  manualText: string;
  remoteClip: string;
  remoteClipImgUrl: string | null;
  onChangeManualText: (value: string) => void;
  onPushPngFile: (file: File) => void;
  onSyncClipboard: () => void;
  onInjectText: () => void;
}

export const WebClipboardTab: React.FC<WebClipboardTabProps> = ({
  zh,
  t,
  allowClipboard,
  effectiveViewOnly,
  manualText,
  remoteClip,
  remoteClipImgUrl,
  onChangeManualText,
  onPushPngFile,
  onSyncClipboard,
  onInjectText,
}) => {
  const pngInputRef = useRef<HTMLInputElement | null>(null);

  return (
    <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-text" style={{ display: "grid", gap: "10px" }}>
      <Textarea
        rows={4}
        value={manualText}
        onChange={(ev) => onChangeManualText(ev.target.value)}
        aria-label={zh ? "剪贴板文本" : "Clipboard text"}
        placeholder={zh ? "输入 UTF-8 文本…" : "Enter UTF-8 text…"}
        style={{
          width: "100%",
          padding: "8px 10px",
          borderRadius: "8px",
          border: "1px solid var(--border-strong)",
          background: "var(--bg-input)",
          color: "var(--text-primary)",
          fontFamily: "var(--font-mono)",
          fontSize: "12.5px",
        }}
      />
      <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
        <Button
          type="button"
          className="pl-btn"
          disabled={!allowClipboard}
          onClick={() => pngInputRef.current?.click()}
        >
          <ImageIcon size={13} aria-hidden="true" />
          <span>{zh ? "推送 PNG 图片" : "Push PNG"}</span>
        </Button>
        <input
          ref={pngInputRef}
          type="file"
          accept="image/png"
          tabIndex={-1}
          aria-hidden="true"
          disabled={!allowClipboard}
          style={{ position: "fixed", inlineSize: "1px", blockSize: "1px", opacity: 0, pointerEvents: "none" }}
          onChange={(ev) => {
            const f = ev.target.files?.[0];
            ev.target.value = "";
            if (f) onPushPngFile(f);
          }}
        />
        <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
          <Button
            type="button"
            className="pl-btn"
            disabled={!allowClipboard}
            onClick={onSyncClipboard}
          >
            {t("web.sync_clip_btn")}
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={effectiveViewOnly}
            onClick={onInjectText}
          >
            {t("web.inject_btn")}
          </Button>
        </div>
      </div>
      {remoteClipImgUrl && (
        <div style={{ display: "grid", gap: "6px" }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", fontSize: "11.5px", color: "var(--text-secondary)" }}>
            <span>{zh ? "收到被控端图片剪贴板" : "Received Host PNG Clipboard"}</span>
            <a href={remoteClipImgUrl} download="prismlink-clipboard.png" className="pl-btn" style={{ padding: "2px 8px", fontSize: "11px" }}>
              {zh ? "下载 PNG" : "Save PNG"}
            </a>
          </div>
          <img
            src={remoteClipImgUrl}
            alt={zh ? "远端图片剪贴板预览" : "Remote clipboard preview"}
            style={{ maxInlineSize: "100%", maxBlockSize: "140px", objectFit: "contain", borderRadius: "8px", border: "1px solid var(--border-subtle)" }}
          />
        </div>
      )}
      {remoteClip && (
        <pre
          className="font-mono"
          style={{
            margin: 0,
            padding: "8px",
            borderRadius: "8px",
            background: "var(--bg-input)",
            border: "1px solid var(--border-subtle)",
            fontSize: "12px",
            maxBlockSize: "90px",
            overflow: "auto",
            whiteSpace: "pre-wrap",
          }}
        >
          {remoteClip}
        </pre>
      )}
    </div>
  );
};
