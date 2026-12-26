import React from "react";
import { KeyRound, Settings, Trash2 } from "lucide-react";
import { Button, Switch } from "../../controls";
import { usePrismUi } from "../../i18n";
import type {
  AuthorizedClient,
  AuthorizedClientPolicyPatch,
  UnifiedSettingsCategory,
} from "../../types";

export interface TrustedDevicesCardProps {
  zh: boolean;
  devices: AuthorizedClient[];
  busy: boolean;
  opsOnly: boolean;
  confirmRevokeId: string | null;
  canUpdatePolicy: boolean;
  onRevoke: (clientId: string) => void;
  onUpdateDevicePolicy: (clientId: string, patch: AuthorizedClientPolicyPatch, msg: string) => void;
  onOpenSettings?: (category?: UnifiedSettingsCategory) => void;
  onOpenCollaboration?: (deviceId?: string) => void;
}

export const TrustedDevicesCard: React.FC<TrustedDevicesCardProps> = ({
  zh,
  devices,
  busy,
  opsOnly,
  confirmRevokeId,
  canUpdatePolicy,
  onRevoke,
  onUpdateDevicePolicy,
  onOpenSettings,
  onOpenCollaboration,
}) => {
  const { t } = usePrismUi();
  return (
    <section className="pl-section">
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", flexWrap: "wrap" }}>
        <div>
          <h3 className="pl-section-title">
            {t("admin.devices.heading")} ({devices.length})
          </h3>
          <p style={{ margin: "3px 0 0", fontSize: "11.5px", color: "var(--text-muted)" }}>
            {zh
              ? "自动解锁需双方开启。原生设备默认逐次审批，可在桌面端「跨端协同 → 设备与权限」中单独调整。"
              : "Auto-Unlock requires mutual consent. Native devices require approval by default. Manage access under Collaboration → Devices & permissions in the desktop app."}
          </p>
        </div>
        {opsOnly && onOpenSettings && (
          <Button
            type="button"
            className="pl-btn"
            style={{ fontSize: "12px" }}
            onClick={() => onOpenSettings("network")}
          >
            <Settings size={13} aria-hidden="true" />
            <span>{zh ? "安全与被控设置" : "Host Settings"}</span>
          </Button>
        )}
      </div>

      {devices.length === 0 ? (
        <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>{t("admin.devices.empty")}</div>
      ) : (
        <div style={{ display: "grid", gap: "10px" }}>
          {devices.map((d) => {
            const confirming = confirmRevokeId === d.client_id;
            const allowUnlock = Boolean(d.allow_auto_unlock);
            return (
              <div key={d.client_id} className="pl-device-card">
                <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "12px" }}>
                  <div style={{ minInlineSize: 0, flex: 1 }}>
                    <div style={{ display: "flex", alignItems: "center", gap: "6px", flexWrap: "wrap" }}>
                      <span style={{ fontWeight: 600, fontSize: "13.5px" }}>{d.client_name || d.client_id}</span>
                      <span className="pl-role-badge">{d.trust_source}</span>
                      {allowUnlock && (
                        <span className="pl-role-badge" data-role="host" style={{ gap: "4px" }}>
                          <KeyRound size={10} aria-hidden="true" />
                          <span>{zh ? "可自动解锁" : "Auto-Unlock"}</span>
                        </span>
                      )}
                    </div>
                    <div className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)", marginTop: "2px" }}>
                      {d.client_id.slice(0, 22)}…
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: "6px", flexShrink: 0 }}>
                    {onOpenCollaboration && (
                      <Button
                        type="button"
                        className="pl-btn"
                        disabled={busy}
                        onClick={() => onOpenCollaboration(d.client_id)}
                        style={{ fontSize: "12px" }}
                      >
                        <span>{zh ? "协同权限" : "Sync ACL"}</span>
                      </Button>
                    )}
                    <Button
                      type="button"
                      className={confirming ? "pl-btn pl-btn-danger" : "pl-btn"}
                      disabled={busy}
                      onClick={() => onRevoke(d.client_id)}
                      style={{ fontSize: "12px", flexShrink: 0 }}
                    >
                      <Trash2 size={13} aria-hidden="true" />
                      <span>{confirming ? t("admin.devices.confirm_revoke") : t("admin.devices.revoke")}</span>
                    </Button>
                  </div>
                </div>

                {canUpdatePolicy && (
                  <div
                    style={{
                      display: "grid",
                      gap: "8px",
                      paddingBlockStart: "8px",
                      borderBlockStart: "1px solid var(--border-subtle)",
                    }}
                  >
                    <label
                      style={{
                        display: "flex",
                        alignItems: "center",
                        justifyContent: "space-between",
                        gap: "12px",
                        cursor: "pointer",
                      }}
                    >
                      <div>
                        <div style={{ fontSize: "12.5px", fontWeight: 540 }}>
                          {zh ? "允许此设备连入时自动解锁（SDDM / 锁屏）" : "Allow Auto-Unlock (SDDM / Lock Screen)"}
                        </div>
                        <div style={{ fontSize: "11px", color: "var(--text-muted)" }}>
                          {zh
                            ? "默认关闭；仅此设备在主控端也开启自动解锁时触发"
                            : "Off by default; triggers only when this client also requests auto-unlock"}
                        </div>
                      </div>
                      <Switch
                        className="pl-switch"
                        checked={allowUnlock}
                        disabled={busy}
                        onChange={(ev) =>
                          onUpdateDevicePolicy(
                            d.client_id,
                            { allow_auto_unlock: ev.target.checked },
                            ev.target.checked
                              ? zh
                                ? `已允许 ${d.client_name} 连入自动解锁`
                                : `Enabled Auto-Unlock for ${d.client_name}`
                              : zh
                                ? `已关闭 ${d.client_name} 自动解锁`
                                : `Disabled Auto-Unlock for ${d.client_name}`,
                          )
                        }
                      />
                    </label>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      )}
    </section>
  );
};
