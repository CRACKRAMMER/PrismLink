import React from "react";
import { ArrowUp, Download, FileText, Folder, FolderPlus, RefreshCw, Trash2 } from "lucide-react";
import { Button, FileTransferPanel, Input, type FileTransferItemDto } from "@prismlink/ui";
import type { WebFileBrowserEntry } from "../../webrtc";
import { fileMessage, formatByteSize } from "../types";

export interface RemoteFileBrowserProps {
  zh: boolean;
  filesEnabled: boolean;
  allowDelete: boolean;
  remotePath: string;
  remoteRootLabel: string;
  remoteEntries: WebFileBrowserEntry[];
  remoteBrowserError: string | null;
  remoteBrowserLoading: boolean;
  newRemoteFolder: string;
  confirmDeletePath: string | null;
  fileItems: FileTransferItemDto[];
  onChangeNewFolder: (value: string) => void;
  onListFiles: (path: string) => void;
  onMkdir: () => void;
  onDownload: (relPath: string, name: string) => void;
  onDelete: (relPath: string) => void;
  onSelectFiles: (files: File[]) => void;
  onCancelTransfer: (id: string) => void;
}

export const RemoteFileBrowser: React.FC<RemoteFileBrowserProps> = ({
  zh,
  filesEnabled,
  allowDelete,
  remotePath,
  remoteRootLabel,
  remoteEntries,
  remoteBrowserError,
  remoteBrowserLoading,
  newRemoteFolder,
  confirmDeletePath,
  fileItems,
  onChangeNewFolder,
  onListFiles,
  onMkdir,
  onDownload,
  onDelete,
  onSelectFiles,
  onCancelTransfer,
}) => (
  <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-files" style={{ display: "grid", gap: "10px" }}>
    <div
      style={{
        display: "grid",
        gap: "8px",
        padding: "10px 12px",
        borderRadius: "10px",
        border: "1px solid var(--border-subtle)",
        background: "var(--bg-input)",
      }}
    >
      <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "6px", justifyContent: "space-between" }}>
        <div className="font-mono" style={{ fontSize: "12px", color: "var(--text-secondary)", overflowWrap: "anywhere" }}>
          {remotePath ? `/${remotePath}` : `/ (${remoteRootLabel})`}
        </div>
        <div style={{ display: "flex", gap: "6px", flexWrap: "wrap" }}>
          {remotePath && (
            <Button
              type="button"
              className="pl-btn"
              style={{ padding: "3px 8px", fontSize: "11.5px" }}
              disabled={!filesEnabled}
              onClick={() => {
                const parent = remotePath.includes("/") ? remotePath.slice(0, remotePath.lastIndexOf("/")) : "";
                onListFiles(parent);
              }}
            >
              <ArrowUp size={12} aria-hidden="true" />
              <span>..</span>
            </Button>
          )}
          <Button
            type="button"
            className="pl-btn"
            style={{ padding: "3px 8px", fontSize: "11.5px" }}
            disabled={!filesEnabled}
            onClick={() => onListFiles(remotePath)}
          >
            <RefreshCw size={12} aria-hidden="true" />
            <span>{remoteBrowserLoading ? (zh ? "加载中…" : "Loading…") : zh ? "刷新" : "Refresh"}</span>
          </Button>
        </div>
      </div>

      <form
        style={{ display: "flex", gap: "6px" }}
        onSubmit={(ev) => {
          ev.preventDefault();
          onMkdir();
        }}
      >
        <Input
          type="text"
          className="pl-input"
          disabled={!filesEnabled}
          value={newRemoteFolder}
          onChange={(ev) => onChangeNewFolder(ev.target.value)}
          aria-label={zh ? "新建远端文件夹名称" : "New remote folder name"}
          placeholder={zh ? "在当前远端目录新建文件夹…" : "New remote folder name…"}
          style={{ flex: 1, padding: "4px 8px", fontSize: "12px" }}
        />
        <Button
          type="submit"
          className="pl-btn"
          style={{ padding: "4px 10px", fontSize: "12px" }}
          disabled={!filesEnabled || !newRemoteFolder.trim() || remoteBrowserLoading}
        >
          <FolderPlus size={12} aria-hidden="true" />
          <span>{zh ? "新建" : "Mkdir"}</span>
        </Button>
      </form>

      {remoteBrowserError && (
        <div role="alert" style={{ fontSize: "11.5px", color: "var(--status-danger)", overflowWrap: "anywhere" }}>
          {fileMessage(remoteBrowserError, zh)}
        </div>
      )}

      {remoteEntries.length > 0 && (
        <div style={{ maxBlockSize: "190px", overflowY: "auto", display: "grid", gap: "4px" }}>
          {remoteEntries.map((ent) => (
            <div
              key={ent.rel_path}
              className="pl-web-file-row"
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "8px",
                padding: "5px 8px",
                borderRadius: "7px",
                background: "var(--bg-surface-hover)",
                fontSize: "12px",
              }}
            >
              {ent.is_dir ? (
                <Button
                  type="button"
                  className="pl-btn pl-btn-ghost"
                  style={{ padding: "2px 4px", fontSize: "12px", fontWeight: 600 }}
                  disabled={!filesEnabled}
                  onClick={() => onListFiles(ent.rel_path)}
                >
                  <Folder size={13} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
                  <span title={ent.name} style={{ overflow: "hidden", textOverflow: "ellipsis", whiteSpace: "nowrap" }}>
                    {ent.name}
                  </span>
                </Button>
              ) : (
                <span
                  className="font-mono"
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: "6px",
                    overflow: "hidden",
                    textOverflow: "ellipsis",
                    whiteSpace: "nowrap",
                  }}
                >
                  <FileText size={13} style={{ color: "var(--text-muted)", flexShrink: 0 }} aria-hidden="true" />
                  <span style={{ overflow: "hidden", textOverflow: "ellipsis" }}>{ent.name}</span>
                  <span style={{ color: "var(--text-secondary)", fontSize: "11px", flexShrink: 0 }}>
                    {formatByteSize(ent.size_bytes)}
                  </span>
                </span>
              )}
              <div style={{ display: "flex", gap: "4px", flexShrink: 0 }}>
                {!ent.is_dir && (
                  <Button
                    type="button"
                    className="pl-btn"
                    disabled={!filesEnabled}
                    style={{ padding: "2px 7px", fontSize: "11px" }}
                    onClick={() => onDownload(ent.rel_path, ent.name)}
                  >
                    <Download size={11} aria-hidden="true" />
                    <span>{zh ? "下载" : "Pull"}</span>
                  </Button>
                )}
                {allowDelete && (
                  <Button
                    type="button"
                    disabled={!filesEnabled || remoteBrowserLoading}
                    className={confirmDeletePath === ent.rel_path ? "pl-btn pl-btn-danger" : "pl-btn pl-btn-ghost"}
                    style={{
                      padding: "2px 7px",
                      fontSize: "11px",
                      color: confirmDeletePath === ent.rel_path ? undefined : "var(--status-danger)",
                    }}
                    onClick={() => onDelete(ent.rel_path)}
                  >
                    <Trash2 size={11} aria-hidden="true" />
                    <span>
                      {confirmDeletePath === ent.rel_path
                        ? zh
                          ? "确认?"
                          : "Confirm?"
                        : zh
                          ? "删"
                          : "Del"}
                    </span>
                  </Button>
                )}
              </div>
            </div>
          ))}
        </div>
      )}
    </div>

    <FileTransferPanel
      disabled={!filesEnabled}
      items={fileItems.map((item) => (item.detail ? { ...item, detail: fileMessage(item.detail, zh) } : item))}
      compact
      onSelectFiles={onSelectFiles}
      onCancelTransfer={onCancelTransfer}
    />
  </div>
);
