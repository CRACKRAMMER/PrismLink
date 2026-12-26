import React from "react";
import { Check, Copy, KeyRound } from "lucide-react";
import { Button, Input, Select } from "../../../controls";
import type { AdminHealthItem, AdminOverviewResponse, HostAdminAdapter } from "../../../types";
import { SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export const UnattendedPasswordBlock: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  adapter: HostAdminAdapter;
  form: HostSettingsFormState;
  setOverview: (ov: AdminOverviewResponse) => void;
  onSuccess: (msg: string) => void;
  onError: (msg: string) => void;
}> = ({ zh, overview, adapter, form, setOverview, onSuccess, onError }) => {
  if (!adapter.setUnattendedPassword) return null;
  const configured = Boolean(
    overview.unattended_password_configured ?? overview.settings.unattended_password_configured,
  );
  return (
    <div style={{ display: "grid", gap: "8px" }}>
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px" }}>
        <div>
          <div style={{ fontSize: "13px", fontWeight: 560 }}>
            {zh ? "固定无人值守访问密码 (Argon2id)" : "Unattended Password (Argon2id)"}
          </div>
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
            {configured
              ? zh
                ? "已设置固定密码（仅保存 Argon2id 哈希，永不明文回显）"
                : "Configured (stored strictly as Argon2id PHC hash; never echoed)"
              : zh
                ? "可设置至少 8 位的密码替代 PIN。仍需满足设备审批策略。"
                : "An optional 8+ character password replaces the PIN. Device approval still applies."}
          </div>
        </div>
        <span className="pl-role-badge" data-role={configured ? "host" : undefined}>
          {configured ? (zh ? "已配置" : "Active") : zh ? "未设置" : "Off"}
        </span>
      </div>
      <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
        <Input
          type="password"
          visibilityToggle={false}
          nativeAppearance
          className="pl-input font-mono"
          style={{ flex: "1 1 200px" }}
          placeholder={zh ? "输入新密码（至少 8 位）" : "New password (8+ chars)"}
          value={form.unattendedPwDraft}
          onChange={(ev) => form.setUnattendedPwDraft(ev.target.value)}
        />
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={form.busy || form.unattendedPwDraft.length < 8}
          onClick={async () => {
            form.setBusy(true);
            try {
              await adapter.setUnattendedPassword!(form.unattendedPwDraft);
              form.setUnattendedPwDraft("");
              setOverview(await adapter.getOverview());
              onSuccess(zh ? "已保存无人值守密码" : "Unattended password saved");
            } catch (err) {
              onError(err instanceof Error ? err.message : String(err));
            } finally {
              form.setBusy(false);
            }
          }}
        >
          {zh ? "保存密码" : "Set Password"}
        </Button>
        {configured && (
          <Button
            type="button"
            className="pl-btn pl-btn-danger"
            disabled={form.busy}
            onClick={async () => {
              form.setBusy(true);
              try {
                await adapter.setUnattendedPassword!(null);
                setOverview(await adapter.getOverview());
                onSuccess(zh ? "已清除无人值守密码" : "Unattended password cleared");
              } catch (err) {
                onError(err instanceof Error ? err.message : String(err));
              } finally {
                form.setBusy(false);
              }
            }}
          >
            {zh ? "清除" : "Clear"}
          </Button>
        )}
      </div>
    </div>
  );
};

export const AutoUnlockCallout: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  health: AdminHealthItem[];
  copiedKey: string | null;
  onCopy: (key: string, cmd: string) => void;
  onManageTrustedDevices?: () => void;
  showSchemeA?: boolean;
}> = ({
  zh,
  overview,
  health,
  copiedKey,
  onCopy,
  onManageTrustedDevices,
  showSchemeA = false,
}) => {
  const polkit = health.find((h) => h.component === "polkit-auto-unlock");
  return (
    <div
      style={{
        display: "grid",
        gap: "10px",
        padding: "13px 15px",
        borderRadius: "var(--radius-md)",
        border: "1px solid rgb(99 102 241 / 0.25)",
        background: "var(--accent-soft)",
      }}
    >
      <div
        style={{
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
          flexWrap: "wrap",
        }}
      >
        <div style={{ display: "grid", gap: "3px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "7px", flexWrap: "wrap" }}>
            <KeyRound size={14} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
            <span style={{ fontSize: "13px", fontWeight: 600 }}>
              {zh
                ? "自动登录 / 自动解锁（SDDM 与锁屏）已按单台设备独立授权"
                : "Auto-Unlock (SDDM & Lock Screen) Is Per-Device"}
            </span>
            {polkit && (
              <span
                className="pl-role-badge"
                data-role={polkit.ok ? "host" : undefined}
                style={
                  polkit.ok
                    ? undefined
                    : { background: "var(--status-derp-soft)", color: "var(--status-derp)" }
                }
                title={polkit.detail}
              >
                {polkit.ok
                  ? zh
                    ? "Polkit 已就绪"
                    : "Polkit Ready"
                  : zh
                    ? "缺少 Polkit 规则"
                    : "Polkit Missing"}
              </span>
            )}
          </div>
          <div style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh
              ? "无全局一刀切开关：请分别为每台已配对信任设备授权，并在主控端对应主机卡片中同步开启。"
              : "No global blanket switch: grant permission per paired device under Local Access, and enable it on the matching client host card."}
          </div>
        </div>
        {onManageTrustedDevices && (
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            style={{ fontSize: "12px" }}
            onClick={onManageTrustedDevices}
          >
            {zh ? "前往管理信任设备" : "Manage Trusted Devices"}
          </Button>
        )}
      </div>

      {overview.platform_os === "linux" && (
        <div
          style={{
            display: "grid",
            gap: "6px",
            padding: "9px 11px",
            borderRadius: "var(--radius-sm)",
            background: "var(--bg-surface)",
            border: "1px solid var(--border-subtle)",
            fontSize: "11.5px",
          }}
        >
          <div style={{ fontWeight: 600, color: "var(--text-primary)" }}>
            {zh
              ? "Linux SDDM 开机无人值守初始化命令（仅需执行一次）"
              : "Linux SDDM One-Time Unattended Setup"}
          </div>
          <div
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "8px",
              flexWrap: "wrap",
            }}
          >
            <code
              className="font-mono"
              style={{ fontSize: "11px", color: "var(--text-secondary)", wordBreak: "break-all" }}
            >
              sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma
            </code>
            <Button
              type="button"
              className="pl-btn pl-btn-ghost"
              style={{ padding: "2px 8px", minBlockSize: "24px", fontSize: "11px" }}
              onClick={() =>
                onCopy(
                  "sddm-b",
                  'sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma',
                )
              }
            >
              {copiedKey === "sddm-b" ? <Check size={12} /> : <Copy size={12} />}
              <span>{zh ? (showSchemeA ? "复制方案 B" : "复制") : showSchemeA ? "Copy B" : "Copy"}</span>
            </Button>
          </div>
          {showSchemeA && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "8px",
                flexWrap: "wrap",
              }}
            >
              <code
                className="font-mono"
                style={{ fontSize: "11px", color: "var(--text-secondary)", wordBreak: "break-all" }}
              >
                sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode greeter-kms --user "$USER"
              </code>
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                style={{ padding: "2px 8px", minBlockSize: "24px", fontSize: "11px" }}
                onClick={() =>
                  onCopy(
                    "sddm-a",
                    'sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode greeter-kms --user "$USER"',
                  )
                }
              >
                {copiedKey === "sddm-a" ? <Check size={12} /> : <Copy size={12} />}
                <span>{zh ? "复制方案 A" : "Copy A"}</span>
              </Button>
            </div>
          )}
        </div>
      )}
    </div>
  );
};

export const MultiClientArbiterFields: React.FC<{
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
}> = ({ zh, overview, form }) => {
  const hs = overview.settings;
  return (
    <div style={{ display: "grid", gap: "8px" }}>
      <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
        <div>
          <div style={{ fontSize: "13px", fontWeight: 530 }}>
            {zh ? "最大并发连接客户端数" : "Max Concurrent Connected Clients"}
          </div>
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
            {zh
              ? "所有并发控制端与观看端的会话总数上限（1–16）"
              : "Total concurrent controller and observer sessions allowed (1–16)"}
          </div>
        </div>
        <Input
          type="number"
          className="pl-input font-mono"
          style={{ inlineSize: "76px", textAlign: "center" }}
          min={1}
          max={16}
          value={hs.max_concurrent_sessions ?? 8}
          disabled={form.busy}
          onChange={(ev) => {
            const n = Math.max(1, Math.min(16, Math.round(Number(ev.target.value) || 1)));
            void form.patchHost({ max_concurrent_sessions: n });
          }}
        />
      </label>

      <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
        <div>
          <div style={{ fontSize: "13px", fontWeight: 530 }}>
            {zh ? "多控制端协作模式" : "Multi-Controller Control Mode"}
          </div>
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
            {zh
              ? "「单控独占」仅 1 台主控操控；「多控共享」支持多台控制端同时键鼠操作并自动混音虚拟麦克风（热切换即时生效）"
              : "Exclusive allows 1 active controller; Shared lets all non-view-only controllers operate and mix virtual mic voice simultaneously (live hot-switch)"}
          </div>
        </div>
        <Select
          className="pl-select"
          style={{ inlineSize: "172px" }}
          value={hs.control_mode === "shared" ? "shared" : "exclusive"}
          disabled={form.busy}
          onChange={(ev) =>
            void form.patchHost({
              control_mode: ev.target.value === "shared" ? "shared" : "exclusive",
            })
          }
        >
          <option value="exclusive">{zh ? "单控独占（默认）" : "Exclusive (Default)"}</option>
          <option value="shared">{zh ? "多控共享（同时控制）" : "Shared (Simultaneous)"}</option>
        </Select>
      </label>

      <label style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
        <div>
          <div style={{ fontSize: "13px", fontWeight: 530 }}>
            {zh ? "独立多视频流上限（1–4 路 GPU 硬编）" : "Max Independent Video Streams (1–4 GPU Encoders)"}
          </div>
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
            {zh
              ? "相同分辨率/帧率/编码自动去重共享 1 路；不同配置自动独立硬编与 ABR；>1 时观看端也可自由调整各自画质"
              : "Identical profiles share 1 encoder; distinct resolution/FPS/codec spawn independent encoders & ABR; observers can tune their own stream when >1"}
          </div>
        </div>
        <Input
          type="number"
          className="pl-input font-mono"
          style={{ inlineSize: "76px", textAlign: "center" }}
          min={1}
          max={4}
          value={hs.max_video_streams ?? 3}
          disabled={form.busy}
          onChange={(ev) => {
            const n = Math.max(1, Math.min(4, Math.round(Number(ev.target.value) || 1)));
            void form.patchHost({ max_video_streams: n });
          }}
        />
      </label>

      <SwitchRow
        label={
          zh
            ? "允许观看端向当前主控端请求接管控制权（独占模式）"
            : "Allow Observers to Request Control Handoff (Exclusive)"
        }
        hint={
          zh
            ? "请求将弹出 25 秒倒计时确认卡给当前主控端，超时默认拒绝"
            : "Prompts the active controller with a 25s approval banner (defaults to deny on timeout)"
        }
        checked={hs.allow_control_handoff ?? true}
        disabled={form.busy || hs.control_mode === "shared"}
        onChange={(val) => void form.patchHost({ allow_control_handoff: val })}
      />

      <SwitchRow
        label={
          zh
            ? "主控端断开时自动递补给最早连入的观看端（独占模式）"
            : "Auto-Promote Earliest Observer on Controller Disconnect (Exclusive)"
        }
        hint={
          zh
            ? "默认开启：主控退出后观看端立即无缝接管键鼠并恢复自己的分辨率/刷新率偏好；关闭则控权置空需手动点击接管"
            : "Enabled by default: seamlessly promotes the next eligible observer and restores their preferred resolution/FPS on controller disconnect"
        }
        checked={hs.auto_promote_observer_on_disconnect ?? true}
        disabled={form.busy || hs.control_mode === "shared"}
        onChange={(val) => void form.patchHost({ auto_promote_observer_on_disconnect: val })}
      />
    </div>
  );
};
