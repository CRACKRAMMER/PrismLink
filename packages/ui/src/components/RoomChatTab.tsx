import React, { useCallback, useEffect, useRef, useState } from "react";
import { MessageSquare, Send, Trash2, Users } from "lucide-react";
import { Button, Input } from "../controls";
import { usePrismUi } from "../i18n";
import type {
  ActiveSessionInfo,
  ChatLogEntry,
  HostAdminAdapter,
  RoomChatParticipant,
} from "../types";

export interface RoomChatTabProps {
  adapter: HostAdminAdapter;
  hostName: string;
  activeSessions: ActiveSessionInfo[];
  draft: string;
  sending: boolean;
  onDraftChange: (value: string) => void;
  onSend: () => Promise<ChatLogEntry | null>;
  onNotify?: (message: string) => void;
  onError?: (message: string) => void;
}

function formatMessageTime(unixSecs: number): string {
  if (!unixSecs) return "";
  try {
    return new Date(unixSecs * 1000).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
      second: "2-digit",
    });
  } catch {
    return "";
  }
}

export const RoomChatTab: React.FC<RoomChatTabProps> = ({
  adapter,
  hostName,
  activeSessions,
  draft,
  sending,
  onDraftChange,
  onSend,
  onNotify,
  onError,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const [messages, setMessages] = useState<ChatLogEntry[] | null>(null);
  const [participants, setParticipants] = useState<RoomChatParticipant[] | null>(null);
  const [failed, setFailed] = useState(false);
  const [clearing, setClearing] = useState(false);
  const historyRef = useRef<HTMLDivElement>(null);
  const followRef = useRef(true);
  const lastId = messages?.at(-1)?.message_id;

  const fetchSnapshot = useCallback(async () => {
    if (adapter.listRoomChat) {
      const snap = await adapter.listRoomChat();
      setMessages(snap.messages ?? []);
      setParticipants(snap.participants ?? []);
      setFailed(false);
      return;
    }
    if (adapter.listSessionChat && activeSessions.length > 0) {
      const rows = await adapter.listSessionChat(activeSessions[0].session_id);
      setMessages(rows);
      setParticipants(null);
      setFailed(false);
      return;
    }
    setMessages([]);
    setParticipants([]);
    setFailed(false);
  }, [adapter, activeSessions]);

  useEffect(() => {
    if (sending) return;
    let cancelled = false;
    let timer = 0;
    let debounceTimer = 0;
    const pollMs = adapter.subscribeEvents ? 15000 : 3000;
    const runFetch = async () => {
      if (typeof document === "undefined" || document.visibilityState === "visible") {
        try {
          await fetchSnapshot();
        } catch {
          if (!cancelled) setFailed(true);
        }
      }
    };
    const schedule = () => {
      window.clearTimeout(timer);
      if (!cancelled) {
        timer = window.setTimeout(async () => {
          await runFetch();
          schedule();
        }, pollMs);
      }
    };
    void runFetch().then(schedule);
    const unsubscribe = adapter.subscribeEvents?.((kind) => {
      if (kind !== "room_chat" && kind !== "overview" && kind !== "ready") return;
      window.clearTimeout(debounceTimer);
      debounceTimer = window.setTimeout(() => {
        void runFetch();
      }, 30);
    });
    const onVisibility = () => {
      if (document.visibilityState === "visible") {
        void runFetch();
      }
    };
    if (typeof document !== "undefined") {
      document.addEventListener("visibilitychange", onVisibility);
    }
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
      window.clearTimeout(debounceTimer);
      if (typeof document !== "undefined") {
        document.removeEventListener("visibilitychange", onVisibility);
      }
      unsubscribe?.();
    };
  }, [adapter, fetchSnapshot, sending]);

  useEffect(() => {
    const list = historyRef.current;
    if (list && followRef.current) {
      list.scrollTop = list.scrollHeight;
    }
  }, [lastId, messages?.length]);

  const displayedParticipants: RoomChatParticipant[] =
    participants ??
    activeSessions.map((s) => ({
      session_id: s.session_id,
      client_name: s.client_name,
      transport: s.transport,
      is_controller: s.is_controller,
    }));

  const handleSubmit = async () => {
    if (sending || !draft.trim()) return;
    followRef.current = true;
    const created = await onSend();
    if (created) {
      setMessages((prev) => {
        const list = prev ?? [];
        if (list.some((m) => m.message_id === created.message_id)) return list;
        return [...list, created];
      });
      void fetchSnapshot().catch(() => {});
    }
  };

  const handleClear = async () => {
    if (!adapter.clearRoomChat || clearing) return;
    setClearing(true);
    try {
      await adapter.clearRoomChat();
      setMessages([]);
      onNotify?.(zh ? "已清空会议室聊天记录" : "Cleared room chat history");
    } catch (err) {
      onError?.(err instanceof Error ? err.message : String(err));
    } finally {
      setClearing(false);
    }
  };

  const canSend = Boolean(adapter.sendRoomChat || (adapter.sendSessionChat && activeSessions.length > 0));
  const inputLabel = zh ? "向会议室发送消息" : "Send message to room";

  return (
    <section
      className="pl-section"
      style={{ display: "grid", gap: "14px" }}
    >
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "flex-start",
          justifyContent: "space-between",
          gap: "10px",
        }}
      >
        <div>
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <MessageSquare size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
            <h3 className="pl-section-title" style={{ margin: 0 }}>
              {zh ? "会议室广播聊天" : "Meeting-Room Broadcast Chat"}
            </h3>
          </div>
          <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? "连接至本机的所有设备（桌面端 / 移动端 / Web / 本机）实时共享同一聊天室；新加入设备自动回放最近 50 条，全员断开 5 分钟后自动清空。"
              : "All connected devices (Desktop / Android / Web / Host) share one broadcast room. New peers receive the last 50 messages; history clears automatically 5 minutes after everyone disconnects."}
          </p>
        </div>
        {adapter.clearRoomChat && (
          <Button
            type="button"
            className="pl-btn"
            disabled={clearing || !messages || messages.length === 0}
            onClick={() => void handleClear()}
          >
            <Trash2 size={13} aria-hidden="true" />
            <span>{zh ? "清空记录" : "Clear History"}</span>
          </Button>
        )}
      </div>

      {/* Participant Strip */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          gap: "6px",
          padding: "8px 10px",
          borderRadius: "9px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-input)",
          fontSize: "11.5px",
        }}
      >
        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: "5px",
            color: "var(--text-muted)",
            fontWeight: 600,
          }}
        >
          <Users size={13} aria-hidden="true" />
          <span>
            {zh
              ? `当前在线 (${displayedParticipants.length + 1})`
              : `In Room (${displayedParticipants.length + 1})`}
          </span>
        </span>
        <span
          style={{
            padding: "2px 8px",
            borderRadius: "999px",
            background: "var(--accent-soft)",
            color: "var(--accent-text)",
            fontWeight: 600,
          }}
        >
          {hostName || (zh ? "本机" : "Host")} · {zh ? "被控端" : "Host"}
        </span>
        {displayedParticipants.map((p) => (
          <span
            key={p.session_id}
            style={{
              padding: "2px 8px",
              borderRadius: "999px",
              background:
                p.transport === "webrtc-str0m" ? "var(--status-p2p-soft)" : "var(--status-lan-soft)",
              color: p.transport === "webrtc-str0m" ? "var(--status-p2p)" : "var(--status-lan)",
              fontWeight: 550,
            }}
          >
            {p.client_name} · {p.transport === "webrtc-str0m" ? "WebRTC" : "Native"}
          </span>
        ))}
        {displayedParticipants.length === 0 && (
          <span style={{ color: "var(--text-muted)" }}>
            {zh ? "暂无远端设备接入（仍可提前留言，新连入设备可见）" : "No remote clients connected yet (messages will replay when peers join)"}
          </span>
        )}
      </div>

      {failed && (
        <div role="status" style={{ fontSize: "12px", color: "var(--status-derp)" }}>
          {zh ? "聊天记录加载失败，正在重试…" : "Chat unavailable. Retrying…"}
        </div>
      )}

      {/* Room Message Log */}
      <div
        ref={historyRef}
        className="pl-chat-history"
        role="log"
        aria-label={zh ? "会议室聊天记录" : "Room chat history"}
        onScroll={(ev) => {
          const el = ev.currentTarget;
          followRef.current = el.scrollHeight - el.scrollTop - el.clientHeight < 12;
        }}
        style={{
          display: "flex",
          flexDirection: "column",
          gap: "8px",
          minBlockSize: "240px",
          maxBlockSize: "420px",
          overflowY: "auto",
          padding: "12px",
          borderRadius: "10px",
          border: "1px solid var(--border-subtle)",
          background: "var(--bg-canvas)",
        }}
      >
        {!messages && !failed && (
          <div style={{ fontSize: "12.5px", color: "var(--text-muted)", margin: "auto" }}>
            {zh ? "正在加载…" : "Loading…"}
          </div>
        )}
        {messages && messages.length === 0 && !failed && (
          <div style={{ fontSize: "12.5px", color: "var(--text-muted)", margin: "auto", textAlign: "center" }}>
            {zh ? "暂无会议室消息，在下方输入内容广播给所有已连接设备。" : "No room messages yet. Broadcast a message below to all connected devices."}
          </div>
        )}
        {messages?.map((m) => {
          const isHost = Boolean(m.from_host);
          const timeText = formatMessageTime(m.timestamp_unix);
          return (
            <div
              key={m.message_id}
              style={{
                display: "flex",
                flexDirection: "column",
                alignItems: isHost ? "flex-end" : "flex-start",
                gap: "2px",
              }}
            >
              <div
                style={{
                  display: "flex",
                  alignItems: "center",
                  gap: "6px",
                  fontSize: "11px",
                  color: "var(--text-muted)",
                  paddingInline: "4px",
                }}
              >
                <span style={{ fontWeight: 600, color: isHost ? "var(--accent-text)" : "var(--text-secondary)" }}>
                  {m.sender_name}
                  {isHost ? (zh ? "（本机）" : " (Host)") : ""}
                </span>
                {timeText && <span className="font-mono">{timeText}</span>}
              </div>
              <div
                style={{
                  maxInlineSize: "min(82%, 560px)",
                  padding: "8px 12px",
                  borderRadius: isHost ? "12px 12px 3px 12px" : "12px 12px 12px 3px",
                  border: isHost ? "1px solid var(--accent-primary)" : "1px solid var(--border-subtle)",
                  background: isHost ? "var(--accent-soft)" : "var(--bg-surface)",
                  color: "var(--text-primary)",
                  fontSize: "13px",
                  lineHeight: 1.45,
                  wordBreak: "break-word",
                  whiteSpace: "pre-wrap",
                }}
              >
                {m.text}
              </div>
            </div>
          );
        })}
      </div>

      {/* Composer */}
      <div style={{ display: "flex", gap: "8px", alignItems: "center" }}>
        <Input
          className="pl-input"
          style={{ flex: 1, minInlineSize: 0 }}
          value={draft}
          readOnly={sending}
          disabled={!canSend}
          aria-label={inputLabel}
          maxLength={2048}
          placeholder={
            zh
              ? "向会议室中所有设备发送消息…（Enter 发送）"
              : "Broadcast a message to everyone in this room… (Enter to send)"
          }
          onChange={(ev) => onDraftChange(ev.target.value)}
          onKeyDown={(ev) => {
            if (
              ev.key === "Enter" &&
              !ev.repeat &&
              !ev.nativeEvent.isComposing &&
              ev.nativeEvent.keyCode !== 229
            ) {
              ev.preventDefault();
              void handleSubmit();
            }
          }}
        />
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={!canSend || !draft.trim() || sending}
          onClick={() => void handleSubmit()}
        >
          <Send size={13} aria-hidden="true" />
          <span>{zh ? "发送" : "Send"}</span>
        </Button>
      </div>
    </section>
  );
};
