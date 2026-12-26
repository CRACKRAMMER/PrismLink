import React, { useCallback, useEffect, useId, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { listen } from "@tauri-apps/api/event";
import { Button, Input, usePrismUi } from "@prismlink/ui";
import { bytesToSafeDataUrl } from "./collaboration";
import { getClientSettings, listenDaemonEvents } from "./tauriBridge";

export interface ClipboardHistoryItem {
  item_id: string;
  origin_device_id: string;
  origin_device_name: string;
  created_at_ms: number;
  kind: "text" | "image" | "rich_text";
  mime_type: string;
  byte_len: number;
  inline_text?: string | null;
  preview_text: string;
  thumbnail_bytes?: string | number[];
  thumbnail_mime: string;
  image_width: number;
  image_height: number;
  local_blob_ready: boolean;
  pinned?: boolean;
}

function formatAge(tsMs: number, zh: boolean): string {
  if (!tsMs) return "";
  const deltaSec = Math.max(0, Math.floor((Date.now() - tsMs) / 1000));
  if (deltaSec < 60) return zh ? "刚刚" : "just now";
  if (deltaSec < 3600) {
    const m = Math.floor(deltaSec / 60);
    return zh ? `${m} 分钟前` : `${m}m ago`;
  }
  const h = Math.floor(deltaSec / 3600);
  return zh ? `${h} 小时前` : `${h}h ago`;
}

export const ClipboardPopupApp: React.FC = () => {
  const { locale, setThemeMode, setLocaleMode } = usePrismUi();
  const zh = locale === "zh-CN";
  const listboxId = useId();

  const [items, setItems] = useState<ClipboardHistoryItem[]>([]);
  const [localDeviceId, setLocalDeviceId] = useState<string>("");
  const [query, setQuery] = useState("");
  const [pinnedPopup, setPinnedPopup] = useState(false);
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [loading, setLoading] = useState(true);
  const [statusMsg, setStatusMsg] = useState<{ text: string; isError: boolean } | null>(null);
  const [applyingId, setApplyingId] = useState<string | null>(null);
  const [confirmClear, setConfirmClear] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const optionRefs = useRef<Map<string, HTMLDivElement>>(new Map());
  const keyboardNavRef = useRef(false);

  const syncAppearance = useCallback(async () => {
    try {
      const cfg = await getClientSettings();
      const t = cfg?.ui?.theme;
      if (t === "system" || t === "dark" || t === "light") setThemeMode(t);
      const l = cfg?.ui?.locale;
      if (l === "system" || l === "zh-CN" || l === "en") setLocaleMode(l);
    } catch {
      /* keep PrismUiProvider defaults */
    }
  }, [setLocaleMode, setThemeMode]);

  const hidePopup = useCallback(async () => {
    setConfirmClear(false);
    try {
      await getCurrentWindow().hide();
    } catch {
      /* ignore when outside Tauri */
    }
  }, []);

  const loadHistory = useCallback(async () => {
    try {
      const [status, list] = await Promise.all([
        invoke<{ device_id?: string }>("daemon_get_status").catch(() => ({} as { device_id?: string })),
        invoke<ClipboardHistoryItem[]>("daemon_plugin_action", {
          pluginId: "core.clipboard",
          action: "list",
          params: {},
        }),
      ]);
      if (status?.device_id) setLocalDeviceId(status.device_id);
      setItems(Array.isArray(list) ? list : []);
      // Never wipe an active error banner during background refreshes.
      setStatusMsg((prev) => (prev?.isError ? prev : null));
    } catch (err) {
      setStatusMsg({ text: err instanceof Error ? err.message : String(err), isError: true });
    } finally {
      setLoading(false);
    }
  }, []);

  useEffect(() => {
    void syncAppearance();
    void loadHistory();
    let disposed = false;
    let unlistenFocusFn: (() => void) | null = null;
    void listen("prismlink-clipboard-refresh", () => {
      setSelectedIndex(0);
      setConfirmClear(false);
      void syncAppearance();
      void loadHistory();
      window.setTimeout(() => searchInputRef.current?.focus(), 30);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenFocusFn = fn;
    });
    let eventTimer = 0;
    let unlistenDaemonFn: (() => void) | null = null;
    void listenDaemonEvents((ev) => {
      if (disposed) return;
      if (
        ev.event !== "clipboard_changed" &&
        ev.event !== "config_reloaded" &&
        ev.event !== "peers_changed"
      ) {
        return;
      }
      if (document.hidden) return;
      window.clearTimeout(eventTimer);
      eventTimer = window.setTimeout(() => {
        if (!disposed) void loadHistory();
      }, 35);
    }).then((fn) => {
      if (disposed) fn();
      else unlistenDaemonFn = fn;
    });
    const onWindowFocus = () => {
      void syncAppearance();
      void loadHistory();
      searchInputRef.current?.focus();
    };
    const onVisibility = () => {
      if (!document.hidden) {
        void syncAppearance();
        void loadHistory();
      }
    };
    const onStorage = () => {
      void syncAppearance();
    };
    window.addEventListener("focus", onWindowFocus);
    window.addEventListener("storage", onStorage);
    document.addEventListener("visibilitychange", onVisibility);
    const interval = window.setInterval(() => {
      if (!document.hidden) void loadHistory();
    }, 15000);
    return () => {
      disposed = true;
      window.removeEventListener("focus", onWindowFocus);
      window.removeEventListener("storage", onStorage);
      document.removeEventListener("visibilitychange", onVisibility);
      window.clearTimeout(eventTimer);
      window.clearInterval(interval);
      unlistenFocusFn?.();
      unlistenDaemonFn?.();
    };
  }, [loadHistory, syncAppearance]);

  // Memoize validated thumbnail data URLs per item_id so hover/selection changes never recompute Base64.
  const thumbnailMap = useMemo(() => {
    const map = new Map<string, string>();
    for (const item of items) {
      if (item.kind === "image" && item.thumbnail_bytes) {
        const url = bytesToSafeDataUrl(item.thumbnail_bytes, item.thumbnail_mime);
        if (url) map.set(item.item_id, url);
      }
    }
    return map;
  }, [items]);

  const filtered = useMemo(() => {
    const q = query.trim().toLowerCase();
    const sorted = [...items].sort((a, b) => {
      const pa = a.pinned ? 1 : 0;
      const pb = b.pinned ? 1 : 0;
      if (pa !== pb) return pb - pa;
      return b.created_at_ms - a.created_at_ms;
    });
    if (!q) return sorted;
    return sorted.filter(
      (it) =>
        it.preview_text.toLowerCase().includes(q) ||
        (it.inline_text ?? "").toLowerCase().includes(q) ||
        it.origin_device_name.toLowerCase().includes(q),
    );
  }, [items, query]);

  useEffect(() => {
    if (selectedIndex >= filtered.length) {
      setSelectedIndex(Math.max(0, filtered.length - 1));
    }
  }, [filtered.length, selectedIndex]);

  useEffect(() => {
    if (!keyboardNavRef.current) return;
    keyboardNavRef.current = false;
    const item = filtered[selectedIndex];
    if (item) {
      const el = optionRefs.current.get(item.item_id);
      if (el && typeof el.scrollIntoView === "function") {
        el.scrollIntoView({ block: "nearest" });
      }
    }
  }, [filtered, selectedIndex]);

  const applyItem = useCallback(
    async (item: ClipboardHistoryItem) => {
      if (applyingId) return;
      setApplyingId(item.item_id);
      if (!item.local_blob_ready) {
        setStatusMsg({
          text: zh ? "正在从对端拉取原图/原文…" : "Fetching original payload from peer…",
          isError: false,
        });
      }
      try {
        await invoke("daemon_plugin_action", {
          pluginId: "core.clipboard",
          action: "apply_item",
          params: { item_id: item.item_id },
        });
        setStatusMsg({ text: zh ? "已写入系统剪贴板" : "Copied to clipboard", isError: false });
        if (!pinnedPopup) {
          await hidePopup();
        }
      } catch (err) {
        setStatusMsg({ text: err instanceof Error ? err.message : String(err), isError: true });
      } finally {
        setApplyingId(null);
      }
    },
    [applyingId, hidePopup, pinnedPopup, zh],
  );

  const toggleItemPin = useCallback(
    async (e: React.MouseEvent, item: ClipboardHistoryItem) => {
      e.stopPropagation();
      try {
        await invoke("daemon_plugin_action", {
          pluginId: "core.clipboard",
          action: "toggle_pin",
          params: { item_id: item.item_id },
        });
        setStatusMsg(null);
        await loadHistory();
      } catch (err) {
        setStatusMsg({ text: err instanceof Error ? err.message : String(err), isError: true });
      }
    },
    [loadHistory],
  );

  const deleteItem = useCallback(
    async (e: React.MouseEvent, item: ClipboardHistoryItem) => {
      e.stopPropagation();
      try {
        await invoke("daemon_plugin_action", {
          pluginId: "core.clipboard",
          action: "delete_item",
          params: { item_id: item.item_id },
        });
        setStatusMsg(null);
        await loadHistory();
      } catch (err) {
        setStatusMsg({ text: err instanceof Error ? err.message : String(err), isError: true });
      }
    },
    [loadHistory],
  );

  const clearHistory = useCallback(async () => {
    setConfirmClear(false);
    try {
      await invoke("daemon_plugin_action", {
        pluginId: "core.clipboard",
        action: "clear_history",
        params: { include_pinned: false },
      });
      setStatusMsg({ text: zh ? "已清空未置顶记录" : "Cleared unpinned items", isError: false });
      await loadHistory();
    } catch (err) {
      setStatusMsg({ text: err instanceof Error ? err.message : String(err), isError: true });
    }
  }, [loadHistory, zh]);

  const toggleWindowPin = useCallback(async () => {
    const next = !pinnedPopup;
    setPinnedPopup(next);
    try {
      await invoke("set_clipboard_popup_pinned", { pinned: next });
    } catch {
      /* ignore */
    }
  }, [pinnedPopup]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      // Guard IME composition (CJK) so confirming candidate words never triggers Enter copy.
      if (e.isComposing || e.keyCode === 229) return;
      if (e.key === "Escape") {
        e.preventDefault();
        if (confirmClear) {
          setConfirmClear(false);
        } else {
          void hidePopup();
        }
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        keyboardNavRef.current = true;
        setSelectedIndex((idx) => Math.min(Math.max(0, filtered.length - 1), idx + 1));
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        keyboardNavRef.current = true;
        setSelectedIndex((idx) => Math.max(0, idx - 1));
      } else if (e.key === "Enter" && filtered[selectedIndex]) {
        // Never hijack Enter when user explicitly tabbed onto a toolbar/item action button.
        const target = e.target as HTMLElement | null;
        if (target?.tagName === "BUTTON") return;
        e.preventDefault();
        void applyItem(filtered[selectedIndex]);
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [applyItem, confirmClear, filtered, hidePopup, selectedIndex]);

  const activeItem = filtered[selectedIndex];
  const activeOptionId = activeItem ? `${listboxId}-opt-${activeItem.item_id}` : undefined;

  return (
    <div className="pl-popup-shell">
      <header data-tauri-drag-region className="pl-popup-header">
        <div data-tauri-drag-region style={{ fontWeight: 600, fontSize: 13 }}>
          {zh ? "PrismLink 剪贴板历史" : "PrismLink Clipboard"}
        </div>
        <div className="pl-row" style={{ gap: 6 }}>
          <Button
            type="button"
            className={pinnedPopup ? "pl-btn pl-btn-primary" : "pl-btn"}
            style={{ padding: "3px 8px", minBlockSize: 26, fontSize: 11 }}
            aria-pressed={pinnedPopup}
            title={
              zh
                ? pinnedPopup
                  ? "取消固定窗口"
                  : "固定窗口（失焦不隐藏）"
                : pinnedPopup
                  ? "Unpin popup"
                  : "Pin popup"
            }
            onClick={() => void toggleWindowPin()}
          >
            {pinnedPopup ? (zh ? "已固定" : "Pinned") : zh ? "固定" : "Pin"}
          </Button>
          {confirmClear ? (
            <>
              <Button
                type="button"
                className="pl-btn pl-btn-danger"
                style={{ padding: "3px 8px", minBlockSize: 26, fontSize: 11 }}
                onClick={() => void clearHistory()}
              >
                {zh ? "确认清空" : "Confirm"}
              </Button>
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                style={{ padding: "3px 7px", minBlockSize: 26, fontSize: 11 }}
                onClick={() => setConfirmClear(false)}
              >
                {zh ? "取消" : "Cancel"}
              </Button>
            </>
          ) : (
            <Button
              type="button"
              className="pl-btn"
              style={{ padding: "3px 8px", minBlockSize: 26, fontSize: 11 }}
              title={zh ? "清空未置顶记录" : "Clear unpinned"}
              disabled={items.length === 0}
              onClick={() => setConfirmClear(true)}
            >
              {zh ? "清空" : "Clear"}
            </Button>
          )}
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            style={{ padding: "2px 6px", minBlockSize: 26, fontSize: 15 }}
            aria-label={zh ? "关闭" : "Close"}
            onClick={() => void hidePopup()}
          >
            ×
          </Button>
        </div>
      </header>

      <div className="pl-popup-search">
        <Input
          ref={searchInputRef}
          className="pl-input"
          type="search"
          role="combobox"
          aria-autocomplete="list"
          aria-expanded="true"
          aria-controls={listboxId}
          aria-activedescendant={activeOptionId}
          aria-label={zh ? "搜索剪贴板历史" : "Search clipboard history"}
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            setSelectedIndex(0);
          }}
          placeholder={
            zh
              ? "搜索历史记录… (↑↓ 选择，Enter 复制，Esc 关闭)"
              : "Search clipboard… (↑↓ select, Enter copy, Esc close)"
          }
          style={{ width: "100%", fontSize: 12 }}
        />
      </div>

      <div
        id={listboxId}
        role="listbox"
        aria-label={zh ? "剪贴板条目列表" : "Clipboard items"}
        className="pl-popup-list"
      >
        {loading ? (
          <div className="pl-text-muted" style={{ padding: 24, textAlign: "center", fontSize: 12 }}>
            {zh ? "正在加载剪贴板历史…" : "Loading clipboard history…"}
          </div>
        ) : filtered.length === 0 ? (
          <div className="pl-text-muted" style={{ padding: 24, textAlign: "center", fontSize: 12 }}>
            {query.trim()
              ? zh
                ? "没有匹配的记录"
                : "No matching items"
              : zh
                ? "暂无剪贴板记录。复制文字或图片后会自动出现在这里（密码等敏感内容会被自动过滤）。"
                : "No clipboard items yet. Copied text and images appear here automatically (passwords are filtered out)."}
          </div>
        ) : (
          filtered.map((item, idx) => {
            const isSelected = idx === selectedIndex;
            const isLocal =
              item.origin_device_id === "local" ||
              (localDeviceId !== "" && item.origin_device_id === localDeviceId);
            const thumb = thumbnailMap.get(item.item_id) ?? null;
            const optId = `${listboxId}-opt-${item.item_id}`;
            const isFetching = applyingId === item.item_id;
            return (
              <div
                key={item.item_id}
                id={optId}
                ref={(el) => {
                  if (el) optionRefs.current.set(item.item_id, el);
                  else optionRefs.current.delete(item.item_id);
                }}
                role="option"
                aria-selected={isSelected}
                className="pl-popup-item"
                onMouseEnter={() => setSelectedIndex(idx)}
                onClick={() => void applyItem(item)}
              >
                <div className="pl-popup-item-head">
                  <div className="pl-row" style={{ gap: 6, minWidth: 0 }}>
                    <span className="pl-popup-origin" data-local={isLocal ? "true" : "false"}>
                      {isLocal
                        ? zh
                          ? "本机"
                          : "This device"
                        : item.origin_device_name || item.origin_device_id.slice(0, 8)}
                    </span>
                    <span>{formatAge(item.created_at_ms, zh)}</span>
                    {item.kind === "image" && (
                      <span>
                        {item.image_width}×{item.image_height}
                      </span>
                    )}
                    {!item.local_blob_ready && (
                      <span className="pl-popup-remote-badge">
                        {isFetching
                          ? zh
                            ? "拉取中…"
                            : "Fetching…"
                          : zh
                            ? "按需拉取"
                            : "Remote"}
                      </span>
                    )}
                  </div>
                  <div className="pl-row" style={{ gap: 4 }}>
                    <button
                      type="button"
                      tabIndex={-1}
                      onClick={(e) => void toggleItemPin(e, item)}
                      aria-label={item.pinned ? (zh ? "取消置顶" : "Unpin item") : zh ? "置顶保留" : "Pin item"}
                      aria-pressed={Boolean(item.pinned)}
                      title={item.pinned ? (zh ? "取消置顶" : "Unpin") : zh ? "置顶保留" : "Pin item"}
                      className="pl-btn pl-btn-ghost"
                      style={{
                        padding: "2px 6px",
                        minBlockSize: 22,
                        fontSize: 11,
                        color: item.pinned ? "var(--status-derp)" : "var(--text-muted)",
                      }}
                    >
                      {item.pinned ? (zh ? "已置顶" : "Pinned") : zh ? "置顶" : "Pin"}
                    </button>
                    <button
                      type="button"
                      tabIndex={-1}
                      onClick={(e) => void deleteItem(e, item)}
                      aria-label={zh ? "删除此条记录" : "Delete item"}
                      title={zh ? "删除" : "Delete"}
                      className="pl-btn pl-btn-ghost"
                      style={{
                        padding: "2px 6px",
                        minBlockSize: 22,
                        fontSize: 11,
                        color: "var(--text-muted)",
                      }}
                    >
                      ×
                    </button>
                  </div>
                </div>

                {item.kind === "image" ? (
                  <div className="pl-row" style={{ gap: 8 }}>
                    {thumb ? (
                      <img src={thumb} alt={item.preview_text || "Image"} className="pl-popup-thumb" />
                    ) : (
                      <span className="pl-text-secondary" style={{ fontSize: 12 }}>
                        {item.preview_text || (zh ? "[图片]" : "[Image]")}
                      </span>
                    )}
                    <span className="pl-text-muted" style={{ fontSize: 11 }}>
                      {Math.max(1, Math.round(item.byte_len / 1024))} KB
                      {isFetching ? (zh ? " · 正在写入…" : " · Copying…") : ""}
                    </span>
                  </div>
                ) : (
                  <div
                    style={{
                      fontSize: 12.5,
                      lineHeight: 1.45,
                      wordBreak: "break-word",
                      whiteSpace: "pre-wrap",
                      maxBlockSize: 64,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                    }}
                  >
                    {item.preview_text || item.inline_text || ""}
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>

      <footer
        className="pl-popup-footer"
        data-error={statusMsg?.isError ? "true" : "false"}
        role={statusMsg?.isError ? "alert" : "status"}
        aria-live={statusMsg?.isError ? "assertive" : "polite"}
      >
        <span>
          {statusMsg?.text ||
            (zh
              ? `${filtered.length} 条记录 · 回车写入系统剪贴板`
              : `${filtered.length} items · Enter to copy`)}
        </span>
        {statusMsg?.isError ? (
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            style={{ padding: "1px 6px", minBlockSize: 20, fontSize: 11 }}
            onClick={() => setStatusMsg(null)}
          >
            {zh ? "忽略" : "Dismiss"}
          </button>
        ) : (
          <span>{zh ? "敏感密码自动跳过" : "Secrets filtered"}</span>
        )}
      </footer>
    </div>
  );
};
