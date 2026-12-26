import React from "react";
import {
  Camera,
  CameraOff,
  Eye,
  FileUp,
  Globe,
  Keyboard,
  Maximize2,
  MessageSquare,
  Monitor,
  Moon,
  PenTool,
  Power,
  Shield,
  SlidersHorizontal,
  Sun,
  SunMoon,
  Type,
  X,
} from "lucide-react";
import { Button, Select, Slider, type ThemeMode } from "@prismlink/ui";
import { onGroupKeyDown } from "../../webControls";
import type { WebSessionController } from "../hooks/useWebSession";
import type { WebToolTab } from "../types";
import { RemoteFileBrowser } from "./RemoteFileBrowser";
import { WebClipboardTab } from "./WebClipboardTab";
import { WebChatTab } from "./WebChatTab";

export interface ToolboxPopoverProps {
  toolsPopoverRef: React.RefObject<HTMLDialogElement | null>;
  toolTab: WebToolTab;
  onSelectTab: (tab: WebToolTab) => void;
  zh: boolean;
  t: (key: string) => string;
  themeMode: ThemeMode;
  onCycleTheme: () => void;
  onToggleLocale: () => void;
  session: WebSessionController;
  whiteboardActive: boolean;
  fullscreen: boolean;
  onToggleWhiteboard: () => void;
  onToggleFullscreen: () => void;
}

export const ToolboxPopover: React.FC<ToolboxPopoverProps> = ({
  toolsPopoverRef,
  toolTab,
  onSelectTab,
  zh,
  t,
  themeMode,
  onCycleTheme,
  onToggleLocale,
  session,
  whiteboardActive,
  fullscreen,
  onToggleWhiteboard,
  onToggleFullscreen,
}) => (
  /* Unified Side-Docked Auto-Dismiss Tools Popover (never stacks across Files / Controls / Clipboard / Chat) */
  <dialog
    ref={toolsPopoverRef}
    id="web-tools-popover"
    className="pl-dialog pl-popover"
    popover="auto"
    onToggle={(event) => {
      if (event.newState !== "open") {
        session.setConfirmPowerAction(null);
        return;
      }
      event.currentTarget.scrollTop = 0;
      event.currentTarget.querySelector<HTMLButtonElement>('[role="tab"][aria-selected="true"]')?.focus();
    }}
    aria-labelledby="web-tools-title"
    style={{
      overflowY: "auto",
      boxShadow: "var(--shadow-card), var(--surface-highlight)",
    }}
  >
    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
      <h3 id="web-tools-title" style={{ margin: 0, fontSize: "14px", fontWeight: 600, display: "inline-flex", alignItems: "center", gap: "7px" }}>
        <SlidersHorizontal size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
        <span>{zh ? "远控工具箱" : "Stream Toolbox"}</span>
      </h3>
      <div style={{ display: "inline-flex", alignItems: "center", gap: "4px" }}>
        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          onClick={onCycleTheme}
          aria-label={t("theme.label")}
          style={{ padding: "4px 7px", fontSize: "11.5px" }}
        >
          {themeMode === "system" ? (
            <SunMoon size={13} aria-hidden="true" />
          ) : themeMode === "dark" ? (
            <Moon size={13} aria-hidden="true" />
          ) : (
            <Sun size={13} aria-hidden="true" />
          )}
          <span>{themeMode === "system" ? t("theme.system") : themeMode === "dark" ? t("theme.dark") : t("theme.light")}</span>
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          onClick={onToggleLocale}
          style={{ padding: "4px 7px", fontSize: "11.5px" }}
        >
          <Globe size={13} aria-hidden="true" />
          <span>{zh ? "EN" : "中文"}</span>
        </Button>
        <Button
          type="button"
          className="pl-btn pl-btn-ghost"
          popoverTarget="web-tools-popover"
          popoverTargetAction="hide"
          aria-label={t("common.close")}
          style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
        >
          <X size={15} aria-hidden="true" />
        </Button>
      </div>
    </div>

    <div className="pl-tablist" role="tablist" onKeyDown={onGroupKeyDown} aria-label={zh ? "远控工具标签" : "Stream tool tabs"}>
      <Button
        type="button"
        role="tab"
        className="pl-tab"
        id="web-tab-controls"
        aria-controls="web-tool-panel"
        aria-selected={toolTab === "controls"}
        tabIndex={toolTab === "controls" ? 0 : -1}
        onClick={() => onSelectTab("controls")}
      >
        <SlidersHorizontal size={12} aria-hidden="true" />
        <span>{zh ? "控制与画质" : "Controls"}</span>
      </Button>
      <Button
        type="button"
        role="tab"
        className="pl-tab"
        id="web-tab-files"
        aria-controls="web-tool-panel"
        aria-selected={toolTab === "files"}
        tabIndex={toolTab === "files" ? 0 : -1}
        onClick={() => onSelectTab("files")}
      >
        <FileUp size={12} aria-hidden="true" />
        <span>{zh ? "文件" : "Files"}</span>
      </Button>
      <Button
        type="button"
        role="tab"
        className="pl-tab"
        id="web-tab-text"
        aria-controls="web-tool-panel"
        aria-selected={toolTab === "text"}
        tabIndex={toolTab === "text" ? 0 : -1}
        onClick={() => onSelectTab("text")}
      >
        <Type size={12} aria-hidden="true" />
        <span>{zh ? "剪贴板" : "Clipboard"}</span>
      </Button>
      <Button
        type="button"
        role="tab"
        className="pl-tab"
        id="web-tab-chat"
        aria-controls="web-tool-panel"
        aria-selected={toolTab === "chat"}
        tabIndex={toolTab === "chat" ? 0 : -1}
        onClick={() => onSelectTab("chat")}
      >
        <MessageSquare size={12} aria-hidden="true" />
        <span>{session.chatUnread > 0 ? `${zh ? "聊天" : "Chat"} (${session.chatUnread})` : zh ? "聊天" : "Chat"}</span>
      </Button>
    </div>

    {toolTab === "controls" && (
      <div id="web-tool-panel" role="tabpanel" aria-labelledby="web-tab-controls" style={{ display: "grid", gap: "12px" }}>
        <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={session.viewOnly || session.hostViewOnly}
            disabled={session.hostViewOnly}
            onClick={session.toggleViewOnly}
          >
            <Eye size={13} aria-hidden="true" />
            <span>{zh ? "仅观看" : "View-Only"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={session.cameraEnabled}
            onClick={() => void session.toggleCamera()}
          >
            {session.cameraEnabled ? <Camera size={13} aria-hidden="true" /> : <CameraOff size={13} aria-hidden="true" />}
            <span>{zh ? "摄像头" : "Camera"}</span>
          </Button>
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={whiteboardActive}
            disabled={session.effectiveViewOnly}
            onClick={onToggleWhiteboard}
          >
            <PenTool size={13} aria-hidden="true" />
            <span>{zh ? "白板标注" : "Whiteboard"}</span>
          </Button>
          {session.hostInfo?.privacy_supported && (
            <Button
              type="button"
              className="pl-btn"
              aria-pressed={session.privacyEnabled}
              disabled={session.effectiveViewOnly}
              onClick={session.togglePrivacy}
            >
              <Shield size={13} aria-hidden="true" />
              <span>{zh ? "隐私黑屏" : "Privacy"}</span>
            </Button>
          )}
          <Button
            type="button"
            className="pl-btn"
            aria-pressed={fullscreen}
            onClick={onToggleFullscreen}
          >
            <Maximize2 size={13} aria-hidden="true" />
            <span>{t("web.fullscreen")}</span>
          </Button>
        </div>

        <div style={{ display: "grid", gap: "8px" }}>
          <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
            <Keyboard size={13} aria-hidden="true" />
            <span>{zh ? "一键向被控端发送系统组合键" : "Send Special Key Combinations"}</span>
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
            {(
              [
                ["ctrl_alt_del", "Ctrl+Alt+Del"],
                ["alt_f4", "Alt+F4"],
                ["win_key", "Win / Super"],
                ["esc", "Esc"],
              ] as const
            ).map(([action, label]) => (
              <Button
                key={action}
                type="button"
                className="pl-btn"
                disabled={session.effectiveViewOnly}
                onClick={() => session.sendSpecialKey(action, label)}
              >
                {label}
              </Button>
            ))}
          </div>
        </div>

        {session.hostInfo?.displays && session.hostInfo.displays.length > 0 && (
          <div style={{ display: "grid", gap: "6px" }}>
            <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
              <Monitor size={13} aria-hidden="true" />
              <span>{zh ? "切换远端显示器" : "Switch Remote Display"}</span>
            </div>
            <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
              {session.hostInfo.displays.map((d) => (
                <Button
                  key={d.display_id}
                  type="button"
                  className={session.activeDisplayId === d.display_id ? "pl-btn pl-btn-primary" : "pl-btn"}
                  style={{ fontSize: "11.5px", padding: "4px 9px" }}
                  disabled={session.effectiveViewOnly}
                  onClick={() => session.switchDisplay(d.display_id)}
                >
                  {d.name || `${zh ? "显示器" : "Display"} ${d.display_id}`} · {d.width}×{d.height}
                </Button>
              ))}
            </div>
          </div>
        )}

        <div style={{ display: "grid", gap: "6px" }}>
          <div style={{ fontSize: "12px", color: "var(--text-secondary)", display: "flex", alignItems: "center", gap: "6px" }}>
            <Power size={13} aria-hidden="true" />
            <span>{zh ? "远端电源操作（需被控端开启授权，二次点击确认）" : "Remote Power (requires Host permission, click twice to confirm)"}</span>
          </div>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "6px" }}>
            {(
              [
                ["lock", zh ? "锁屏" : "Lock"],
                ["sleep", zh ? "休眠" : "Sleep"],
                ["restart", zh ? "重启" : "Restart"],
                ["shutdown", zh ? "关机" : "Shutdown"],
              ] as const
            ).map(([action, label]) => {
              const armed = session.confirmPowerAction === action;
              return (
                <Button
                  key={action}
                  type="button"
                  className={armed ? "pl-btn pl-btn-danger" : "pl-btn"}
                  style={{ fontSize: "11.5px", padding: "4px 9px" }}
                  disabled={session.effectiveViewOnly || !session.hostPerms.allow_remote_power}
                  onClick={() => session.handlePowerAction(action)}
                >
                  {armed ? (zh ? `确认${label}?` : `Confirm ${label}?`) : label}
                </Button>
              );
            })}
          </div>
        </div>

        <label style={{ display: "grid", gap: "6px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "动态分辨率与帧率" : "Live Resolution & FPS"}
          </span>
          <Select
            className="pl-select"
            value={session.liveRes}
            onChange={(ev) => {
              session.setLiveRes(ev.target.value);
              session.applyLiveStreamConfig(ev.target.value, session.liveBitrateMbps);
            }}
          >
            <option value="1280x720@30">720p (16:9) @ 30 FPS</option>
            <option value="1280x720@60">720p (16:9) @ 60 FPS</option>
            <option value="1280x800@60">1280×800 (16:10) @ 60 FPS</option>
            <option value="1920x1080@30">1080p (16:9) @ 30 FPS</option>
            <option value="1920x1080@60">1080p (16:9) @ 60 FPS</option>
            <option value="1920x1200@60">1920×1200 (16:10) @ 60 FPS</option>
            <option value="2560x1080@60">2560×1080 (21:9) @ 60 FPS</option>
            <option value="2560x1440@60">1440p (16:9) @ 60 FPS</option>
          </Select>
        </label>

        <label style={{ display: "grid", gap: "6px" }}>
          <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12px" }}>
            <span style={{ color: "var(--text-secondary)" }}>{zh ? "实时目标码率" : "Live Target Bitrate"}</span>
            <span className="font-mono" style={{ color: "var(--accent-primary)" }}>{session.liveBitrateMbps} Mbps</span>
          </div>
          <Slider
            className="pl-range"
            min={2}
            max={60}
            value={session.liveBitrateMbps}
            aria-valuetext={`${session.liveBitrateMbps} Mbps`}
            style={
              {
                "--range-val": session.liveBitrateMbps,
                "--range-min": 2,
                "--range-max": 60,
              } as React.CSSProperties
            }
            onChange={(ev) => session.setLiveBitrateMbps(Number(ev.target.value))}
            onPointerUp={() => session.applyLiveStreamConfig(session.liveRes, session.liveBitrateMbps)}
            onKeyUp={() => session.applyLiveStreamConfig(session.liveRes, session.liveBitrateMbps)}
            onBlur={() => session.applyLiveStreamConfig(session.liveRes, session.liveBitrateMbps)}
          />
        </label>
      </div>
    )}

    {toolTab === "files" && (
      <RemoteFileBrowser
        zh={zh}
        filesEnabled={session.filesEnabled}
        allowDelete={session.hostInfo?.allow_file_browser_delete !== false}
        remotePath={session.remotePath}
        remoteRootLabel={session.remoteRootLabel}
        remoteEntries={session.remoteEntries}
        remoteBrowserError={session.remoteBrowserError}
        remoteBrowserLoading={session.remoteBrowserLoading}
        newRemoteFolder={session.newRemoteFolder}
        confirmDeletePath={session.confirmDeletePath}
        fileItems={session.fileItems}
        onChangeNewFolder={session.setNewRemoteFolder}
        onListFiles={(path) => void session.listFiles(path)}
        onMkdir={() => void session.mkdirRemote()}
        onDownload={session.downloadRemote}
        onDelete={(relPath) => void session.deleteRemote(relPath)}
        onSelectFiles={session.uploadSelectedFiles}
        onCancelTransfer={session.cancelTransfer}
      />
    )}

    {toolTab === "text" && (
      <WebClipboardTab
        zh={zh}
        t={t}
        allowClipboard={session.hostPerms.allow_clipboard}
        effectiveViewOnly={session.effectiveViewOnly}
        manualText={session.manualText}
        remoteClip={session.remoteClip}
        remoteClipImgUrl={session.remoteClipImgUrl}
        onChangeManualText={session.setManualText}
        onPushPngFile={(file) => void session.pushPngFile(file)}
        onSyncClipboard={session.syncManualClipboard}
        onInjectText={session.injectManualText}
      />
    )}

    {toolTab === "chat" && (
      <WebChatTab
        zh={zh}
        chatMessages={session.chatMessages}
        chatDraft={session.chatDraft}
        canSubmitChat={session.canSubmitChat}
        onChangeChatDraft={session.setChatDraft}
        onSubmitChat={session.submitChat}
      />
    )}
  </dialog>
);
