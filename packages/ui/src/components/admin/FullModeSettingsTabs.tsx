import React, { useRef } from "react";
import { Camera, Clipboard, Download, FileUp, Globe, RotateCcw, Upload } from "lucide-react";
import { Button, Input, Select, Switch } from "../../controls";
import { usePrismUi } from "../../i18n";
import type { AdminHealthItem, AdminOverviewResponse, HostAdminAdapter } from "../../types";
import { downloadSettings } from "../downloadSettings";
import { HostAppsEditor, HostHooksForm } from "../settings/host/AppsHooksForm";
import { HostSwEncoderForm } from "../settings/host/EncoderForm";
import { HostBitrateFecForm, HostPortsForm, HostTlsForm } from "../settings/host/PortsTlsForm";
import { HostRelayForm } from "../settings/host/RelayForm";
import { AutoUnlockCallout, MultiClientArbiterFields } from "../settings/host/SecurityPolicyForm";
import { SwitchRow } from "../settings/SettingsPrimitives";
import type { HostSettingsFormState } from "../settings/useHostSettingsForm";

export const AdminNetworkTab: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
}> = ({ zh, overview, form }) => {
  const { t } = usePrismUi();
  const s = overview.settings;
  return (
    <div role="tabpanel" aria-labelledby="admin-tab-network" style={{ display: "grid", gap: "14px" }}>
      <section className="pl-section">
        <div>
          <h3 className="pl-section-title">{zh ? "服务端口与监听地址" : "Service Ports & Bind IP"}</h3>
          <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? "监听 IP 仅作用于主服务 TCP/UDP 与 Web 门户；/admin 永久锁定在 127.0.0.1。支持热切换与端口冲突自动回滚。"
              : "Bind IP applies only to TCP/UDP & Web portal. /admin stays locked to 127.0.0.1. Conflicts return 409 without dropping existing listeners."}
          </p>
        </div>
        <HostPortsForm
          zh={zh}
          overview={overview}
          form={form}
          applyLabel={zh ? "应用端口并热切换监听" : "Apply & Live-Rebind Ports"}
          successMsg={zh ? "端口已热切换并持久化至 host.toml" : "Ports rebound & saved to host.toml"}
        />
      </section>

      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "发现、WebRTC 门户与 TLS 证书" : "Discovery, Web Portal & TLS"}</h3>
        <SwitchRow
          label={zh ? "局域网 mDNS 广播发现" : "LAN mDNS Broadcast Discovery"}
          hint={zh ? "自动广播最新主机名与自定义 TCP/UDP 端口" : "Broadcasts updated host name & custom TCP/UDP ports"}
          checked={s.enable_mdns}
          disabled={form.busy}
          onChange={(val) => void form.patchHost({ enable_mdns: val })}
        />
        <div className="pl-row-divider">
          <SwitchRow
            label={zh ? "Tailscale LocalAPI 节点发现" : "Tailscale LocalAPI Discovery"}
            hint={
              overview.tailscale_ip
                ? `Tailscale IP: ${overview.tailscale_ip} (${overview.tailscale_state})`
                : overview.tailscale_state
            }
            checked={s.enable_tailscale_discovery}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ enable_tailscale_discovery: val })}
          />
        </div>
        <label className="pl-row-divider" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
          <div style={{ display: "flex", alignItems: "flex-start", gap: "10px" }}>
            <Globe size={16} style={{ color: "var(--accent-primary)", marginTop: "2px" }} aria-hidden="true" />
            <div>
              <div style={{ fontWeight: 560, fontSize: "13px" }}>{t("admin.media.web_title")}</div>
              <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>
                {overview.web_url ? overview.web_url : t("admin.media.web_desc")}
              </div>
            </div>
          </div>
          <Switch
            className="pl-switch"
            checked={overview.web_enabled}
            disabled={form.busy}
            onChange={(ev) => void form.patchHost({ enable_webrtc_gateway: ev.target.checked })}
          />
        </label>
        <HostTlsForm zh={zh} form={form} />
        <HostRelayForm zh={zh} overview={overview} form={form} />
      </section>

      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "码率上限、RS-FEC 与链路档位覆盖" : "Bitrate Ceiling, RS-FEC & Link Profile"}</h3>
        <HostBitrateFecForm zh={zh} overview={overview} form={form} />
      </section>
    </div>
  );
};

export const AdminCaptureTab: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  health: AdminHealthItem[];
  form: HostSettingsFormState;
  copiedCmdId: string | null;
  onCopyCommand: (id: string, cmd: string) => void;
  onJumpToPair: () => void;
}> = ({ zh, overview, health, form, copiedCmdId, onCopyCommand, onJumpToPair }) => {
  const { t } = usePrismUi();
  const s = overview.settings;
  return (
    <div role="tabpanel" aria-labelledby="admin-tab-capture" style={{ display: "grid", gap: "14px" }}>
      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "本机名称、显示器与虚拟屏" : "Host Identity, Display & Virtual Output"}</h3>
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
          <label style={{ display: "grid", gap: "6px", flex: "1 1 240px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{t("admin.media.host_name")}</span>
            <Input
              type="text"
              className="pl-input"
              value={form.hostNameDraft}
              onChange={(ev) => form.setHostNameDraft(ev.target.value)}
            />
          </label>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={form.busy}
            onClick={() => void form.patchHost({ host_name: form.hostNameDraft }, zh ? "已保存主机名称" : "Host name saved")}
          >
            {t("admin.media.save_name")}
          </Button>
        </div>

        <div className="pl-grid-2">
          {overview.platform_os === "linux" && (
            <label style={{ display: "grid", gap: "6px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "Wayland 采集后端" : "Wayland Capture Backend"}</span>
              <Select
                className="pl-select"
                value={s.wayland_backend}
                onChange={(ev) => void form.patchHost({ wayland_backend: ev.target.value })}
              >
                <option value="auto">{zh ? "自动路由" : "Auto"}</option>
                <option value="kde">KDE Plasma 6</option>
                <option value="gnome">GNOME Mutter</option>
                <option value="wlroots">wlroots (Hyprland / Sway / Niri)</option>
                <option value="portal">XDG Desktop Portal</option>
              </Select>
            </label>
          )}
          <label style={{ display: "grid", gap: "6px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "默认采集物理显示器" : "Default Physical Display"}</span>
            <Select
              className="pl-select"
              value={s.selected_display_id}
              onChange={(ev) => void form.patchHost({ selected_display_id: Number(ev.target.value) })}
            >
              {overview.displays.length > 0 ? (
                overview.displays.map((d) => (
                  <option key={d.display_id} value={d.display_id}>
                    #{d.display_id} {d.name} ({d.width}×{d.height}@{Math.round(d.refresh_mhz / 1000)}Hz)
                  </option>
                ))
              ) : (
                <option value={0}>{zh ? "#0 主显示器" : "#0 Primary Display"}</option>
              )}
            </Select>
          </label>
        </div>

        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
            padding: "12px 14px",
            borderRadius: "10px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-input)",
          }}
        >
          <div>
            <div style={{ fontWeight: 600, fontSize: "13px" }}>{t("admin.media.vd_title")}</div>
            <div className="font-mono" style={{ fontSize: "12px", color: "var(--text-muted)", marginTop: "2px" }}>
              {s.virtual_display_width}×{s.virtual_display_height}@{s.virtual_display_refresh_hz}Hz
              {s.virtual_display_hdr ? " · HDR" : ""}
              {overview.active_virtual_display_id !== null
                ? zh
                  ? ` · 已启用 (#${overview.active_virtual_display_id})`
                  : ` · Active (#${overview.active_virtual_display_id})`
                : ""}
            </div>
          </div>
          <Switch
            className="pl-switch"
            aria-label={t("admin.media.vd_title")}
            checked={overview.active_virtual_display_id !== null}
            disabled={form.busy || !overview.virtual_display_supported}
            onChange={(ev) => void form.patchHost({ virtual_display_active: ev.target.checked })}
          />
        </div>
      </section>

      <section className="pl-section">
        <div>
          <h3 className="pl-section-title">{zh ? "编码器与无显卡 VM 软件编码精调" : "Encoder & No-GPU VM Software Tuning"}</h3>
          <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? `硬件能力：${overview.hardware_codecs.join(", ") || "纯软件编码"} · 自动模式下无 GPU 时默认优选 libx264 低延迟编码。`
              : `Hardware codecs: ${overview.hardware_codecs.join(", ") || "Software-only"} · Auto prefers libx264 low-latency when no GPU is present.`}
          </p>
        </div>
        <HostSwEncoderForm zh={zh} overview={overview} form={form} showForcedEncoder onlyShowCrfWhenCrfMode />
        <div className="pl-row-divider">
          <SwitchRow
            label={zh ? "静帧降频节能" : "Static-Frame Downclocking"}
            checked={s.static_frame_downclock}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ static_frame_downclock: val })}
          />
          <SwitchRow
            label={zh ? "客户端断开连接后自动锁屏" : "Lock Host Screen on Disconnect"}
            checked={s.lock_on_disconnect}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ lock_on_disconnect: val })}
          />
        </div>
        <div className="pl-row-divider">
          <AutoUnlockCallout
            zh={zh}
            overview={overview}
            health={health}
            copiedKey={copiedCmdId}
            onCopy={onCopyCommand}
            onManageTrustedDevices={onJumpToPair}
            showSchemeA
          />
        </div>
        <div className="pl-row-divider">
          <SwitchRow
            label={zh ? "隐私黑屏保护" : "Privacy Black Screen"}
            checked={s.privacy_black_screen}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ privacy_black_screen: val })}
          />
          <SwitchRow
            label={zh ? "隐私模式同时锁定本机物理键鼠（EVIOCGRAB）" : "Lock Local Physical Input in Privacy Mode (EVIOCGRAB)"}
            hint={zh ? "默认关闭；断开连接或进程退出时由内核自动释放，不会永久锁死" : "Off by default; kernel automatically releases grab on disconnect or exit"}
            checked={Boolean(s.privacy_lock_physical_input)}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ privacy_lock_physical_input: val })}
          />
        </div>
      </section>

      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "被控端桌面通知提醒" : "Host Desktop Notifications"}</h3>
        <SwitchRow
          label={zh ? "启用本机系统通知" : "Enable Host OS Notifications"}
          hint={
            zh
              ? "远程设备连入、断开、发送聊天消息或上传文件时通过系统通知栏即时提醒。"
              : "Sends native OS notifications on client connect/disconnect, chat messages, and incoming files."
          }
          checked={s.notifications_enabled ?? true}
          disabled={form.busy}
          onChange={(val) => void form.patchHost({ notifications_enabled: val })}
        />
        {(s.notifications_enabled ?? true) && (
          <div style={{ display: "grid", gap: "4px", paddingInlineStart: "10px" }}>
            {(
              [
                ["notify_on_connect", zh ? "设备连入时通知" : "Notify on Device Connected"],
                ["notify_on_disconnect", zh ? "设备断开时通知" : "Notify on Device Disconnected"],
                ["notify_on_chat", zh ? "收到聊天消息时通知" : "Notify on Chat Message"],
                ["notify_on_file_transfer", zh ? "接收文件完成时通知" : "Notify on File Received"],
              ] as const
            ).map(([field, label]) => (
              <SwitchRow
                key={field}
                label={label}
                checked={s[field] ?? true}
                disabled={form.busy}
                onChange={(val) => void form.patchHost({ [field]: val })}
              />
            ))}
          </div>
        )}
      </section>
    </div>
  );
};

export const AdminPeripheralsTab: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
  filePushSlot?: React.ReactNode;
}> = ({ zh, overview, form, filePushSlot }) => {
  const { t } = usePrismUi();
  const s = overview.settings;
  return (
    <div role="tabpanel" aria-labelledby="admin-tab-peripherals" style={{ display: "grid", gap: "14px" }}>
      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "被控端音频、虚拟麦克风与虚拟摄像头" : "Host Audio, Virtual Mic & Virtual Camera"}</h3>
        <div className="pl-grid-2">
          <label style={{ display: "grid", gap: "6px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "采集音频输出设备" : "Capture Audio Output Device"}</span>
            <Select
              className="pl-select"
              value={s.preferred_audio_device ?? ""}
              onChange={(ev) => void form.patchHost({ preferred_audio_device: ev.target.value || null })}
            >
              <option value="">{zh ? "系统默认输出设备" : "System Default Sink"}</option>
              {overview.audio_outputs.map((dev) => (
                <option key={dev} value={dev}>
                  {dev}
                </option>
              ))}
            </Select>
          </label>
          <label style={{ display: "grid", gap: "6px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "虚拟手柄模拟类型" : "Virtual Gamepad Emulation"}</span>
            <Select
              className="pl-select"
              value={s.gamepad_emulation}
              onChange={(ev) => void form.patchHost({ gamepad_emulation: ev.target.value })}
            >
              <option value="dualsense">DualSense</option>
              <option value="xbox360">Xbox 360</option>
            </Select>
          </label>
        </div>

        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "12px",
            padding: "10px 12px",
            borderRadius: "9px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-input)",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "9px" }}>
            <Camera size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
            <div>
              <div style={{ fontWeight: 560, fontSize: "13px" }}>
                {overview.platform_os === "linux"
                  ? zh
                    ? "PipeWire 虚拟摄像头"
                    : "PipeWire Virtual Camera"
                  : zh
                    ? "虚拟摄像头接收"
                    : "Virtual Camera Receiver"}
              </div>
              <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                {overview.virtual_camera_supported
                  ? `${zh ? "就绪 · 累计接收帧数" : "Ready · Frames received"}: ${overview.virtual_camera_frames}`
                  : zh
                    ? "当前平台暂不支持用户态虚拟摄像头"
                    : "Not available on this platform"}
              </div>
            </div>
          </div>
          <Switch
            className="pl-switch"
            checked={s.virtual_camera_enabled}
            disabled={form.busy || !overview.virtual_camera_supported}
            onChange={(ev) => void form.patchHost({ virtual_camera_enabled: ev.target.checked })}
          />
        </div>

        <div className="pl-row-divider">
          <SwitchRow
            label={zh ? "客户端连接时默认静音本机扬声器" : "Mute Host Speakers on Client Connect"}
            checked={s.mute_host_on_connect}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ mute_host_on_connect: val })}
          />
          <SwitchRow
            label={zh ? "允许全双工虚拟麦克风注入" : "Enable Virtual Microphone Uplink"}
            checked={s.virtual_mic_enabled}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ virtual_mic_enabled: val })}
          />
          <SwitchRow
            label={zh ? "允许远端键鼠输入控制" : "Allow Remote Keyboard & Mouse Input"}
            checked={s.allow_keyboard_mouse}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ allow_keyboard_mouse: val })}
          />
          <SwitchRow
            label={zh ? "允许远端手柄输入控制" : "Allow Remote Gamepad Input"}
            checked={s.allow_gamepad}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ allow_gamepad: val })}
          />
          <SwitchRow
            label={zh ? "允许远端电源操作（锁屏 / 休眠 / 重启 / 关机）" : "Allow Remote Power Actions (Lock / Sleep / Restart / Shutdown)"}
            hint={zh ? "默认关闭。开启后，已授权主控端可触发本机锁屏、休眠、重启或关机。" : "Disabled by default. When enabled, trusted clients can lock, sleep, restart, or shut down this host."}
            checked={Boolean(s.allow_remote_power)}
            disabled={form.busy}
            onChange={(val) =>
              void form.patchHost(
                { allow_remote_power: val },
                zh ? "已更新远端电源控制策略" : "Updated remote power policy",
              )
            }
          />
        </div>
        <div className="pl-row-divider" style={{ paddingTop: "10px" }}>
          <MultiClientArbiterFields zh={zh} overview={overview} form={form} />
        </div>
      </section>

      <section className="pl-section">
        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <Clipboard size={15} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
          <h3 className="pl-section-title">{zh ? "剪贴板与双向文件传输治理" : "Clipboard & Bidirectional File Transfer"}</h3>
        </div>
        <div className="pl-grid-2">
          <label style={{ display: "grid", gap: "6px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "剪贴板方向限制" : "Clipboard Direction"}</span>
            <Select
              className="pl-select"
              value={s.clipboard_direction}
              onChange={(ev) => void form.patchHost({ clipboard_direction: ev.target.value })}
            >
              <option value="bidirectional">{zh ? "双向同步" : "Bidirectional"}</option>
              <option value="client_to_host">{zh ? "仅接收客户端 → 本机" : "Client → Host Only"}</option>
              <option value="host_to_client">{zh ? "仅发送本机 → 客户端" : "Host → Client Only"}</option>
            </Select>
          </label>
          <label style={{ display: "grid", gap: "6px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "文件传输限速上限 (MB/s)" : "File Rate Limit (MB/s)"}</span>
            <Input
              type="number"
              className="pl-input font-mono"
              min={5}
              max={100}
              value={form.hostFileRateDraft}
              onChange={(ev) => form.setHostFileRateDraft(ev.target.value)}
              onBlur={() => {
                const clamped = Math.min(100, Math.max(5, Math.round(Number(form.hostFileRateDraft) || 25)));
                form.setHostFileRateDraft(String(clamped));
                if (clamped !== s.file_rate_limit_mbps) {
                  void form.patchHost({ file_rate_limit_mbps: clamped });
                }
              }}
            />
          </label>
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
          <label style={{ display: "grid", gap: "6px", flex: "1 1 260px" }}>
            <span style={{ fontSize: "12.5px", fontWeight: 540 }}>{zh ? "客户端上传文件保存目录" : "Incoming File Save Directory"}</span>
            <Input
              type="text"
              className="pl-input font-mono"
              value={form.hostFileDirDraft}
              onChange={(ev) => form.setHostFileDirDraft(ev.target.value)}
            />
          </label>
          <Button
            type="button"
            className="pl-btn"
            disabled={form.busy}
            onClick={() =>
              void form.patchHost({ file_save_dir: form.hostFileDirDraft }, zh ? "已保存接收目录" : "Save directory updated")
            }
          >
            {t("common.save")}
          </Button>
        </div>

        <div className="pl-row-divider" style={{ display: "grid", gap: "10px", paddingBlockStart: "10px" }}>
          <SwitchRow
            label={zh ? "允许双栏远程文件管理浏览" : "Enable Dual-Pane Remote File Browser"}
            hint={zh ? "严格限制在下方根目录内，自动拦截路径穿越与符号链接逃逸" : "Strictly sandboxed within the canonical root below (blocks traversal & symlink escape)"}
            checked={s.file_browser_enabled ?? true}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ file_browser_enabled: val })}
          />
          <div style={{ display: "flex", flexWrap: "wrap", alignItems: "end", gap: "10px" }}>
            <label style={{ display: "grid", gap: "6px", flex: "1 1 260px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
                {zh ? "远程文件浏览根目录（留空默认 PrismLink 共享目录）" : "Remote File Browser Root (blank = Scoped Share Dir)"}
              </span>
              <Input
                type="text"
                className="pl-input font-mono"
                placeholder={zh ? "留空使用安全共享目录" : "Scoped PrismLink share directory"}
                value={form.hostBrowserRootDraft}
                onChange={(ev) => form.setHostBrowserRootDraft(ev.target.value)}
              />
            </label>
            <Button
              type="button"
              className="pl-btn"
              disabled={form.busy}
              onClick={() =>
                void form.patchHost(
                  { file_browser_root: form.hostBrowserRootDraft.trim() || null },
                  zh ? "已更新远程文件浏览根目录" : "Updated file browser root",
                )
              }
            >
              {t("common.save")}
            </Button>
          </div>
          <SwitchRow
            label={zh ? "允许远程删除文件/目录（高风险，默认关闭）" : "Allow Remote File/Folder Deletion (High Risk, Off by Default)"}
            checked={Boolean(s.allow_file_browser_delete)}
            disabled={form.busy}
            onChange={(val) => void form.patchHost({ allow_file_browser_delete: val })}
          />
        </div>

        {filePushSlot && (
          <div
            style={{
              display: "grid",
              gap: "10px",
              padding: "12px 14px",
              borderRadius: "10px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-input)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "7px", fontWeight: 600, fontSize: "13px" }}>
              <FileUp size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
              <span>{zh ? "主动推送本机文件至已连接主控端" : "Push Local File to Connected Client"}</span>
            </div>
            {filePushSlot}
          </div>
        )}
      </section>
    </div>
  );
};

export const AdminFullOpsSections: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  adapter: HostAdminAdapter;
  form: HostSettingsFormState;
  confirmReset: boolean;
  setConfirmReset: (v: boolean) => void;
  setOverview: (ov: AdminOverviewResponse) => void;
  refreshAudit: () => void;
  onSuccess: (msg: string) => void;
  onError: (msg: string) => void;
}> = ({
  zh,
  overview,
  adapter,
  form,
  confirmReset,
  setConfirmReset,
  setOverview,
  refreshAudit,
  onSuccess,
  onError,
}) => {
  const importInputRef = useRef<HTMLInputElement | null>(null);
  const s = overview.settings;
  return (
    <>
      <section className="pl-section">
        <h3 className="pl-section-title">{zh ? "启动策略与配置备份" : "Startup & Configuration Backup"}</h3>
        <SwitchRow
          label={zh ? "开机自启被控端服务" : "Launch Host on System Startup"}
          hint={zh ? "登录桌面时自动启动 PrismLink Host 守护进程" : "Automatically starts the PrismLink Host daemon on sign-in"}
          checked={s.autostart_enabled}
          disabled={form.busy}
          onChange={(val) => void form.patchHost({ autostart_enabled: val })}
        />
        <div className="pl-row-divider" style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
          {adapter.exportConfig && (
            <Button
              type="button"
              className="pl-btn"
              disabled={form.busy}
              onClick={async () => {
                form.setBusy(true);
                try {
                  downloadSettings(await adapter.exportConfig!(), "host");
                  onSuccess(zh ? "已导出 Host 配置 JSON" : "Exported Host JSON");
                } catch (err) {
                  onError(err instanceof Error ? err.message : String(err));
                } finally {
                  form.setBusy(false);
                }
              }}
            >
              <Download size={13} aria-hidden="true" />
              <span>{zh ? "导出 Host JSON" : "Export JSON"}</span>
            </Button>
          )}
          {adapter.importConfig && (
            <>
              <Button type="button" className="pl-btn" disabled={form.busy} onClick={() => importInputRef.current?.click()}>
                <Upload size={13} aria-hidden="true" />
                <span>{zh ? "导入 Host JSON" : "Import JSON"}</span>
              </Button>
              <Input
                ref={importInputRef}
                type="file"
                accept="application/json,.json"
                hidden
                onChange={async (ev) => {
                  const f = ev.target.files?.[0];
                  ev.target.value = "";
                  if (!f) return;
                  form.setBusy(true);
                  try {
                    const ov = await adapter.importConfig!(await f.text());
                    setOverview(ov);
                    form.hydrateDrafts(ov);
                    refreshAudit();
                    onSuccess(zh ? "已导入 Host 配置" : "Imported Host config");
                  } catch (err) {
                    onError(err instanceof Error ? err.message : String(err));
                  } finally {
                    form.setBusy(false);
                  }
                }}
              />
            </>
          )}
          {adapter.resetConfig && (
            <Button
              type="button"
              disabled={form.busy}
              className={confirmReset ? "pl-btn pl-btn-danger" : "pl-btn"}
              onClick={async () => {
                if (!confirmReset) {
                  setConfirmReset(true);
                  return;
                }
                setConfirmReset(false);
                form.setBusy(true);
                try {
                  const ov = await adapter.resetConfig!();
                  setOverview(ov);
                  form.hydrateDrafts(ov);
                  refreshAudit();
                  onSuccess(zh ? "已恢复 Host 默认配置" : "Host config reset");
                } catch (err) {
                  onError(err instanceof Error ? err.message : String(err));
                } finally {
                  form.setBusy(false);
                }
              }}
            >
              <RotateCcw size={13} aria-hidden="true" />
              <span>{confirmReset ? (zh ? "确认恢复默认？" : "Confirm Reset?") : zh ? "恢复默认" : "Reset"}</span>
            </Button>
          )}
        </div>
      </section>

      <section className="pl-section">
        <div>
          <h3 className="pl-section-title">{zh ? "全局会话生命周期钩子" : "Global Lifecycle Hooks"}</h3>
          <p style={{ margin: "4px 0 0", fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? "仅允许在本机 127.0.0.1 /admin 修改；每条命令严格限时 15 秒并自动终止残留子进程。"
              : "Editable strictly via local 127.0.0.1 /admin only. Enforced 15s timeout with kill_on_drop."}
          </p>
        </div>
        <HostHooksForm zh={zh} form={form} primaryButton />
      </section>

      <section className="pl-section">
        <HostAppsEditor zh={zh} form={form} />
      </section>
    </>
  );
};
