import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Check, ChevronDown, Pencil, Plus, RefreshCw, Search, SlidersHorizontal, Trash2, X } from "lucide-react";
import { usePrismUi } from "../i18n";
import type { ClientProfile, ClientSettings } from "../types";
import {
  deleteClientProfile,
  formatVideoSpecSummary,
  isActiveProfileModified,
  renameClientProfile,
  saveCurrentAsProfile,
  selectClientProfile,
  updateActiveProfileFromCurrent,
} from "../presets";

export interface ProfileDropdownProps {
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  compact?: boolean;
}

interface MenuItem {
  id: string | null; // null = direct manual mode
  name: string;
  spec: string;
  profile?: ClientProfile;
}

/**
 * Searchable single-select dropdown for switching & managing user custom profiles.
 * - Renders via `createPortal` with viewport-clamped placement (never clipped by headers/overflow).
 * - Supports live search filtering by profile name or specs (`1440`, `4:4:4`, `120`, etc.).
 * - Keeps active profile selected with a "Modified" badge when parameters diverge, offering
 *   one-click Overwrite Update or Save-as-New inline inside the popover footer.
 */
export const ProfileDropdown: React.FC<ProfileDropdownProps> = ({
  settings,
  onChange,
  compact = false,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";

  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [highlightIdx, setHighlightIdx] = useState(0);
  const [creating, setCreating] = useState(false);
  const [newName, setNewName] = useState("");
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState("");
  const [menuPos, setMenuPos] = useState<{ top: number; left: number; width: number; maxHeight: number }>({
    top: 0,
    left: 0,
    width: 310,
    maxHeight: 380,
  });

  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const searchRef = useRef<HTMLInputElement | null>(null);
  const newNameRef = useRef<HTMLInputElement | null>(null);
  const listboxId = React.useId();

  const profiles = settings.profiles ?? [];
  const activeProfile = useMemo(
    () => profiles.find((p) => p.id === settings.active_profile_id) ?? null,
    [profiles, settings.active_profile_id],
  );
  const modified = useMemo(() => isActiveProfileModified(settings), [settings]);

  const allItems = useMemo<MenuItem[]>(() => {
    const manualSpec = formatVideoSpecSummary(settings.video, zh);
    const list: MenuItem[] = [
      {
        id: null,
        name: zh ? "手动配置" : "Manual",
        spec: manualSpec,
      },
    ];
    for (const p of profiles) {
      list.push({
        id: p.id,
        name: p.name,
        spec: formatVideoSpecSummary(p.video, zh),
        profile: p,
      });
    }
    return list;
  }, [profiles, settings.video, zh]);

  const filteredItems = useMemo(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allItems;
    return allItems.filter(
      (item) =>
        item.name.toLowerCase().includes(q) ||
        item.spec.toLowerCase().includes(q),
    );
  }, [allItems, query]);

  const updatePlacement = useCallback(() => {
    const btn = triggerRef.current;
    if (!btn || typeof window === "undefined") return;
    const rect = btn.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;
    const pad = 10;
    const gap = 6;
    const width = Math.min(Math.max(rect.width, 352), vw - pad * 2);
    const left = Math.max(pad, Math.min(rect.right - width, vw - width - pad));
    const spaceBelow = vh - rect.bottom - gap - pad;
    const spaceAbove = rect.top - gap - pad;
    const openAbove = spaceBelow < 230 && spaceAbove > spaceBelow;
    const maxHeight = Math.max(180, Math.min(400, openAbove ? spaceAbove : spaceBelow));
    const estHeight = Math.min(340, maxHeight);
    const top = openAbove
      ? Math.max(pad, rect.top - gap - estHeight)
      : Math.max(pad, Math.min(rect.bottom + gap, vh - pad - estHeight));
    setMenuPos({ top, left, width, maxHeight });
  }, []);

  useEffect(() => {
    if (!open) return;
    updatePlacement();
    const raf = window.requestAnimationFrame(() => {
      searchRef.current?.focus();
    });
    const onResize = () => updatePlacement();
    const onPointerDown = (ev: MouseEvent) => {
      const t = ev.target as Node | null;
      if (!t) return;
      if (triggerRef.current?.contains(t) || popoverRef.current?.contains(t)) return;
      setOpen(false);
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") {
        ev.preventDefault();
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    window.addEventListener("resize", onResize);
    window.addEventListener("scroll", onResize, true);
    document.addEventListener("mousedown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.cancelAnimationFrame(raf);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("scroll", onResize, true);
      document.removeEventListener("mousedown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [open, updatePlacement]);

  useEffect(() => {
    if (creating) {
      window.requestAnimationFrame(() => newNameRef.current?.focus());
    }
  }, [creating]);

  useEffect(() => {
    if (highlightIdx >= filteredItems.length) {
      setHighlightIdx(Math.max(0, filteredItems.length - 1));
    }
  }, [filteredItems.length, highlightIdx]);

  const handleSelect = (id: string | null) => {
    onChange(selectClientProfile(settings, id));
    setOpen(false);
    setQuery("");
    setCreating(false);
    setRenamingId(null);
  };

  const handleCreateSubmit = () => {
    const trimmed = newName.trim();
    if (!trimmed) return;
    onChange(saveCurrentAsProfile(settings, trimmed));
    setNewName("");
    setCreating(false);
    setQuery("");
  };

  const handleRenameSubmit = (id: string) => {
    const trimmed = renameDraft.trim();
    if (trimmed) {
      onChange(renameClientProfile(settings, id, trimmed));
    }
    setRenamingId(null);
    setRenameDraft("");
  };

  const triggerLabel = activeProfile ? activeProfile.name : zh ? "手动配置" : "Manual";

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className="pl-btn"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        onClick={() => {
          setOpen((v) => {
            const next = !v;
            if (next) {
              setQuery("");
              setCreating(false);
              setRenamingId(null);
              const curIdx = allItems.findIndex((i) => i.id === (activeProfile?.id ?? null));
              setHighlightIdx(curIdx >= 0 ? curIdx : 0);
            }
            return next;
          });
        }}
        style={{
          minInlineSize: compact ? "168px" : "200px",
          maxInlineSize: "270px",
          justifyContent: "space-between",
          gap: "8px",
          background: "var(--bg-surface)",
          borderColor: open ? "var(--accent-primary)" : "var(--border-subtle)",
        }}
      >
        <span style={{ display: "inline-flex", alignItems: "center", gap: "7px", minInlineSize: 0 }}>
          <SlidersHorizontal size={13} aria-hidden="true" style={{ color: "var(--accent-primary)", flexShrink: 0 }} />
          <span
            style={{
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              fontWeight: 560,
            }}
          >
            {triggerLabel}
          </span>
          {activeProfile && modified && (
            <span
              style={{
                fontSize: "10.5px",
                fontWeight: 600,
                padding: "1px 6px",
                borderRadius: "999px",
                background: "var(--accent-soft)",
                color: "var(--accent-text)",
                flexShrink: 0,
              }}
            >
              {zh ? "已修改" : "Modified"}
            </span>
          )}
        </span>
        <ChevronDown
          size={14}
          aria-hidden="true"
          style={{
            color: "var(--text-muted)",
            flexShrink: 0,
            transform: open ? "rotate(180deg)" : "none",
            transition: "transform 140ms ease",
          }}
        />
      </button>

      {open &&
        typeof document !== "undefined" &&
        createPortal(
          <div
            ref={popoverRef}
            role="dialog"
            aria-label={zh ? "选择配置方案" : "Select Profile"}
            style={{
              position: "fixed",
              top: `${menuPos.top}px`,
              left: `${menuPos.left}px`,
              width: `${menuPos.width}px`,
              maxHeight: `${menuPos.maxHeight}px`,
              zIndex: 1200,
              display: "flex",
              flexDirection: "column",
              borderRadius: "12px",
              border: "1px solid var(--border-strong)",
              background: "var(--bg-elevated)",
              boxShadow: "0 16px 40px rgba(0, 0, 0, 0.32)",
              overflow: "hidden",
            }}
          >
            {/* Search input header */}
            <div
              style={{
                padding: "10px",
                borderBlockEnd: "1px solid var(--border-subtle)",
                display: "flex",
                alignItems: "center",
                gap: "6px",
              }}
            >
              <div style={{ position: "relative", flex: 1 }}>
                <Search
                  size={13}
                  aria-hidden="true"
                  style={{
                    position: "absolute",
                    insetInlineStart: "9px",
                    insetBlockStart: "50%",
                    transform: "translateY(-50%)",
                    color: "var(--text-muted)",
                    pointerEvents: "none",
                  }}
                />
                <input
                  ref={searchRef}
                  type="text"
                  className="pl-input"
                  value={query}
                  onChange={(ev) => {
                    setQuery(ev.target.value);
                    setHighlightIdx(0);
                  }}
                  onKeyDown={(ev) => {
                    if (ev.key === "ArrowDown") {
                      ev.preventDefault();
                      setHighlightIdx((i) => Math.min(filteredItems.length - 1, i + 1));
                    } else if (ev.key === "ArrowUp") {
                      ev.preventDefault();
                      setHighlightIdx((i) => Math.max(0, i - 1));
                    } else if (ev.key === "Enter" && filteredItems[highlightIdx]) {
                      ev.preventDefault();
                      handleSelect(filteredItems[highlightIdx].id);
                    }
                  }}
                  placeholder={zh ? "搜索配置方案或参数…" : "Search profiles or specs…"}
                  aria-label={zh ? "搜索配置方案" : "Search profiles"}
                  style={{
                    paddingInlineStart: "28px",
                    paddingInlineEnd: query ? "26px" : "10px",
                    paddingBlock: "6px",
                    fontSize: "12.5px",
                  }}
                />
                {query && (
                  <button
                    type="button"
                    aria-label={zh ? "清空搜索" : "Clear search"}
                    onClick={() => {
                      setQuery("");
                      searchRef.current?.focus();
                    }}
                    style={{
                      position: "absolute",
                      insetInlineEnd: "6px",
                      insetBlockStart: "50%",
                      transform: "translateY(-50%)",
                      background: "transparent",
                      border: "none",
                      color: "var(--text-muted)",
                      cursor: "pointer",
                      padding: "2px",
                      display: "inline-flex",
                    }}
                  >
                    <X size={13} />
                  </button>
                )}
              </div>
            </div>

            {/* Scrollable single-select listbox */}
            <div
              id={listboxId}
              role="listbox"
              aria-label={zh ? "配置方案列表" : "Profiles"}
              style={{
                flex: 1,
                overflowY: "auto",
                overflowX: "hidden",
                padding: "6px",
                display: "flex",
                flexDirection: "column",
                gap: "3px",
              }}
            >
              {filteredItems.length === 0 ? (
                <div
                  style={{
                    padding: "18px 10px",
                    textAlign: "center",
                    fontSize: "12px",
                    color: "var(--text-muted)",
                  }}
                >
                  {zh ? "没有匹配的配置方案" : "No matching profiles"}
                </div>
              ) : (
                filteredItems.map((item, idx) => {
                  const selected = (activeProfile?.id ?? null) === item.id;
                  const highlighted = idx === highlightIdx;
                  const isRenaming = item.id !== null && renamingId === item.id;

                  return (
                    <div
                      key={item.id ?? "__manual__"}
                      role="option"
                      aria-selected={selected}
                      onMouseEnter={() => setHighlightIdx(idx)}
                      style={{
                        display: "flex",
                        alignItems: "center",
                        gap: "6px",
                        padding: "7px 8px",
                        borderRadius: "8px",
                        minInlineSize: 0,
                        maxInlineSize: "100%",
                        boxSizing: "border-box",
                        background: selected
                          ? "var(--accent-soft)"
                          : highlighted
                            ? "var(--bg-surface-hover)"
                            : "transparent",
                        border: selected
                          ? "1px solid var(--accent-primary)"
                          : "1px solid transparent",
                        cursor: isRenaming ? "default" : "pointer",
                      }}
                      onClick={() => {
                        if (!isRenaming) handleSelect(item.id);
                      }}
                    >
                      <span
                        aria-hidden="true"
                        style={{
                          inlineSize: "16px",
                          display: "inline-flex",
                          alignItems: "center",
                          justifyContent: "center",
                          color: "var(--accent-primary)",
                          flexShrink: 0,
                        }}
                      >
                        {selected && <Check size={14} />}
                      </span>

                      <div style={{ flex: 1, minInlineSize: 0 }}>
                        {isRenaming ? (
                          <div
                            style={{ display: "flex", alignItems: "center", gap: "4px" }}
                            onClick={(ev) => ev.stopPropagation()}
                          >
                            <input
                              type="text"
                              className="pl-input"
                              autoFocus
                              value={renameDraft}
                              onChange={(ev) => setRenameDraft(ev.target.value)}
                              onKeyDown={(ev) => {
                                if (ev.key === "Enter" && item.id) handleRenameSubmit(item.id);
                                if (ev.key === "Escape") {
                                  ev.stopPropagation();
                                  setRenamingId(null);
                                }
                              }}
                              style={{ padding: "4px 7px", fontSize: "12px" }}
                            />
                            <button
                              type="button"
                              className="pl-btn pl-btn-primary"
                              style={{ padding: "4px 8px", minBlockSize: "26px", fontSize: "11.5px" }}
                              onClick={() => item.id && handleRenameSubmit(item.id)}
                            >
                              <Check size={12} />
                            </button>
                          </div>
                        ) : (
                          <>
                            <div
                              style={{
                                display: "flex",
                                alignItems: "center",
                                gap: "6px",
                                fontSize: "13px",
                                fontWeight: selected ? 600 : 500,
                                color: selected ? "var(--accent-text)" : "var(--text-primary)",
                              }}
                            >
                              <span
                                style={{
                                  overflow: "hidden",
                                  textOverflow: "ellipsis",
                                  whiteSpace: "nowrap",
                                }}
                              >
                                {item.name}
                              </span>
                              {selected && item.id !== null && modified && (
                                <span
                                  style={{
                                    fontSize: "10px",
                                    padding: "0 5px",
                                    borderRadius: "999px",
                                    background: "var(--bg-elevated)",
                                    color: "var(--accent-text)",
                                    border: "1px solid var(--border-subtle)",
                                    flexShrink: 0,
                                    whiteSpace: "nowrap",
                                  }}
                                >
                                  {zh ? "已修改" : "Modified"}
                                </span>
                              )}
                            </div>
                            <div
                              className="font-mono"
                              style={{
                                fontSize: "11px",
                                color: "var(--text-muted)",
                                overflow: "hidden",
                                textOverflow: "ellipsis",
                                whiteSpace: "nowrap",
                                marginTop: "1px",
                              }}
                            >
                              {item.spec}
                            </div>
                          </>
                        )}
                      </div>

                      {item.id !== null && !isRenaming && (
                        <div
                          style={{ display: "inline-flex", alignItems: "center", gap: "2px", flexShrink: 0 }}
                          onClick={(ev) => ev.stopPropagation()}
                        >
                          <button
                            type="button"
                            className="pl-btn pl-btn-ghost"
                            aria-label={zh ? `重命名 ${item.name}` : `Rename ${item.name}`}
                            title={zh ? "重命名" : "Rename"}
                            onClick={() => {
                              setRenamingId(item.id);
                              setRenameDraft(item.name);
                            }}
                            style={{ padding: "4px", minBlockSize: "24px", minInlineSize: "24px" }}
                          >
                            <Pencil size={12} />
                          </button>
                          <button
                            type="button"
                            className="pl-btn pl-btn-ghost"
                            aria-label={zh ? `删除 ${item.name}` : `Delete ${item.name}`}
                            title={zh ? "删除" : "Delete"}
                            onClick={() => {
                              if (item.id) {
                                onChange(deleteClientProfile(settings, item.id));
                              }
                            }}
                            style={{
                              padding: "4px",
                              minBlockSize: "24px",
                              minInlineSize: "24px",
                              color: "var(--status-danger)",
                            }}
                          >
                            <Trash2 size={12} />
                          </button>
                        </div>
                      )}
                    </div>
                  );
                })
              )}
            </div>

            {/* Footer: Overwrite Modified Profile + Save Current as New Profile */}
            <div
              style={{
                padding: "8px 10px",
                borderBlockStart: "1px solid var(--border-subtle)",
                background: "var(--bg-sidebar)",
                display: "grid",
                gap: "6px",
              }}
            >
              {activeProfile && modified && (
                <button
                  type="button"
                  className="pl-btn pl-btn-primary"
                  title={zh ? `覆盖更新「${activeProfile.name}」` : `Update "${activeProfile.name}"`}
                  style={{
                    inlineSize: "100%",
                    maxInlineSize: "100%",
                    justifyContent: "center",
                    minBlockSize: "30px",
                    fontSize: "12px",
                  }}
                  onClick={() => onChange(updateActiveProfileFromCurrent(settings))}
                >
                  <RefreshCw size={12} aria-hidden="true" style={{ flexShrink: 0 }} />
                  <span
                    style={{
                      minInlineSize: 0,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {zh ? `覆盖更新「${activeProfile.name}」` : `Update "${activeProfile.name}"`}
                  </span>
                </button>
              )}

              {creating ? (
                <div style={{ display: "flex", gap: "6px", alignItems: "center" }}>
                  <input
                    ref={newNameRef}
                    type="text"
                    className="pl-input"
                    value={newName}
                    onChange={(ev) => setNewName(ev.target.value)}
                    onKeyDown={(ev) => {
                      if (ev.key === "Enter") handleCreateSubmit();
                      if (ev.key === "Escape") {
                        ev.stopPropagation();
                        setCreating(false);
                      }
                    }}
                    placeholder={zh ? "输入方案名称…" : "Profile name…"}
                    style={{ padding: "5px 8px", fontSize: "12px" }}
                  />
                  <button
                    type="button"
                    className="pl-btn pl-btn-primary"
                    disabled={!newName.trim()}
                    onClick={handleCreateSubmit}
                    style={{ padding: "5px 10px", minBlockSize: "28px", fontSize: "12px", flexShrink: 0 }}
                  >
                    {zh ? "保存" : "Save"}
                  </button>
                </div>
              ) : (
                <button
                  type="button"
                  className="pl-btn"
                  style={{ inlineSize: "100%", justifyContent: "center", minBlockSize: "30px", fontSize: "12px" }}
                  onClick={() => {
                    setCreating(true);
                    setNewName("");
                  }}
                >
                  <Plus size={13} aria-hidden="true" />
                  <span>
                    {activeProfile && modified
                      ? zh
                        ? "另存为新方案"
                        : "Save as New Profile"
                      : zh
                        ? "保存当前参数为方案"
                        : "Save Current as Profile"}
                  </span>
                </button>
              )}
            </div>
          </div>,
          document.body,
        )}
    </>
  );
};
