import React, { useEffect, useState } from "react";
import { RotateCcw } from "lucide-react";
import { Button, Input, Select } from "../../../controls";
import type {
  AdminOverviewResponse,
  ClientSettings,
  ClipboardDirection,
  ClipboardHotkeyStatus,
  FileReceiveMode,
  UnifiedSettingsCategory,
} from "../../../types";
import { RoleBadge, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface CollabSectionProps {
  zh: boolean;
  settings: ClientSettings;
  patchClipboard: (p: Partial<ClientSettings["clipboard"]>) => void;
  patchFile: (p: Partial<ClientSettings["file_transfer"]>) => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  hostOverview: AdminOverviewResponse | null;
  hostForm: HostSettingsFormState;
  clipboardHotkey?: string;
  clipboardHotkeyStatus: ClipboardHotkeyStatus | null;
  onSaveClipboardHotkey?: (hotkey: string) => Promise<void> | void;
  onOpenClipboardPopup?: () => void;
  onOpenCollaboration?: () => void;
  flash: (msg: string) => void;
  onError: (msg: string) => void;
}

export const CollabSection: React.FC<CollabSectionProps> = ({
  zh,
  settings,
  patchClipboard,
  patchFile,
  showCard,
  localHostRunning,
  hostOverview,
  hostForm,
  clipboardHotkey,
  clipboardHotkeyStatus,
  onSaveClipboardHotkey,
  onOpenClipboardPopup,
  onOpenCollaboration,
  flash,
  onError,
}) => {
  const [clipboardHotkeyDraft, setClipboardHotkeyDraft] = useState(clipboardHotkey ?? "Ctrl+Alt+V");
  const [clipboardHotkeyBusy, setClipboardHotkeyBusy] = useState(false);
  const [recordingClipboardHotkey, setRecordingClipboardHotkey] = useState(false);

  useEffect(() => {
    if (clipboardHotkey) setClipboardHotkeyDraft(clipboardHotkey);
  }, [clipboardHotkey]);

  useEffect(() => {
    if (!recordingClipboardHotkey) return;
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.isComposing || ev.keyCode === 229) return;
      ev.preventDefault();
      ev.stopPropagation();
      if (ev.code === "Escape") {
        setRecordingClipboardHotkey(false);
        return;
      }
      if (
        ["ControlLeft", "ControlRight", "AltLeft", "AltRight", "ShiftLeft", "ShiftRight", "MetaLeft", "MetaRight"].includes(
          ev.code,
        )
      ) {
        return;
      }
      if (!ev.ctrlKey && !ev.altKey && !ev.shiftKey && !ev.metaKey) {
        return;
      }
      let key = ev.key;
      if (ev.code.startsWith("Key") && ev.code.length === 4) key = ev.code.slice(3).toUpperCase();
      else if (ev.code.startsWith("Digit") && ev.code.length === 6) key = ev.code.slice(5);
      else if (/^F([1-9]|1[0-2])$/.test(ev.code)) key = ev.code;
      else if (ev.code === "Space") key = "Space";
      else if (ev.code === "Tab" || ev.code === "Insert") key = ev.code;
      else if (key.length === 1 && /^[a-zA-Z0-9]$/.test(key)) key = key.toUpperCase();
      else return;
      const parts: string[] = [];
      if (ev.ctrlKey) parts.push("Ctrl");
      if (ev.altKey) parts.push("Alt");
      if (ev.shiftKey) parts.push("Shift");
      if (ev.metaKey) parts.push("Super");
      parts.push(key);
      setClipboardHotkeyDraft(parts.join("+"));
      setRecordingClipboardHotkey(false);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingClipboardHotkey]);

  const clip = settings.clipboard;
  const ft = settings.file_transfer;
  const hs = hostOverview?.settings;

  return (
    <>
      {showCard("collab-clipboard", "collab") && (
        <section className="pl-section">
          <SectionHeader
            title={zh ? "统一跨端剪贴板" : "Unified Cross-Device Clipboard"}
            subtitle={zh ? "一套逻辑覆盖日常协同与远控，默认开启；支持独立浮窗快捷唤出、防回环与敏感内容过滤" : "Single engine for always-on sync & remote sessions (default ON), with standalone popup hotkey & secret filtering"}
            role="shared"
            timing="instant"
            zh={zh}
          />

          <div style={{ fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>
            {zh ? "第一层：全局默认策略与独立剪贴板浮窗快捷键" : "Tier 1: Global Defaults & Standalone Popup Hotkey"}
          </div>

          {(onSaveClipboardHotkey || onOpenClipboardPopup) && (
            <div
              style={{
                display: "grid",
                gap: "10px",
                padding: "12px 14px",
                borderRadius: "var(--radius-md)",
                border: "1px solid var(--border-subtle)",
                background: "var(--bg-input)",
              }}
            >
              <div style={{ display: "flex", flexWrap: "wrap", alignItems: "flex-end", gap: "8px" }}>
                {onSaveClipboardHotkey && (
                  <>
                    <div style={{ display: "grid", gap: "4px", flex: "1 1 220px" }}>
                      <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                        {zh ? "全局独立剪贴板浮窗快捷键（daemon.toml）" : "Global Clipboard Popup Hotkey (daemon.toml)"}
                      </span>
                      <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                        <Button
                          type="button"
                          className={recordingClipboardHotkey ? "pl-btn pl-btn-primary font-mono" : "pl-btn font-mono"}
                          disabled={clipboardHotkeyBusy}
                          onClick={() => setRecordingClipboardHotkey((v) => !v)}
                          style={{ flex: 1, justifyContent: "center" }}
                        >
                          {recordingClipboardHotkey
                            ? zh
                              ? "请按下组合键（需含修饰键，Esc 取消）…"
                              : "Press chord with modifier (Esc to cancel)…"
                            : clipboardHotkeyDraft || "Ctrl+Alt+V"}
                        </Button>
                        <Button
                          type="button"
                          className="pl-btn pl-btn-ghost"
                          disabled={clipboardHotkeyBusy}
                          aria-label={zh ? "恢复默认快捷键" : "Reset default hotkey"}
                          title={zh ? "恢复默认 Ctrl+Alt+V" : "Reset to Ctrl+Alt+V"}
                          onClick={() => {
                            setRecordingClipboardHotkey(false);
                            setClipboardHotkeyDraft("Ctrl+Alt+V");
                          }}
                        >
                          <RotateCcw size={13} aria-hidden="true" />
                        </Button>
                      </div>
                    </div>
                    <Button
                      type="button"
                      className="pl-btn pl-btn-primary"
                      disabled={clipboardHotkeyBusy || recordingClipboardHotkey || !clipboardHotkeyDraft.trim()}
                      onClick={async () => {
                        setClipboardHotkeyBusy(true);
                        try {
                          await onSaveClipboardHotkey(clipboardHotkeyDraft.trim());
                          flash(zh ? "已更新全局剪贴板快捷键" : "Updated global clipboard hotkey");
                        } catch (err) {
                          onError(err instanceof Error ? err.message : String(err));
                        } finally {
                          setClipboardHotkeyBusy(false);
                        }
                      }}
                    >
                      {zh ? "保存快捷键" : "Save Hotkey"}
                    </Button>
                  </>
                )}
                {onOpenClipboardPopup && (
                  <Button type="button" className="pl-btn" onClick={onOpenClipboardPopup}>
                    {zh ? "打开剪贴板浮窗" : "Open Popup"}
                  </Button>
                )}
              </div>
              {clipboardHotkeyStatus && (
                <div
                  role="status"
                  style={{
                    display: "flex",
                    flexWrap: "wrap",
                    alignItems: "center",
                    gap: "8px",
                    fontSize: "11.5px",
                    color: clipboardHotkeyStatus.registered ? "var(--status-lan)" : "var(--status-derp)",
                  }}
                >
                  <span style={{ fontWeight: 600 }}>
                    {clipboardHotkeyStatus.registered
                      ? zh
                        ? `已向系统注册 (${clipboardHotkeyStatus.backend})`
                        : `Registered with OS (${clipboardHotkeyStatus.backend})`
                      : zh
                        ? `系统全局热键未注册 (${clipboardHotkeyStatus.backend})`
                        : `Global hotkey not registered (${clipboardHotkeyStatus.backend})`}
                  </span>
                  {!clipboardHotkeyStatus.registered && (
                    <span style={{ color: "var(--text-secondary)" }}>
                      {clipboardHotkeyStatus.detail ? `${clipboardHotkeyStatus.detail} · ` : ""}
                      {zh
                        ? "若桌面环境不支持 GlobalShortcuts Portal，请在系统快捷键中绑定命令 `prismlink --clipboard`。"
                        : "If your compositor lacks GlobalShortcuts Portal, bind `prismlink --clipboard` in desktop shortcuts."}
                    </span>
                  )}
                </div>
              )}
            </div>
          )}

          <div style={{ display: "grid", gap: "10px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
              <RoleBadge role="client" zh={zh} />
            </div>
            <SwitchRow
              label={zh ? "主控连接时启用剪贴板同步" : "Enable Clipboard Sync When Connecting"}
              checked={clip.enabled}
              onChange={(val) => patchClipboard({ enabled: val })}
            />
            {clip.enabled && (
              <div className="pl-grid-2">
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "同步方向" : "Sync Direction"}</span>
                  <Select
                    className="pl-select"
                    value={clip.direction}
                    onChange={(ev) => patchClipboard({ direction: ev.target.value as ClipboardDirection })}
                  >
                    <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                    <option value="client_to_host">{zh ? "仅主控 → 被控" : "Controller → Host Only"}</option>
                    <option value="host_to_client">{zh ? "仅被控 → 主控" : "Host → Controller Only"}</option>
                  </Select>
                </label>
                <SwitchRow
                  label={zh ? "同步剪贴板图片" : "Sync Clipboard Images"}
                  checked={clip.sync_images}
                  onChange={(val) => patchClipboard({ sync_images: val })}
                />
              </div>
            )}
          </div>

          {localHostRunning && hs && (
            <div className="pl-row-divider" style={{ display: "grid", gap: "10px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                <RoleBadge role="host" zh={zh} />
              </div>
              <SwitchRow
                label={zh ? "允许远程设备读写本机剪贴板" : "Allow Remote Clipboard Access on This Host"}
                checked={hs.clipboard_enabled}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ clipboard_enabled: val })}
              />
              {hs.clipboard_enabled && (
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "被控端允许方向" : "Host Direction Policy"}</span>
                    <Select
                      className="pl-select"
                      value={hs.clipboard_direction}
                      disabled={hostForm.busy}
                      onChange={(ev) => void hostForm.patchHost({ clipboard_direction: ev.target.value })}
                    >
                      <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
                      <option value="client_to_host">{zh ? "仅允许接收" : "Receive Only"}</option>
                      <option value="host_to_client">{zh ? "仅允许发出" : "Send Only"}</option>
                    </Select>
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "单条内容上限 (MB)" : "Max Item Size (MB)"}</span>
                    <Input
                      type="number"
                      className="pl-input font-mono"
                      min={1}
                      max={64}
                      value={hs.clipboard_max_mb}
                      onChange={(ev) => {
                        const n = Number(ev.target.value);
                        if (Number.isFinite(n) && n >= 1 && n <= 64) {
                          void hostForm.patchHost({ clipboard_max_mb: Math.round(n) });
                        }
                      }}
                    />
                  </label>
                </div>
              )}
            </div>
          )}

          <div
            className="pl-row-divider"
            style={{
              display: "flex",
              flexWrap: "wrap",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "10px",
            }}
          >
            <div style={{ display: "grid", gap: "3px", minInlineSize: 0 }}>
              <div style={{ fontSize: "12.5px", fontWeight: 600, color: "var(--text-primary)" }}>
                {zh ? "第二层：单设备精细覆盖（是否仅收应用内列表 / 局域网大图自动拉取阈值）" : "Tier 2: Per-Device Overrides (In-App Only & LAN Auto-Fetch Size)"}
              </div>
              <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                {zh
                  ? "按设备单独关闭同步、限制不覆写系统剪贴板或调整局域网图片自动拉取上限，请在协同中心进入对应设备详情页配置。"
                  : "Disable sync, restrict to in-app history, or tune LAN image auto-fetch thresholds per device in Collaboration → Device Detail."}
              </div>
            </div>
            {onOpenCollaboration && (
              <Button type="button" className="pl-btn" onClick={onOpenCollaboration}>
                {zh ? "前往协同中心配置" : "Open Collaboration"}
              </Button>
            )}
          </div>
        </section>
      )}

      {showCard("collab-files", "collab") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "文件传输与远程文件浏览" : "File Transfer & Remote File Browser"} role="shared" timing="instant" zh={zh} />

          <div style={{ display: "grid", gap: "10px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
              <RoleBadge role="client" zh={zh} />
            </div>
            <SwitchRow
              label={zh ? "允许在串流中收发文件" : "Enable File Transfer in Stream"}
              checked={ft.enabled}
              onChange={(val) => patchFile({ enabled: val })}
            />
            {ft.enabled && (
              <div className="pl-grid-2">
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "收到远端文件时" : "When Receiving Files"}</span>
                  <Select
                    className="pl-select"
                    value={ft.receive_mode ?? "prompt"}
                    onChange={(ev) => patchFile({ receive_mode: ev.target.value as FileReceiveMode })}
                  >
                    <option value="prompt">{zh ? "弹窗询问确认" : "Prompt Before Saving"}</option>
                    <option value="auto_save">{zh ? "自动保存到目录" : "Auto-Save to Folder"}</option>
                  </Select>
                </label>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "默认保存目录" : "Save Directory"}</span>
                  <Input
                    type="text"
                    className="pl-input font-mono"
                    value={ft.default_save_dir}
                    onChange={(ev) => patchFile({ default_save_dir: ev.target.value })}
                  />
                </label>
              </div>
            )}
          </div>

          {localHostRunning && hs ? (
            <div className="pl-row-divider" style={{ display: "grid", gap: "10px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "6px" }}>
                <RoleBadge role="host" zh={zh} />
              </div>
              <SwitchRow
                label={zh ? "允许远程设备向本机传输文件" : "Allow Incoming File Transfers on Host"}
                checked={hs.file_transfer_enabled}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ file_transfer_enabled: val })}
              />
              {hs.file_transfer_enabled && (
                <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
                  <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "被控端接收目录" : "Host Save Directory"}</span>
                    <Input
                      type="text"
                      className="pl-input font-mono"
                      value={hostForm.hostFileDirDraft}
                      onChange={(ev) => hostForm.setHostFileDirDraft(ev.target.value)}
                    />
                  </label>
                  <label style={{ display: "grid", gap: "5px", inlineSize: "120px" }}>
                    <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "限速 (5–100 MB/s)" : "Limit (5–100 MB/s)"}</span>
                    <Input
                      type="number"
                      className="pl-input font-mono"
                      min={5}
                      max={100}
                      value={hostForm.hostFileRateDraft}
                      onChange={(ev) => hostForm.setHostFileRateDraft(ev.target.value)}
                    />
                  </label>
                  <Button
                    type="button"
                    className="pl-btn"
                    disabled={hostForm.busy}
                    onClick={() => {
                      const clamped = Math.max(5, Math.min(100, Math.round(Number(hostForm.hostFileRateDraft) || 25)));
                      hostForm.setHostFileRateDraft(String(clamped));
                      void hostForm.patchHost(
                        {
                          file_save_dir: hostForm.hostFileDirDraft.trim(),
                          file_rate_limit_mbps: clamped,
                        },
                        zh ? "已保存被控传输设置" : "Saved Host file settings",
                      );
                    }}
                  >
                    {zh ? "保存" : "Save"}
                  </Button>
                </div>
              )}

              <div className="pl-row-divider" style={{ display: "grid", gap: "8px" }}>
                <SwitchRow
                  label={zh ? "允许远程文件浏览器访问本机目录" : "Enable Remote File Browser"}
                  checked={hs.file_browser_enabled ?? true}
                  disabled={hostForm.busy}
                  onChange={(val) => void hostForm.patchHost({ file_browser_enabled: val })}
                />
                {(hs.file_browser_enabled ?? true) && (
                  <>
                    <div style={{ display: "flex", gap: "8px", alignItems: "flex-end", flexWrap: "wrap" }}>
                      <label style={{ display: "grid", gap: "5px", flex: "1 1 240px" }}>
                        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
                          {zh
                            ? "远程文件浏览根目录（留空默认 PrismLink 共享目录 ~/Downloads/PrismLink-Received）"
                            : "File Browser Root (blank = ~/Downloads/PrismLink-Received)"}
                        </span>
                        <Input
                          type="text"
                          className="pl-input font-mono"
                          placeholder="~/Downloads/PrismLink-Received"
                          value={hostForm.hostBrowserRootDraft}
                          onChange={(ev) => hostForm.setHostBrowserRootDraft(ev.target.value)}
                        />
                      </label>
                      <Button
                        type="button"
                        className="pl-btn"
                        disabled={hostForm.busy}
                        onClick={() =>
                          void hostForm.patchHost(
                            { file_browser_root: hostForm.hostBrowserRootDraft.trim() || null },
                            zh ? "已更新浏览根目录" : "Updated root directory",
                          )
                        }
                      >
                        {zh ? "保存根目录" : "Save Root"}
                      </Button>
                    </div>
                    <SwitchRow
                      label={zh ? "允许远端通过文件浏览器删除本机文件" : "Allow Remote File Deletion"}
                      hint={zh ? "默认关闭，谨防误删" : "Off by default for safety"}
                      checked={hs.allow_file_browser_delete ?? false}
                      disabled={hostForm.busy}
                      onChange={(val) => void hostForm.patchHost({ allow_file_browser_delete: val })}
                    />
                  </>
                )}
              </div>
            </div>
          ) : (
            <div className="pl-row-divider" style={{ fontSize: "12px", color: "var(--text-muted)" }}>
              {zh ? "开启本机被控后，可配置本机接收目录与远程文件浏览权限。" : "Enable Local Host to configure incoming file directory & browser permissions."}
            </div>
          )}
        </section>
      )}
    </>
  );
};
