import React, { useEffect, useRef } from "react";
import { Send } from "lucide-react";
import { Button, Input } from "@prismlink/ui";
import type { WebChatMessage } from "../../webrtc";
import { isChatSubmitKey } from "../../webControls";

export interface WebChatTabProps {
  zh: boolean;
  chatMessages: WebChatMessage[];
  chatDraft: string;
  canSubmitChat: boolean;
  onChangeChatDraft: (value: string) => void;
  onSubmitChat: () => void;
}

export const WebChatTab: React.FC<WebChatTabProps> = ({
  zh,
  chatMessages,
  chatDraft,
  canSubmitChat,
  onChangeChatDraft,
  onSubmitChat,
}) => {
  const chatListRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    const el = chatListRef.current;
    if (el) el.scrollTop = el.scrollHeight;
  }, [chatMessages.length]);

  return (
    <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-chat" style={{ display: "grid", gap: "10px" }}>
      <div
        ref={chatListRef}
        role="log"
        aria-live="polite"
        aria-label={zh ? "会话聊天记录" : "Session chat messages"}
        style={{
          display: "grid",
          gap: "6px",
          maxBlockSize: "260px",
          minBlockSize: "120px",
          overflowY: "auto",
          padding: "8px",
          borderRadius: "8px",
          background: "var(--bg-input)",
          border: "1px solid var(--border-subtle)",
        }}
      >
        {chatMessages.length === 0 ? (
          <div style={{ fontSize: "12px", color: "var(--text-secondary)", textAlign: "center", padding: "24px 0" }}>
            {zh ? "暂无聊天消息，可与被控端操作者实时沟通" : "No messages yet. Chat directly with the host operator."}
          </div>
        ) : (
          chatMessages.map((m) => {
            const isSelf = Boolean(m.isSelf);
            return (
              <div
                key={m.id}
                style={{
                  display: "grid",
                  gap: "3px",
                  padding: "8px 10px",
                  borderRadius: "10px",
                  maxInlineSize: "88%",
                  justifySelf: isSelf ? "end" : "start",
                  border: isSelf
                    ? "1px solid var(--accent-primary)"
                    : m.fromHost
                      ? "1px solid var(--status-lan)"
                      : "1px solid var(--border-subtle)",
                  background: isSelf ? "var(--accent-soft)" : "var(--bg-elevated)",
                  fontSize: "12.5px",
                }}
              >
                <div
                  style={{
                    fontSize: "11px",
                    color: isSelf
                      ? "var(--accent-text)"
                      : m.fromHost
                        ? "var(--status-lan)"
                        : "var(--text-secondary)",
                    fontWeight: 600,
                  }}
                >
                  {isSelf
                    ? zh
                      ? "我"
                      : "Me"
                    : m.fromHost
                      ? zh
                        ? `被控端 · ${m.sender}`
                        : `Host · ${m.sender}`
                      : m.sender}
                </div>
                <div style={{ whiteSpace: "pre-wrap", wordBreak: "break-word", lineHeight: 1.45 }}>{m.text}</div>
              </div>
            );
          })
        )}
      </div>
      <div style={{ display: "flex", gap: "6px" }}>
        <Input
          type="text"
          className="pl-input"
          value={chatDraft}
          onChange={(ev) => onChangeChatDraft(ev.target.value)}
          aria-label={zh ? "聊天消息" : "Chat message"}
          placeholder={zh ? "输入消息并回车发送…" : "Message (Enter to send)"}
          style={{ flex: 1, fontSize: "12.5px" }}
          onKeyDown={(ev) => {
            if (isChatSubmitKey(ev.nativeEvent)) onSubmitChat();
          }}
        />
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={!canSubmitChat}
          onClick={onSubmitChat}
        >
          <Send size={13} aria-hidden="true" />
          <span>{zh ? "发送" : "Send"}</span>
        </Button>
      </div>
    </div>
  );
};
