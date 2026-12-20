import { useEffect, useRef, useState } from "react";
import { Button, Input } from "../controls";
import { usePrismUi } from "../i18n";
import type { AdminOverviewResponse, ChatLogEntry, HostAdminAdapter } from "../types";

interface Reply {
  draft: string;
  sending: boolean;
}

const empty: Reply = { draft: "", sending: false };

// The admin tabs unmount their panels. Keep drafts and pending requests in
// the console, keyed by the active client, and forget them on disconnect.
export function useChatReplies(
  overview: AdminOverviewResponse | null,
  adapter: HostAdminAdapter,
  onError: (message: string) => void,
) {
  const [replies, setReplies] = useState<Record<string, Reply>>({});

  useEffect(() => {
    const active = new Set(overview?.active_sessions.map(session => session.session_id));
    setReplies(prev => {
      const closed = Object.keys(prev).filter(id => !active.has(id));
      if (!closed.length) return prev;
      const next = { ...prev };
      for (const id of closed) delete next[id];
      return next;
    });
  }, [overview?.active_sessions]);

  return (sessionId: string) => {
    const reply = replies[sessionId] ?? empty;
    return {
      ...reply,
      edit: (draft: string) => {
        setReplies(prev => ({ ...prev, [sessionId]: { draft, sending: false } }));
      },
      send: async () => {
        if (reply.sending || !reply.draft.trim() || !adapter.sendSessionChat) return;
        const pending = { ...reply, sending: true };
        setReplies(prev => ({ ...prev, [sessionId]: pending }));
        let next = empty;
        try {
          await adapter.sendSessionChat(sessionId, reply.draft.trim());
        } catch (error) {
          next = reply;
          onError(error instanceof Error ? error.message : String(error));
        } finally {
          setReplies(prev => prev[sessionId] === pending ? { ...prev, [sessionId]: next } : prev);
        }
      },
    };
  };
}

interface Props extends Reply {
  adapter: HostAdminAdapter;
  sessionId: string;
  open: boolean;
  edit: (draft: string) => void;
  send: () => Promise<void>;
}

export function SessionChat({ adapter, sessionId, open, draft, sending, edit, send }: Props) {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const [messages, setMessages] = useState<ChatLogEntry[] | null>(null);
  const [failed, setFailed] = useState(false);
  const history = useRef<HTMLDivElement>(null);
  const follow = useRef(true);
  const lastId = messages?.at(-1)?.message_id;

  useEffect(() => {
    if (!open || sending || !adapter.listSessionChat) return;
    let cancelled = false;
    let timer: number;
    const read = async () => {
      if (document.visibilityState === "visible") {
        try {
          const rows = await adapter.listSessionChat!(sessionId);
          if (cancelled) return;
          setMessages(rows);
          setFailed(false);
        } catch {
          if (!cancelled) setFailed(true);
        }
      }
      if (!cancelled) timer = window.setTimeout(read, 3000);
    };
    void read();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [open, sending, adapter, sessionId]);

  useEffect(() => {
    const list = history.current;
    if (list && follow.current) list.scrollTop = list.scrollHeight;
  }, [open, lastId]);

  if (!open || !adapter.sendSessionChat) return null;

  const submit = () => {
    follow.current = true;
    void send();
  };

  const label = zh ? "回复客户端消息" : "Reply to client";
  return (
    <div className="pl-session-chat">
      {failed && <span role="status">{zh ? "聊天记录加载失败，正在重试…" : "Chat unavailable. Retrying…"}</span>}
      <div
        ref={history}
        className="pl-chat-history"
        role="log"
        aria-label={zh ? "聊天记录" : "Chat history"}
        onScroll={event => {
          const el = event.currentTarget;
          follow.current = el.scrollHeight - el.scrollTop - el.clientHeight < 8;
        }}
      >
        {!messages && !failed && (zh ? "正在加载…" : "Loading…")}
        {messages?.length === 0 && !failed && (zh ? "暂无会话消息" : "No chat messages yet")}
        {messages?.map(m => (
          <div key={m.message_id}>
            <strong style={{ color: m.from_host ? "var(--accent-text)" : "var(--text-primary)" }}>
              {m.sender_name}:
            </strong>{" "}
            {m.text}
          </div>
        ))}
      </div>
      <div style={{ display: "flex", gap: "6px" }}>
        <Input
          className="pl-input"
          style={{ flex: 1, fontSize: "12px", padding: "4px 8px" }}
          value={draft}
          readOnly={sending}
          aria-label={label}
          maxLength={2048}
          onChange={e => edit(e.target.value)}
          placeholder={`${label}…`}
          onKeyDown={e => {
            if (e.key === "Enter" && !e.repeat && !e.nativeEvent.isComposing && e.nativeEvent.keyCode !== 229) {
              e.preventDefault();
              submit();
            }
          }}
        />
        <Button
          type="button"
          className="pl-btn"
          style={{ padding: "4px 10px", fontSize: "11.5px" }}
          disabled={!draft.trim() || sending}
          onClick={submit}
        >
          {zh ? "发送" : "Send"}
        </Button>
      </div>
    </div>
  );
}
