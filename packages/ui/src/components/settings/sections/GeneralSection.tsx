import React, { useEffect, useRef, useState } from "react";
import { Bell, Download, Globe, Moon, RotateCcw, Sun, SunMoon, Upload } from "lucide-react";
import { Button, Input, Select } from "../../../controls";
import type {
  AdminOverviewResponse,
  AppUpdateCheckResult,
  ClientSettings,
  HostAdminAdapter,
  HudDisplayMode,
  HudPosition,
  LocaleMode,
  ThemeMode,
  ToastPosition,
  UnifiedSettingsCategory,
} from "../../../types";
import { AppUpdateCard } from "../../AppUpdateCard";
import { downloadSettings } from "../../downloadSettings";
import { useToast } from "../../ToastViewport";
import { RangeSlider, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface GeneralSectionProps {
  zh: boolean;
  themeMode: ThemeMode;
  localeMode: LocaleMode;
  setThemeMode: (m: ThemeMode) => void;
  setLocaleMode: (m: LocaleMode) => void;
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  patchUi: (p: Partial<ClientSettings["ui"]>) => void;
  patchSession: (p: Partial<ClientSettings["session"]>) => void;
  patchNotifications: (p: Partial<NonNullable<ClientSettings["notifications"]>>) => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  hostOverview: AdminOverviewResponse | null;
  setHostOverview: (ov: AdminOverviewResponse | null) => void;
  hostForm: HostSettingsFormState;
  adminAdapter: HostAdminAdapter;
  hostAutostart: boolean;
  hostAutostartBusy: boolean;
  onToggleHostAutostart?: () => void;
  onExportClientJson?: () => Promise<string>;
  onImportClientJson?: (raw: string) => Promise<void>;
  onResetClientDefault?: () => Promise<void>;
  appVersion?: string;
  onCheckAppUpdate?: (includePrerelease: boolean) => Promise<AppUpdateCheckResult>;
  onOpenExternalUrl?: (url: string) => Promise<void> | void;
  updatesRef: React.RefObject<HTMLElement | null>;
  revealUpdateResult: () => void;
  resetSignal: string;
  flash: (msg: string) => void;
  onError: (msg: string) => void;
}

export const GeneralSection: React.FC<GeneralSectionProps> = ({
  zh,
  themeMode,
  localeMode,
  setThemeMode,
  setLocaleMode,
  settings,
  onChange,
  patchUi,
  patchSession,
  patchNotifications,
  showCard,
  localHostRunning,
  hostOverview,
  setHostOverview,
  hostForm,
  adminAdapter,
  hostAutostart,
  hostAutostartBusy,
  onToggleHostAutostart,
  onExportClientJson,
  onImportClientJson,
  onResetClientDefault,
  appVersion,
  onCheckAppUpdate,
  onOpenExternalUrl,
  updatesRef,
  revealUpdateResult,
  resetSignal,
  flash,
  onError,
}) => {
  const toast = useToast();
  const [resetTarget, setResetTarget] = useState<"client" | "host" | null>(null);
  const [backupBusy, setBackupBusy] = useState(false);
  const [reconnAttemptsDraft, setReconnAttemptsDraft] = useState(
    String(settings.session.reconnect_max_attempts),
  );
  const [reconnIntervalDraft, setReconnIntervalDraft] = useState(
    String(settings.session.reconnect_interval_secs),
  );
  const clientImportRef = useRef<HTMLInputElement | null>(null);
  const hostImportRef = useRef<HTMLInputElement | null>(null);

  useEffect(() => {
    setResetTarget(null);
  }, [resetSignal]);

  useEffect(() => {
    if (!resetTarget) return;
    const timer = window.setTimeout(() => setResetTarget(null), 8000);
    return () => window.clearTimeout(timer);
  }, [resetTarget]);

  useEffect(() => {
    setReconnAttemptsDraft(String(settings.session.reconnect_max_attempts));
    setReconnIntervalDraft(String(settings.session.reconnect_interval_secs));
  }, [settings.session.reconnect_max_attempts, settings.session.reconnect_interval_secs]);

  const runBackup = async (action: () => Promise<void>, success: string) => {
    setResetTarget(null);
    setBackupBusy(true);
    try {
      await action();
      flash(success);
    } catch (err) {
      onError(err instanceof Error ? err.message : String(err));
    } finally {
      setBackupBusy(false);
    }
  };

  const ui = settings.ui;
  const sess = settings.session;
  const hs = hostOverview?.settings;
  const notif = {
    enabled: true,
    notify_chat: true,
    notify_file_transfer: true,
    notify_disconnect: true,
    toast_position: "top_right" as ToastPosition,
    toast_duration_secs: 5,
    ...(settings.notifications ?? {}),
  };

  return (
    <>
      {showCard("general-appearance", "general") && (
        <section className="pl-section">
          <SectionHeader
            title={zh ? "外观、语言与桌面行为" : "Appearance, Language & Desktop"}
            role="shared"
            timing="instant"
            zh={zh}
          />

          <div style={{ display: "grid", gap: "12px" }}>
            <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
              <span style={{ fontSize: "13px", fontWeight: 530 }}>{zh ? "界面主题" : "Theme"}</span>
              <div className="pl-segmented" role="radiogroup" aria-label={zh ? "界面主题" : "Theme"}>
                {(
                  [
                    ["system", zh ? "跟随系统" : "System", SunMoon],
                    ["dark", zh ? "深色" : "Dark", Moon],
                    ["light", zh ? "浅色" : "Light", Sun],
                  ] as const
                ).map(([m, lbl, Icon]) => (
                  <Button
                    key={m}
                    type="button"
                    role="radio"
                    className="pl-segmented-btn"
                    aria-checked={themeMode === m}
                    onClick={() => {
                      setThemeMode(m as ThemeMode);
                      patchUi({ theme: m });
                    }}
                  >
                    <Icon size={13} aria-hidden="true" />
                    <span>{lbl}</span>
                  </Button>
                ))}
              </div>
            </div>

            <div
              className="pl-row-divider"
              style={{ display: "flex", flexWrap: "wrap", alignItems: "center", justifyContent: "space-between", gap: "10px" }}
            >
              <div>
                <div style={{ fontSize: "13px", fontWeight: 530 }}>{zh ? "界面与通知语言" : "Interface & Notification Language"}</div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
                  {zh ? "统一同步主控界面与本机被控系统通知语言" : "Synced across both controller UI and local Host notifications"}
                </div>
              </div>
              <div className="pl-segmented" role="radiogroup" aria-label={zh ? "界面语言" : "Language"}>
                {(
                  [
                    ["system", zh ? "跟随系统" : "System"],
                    ["zh-CN", "简体中文"],
                    ["en", "English"],
                  ] as const
                ).map(([modeVal, lbl]) => (
                  <Button
                    key={modeVal}
                    type="button"
                    role="radio"
                    className="pl-segmented-btn"
                    aria-checked={localeMode === modeVal}
                    onClick={() => {
                      setLocaleMode(modeVal as LocaleMode);
                      patchUi({ locale: modeVal });
                      if (localHostRunning && hostOverview) {
                        void hostForm.patchHost({ ui_language: modeVal });
                      }
                    }}
                  >
                    <Globe size={12} aria-hidden="true" />
                    <span>{lbl}</span>
                  </Button>
                ))}
              </div>
            </div>

            {localHostRunning && hs && (
              <div
                className="pl-row-divider"
                style={{ display: "flex", flexWrap: "wrap", alignItems: "flex-end", gap: "10px" }}
              >
                <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
                    {zh ? "本机显示名称（对端设备可见）" : "This Device Display Name"}
                  </span>
                  <Input
                    type="text"
                    className="pl-input"
                    value={hostForm.hostNameDraft}
                    onChange={(ev) => hostForm.setHostNameDraft(ev.target.value)}
                  />
                </label>
                <Button
                  type="button"
                  className="pl-btn"
                  disabled={hostForm.busy || !hostForm.hostNameDraft.trim() || hostForm.hostNameDraft.trim() === hs.host_name}
                  onClick={() =>
                    void hostForm.patchHost(
                      { host_name: hostForm.hostNameDraft.trim() },
                      zh ? "已更新本机名称" : "Updated device name",
                    )
                  }
                >
                  {zh ? "保存名称" : "Save Name"}
                </Button>
              </div>
            )}

            <div className="pl-row-divider" style={{ display: "grid", gap: "4px" }}>
              {onToggleHostAutostart && (
                <SwitchRow
                  label={zh ? "开机自动启动本机被控服务" : "Start Local Host Service on Login"}
                  hint={zh ? "登录系统后后台静默就绪，方便随时从其他设备连接本机" : "Runs the background host service automatically on sign-in"}
                  checked={hostAutostart}
                  disabled={hostAutostartBusy}
                  onChange={() => onToggleHostAutostart()}
                />
              )}
              <SwitchRow
                label={zh ? "关闭窗口时最小化到托盘" : "Minimize to tray on close"}
                hint={zh ? "开启被控、协同或正在串流时，保留托盘入口。" : "Keeps the tray available while remote access, collaboration or streaming is active."}
                checked={ui.minimize_to_tray_on_close ?? true}
                onChange={(val) => patchUi({ minimize_to_tray_on_close: val })}
              />
              <SwitchRow
                label={zh ? "在远程设备列表中显示本机（单机调试）" : "Show This Machine in Remote Devices (Debug)"}
                hint={zh ? "默认隐藏本机防止回环误连；仅在单机自测时开启" : "Hidden by default to prevent loopback connections"}
                checked={ui.show_self_in_host_list ?? false}
                onChange={(val) => patchUi({ show_self_in_host_list: val })}
              />
            </div>

            <div className="pl-row-divider pl-grid-2">
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "串流内悬浮球 / HUD 样式" : "In-Stream HUD Style"}</span>
                <Select
                  className="pl-select"
                  value={ui.hud_default_mode}
                  onChange={(ev) => patchUi({ hud_default_mode: ev.target.value as HudDisplayMode })}
                >
                  <option value="hidden">{zh ? "默认隐藏" : "Hidden"}</option>
                  <option value="status_dot">{zh ? "极简状态点" : "Minimal Status Dot"}</option>
                  <option value="micro_pill">{zh ? "轻量胶囊（推荐）" : "Micro Pill (Recommended)"}</option>
                  <option value="detailed_bar">{zh ? "详细遥测条" : "Detailed Telemetry Bar"}</option>
                </Select>
              </label>
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "HUD 停靠位置" : "HUD Anchor"}</span>
                <Select
                  className="pl-select"
                  value={ui.hud_position}
                  onChange={(ev) => patchUi({ hud_position: ev.target.value as HudPosition })}
                >
                  <option value="top_center">{zh ? "顶部居中" : "Top Center"}</option>
                  <option value="top_left">{zh ? "左上角" : "Top Left"}</option>
                  <option value="top_right">{zh ? "右上角" : "Top Right"}</option>
                  <option value="bottom_left">{zh ? "左下角" : "Bottom Left"}</option>
                  <option value="bottom_right">{zh ? "右下角" : "Bottom Right"}</option>
                </Select>
              </label>
            </div>

            <div className="pl-grid-2">
              <RangeSlider
                label={zh ? "HUD 不透明度" : "HUD Opacity"}
                valueLabel={`${ui.hud_opacity_percent}%`}
                value={ui.hud_opacity_percent}
                min={30}
                max={100}
                onChange={(op) => patchUi({ hud_opacity_percent: op })}
              />
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "启动器窗口模式" : "Window Mode"}</span>
                <Select
                  className="pl-select"
                  value={ui.gui_display_mode}
                  onChange={(ev) => patchUi({ gui_display_mode: ev.target.value })}
                >
                  <option value="windowed">{zh ? "窗口" : "Windowed"}</option>
                  <option value="maximized">{zh ? "最大化" : "Maximized"}</option>
                  <option value="fullscreen">{zh ? "全屏" : "Fullscreen"}</option>
                </Select>
              </label>
            </div>
          </div>
        </section>
      )}

      {showCard("general-notifications", "general") && (
        <section className="pl-section">
          <SectionHeader
            title={zh ? "通知提醒" : "Notifications"}
            subtitle={zh ? "统一管理作为主控观看时与作为被控端时的系统通知及串流悬浮提示" : "Manage alerts for both outgoing controller sessions and incoming host events"}
            role="shared"
            timing="instant"
            zh={zh}
          />

          <div style={{ display: "grid", gap: "6px" }}>
            <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>
              <Bell size={13} aria-hidden="true" />
              <span>{zh ? "作为主控时（串流内悬浮提示 + 系统通知）" : "As Controller (In-Stream Toast & OS Alerts)"}</span>
            </div>
            <SwitchRow
              label={zh ? "启用主控通知" : "Enable Controller Notifications"}
              checked={notif.enabled}
              onChange={(val) => patchNotifications({ enabled: val })}
            />
            {notif.enabled && (
              <div style={{ display: "grid", paddingInlineStart: "14px", borderInlineStart: "2px solid var(--border-subtle)" }}>
                <SwitchRow
                  label={zh ? "收到对端聊天消息时提醒" : "Incoming Chat Messages"}
                  hint={zh ? "聊天面板未展开时自动弹出通知" : "Shown when chat drawer is closed"}
                  checked={notif.notify_chat}
                  onChange={(val) => patchNotifications({ notify_chat: val })}
                />
                <SwitchRow
                  label={zh ? "文件传输完成时提醒" : "File Transfer Completed"}
                  checked={notif.notify_file_transfer}
                  onChange={(val) => patchNotifications({ notify_file_transfer: val })}
                />
                <SwitchRow
                  label={zh ? "串流意外断开时提醒" : "Unexpected Disconnect"}
                  checked={notif.notify_disconnect}
                  onChange={(val) => patchNotifications({ notify_disconnect: val })}
                />
              </div>
            )}
            <div
              className="pl-grid-2 pl-row-divider"
              style={{ paddingTop: "8px", marginTop: "4px", alignItems: "end" }}
            >
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                  {zh ? "悬浮弹出通知位置" : "Popup Notification Corner"}
                </span>
                <Select
                  className="pl-select"
                  value={notif.toast_position === "bottom_right" ? "bottom_right" : "top_right"}
                  onChange={(ev) => {
                    const pos: ToastPosition =
                      ev.target.value === "bottom_right" ? "bottom_right" : "top_right";
                    patchNotifications({ toast_position: pos });
                    toast.setPosition(pos);
                  }}
                >
                  <option value="top_right">{zh ? "右上角（默认）" : "Top Right (Default)"}</option>
                  <option value="bottom_right">{zh ? "右下角" : "Bottom Right"}</option>
                </Select>
              </label>
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                  {zh ? "通知自动消失时长" : "Auto-Dismiss Duration"}
                </span>
                <Select
                  className="pl-select"
                  value={String(notif.toast_duration_secs ?? 5)}
                  onChange={(ev) => {
                    const secs = Math.max(0, Math.min(30, Math.round(Number(ev.target.value) || 0)));
                    patchNotifications({ toast_duration_secs: secs });
                    toast.setDurationSecs(secs);
                  }}
                >
                  <option value="2">{zh ? "2 秒" : "2 seconds"}</option>
                  <option value="3">{zh ? "3 秒" : "3 seconds"}</option>
                  <option value="5">{zh ? "5 秒（默认）" : "5 seconds (Default)"}</option>
                  <option value="8">{zh ? "8 秒" : "8 seconds"}</option>
                  <option value="10">{zh ? "10 秒" : "10 seconds"}</option>
                  <option value="15">{zh ? "15 秒" : "15 seconds"}</option>
                  <option value="30">{zh ? "30 秒" : "30 seconds"}</option>
                  <option value="0">{zh ? "不自动消失（手动关闭）" : "Manual dismiss (sticky)"}</option>
                </Select>
              </label>
            </div>
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", marginTop: "2px" }}>
              <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                {zh
                  ? "鼠标悬停或展开排查步骤时自动暂停倒计时，绝不挤压主画面区域。"
                  : "Countdown pauses automatically on hover or when troubleshooting details are expanded."}
              </span>
              <Button
                type="button"
                className="pl-btn"
                style={{ padding: "3px 10px", minBlockSize: "28px", fontSize: "12px", flexShrink: 0 }}
                onClick={() =>
                  toast.pushToast({
                    id: "toast-preview-sample",
                    tone: "info",
                    title: zh ? "悬浮通知预览" : "Floating Toast Preview",
                    message: zh
                      ? notif.toast_duration_secs === 0
                        ? "当前为手动关闭模式，点击右上角 × 关闭。"
                        : `此通知将在 ${notif.toast_duration_secs ?? 5} 秒后自动消失（悬停暂停）。`
                      : notif.toast_duration_secs === 0
                        ? "Sticky mode active — close manually with ×."
                        : `Auto-dismisses in ${notif.toast_duration_secs ?? 5}s (hover to pause).`,
                  })
                }
              >
                {zh ? "预览弹窗" : "Preview Toast"}
              </Button>
            </div>
          </div>

          {localHostRunning && hs ? (
            <div className="pl-row-divider" style={{ display: "grid", gap: "6px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12px", fontWeight: 600, color: "var(--text-secondary)" }}>
                <Bell size={13} aria-hidden="true" />
                <span>{zh ? "作为被控时（本机桌面系统通知）" : "As Host (Native OS Desktop Alerts)"}</span>
              </div>
              <SwitchRow
                label={zh ? "启用被控端系统通知" : "Enable Host Desktop Notifications"}
                checked={hs.notifications_enabled ?? true}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ notifications_enabled: val })}
              />
              {(hs.notifications_enabled ?? true) && (
                <div style={{ display: "grid", paddingInlineStart: "14px", borderInlineStart: "2px solid var(--border-subtle)" }}>
                  <SwitchRow
                    label={zh ? "有远程设备连入本机时提醒" : "Device Connected"}
                    checked={hs.notify_on_connect ?? true}
                    disabled={hostForm.busy}
                    onChange={(val) => void hostForm.patchHost({ notify_on_connect: val })}
                  />
                  <SwitchRow
                    label={zh ? "远程设备断开连接时提醒" : "Device Disconnected"}
                    checked={hs.notify_on_disconnect ?? true}
                    disabled={hostForm.busy}
                    onChange={(val) => void hostForm.patchHost({ notify_on_disconnect: val })}
                  />
                  <SwitchRow
                    label={zh ? "收到主控端聊天消息时提醒" : "Incoming Client Chat"}
                    checked={hs.notify_on_chat ?? true}
                    disabled={hostForm.busy}
                    onChange={(val) => void hostForm.patchHost({ notify_on_chat: val })}
                  />
                  <SwitchRow
                    label={zh ? "收到远程传来的文件时提醒" : "File Received"}
                    checked={hs.notify_on_file_transfer ?? true}
                    disabled={hostForm.busy}
                    onChange={(val) => void hostForm.patchHost({ notify_on_file_transfer: val })}
                  />
                </div>
              )}
            </div>
          ) : (
            <div className="pl-row-divider" style={{ fontSize: "12px", color: "var(--text-muted)" }}>
              {zh ? "开启本机被控服务后，可在此细调被控端设备连入/断开/文件接收桌面通知。" : "Enable Local Host to configure incoming connection & file desktop notifications."}
            </div>
          )}
        </section>
      )}

      {showCard("general-session", "general") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "会话行为与告警" : "Session Behavior & Warnings"} role="client" timing="next_connect" zh={zh} />
          <div style={{ display: "grid" }}>
            <SwitchRow
              label={zh ? "串流期间阻止本机熄屏与休眠" : "Keep Display Awake While Streaming"}
              checked={sess.keep_awake}
              onChange={(val) => patchSession({ keep_awake: val })}
            />
            <SwitchRow
              label={zh ? "断线自动重连" : "Auto-Reconnect on Drop"}
              checked={sess.auto_reconnect}
              onChange={(val) => patchSession({ auto_reconnect: val })}
            />
            {sess.auto_reconnect && (
              <div className="pl-grid-2" style={{ padding: "6px 0 10px" }}>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "最大重试次数" : "Max Attempts"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={1}
                    max={20}
                    value={reconnAttemptsDraft}
                    onChange={(ev) => {
                      setReconnAttemptsDraft(ev.target.value);
                      const n = Number(ev.target.value);
                      if (Number.isFinite(n) && n >= 1 && n <= 20) {
                        patchSession({ reconnect_max_attempts: Math.round(n) });
                      }
                    }}
                  />
                </label>
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>{zh ? "重试间隔（秒）" : "Retry Interval (s)"}</span>
                  <Input
                    type="number"
                    className="pl-input font-mono"
                    min={1}
                    max={30}
                    value={reconnIntervalDraft}
                    onChange={(ev) => {
                      setReconnIntervalDraft(ev.target.value);
                      const n = Number(ev.target.value);
                      if (Number.isFinite(n) && n >= 1 && n <= 30) {
                        patchSession({ reconnect_interval_secs: Math.round(n) });
                      }
                    }}
                  />
                </label>
              </div>
            )}
            <SwitchRow
              label={zh ? "默认仅观看模式" : "Default View-Only Mode"}
              hint={zh ? "默认屏蔽向远端发送键鼠与手柄输入（可在单台主机配置中覆盖）" : "Blocks input by default (overridable per host)"}
              checked={sess.view_only}
              onChange={(val) => patchSession({ view_only: val })}
            />
            <SwitchRow
              label={zh ? "结束串流后通知远端退出当前应用" : "Quit Launched App on Disconnect"}
              checked={sess.quit_app_on_disconnect}
              onChange={(val) => patchSession({ quit_app_on_disconnect: val })}
            />
            <SwitchRow
              label={zh ? "显示连接质量与配置告警" : "Show Link Quality & Config Warnings"}
              checked={ui.show_connection_warnings && ui.show_config_warnings}
              onChange={(val) => patchUi({ show_connection_warnings: val, show_config_warnings: val })}
            />
          </div>
        </section>
      )}

      {showCard("general-backup", "general") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "配置备份与重置" : "Backup & Reset"} role="shared" timing="instant" zh={zh} />
          <fieldset
            disabled={backupBusy}
            aria-busy={backupBusy}
            style={{ display: "flex", flexWrap: "wrap", gap: "8px", border: 0, padding: 0, margin: 0, minInlineSize: 0 }}
          >
            <Button
              type="button"
              className="pl-btn"
              onClick={() =>
                void runBackup(async () => {
                  const raw = onExportClientJson ? await onExportClientJson() : JSON.stringify(settings, null, 2);
                  downloadSettings(raw, "client");
                }, zh ? "已导出主控配置 JSON" : "Exported controller settings")
              }
            >
              <Download size={13} aria-hidden="true" />
              <span>{zh ? "导出主控配置" : "Export Controller"}</span>
            </Button>
            <Button type="button" className="pl-btn" onClick={() => clientImportRef.current?.click()}>
              <Upload size={13} aria-hidden="true" />
              <span>{zh ? "导入主控配置" : "Import Controller"}</span>
            </Button>
            <Input
              ref={clientImportRef}
              type="file"
              accept="application/json,.json"
              hidden
              onChange={(ev) => {
                const f = ev.target.files?.[0];
                ev.target.value = "";
                if (!f) return;
                void runBackup(async () => {
                  const txt = await f.text();
                  if (onImportClientJson) await onImportClientJson(txt);
                  else onChange(JSON.parse(txt) as ClientSettings);
                }, zh ? "主控配置已导入" : "Controller settings imported");
              }}
            />
            {onResetClientDefault && (
              <Button
                type="button"
                className={resetTarget === "client" ? "pl-btn pl-btn-danger" : "pl-btn"}
                onClick={() => {
                  if (resetTarget !== "client") return setResetTarget("client");
                  void runBackup(onResetClientDefault, zh ? "已恢复主控默认配置" : "Controller settings reset");
                }}
              >
                <RotateCcw size={13} aria-hidden="true" />
                <span>{resetTarget === "client" ? (zh ? "再次点击确认重置" : "Confirm Reset") : zh ? "重置主控" : "Reset Controller"}</span>
              </Button>
            )}
            {localHostRunning && adminAdapter.exportConfig && (
              <Button
                type="button"
                className="pl-btn"
                onClick={() =>
                  void runBackup(async () => {
                    downloadSettings(await adminAdapter.exportConfig!(), "host");
                  }, zh ? "已导出被控配置 JSON" : "Exported host settings")
                }
              >
                <Download size={13} aria-hidden="true" />
                <span>{zh ? "导出被控配置" : "Export Host"}</span>
              </Button>
            )}
            {localHostRunning && adminAdapter.importConfig && (
              <>
                <Button type="button" className="pl-btn" onClick={() => hostImportRef.current?.click()}>
                  <Upload size={13} aria-hidden="true" />
                  <span>{zh ? "导入被控配置" : "Import Host"}</span>
                </Button>
                <Input
                  ref={hostImportRef}
                  type="file"
                  accept="application/json,.json"
                  hidden
                  onChange={(ev) => {
                    const f = ev.target.files?.[0];
                    ev.target.value = "";
                    if (!f) return;
                    void runBackup(async () => {
                      const ov = await adminAdapter.importConfig!(await f.text());
                      setHostOverview(ov);
                      hostForm.hydrateDrafts(ov);
                    }, zh ? "被控配置已导入" : "Host settings imported");
                  }}
                />
              </>
            )}
            {localHostRunning && adminAdapter.resetConfig && (
              <Button
                type="button"
                className={resetTarget === "host" ? "pl-btn pl-btn-danger" : "pl-btn"}
                onClick={() => {
                  if (resetTarget !== "host") return setResetTarget("host");
                  void runBackup(async () => {
                    const ov = await adminAdapter.resetConfig!();
                    setHostOverview(ov);
                    hostForm.hydrateDrafts(ov);
                  }, zh ? "已恢复被控默认配置" : "Host settings reset");
                }}
              >
                <RotateCcw size={13} aria-hidden="true" />
                <span>{resetTarget === "host" ? (zh ? "确认重置被控" : "Confirm Host Reset") : zh ? "重置被控" : "Reset Host"}</span>
              </Button>
            )}
          </fieldset>
        </section>
      )}

      {showCard("general-updates", "general") && (onCheckAppUpdate || adminAdapter.checkAppUpdate) && (
        <section className="pl-section" id="prismlink-updates-card" tabIndex={-1} ref={updatesRef}>
          <AppUpdateCard
            onResultReady={revealUpdateResult}
            currentVersion={appVersion}
            onCheckUpdate={onCheckAppUpdate ?? ((includePre) => adminAdapter.checkAppUpdate!(includePre))}
            onOpenExternalUrl={onOpenExternalUrl}
            onNotify={(msg, sev) => {
              if (sev === "error" && toast.hasProvider) {
                toast.pushToast({
                  id: "app-update-error",
                  tone: "error",
                  title: zh ? "软件更新" : "Software Update",
                  message: msg,
                });
              } else if (sev === "error") {
                onError(msg);
              } else {
                flash(msg);
              }
            }}
          />
        </section>
      )}
    </>
  );
};
