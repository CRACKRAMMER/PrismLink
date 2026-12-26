import React, { useEffect, useRef, useState } from "react";
import { Button, Input } from "../../../controls";
import type {
  AdminHealthItem,
  AdminOverviewResponse,
  ClientSettings,
  HostAdminAdapter,
  UnifiedSettingsCategory,
} from "../../../types";
import { HostAppsEditor, HostHooksForm } from "../host/AppsHooksForm";
import { HostBitrateFecForm, HostPortsForm } from "../host/PortsTlsForm";
import { HostRelayForm } from "../host/RelayForm";
import {
  AutoUnlockCallout,
  MultiClientArbiterFields,
  UnattendedPasswordBlock,
} from "../host/SecurityPolicyForm";
import { HostStoppedNotice, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface NetworkSectionProps {
  zh: boolean;
  isSearching: boolean;
  settings: ClientSettings;
  patchUi: (p: Partial<ClientSettings["ui"]>) => void;
  patchSession: (p: Partial<ClientSettings["session"]>) => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  localHostBusy: boolean;
  onEnableLocalHost?: () => void;
  onRestartLocalHost?: () => Promise<void> | void;
  onNavigateToTrustedDevices?: () => void;
  hostOverview: AdminOverviewResponse | null;
  setHostOverview: (ov: AdminOverviewResponse | null) => void;
  hostHealth: AdminHealthItem[];
  hostForm: HostSettingsFormState;
  adminAdapter: HostAdminAdapter;
  flash: (msg: string) => void;
  onError: (msg: string) => void;
}

export const NetworkSection: React.FC<NetworkSectionProps> = ({
  zh,
  isSearching,
  settings,
  patchUi,
  patchSession,
  showCard,
  localHostRunning,
  localHostBusy,
  onEnableLocalHost,
  onRestartLocalHost,
  onNavigateToTrustedDevices,
  hostOverview,
  setHostOverview,
  hostHealth,
  hostForm,
  adminAdapter,
  flash,
  onError,
}) => {
  const ui = settings.ui;
  const sess = settings.session;
  const hs = hostOverview?.settings;

  const [shareRelayConfig, setShareRelayConfig] = useState(true);
  const [unifiedRelayAddrDraft, setUnifiedRelayAddrDraft] = useState(sess.relay_server ?? "");
  const [unifiedRelayKeyDraft, setUnifiedRelayKeyDraft] = useState(sess.relay_key ?? "");
  const shareRelayTouchedRef = useRef(false);
  const [copiedKey, setCopiedKey] = useState<string | null>(null);

  useEffect(() => {
    if (shareRelayConfig) {
      setUnifiedRelayAddrDraft(sess.relay_server ?? "");
      setUnifiedRelayKeyDraft(sess.relay_key ?? "");
    }
  }, [sess.relay_server, sess.relay_key, shareRelayConfig]);

  useEffect(() => {
    if (!hostOverview || shareRelayTouchedRef.current) return;
    const clientRelay = (sess.relay_server ?? "").trim();
    const hostRelay = (hostOverview.settings.relay_server ?? "").trim();
    const matchesOrEmpty = !hostRelay || !clientRelay || clientRelay === hostRelay;
    setShareRelayConfig(matchesOrEmpty);
    if (matchesOrEmpty && !clientRelay && hostRelay) {
      setUnifiedRelayAddrDraft(hostRelay);
    }
  }, [hostOverview, sess.relay_server]);

  const copySnippet = (key: string, text: string) => {
    void navigator.clipboard?.writeText(text).then(() => {
      setCopiedKey(key);
      flash(zh ? "已复制到剪贴板" : "Copied to clipboard");
      window.setTimeout(() => setCopiedKey(null), 1800);
    });
  };

  return (
    <>
      {showCard("network-discovery-relay", "network") && (
        <section className="pl-section">
          <SectionHeader
            title={zh ? "设备发现、中继与 Web 接入" : "Discovery, Relay & Web Lite"}
            role="shared"
            timing="apply_button"
            zh={zh}
          />

          <div>
            <SwitchRow
              label={zh ? "主控自动发现局域网设备 (mDNS)" : "Auto-Discover LAN Hosts (Controller)"}
              checked={ui.auto_discover_lan}
              onChange={(val) => patchUi({ auto_discover_lan: val })}
            />
            {localHostRunning && hs && (
              <>
                <SwitchRow
                  label={zh ? "被控广播局域网 mDNS 服务" : "Advertise This Host via mDNS"}
                  checked={hs.enable_mdns}
                  disabled={hostForm.busy}
                  onChange={(val) => void hostForm.patchHost({ enable_mdns: val })}
                />
                <SwitchRow
                  label={zh ? "被控自动集成 Tailscale LocalAPI 发现" : "Tailscale LocalAPI Auto-Discovery"}
                  checked={hs.enable_tailscale_discovery}
                  disabled={hostForm.busy}
                  onChange={(val) => void hostForm.patchHost({ enable_tailscale_discovery: val })}
                />
                <SwitchRow
                  label={zh ? "启用内置 Web 精简主控网关 (str0m WebRTC)" : "Enable Built-in Web Lite Gateway"}
                  hint={zh ? "免安装客户端即可通过浏览器临时接入本机" : "Allows temporary browser access without native client"}
                  checked={hs.enable_webrtc_gateway}
                  disabled={hostForm.busy}
                  onChange={(val) => void hostForm.patchHost({ enable_webrtc_gateway: val })}
                />
              </>
            )}
          </div>

          <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
            <div style={{ fontSize: "12.5px", fontWeight: 600, color: "var(--text-secondary)" }}>
              {zh ? "自建中继 / 打洞服务器 (可选)" : "Self-Hosted Relay / Traversal Server (Optional)"}
            </div>
            <SwitchRow
              label={zh ? "主控与本机被控共用同一中继配置" : "Use same Relay for Controller & Host"}
              hint={
                zh
                  ? "推荐开启：一次填写并保存即可同时同步主控出站与本机被控注册中继；如需分别指向不同中继请关闭。"
                  : "Recommended: enter once and apply to both outgoing controller connections and this local host."
              }
              checked={shareRelayConfig}
              onChange={(val) => {
                shareRelayTouchedRef.current = true;
                setShareRelayConfig(val);
                if (val) {
                  setUnifiedRelayAddrDraft((sess.relay_server ?? hostForm.hostRelayDraft ?? "").trim());
                  setUnifiedRelayKeyDraft((sess.relay_key ?? hostForm.hostRelayKeyDraft ?? "").trim());
                }
              }}
            />

            {shareRelayConfig ? (
              <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
                <label style={{ display: "grid", gap: "5px", flex: "1 1 220px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                    {zh ? "统一中继服务器地址" : "Unified Relay Server"}
                  </span>
                  <Input
                    type="text"
                    className="pl-input font-mono"
                    placeholder="relay.example.com:48995"
                    value={unifiedRelayAddrDraft}
                    onChange={(ev) => setUnifiedRelayAddrDraft(ev.target.value)}
                  />
                </label>
                <label style={{ display: "grid", gap: "5px", flex: "1 1 180px" }}>
                  <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                    {zh ? "中继鉴权密钥（HMAC）" : "Relay Auth Key (HMAC)"}
                  </span>
                  <Input
                    type="password"
                    visibilityToggle={false}
                    nativeAppearance
                    className="pl-input font-mono"
                    placeholder={
                      hostOverview?.relay_key_configured && !unifiedRelayKeyDraft
                        ? zh
                          ? "已配置（留空保持不变）"
                          : "Configured (leave blank to keep)"
                        : zh
                          ? "HMAC 共享密钥"
                          : "HMAC shared key"
                    }
                    value={unifiedRelayKeyDraft}
                    onChange={(ev) => setUnifiedRelayKeyDraft(ev.target.value)}
                  />
                </label>
                <Button
                  type="button"
                  className="pl-btn pl-btn-primary"
                  disabled={hostForm.busy}
                  onClick={() => {
                    const addr = unifiedRelayAddrDraft.trim() || null;
                    const key = unifiedRelayKeyDraft.trim() || null;
                    patchSession({
                      relay_server: addr,
                      ...(key !== null || addr === null ? { relay_key: key } : {}),
                    });
                    if (localHostRunning && hs) {
                      void hostForm.patchHost(
                        {
                          relay_server: addr,
                          ...(key ? { relay_key: key } : {}),
                        },
                        zh ? "已同步主控与本机被控中继配置" : "Synced relay config for Controller & Host",
                      );
                    } else {
                      flash(zh ? "已保存主控中继配置" : "Saved controller relay settings");
                    }
                  }}
                >
                  {localHostRunning && hs
                    ? zh
                      ? "保存并同步主控与被控"
                      : "Apply to Controller & Host"
                    : zh
                      ? "保存中继配置"
                      : "Save Relay"}
                </Button>
                {(hostOverview?.relay_key_configured || sess.relay_key || unifiedRelayKeyDraft) && (
                  <Button
                    type="button"
                    className="pl-btn"
                    disabled={hostForm.busy}
                    onClick={() => {
                      setUnifiedRelayKeyDraft("");
                      patchSession({ relay_key: null });
                      if (localHostRunning && hs) {
                        void hostForm.patchHost(
                          { relay_key: "" },
                          zh ? "已清除主控与本机被控中继密钥" : "Cleared relay key for Controller & Host",
                        );
                      } else {
                        flash(zh ? "已清除中继密钥" : "Cleared relay key");
                      }
                    }}
                  >
                    {zh ? "清除密钥" : "Clear Key"}
                  </Button>
                )}
              </div>
            ) : (
              <>
                <div className="pl-grid-2">
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                      {zh ? "主控默认中继地址" : "Controller Default Relay"}
                    </span>
                    <Input
                      type="text"
                      className="pl-input font-mono"
                      placeholder="relay.example.com:48995"
                      value={sess.relay_server ?? ""}
                      onChange={(ev) => patchSession({ relay_server: ev.target.value.trim() || null })}
                    />
                  </label>
                  <label style={{ display: "grid", gap: "5px" }}>
                    <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
                      {zh ? "主控中继鉴权密钥" : "Controller Relay Key"}
                    </span>
                    <Input
                      type="password"
                      visibilityToggle={false}
                      nativeAppearance
                      className="pl-input font-mono"
                      placeholder={zh ? "HMAC 共享密钥" : "HMAC shared key"}
                      value={sess.relay_key ?? ""}
                      onChange={(ev) => patchSession({ relay_key: ev.target.value.trim() || null })}
                    />
                  </label>
                </div>

                {localHostRunning && hostOverview && (
                  <HostRelayForm zh={zh} overview={hostOverview} form={hostForm} compact />
                )}
              </>
            )}
          </div>
        </section>
      )}

      {showCard("network-security", "network") &&
        (localHostRunning && hostOverview && hs ? (
          <section className="pl-section">
            <SectionHeader
              title={zh ? "本机安全、隐私与自动解锁策略" : "Host Security, Privacy & Auto-Unlock"}
              role="host"
              timing="instant"
              zh={zh}
            />

            <AutoUnlockCallout
              zh={zh}
              overview={hostOverview}
              health={hostHealth}
              copiedKey={copiedKey}
              onCopy={copySnippet}
              onManageTrustedDevices={onNavigateToTrustedDevices}
            />

            {adminAdapter.setUnattendedPassword && (
              <div className="pl-row-divider">
                <UnattendedPasswordBlock
                  zh={zh}
                  overview={hostOverview}
                  adapter={adminAdapter}
                  form={hostForm}
                  setOverview={setHostOverview}
                  onSuccess={flash}
                  onError={onError}
                />
              </div>
            )}

            <div className="pl-row-divider" style={{ display: "grid" }}>
              <SwitchRow
                label={zh ? "Web 连接需本机审批" : "Require approval for web sessions"}
                hint={
                  zh
                    ? "仅适用于浏览器访问。原生设备默认为每次询问，可在「跨端协同 → 设备与权限」中调整。"
                    : "Applies to browsers only. Native clients require approval by default. Manage them under Collaboration → Devices & permissions."
                }
                checked={Boolean(hs.require_session_approval)}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ require_session_approval: val })}
              />
              <SwitchRow
                label={zh ? "同 Tailscale 账号免 PIN 自动互信 (WhoIs)" : "Tailscale Same-Account WhoIs Auto-Trust"}
                hint={
                  zh
                    ? "仅影响首次互信。已配对设备可直接重连，远控审批策略仍然生效。"
                    : "Applies to initial trust only. Paired devices reconnect without a PIN. Remote approval rules still apply."
                }
                checked={!hostOverview.require_pin_always}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ require_pin_always: !val })}
              />
              <SwitchRow
                label={zh ? "断开连接后自动锁屏" : "Lock Host Screen on Disconnect"}
                checked={hs.lock_on_disconnect}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ lock_on_disconnect: val })}
              />
              <SwitchRow
                label={zh ? "隐私黑屏保护" : "Privacy Black Screen"}
                checked={hs.privacy_black_screen}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ privacy_black_screen: val })}
              />
              <SwitchRow
                label={zh ? "隐私模式同时锁定本机实体键鼠" : "Lock Local Physical Input in Privacy Mode"}
                checked={Boolean(hs.privacy_lock_physical_input)}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ privacy_lock_physical_input: val })}
              />
              <SwitchRow
                label={zh ? "允许远端执行重启 / 睡眠 / 锁屏电源指令" : "Allow Remote Power Actions"}
                checked={hs.allow_remote_power ?? false}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ allow_remote_power: val })}
              />
              <div className="pl-row-divider" style={{ paddingTop: "8px" }}>
                <MultiClientArbiterFields zh={zh} overview={hostOverview} form={hostForm} />
              </div>
            </div>
          </section>
        ) : (
          <HostStoppedNotice
            zh={zh}
            busy={localHostBusy}
            onEnable={onEnableLocalHost}
            description={zh ? "开启后可管理无人值守密码、连接审批、隐私黑屏与自动解锁策略。" : "Enable to manage Host security, unattended password, and privacy policies."}
          />
        ))}

      {showCard("network-advanced", "network") && localHostRunning && hostOverview && (
        <details className="pl-disclosure" open={isSearching ? true : undefined}>
          <summary>{zh ? "高级网络、服务端口、FEC / MTU 与日志级别" : "Advanced Ports, TLS, FEC / MTU & Logging"}</summary>
          <div className="pl-disclosure-body">
            <HostPortsForm
              zh={zh}
              overview={hostOverview}
              form={hostForm}
              includeLogLevel
              includeTls
              localHostBusy={localHostBusy}
              onRestartLocalHost={onRestartLocalHost}
            />
            <div className="pl-row-divider">
              <HostBitrateFecForm zh={zh} overview={hostOverview} form={hostForm} showPersistWhois />
            </div>
          </div>
        </details>
      )}

      {showCard("network-apps-hooks", "network") && localHostRunning && hostOverview && (
        <details className="pl-disclosure" open={isSearching ? true : undefined}>
          <summary>{zh ? "托管应用启动器与会话钩子脚本 (Apps & Prep/Undo)" : "Managed Apps & Session Hooks"}</summary>
          <div className="pl-disclosure-body">
            <HostHooksForm zh={zh} form={hostForm} />
            <div className="pl-row-divider">
              <HostAppsEditor zh={zh} form={hostForm} />
            </div>
          </div>
        </details>
      )}
    </>
  );
};
