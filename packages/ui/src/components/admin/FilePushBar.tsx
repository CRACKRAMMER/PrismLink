import React, { useState } from "react";
import { FileUp, Send } from "lucide-react";
import { Button, Input, Select } from "../../controls";
import type { ActiveSessionInfo, HostAdminAdapter } from "../../types";

export interface FilePushBarProps {
  zh: boolean;
  adapter: HostAdminAdapter;
  sessions: ActiveSessionInfo[];
  fileTransferEnabled: boolean;
  busy: boolean;
  setBusy: React.Dispatch<React.SetStateAction<boolean>>;
  onPickFile?: () => Promise<string | null>;
  onSuccess: (msg: string) => void;
  onError: (msg: string) => void;
}

export const FilePushBar: React.FC<FilePushBarProps> = ({
  zh,
  adapter,
  sessions,
  fileTransferEnabled,
  busy,
  setBusy,
  onPickFile,
  onSuccess,
  onError,
}) => {
  const [sendFilePath, setSendFilePath] = useState("");
  const [sendFileSessionId, setSendFileSessionId] = useState("");

  // Bind the draft to the displayed session. A polling refresh must never
  // redirect a pending push when the selected client leaves or reconnects.
  const recipientId = sendFileSessionId || (!sendFilePath && sessions.length === 1 ? sessions[0].session_id : "");
  const recipient = sessions.find((session) => session.session_id === recipientId);
  const canReceive = (session: ActiveSessionInfo) =>
    session.transport !== "webrtc-str0m" &&
    session.is_controller !== false &&
    !session.permissions?.view_only &&
    session.permissions?.allow_file_transfer !== false;
  const canPush = fileTransferEnabled && recipient && canReceive(recipient);

  return (
    <>
      <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
        {onPickFile && (
          <Button
            type="button"
            className="pl-btn"
            disabled={busy}
            onClick={async () => {
              const picked = await onPickFile();
              if (picked) {
                if (!sendFileSessionId && recipientId) setSendFileSessionId(recipientId);
                setSendFilePath(picked);
              }
            }}
          >
            <FileUp size={13} aria-hidden="true" />
            <span>{zh ? "选择文件…" : "Browse…"}</span>
          </Button>
        )}
        <Input
          type="text"
          className="pl-input font-mono"
          style={{ flex: "1 1 240px", minInlineSize: 0 }}
          aria-label={zh ? "本机文件路径" : "Local file path"}
          placeholder={
            onPickFile
              ? zh
                ? "点击左侧「选择文件」或粘贴路径…"
                : "Click Browse or paste path…"
              : "/tmp/sample.bin"
          }
          value={sendFilePath}
          disabled={busy}
          onChange={(ev) => {
            if (!sendFileSessionId && recipientId) setSendFileSessionId(recipientId);
            setSendFilePath(ev.target.value);
          }}
        />
        <Select
          className="pl-select"
          style={{ inlineSize: "210px", maxInlineSize: "100%" }}
          aria-label={zh ? "文件接收会话" : "File recipient"}
          value={recipientId}
          disabled={busy || sessions.length === 0}
          onChange={(ev) => setSendFileSessionId(ev.target.value)}
        >
          <option value="" disabled>
            {zh ? "选择接收端" : "Choose a recipient"}
          </option>
          {recipientId && !recipient && (
            <option value={recipientId} disabled>
              {zh ? "接收端已断开" : "Recipient disconnected"}
            </option>
          )}
          {sessions.map((session) => (
            <option key={session.session_id} value={session.session_id} disabled={!canReceive(session)}>
              {session.client_name} ({session.session_id})
              {session.transport === "webrtc-str0m"
                ? zh
                  ? " · Web 端需主动下载"
                  : " · Web clients download directly"
                : canReceive(session)
                  ? ""
                  : zh
                    ? " · 不可接收"
                    : " · Unavailable"}
            </option>
          ))}
        </Select>
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={busy || !sendFilePath.trim() || !canPush}
          onClick={async () => {
            if (!adapter.sendFileToSession || !canPush || !recipient) return;
            setBusy(true);
            try {
              const res = await adapter.sendFileToSession(sendFilePath.trim(), recipient.session_id);
              if (!res.transfer_started) throw new Error(zh ? "文件未加入发送队列" : "File was not queued");
              setSendFilePath("");
              onSuccess(
                zh ? `已将文件加入发往 ${recipient.client_name} 的队列` : `File queued for ${recipient.client_name}`,
              );
            } catch (err) {
              onError(err instanceof Error ? err.message : String(err));
            } finally {
              setBusy(false);
            }
          }}
        >
          <Send size={13} aria-hidden="true" />
          <span>{zh ? "立即推送" : "Push File"}</span>
        </Button>
      </div>
      {!canPush && (
        <div className="pl-muted" style={{ fontSize: "12px" }}>
          {!fileTransferEnabled
            ? zh
              ? "被控端已关闭文件传输"
              : "File transfer is disabled on the host"
            : !sessions.length
              ? zh
                ? "等待主控端连接"
                : "Waiting for a client to connect"
              : recipient?.transport === "webrtc-str0m"
                ? zh
                  ? "Web 端不接收推送，请在远端文件浏览器中下载"
                  : "Web clients cannot receive pushes. Download from Remote Files instead."
                : recipient
                  ? zh
                    ? "此会话没有文件接收权限"
                    : "This session cannot receive files"
                  : zh
                    ? "请选择接收文件的会话"
                    : "Select the session that should receive this file"}
        </div>
      )}
    </>
  );
};
