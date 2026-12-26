import React from "react";
import {
  ChevronDown,
  ChevronUp,
  Clipboard,
  FileUp,
  Mic,
  MicOff,
  MoreHorizontal,
  MousePointer,
  MousePointerClick,
  PowerOff,
  Volume2,
  VolumeX,
} from "lucide-react";
import { Button } from "@prismlink/ui";
import { onGroupKeyDown, setToolbarTabStop } from "../../webControls";

export interface StreamDockProps {
  toolbarRef: React.RefObject<HTMLDivElement | null>;
  dockCollapsed: boolean;
  dockHovered: boolean;
  pointerLocked: boolean;
  effectiveViewOnly: boolean;
  audioEnabled: boolean;
  micEnabled: boolean;
  allowClipboard: boolean;
  chatUnread: number;
  zh: boolean;
  t: (key: string) => string;
  onHoverChange: (hovered: boolean) => void;
  onToggleDock: (event: React.MouseEvent<HTMLButtonElement>) => void;
  onTogglePointerLock: () => void;
  onToggleAudio: () => void;
  onToggleMic: () => void;
  onPushClipboard: () => void;
  onOpenFilesTab: () => void;
  onToggleMorePopover: () => void;
  onDisconnect: () => void;
}

export const StreamDock: React.FC<StreamDockProps> = ({
  toolbarRef,
  dockCollapsed,
  dockHovered,
  pointerLocked,
  effectiveViewOnly,
  audioEnabled,
  micEnabled,
  allowClipboard,
  chatUnread,
  zh,
  t,
  onHoverChange,
  onToggleDock,
  onTogglePointerLock,
  onToggleAudio,
  onToggleMic,
  onPushClipboard,
  onOpenFilesTab,
  onToggleMorePopover,
  onDisconnect,
}) => (
  <div
    ref={toolbarRef}
    role="toolbar"
    onFocus={(event) => setToolbarTabStop(event.currentTarget, event.target)}
    onKeyDown={onGroupKeyDown}
    aria-label={zh ? "PrismLink Web 远控工具栏" : "PrismLink Web stream controls"}
    aria-controls="remote-video"
    onPointerEnter={() => onHoverChange(true)}
    onPointerLeave={() => onHoverChange(false)}
    style={{
      position: "fixed",
      insetBlockEnd: "16px",
      insetInlineStart: "50%",
      transform:
        pointerLocked && !dockHovered
          ? "translateX(-50%) translateY(6px) scale(0.97)"
          : "translateX(-50%) translateY(0) scale(1)",
      display: "flex",
      flexWrap: "wrap",
      alignItems: "center",
      gap: "6px",
      padding: "6px 10px",
      borderRadius: "14px",
      border: "1px solid var(--border-subtle)",
      background: "var(--bg-hud-glass)",
      backdropFilter: "blur(16px)",
      boxShadow: "var(--shadow-card), var(--surface-highlight)",
      inlineSize: "max-content",
      maxInlineSize: "calc(100vw - 24px)",
      justifyContent: "center",
      opacity: pointerLocked && !dockHovered ? 0.3 : 0.96,
      transition: "opacity 220ms ease, transform 240ms var(--ease-spring)",
      zIndex: 25,
    }}
  >
    {dockCollapsed ? (
      <>
        <Button
          type="button"
          className="pl-btn"
          data-dock-toggle=""
          aria-expanded={false}
          onClick={onToggleDock}
          aria-label={zh ? "展开工具栏" : "Expand controls"}
        >
          <ChevronUp size={14} aria-hidden="true" />
          <span>{zh ? "控制栏" : "Controls"}</span>
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-danger"
          aria-label={t("web.disconnect")}
          onClick={onDisconnect}
        >
          <PowerOff size={14} aria-hidden="true" />
        </Button>
      </>
    ) : (
      <>
        <Button
          type="button"
          className="pl-btn"
          aria-pressed={pointerLocked}
          disabled={effectiveViewOnly}
          onClick={onTogglePointerLock}
        >
          {pointerLocked ? (
            <MousePointer size={14} aria-hidden="true" />
          ) : (
            <MousePointerClick size={14} aria-hidden="true" />
          )}
          <span>{pointerLocked ? t("web.lock_mouse") : zh ? "办公直点" : "Office"}</span>
        </Button>

        <span
          aria-hidden="true"
          style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }}
        />

        <Button
          type="button"
          className="pl-btn"
          aria-pressed={audioEnabled}
          onClick={onToggleAudio}
        >
          {audioEnabled ? <Volume2 size={14} aria-hidden="true" /> : <VolumeX size={14} aria-hidden="true" />}
          <span>{t("web.audio")}</span>
        </Button>

        <Button
          type="button"
          className="pl-btn"
          aria-pressed={micEnabled}
          onClick={() => void onToggleMic()}
        >
          {micEnabled ? <Mic size={14} aria-hidden="true" /> : <MicOff size={14} aria-hidden="true" />}
          <span>{t("web.mic")}</span>
        </Button>

        <span
          aria-hidden="true"
          style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }}
        />

        <Button
          type="button"
          className="pl-btn"
          disabled={!allowClipboard}
          onClick={() => void onPushClipboard()}
        >
          <Clipboard size={14} aria-hidden="true" />
          <span>{t("web.push_clip")}</span>
        </Button>

        <Button
          type="button"
          className="pl-btn"
          popoverTarget="web-tools-popover"
          popoverTargetAction="show"
          onClick={onOpenFilesTab}
        >
          <FileUp size={14} aria-hidden="true" />
          <span>{zh ? "文件" : "Files"}</span>
        </Button>

        <Button
          type="button"
          className="pl-btn"
          popoverTarget="web-tools-popover"
          onClick={onToggleMorePopover}
        >
          <MoreHorizontal size={14} aria-hidden="true" />
          <span>
            {chatUnread > 0
              ? `${zh ? "更多" : "More"} (${chatUnread})`
              : zh
                ? "更多"
                : "More"}
          </span>
        </Button>

        <span
          aria-hidden="true"
          style={{ inlineSize: "1px", blockSize: "20px", background: "var(--border-subtle)", marginInline: "2px" }}
        />

        <Button
          type="button"
          className="pl-btn pl-btn-danger"
          onClick={onDisconnect}
        >
          <PowerOff size={14} aria-hidden="true" />
          <span>{t("web.disconnect")}</span>
        </Button>

        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          aria-label={zh ? "折叠工具栏" : "Collapse toolbar"}
          data-dock-toggle=""
          aria-expanded={true}
          onClick={onToggleDock}
          style={{ padding: "4px", minInlineSize: "26px" }}
        >
          <ChevronDown size={14} aria-hidden="true" />
        </Button>
      </>
    )}
  </div>
);
