import React from "react";
import { Button, Input } from "../../../controls";
import type { AdminOverviewResponse, AdminSettingsPatch } from "../../../types";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface HostRelayFormProps {
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
  compact?: boolean;
}

export const HostRelayForm: React.FC<HostRelayFormProps> = ({
  zh,
  overview,
  form,
  compact = false,
}) => {
  const saveRelay = () => {
    const patch: AdminSettingsPatch = {
      relay_server: form.hostRelayDraft.trim() || null,
    };
    if (form.hostRelayKeyDraft.trim()) {
      patch.relay_key = form.hostRelayKeyDraft.trim();
    }
    void form.patchHost(
      patch,
      zh ? "已保存自建中继配置" : "Saved self-hosted relay settings",
    );
  };

  if (compact) {
    return (
      <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "flex-end" }}>
        <label style={{ display: "grid", gap: "5px", flex: "1 1 200px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "本机被控注册中继地址" : "Host Registered Relay"}
          </span>
          <Input
            type="text"
            className="pl-input font-mono"
            placeholder="relay.example.com:48995"
            value={form.hostRelayDraft}
            onChange={(ev) => form.setHostRelayDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "5px", flex: "1 1 160px" }}>
          <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
            {zh ? "被控中继密钥（留空保持不变）" : "Host Relay Key"}
          </span>
          <Input
            type="password"
            visibilityToggle={false}
            nativeAppearance
            className="pl-input font-mono"
            placeholder={overview.relay_key_configured ? "••••••••" : ""}
            value={form.hostRelayKeyDraft}
            onChange={(ev) => form.setHostRelayKeyDraft(ev.target.value)}
          />
        </label>
        <Button type="button" className="pl-btn" disabled={form.busy} onClick={saveRelay}>
          {zh ? "保存被控中继" : "Save Host Relay"}
        </Button>
      </div>
    );
  }

  return (
    <>
      <div
        className="pl-grid-2"
        style={{ paddingBlockStart: "10px", borderBlockStart: "1px solid var(--border-subtle)" }}
      >
        <label style={{ display: "grid", gap: "6px" }}>
          <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
            {zh ? "自建中继 / 打洞服务器 (prismlink-relay)" : "Self-Hosted Relay / Rendezvous Server"}
          </span>
          <Input
            type="text"
            className="pl-input font-mono"
            placeholder="relay.example.com:48995"
            value={form.hostRelayDraft}
            onChange={(ev) => form.setHostRelayDraft(ev.target.value)}
          />
        </label>
        <label style={{ display: "grid", gap: "6px" }}>
          <span style={{ fontSize: "12.5px", fontWeight: 540 }}>
            {zh ? "中继鉴权密钥 (可选)" : "Relay Auth Key (Optional)"}{" "}
            {overview.relay_key_configured ? (zh ? "· 已配置" : "· Configured") : ""}
          </span>
          <Input
            type="password"
            visibilityToggle={false}
            nativeAppearance
            className="pl-input font-mono"
            placeholder={
              overview.relay_key_configured
                ? zh
                  ? "••••••••（留空则保持原密钥）"
                  : "•••••••• (leave blank to keep)"
                : zh
                  ? "HMAC 共享密钥"
                  : "HMAC shared key"
            }
            value={form.hostRelayKeyDraft}
            onChange={(ev) => form.setHostRelayKeyDraft(ev.target.value)}
          />
        </label>
      </div>
      <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
        {overview.relay_key_configured && (
          <Button
            type="button"
            className="pl-btn"
            disabled={form.busy}
            onClick={() =>
              void form.patchHost(
                { relay_key: "" },
                zh ? "已清除中继鉴权密钥" : "Cleared relay auth key",
              )
            }
          >
            {zh ? "清除密钥" : "Clear Key"}
          </Button>
        )}
        <Button type="button" className="pl-btn" disabled={form.busy} onClick={saveRelay}>
          {zh ? "保存中继配置" : "Save Relay Config"}
        </Button>
      </div>
    </>
  );
};
