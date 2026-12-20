import { Button, Input, Progress } from "../controls";
import React, { useRef, useState } from "react";
import { ArrowDownToLine, ArrowUpFromLine, CheckCircle2, FileUp, ShieldCheck, X, XCircle } from "lucide-react";
import { usePrismUi } from "../i18n";
import type { FileTransferItemDto } from "../types";

export interface FileTransferPanelProps {
  items: FileTransferItemDto[];
  disabled?: boolean;
  onSelectFiles: (files: File[]) => void;
  onCancelTransfer?: (id: string) => void;
  compact?: boolean;
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export const FileTransferPanel: React.FC<FileTransferPanelProps> = ({
  items,
  disabled = false,
  onSelectFiles,
  onCancelTransfer,
  compact = false,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragging, setDragging] = useState(false);

  const handleFiles = (list: FileList | null) => {
    if (!list || list.length === 0 || disabled) return;
    onSelectFiles(Array.from(list));
  };

  return (
    <div style={{ display: "grid", gap: "12px", minInlineSize: 0 }}>
      <Input
        ref={fileInputRef}
        type="file"
        multiple
        hidden
        disabled={disabled}
        onChange={(ev) => {
          handleFiles(ev.target.files);
          ev.target.value = "";
        }}
      />
      <Button
        className="pl-dropzone"
        type="button"
        disabled={disabled}
        data-active={dragging ? "true" : "false"}
        onClick={() => {
          if (!disabled) fileInputRef.current?.click();
        }}
        onDragOver={(ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          if (!disabled) setDragging(true);
        }}
        onDragLeave={() => setDragging(false)}
        onDrop={(ev) => {
          ev.preventDefault();
          ev.stopPropagation();
          setDragging(false);
          handleFiles(ev.dataTransfer.files);
        }}
        style={{
          display: "grid",
          justifyItems: "center",
          whiteSpace: "normal",
          blockSize: "auto",
          padding: compact ? "14px 12px" : "20px 16px",
          opacity: disabled ? 0.55 : 1,
          cursor: disabled ? "not-allowed" : "pointer",
        }}
      >
        <FileUp size={20} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
        <span style={{ fontWeight: 580, fontSize: "13px" }}>
          {disabled
            ? zh ? "当前无法上传文件" : "Uploads unavailable"
            : zh ? "拖拽文件到此处，或点击选择发送" : "Drop files here or click to send"}
        </span>
        <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
          {zh ? "支持多选 · 接收后校验 SHA-256" : "Select multiple files · SHA-256 checked on receipt"}
        </span>
      </Button>

      {items.length > 0 && (
        <div style={{ display: "grid", gridTemplateColumns: "minmax(0,1fr)", gap: "8px", maxBlockSize: compact ? "180px" : "280px", overflowY: "auto" }}>
          {items.map((item) => {
            const pct =
              item.totalBytes > 0
                ? Math.min(100, Math.round((item.bytesTransferred / item.totalBytes) * 100))
                : item.status === "completed"
                  ? 100
                  : 0;
            return (
              <div
                key={item.id}
                style={{
                  display: "grid",
                  gap: "6px",
                  padding: "10px 12px",
                  borderRadius: "9px",
                  border: "1px solid var(--border-subtle)",
                  background: "var(--bg-input)",
                }}
              >
                <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
                  <div style={{ display: "flex", alignItems: "center", gap: "7px", minInlineSize: 0 }}>
                    {item.direction === "upload" ? (
                      <ArrowUpFromLine size={13} style={{ color: "var(--accent-primary)", flexShrink: 0 }} aria-hidden="true" />
                    ) : (
                      <ArrowDownToLine size={13} style={{ color: "var(--status-lan)", flexShrink: 0 }} aria-hidden="true" />
                    )}
                    <span
                      className="font-mono"
                      style={{
                        fontSize: "12.5px",
                        fontWeight: 550,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                      title={item.filename}
                    >
                      {item.filename}
                    </span>
                  </div>

                  <div style={{ display: "flex", alignItems: "center", gap: "6px", flexShrink: 0 }}>
                    {item.status === "cancelled" && <span style={{ fontSize: "11px" }}>{zh ? "已取消" : "Cancelled"}</span>}
                    {item.status === "queued" && <span style={{ fontSize: "11px" }}>{zh ? "排队中" : "Queued"}</span>}
                    {item.status === "completed" && (
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: "4px",
                          padding: "2px 7px",
                          borderRadius: "999px",
                          background: "var(--status-lan-soft)",
                          color: "var(--status-lan)",
                          fontSize: "11px",
                          fontWeight: 600,
                        }}
                      >
                        {item.sha256Verified ? <ShieldCheck size={11} aria-hidden="true" /> : <CheckCircle2 size={11} aria-hidden="true" />}
                        <span>{item.sha256Verified ? "SHA-256 OK" : zh ? "已完成" : "Done"}</span>
                      </span>
                    )}
                    {item.status === "failed" && (
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: "4px",
                          color: "var(--status-danger)",
                          fontSize: "11px",
                          fontWeight: 600,
                        }}
                      >
                        <XCircle size={12} aria-hidden="true" />
                        <span>{zh ? "失败" : "Failed"}</span>
                      </span>
                    )}
                    {(item.status === "active" || item.status === "queued") && item.canCancel !== false && onCancelTransfer && (
                      <Button
                        type="button"
                        className="pl-btn pl-btn-ghost"
                        aria-label={zh ? `取消传输 ${item.filename}` : `Cancel transfer ${item.filename}`}
                        onClick={() => onCancelTransfer(item.id)}
                        style={{ padding: "2px", minInlineSize: "24px", minBlockSize: "24px" }}
                      >
                        <X size={13} aria-hidden="true" />
                      </Button>
                    )}
                  </div>
                </div>

                <Progress className="pl-progress" value={pct} max={100} aria-label={`${item.filename} ${pct}%`} />

                <div
                  className="tabular-nums"
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    gap: "4px", flexWrap: "wrap", overflowWrap: "anywhere",
                    fontSize: "11px",
                    color: "var(--text-muted)",
                  }}
                >
                  <span>
                    {formatBytes(item.bytesTransferred)} / {formatBytes(item.totalBytes)}
                  </span>
                  {item.detail ? <span>{item.detail}</span> : item.status === "active" && <span>{pct}%</span>}
                </div>
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
};
