import React from "react";
import { Globe, Lock, Monitor, Moon, Plug, ShieldAlert, ShieldCheck, Sun, SunMoon } from "lucide-react";
import {
  Button,
  Card,
  Input,
  PinSixBox,
  PresetSelector,
  PrismLinkLogo,
  type ScenePresetId,
  type ThemeMode,
} from "@prismlink/ui";
import type { HostStatusInfo } from "../../webrtc";
import { onGroupKeyDown } from "../../webControls";
import type { WebAuthMode } from "../types";

export interface LandingAuthCardProps {
  hostInfo: HostStatusInfo | null;
  insecure: boolean;
  zh: boolean;
  themeMode: ThemeMode;
  onCycleTheme: () => void;
  onToggleLocale: () => void;
  t: (key: string) => string;
  authMode: WebAuthMode;
  onSelectPinAuth: (autoFocus: boolean) => void;
  onSelectPasswordAuth: () => void;
  pin: string;
  pinAutoFocus: boolean;
  pinHasError: boolean;
  onChangePin: (nextPin: string) => void;
  unattendedPassword: string;
  onChangePassword: (next: string) => void;
  preset: ScenePresetId;
  onChangePreset: (next: ScenePresetId) => void;
  connecting: boolean;
  onConnect: (overridePin?: string) => void;
  onCancelConnect: () => void;
}

export const LandingAuthCard: React.FC<LandingAuthCardProps> = ({
  hostInfo,
  insecure,
  zh,
  themeMode,
  onCycleTheme,
  onToggleLocale,
  t,
  authMode,
  onSelectPinAuth,
  onSelectPasswordAuth,
  pin,
  pinAutoFocus,
  pinHasError,
  onChangePin,
  unattendedPassword,
  onChangePassword,
  preset,
  onChangePreset,
  connecting,
  onConnect,
  onCancelConnect,
}) => (
  <section
    aria-label={zh ? "Web 远控准备就绪" : "PrismLink Web landing"}
    className="pl-view-enter pl-web-landing"
    style={{
      position: "fixed",
      inset: 0,
      display: "grid",
      placeItems: "center",
      background: "var(--hero-glow), var(--bg-canvas)",
      overflowY: "auto",
      zIndex: 19,
    }}
  >
    <Card
      className="pl-section"
      style={{
        maxInlineSize: "540px",
        inlineSize: "100%",
        gap: "20px",
        boxShadow: "var(--shadow-card), var(--surface-highlight)",
        borderColor: "var(--border-strong)",
      }}
    >
      {/* Header row: Brand + Theme & Locale */}
      <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
        <div style={{ display: "inline-flex", alignItems: "center", gap: "12px" }}>
          <PrismLinkLogo size={38} />
          <div>
            <div style={{ display: "inline-flex", alignItems: "center", flexWrap: "wrap", gap: "8px" }}>
              <h1 style={{ margin: 0, fontSize: "18px", fontWeight: 700, letterSpacing: "-0.02em" }}>
                PrismLink Web
              </h1>
              <span
                style={{
                  padding: "2px 7px",
                  borderRadius: "999px",
                  background: "var(--accent-soft)",
                  color: "var(--accent-text)",
                  fontWeight: 600,
                  fontSize: "10.5px",
                  letterSpacing: "0.06em",
                }}
              >
                WEBRTC
              </span>
            </div>
            <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-secondary)", marginBlockStart: "2px" }}>
              {hostInfo
                ? `${hostInfo.host_name} · ${hostInfo.platform_os}`
                : zh
                  ? "内置零中继 WebRTC 远控网关"
                  : "Built-in Zero-Relay WebRTC Gateway"}
            </div>
          </div>
        </div>
        <div style={{ display: "inline-flex", alignItems: "center", gap: "6px" }}>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={onCycleTheme}
            aria-label={t("theme.label")}
            style={{ padding: "5px 9px", fontSize: "12px" }}
          >
            {themeMode === "system" ? (
              <SunMoon size={14} aria-hidden="true" />
            ) : themeMode === "dark" ? (
              <Moon size={14} aria-hidden="true" />
            ) : (
              <Sun size={14} aria-hidden="true" />
            )}
            <span>
              {themeMode === "system"
                ? t("theme.system")
                : themeMode === "dark"
                  ? t("theme.dark")
                  : t("theme.light")}
            </span>
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={onToggleLocale}
            aria-label={t("lang.label")}
            style={{ padding: "5px 9px", fontSize: "12px" }}
          >
            <Globe size={14} aria-hidden="true" />
            <span>{zh ? "EN" : "中文"}</span>
          </Button>
        </div>
      </div>

      {/* Host Capabilities & Transport Security Strip */}
      <div style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}>
        {hostInfo?.codecs?.map((codec) => (
          <span
            key={codec}
            className="font-mono"
            style={{
              display: "inline-flex",
              alignItems: "center",
              padding: "2px 8px",
              borderRadius: "6px",
              background: "var(--bg-elevated)",
              border: "1px solid var(--border-subtle)",
              fontSize: "11px",
              fontWeight: 600,
              color: "var(--text-secondary)",
            }}
          >
            {codec.toUpperCase()}
          </span>
        ))}
        {hostInfo?.displays && hostInfo.displays.length > 0 && (
          <span
            className="font-mono"
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "4px",
              padding: "2px 8px",
              borderRadius: "6px",
              background: "var(--bg-elevated)",
              border: "1px solid var(--border-subtle)",
              fontSize: "11px",
              color: "var(--text-secondary)",
            }}
          >
            <Monitor size={11} aria-hidden="true" />
            <span>
              {hostInfo.displays.length} {zh ? "显示器" : hostInfo.displays.length > 1 ? "Displays" : "Display"}
            </span>
          </span>
        )}
        <span
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: "4px",
            padding: "2px 8px",
            borderRadius: "6px",
            background: insecure ? "var(--status-derp-soft)" : "var(--status-lan-soft)",
            color: insecure ? "var(--status-derp)" : "var(--status-lan)",
            fontSize: "11px",
            fontWeight: 600,
          }}
        >
          {insecure ? <ShieldAlert size={11} aria-hidden="true" /> : <ShieldCheck size={11} aria-hidden="true" />}
          <span>{insecure ? (zh ? "非 HTTPS（麦克风/剪贴板受限）" : "HTTP (Mic/Clipboard limited)") : "HTTPS / DTLS-SRTP"}</span>
        </span>
      </div>

      {/* Inline Authentication Panel */}
      <div
        className="pl-web-auth"
        style={{
          display: "grid",
          gap: "12px",
          borderRadius: "var(--radius-lg)",
          background: "var(--bg-elevated)",
          border: "1px solid var(--border-subtle)",
        }}
      >
        {hostInfo?.unattended_password_accepted && (
          <div
            className="pl-segmented"
            role="tablist"
            onKeyDown={onGroupKeyDown}
            aria-label={zh ? "认证方式" : "Authentication mode"}
            style={{ display: "grid", gridTemplateColumns: "1fr 1fr" }}
          >
            <Button
              type="button"
              role="tab"
              className="pl-segmented-btn"
              id="web-auth-pin"
              aria-controls="web-auth-fields"
              aria-selected={authMode === "pin"}
              tabIndex={authMode === "pin" ? 0 : -1}
              onClick={(event) => {
                // Keep focus in the tab list during keyboard navigation.
                onSelectPinAuth(event.detail > 0);
              }}
            >
              {zh ? "6 位一次性配对码" : "6-Digit PIN"}
            </Button>
            <Button
              type="button"
              role="tab"
              className="pl-segmented-btn"
              id="web-auth-password"
              aria-controls="web-auth-fields"
              aria-selected={authMode === "password"}
              tabIndex={authMode === "password" ? 0 : -1}
              onClick={onSelectPasswordAuth}
            >
              {zh ? "无人值守密码" : "Unattended Password"}
            </Button>
          </div>
        )}

        <div
          id="web-auth-fields"
          role={hostInfo?.unattended_password_accepted ? "tabpanel" : undefined}
          aria-labelledby={hostInfo?.unattended_password_accepted ? `web-auth-${authMode}` : undefined}
          style={{ display: "grid", gap: "12px" }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "6px", fontSize: "12.5px", color: "var(--text-secondary)" }}>
            <Lock size={13} aria-hidden="true" style={{ color: "var(--accent-primary)", flexShrink: 0 }} />
            <span>
              {authMode === "password"
                ? zh
                  ? "输入被控端配置的固定无人值守访问密码"
                  : "Enter the host's unattended access password"
                : t("pin.subtitle")}
            </span>
          </div>

          {authMode === "pin" ? (
            <div style={{ display: "flex", justifyContent: "center", paddingBlock: "4px" }}>
              <PinSixBox
                autoFocus={pinAutoFocus}
                value={pin}
                onChange={onChangePin}
                onComplete={(six) => onConnect(six)}
                disabled={connecting}
                error={pinHasError}
              />
            </div>
          ) : (
            <Input
              type="password"
              visibilityToggle={false}
              nativeAppearance
              className="pl-input"
              value={unattendedPassword}
              disabled={connecting}
              placeholder={zh ? "输入无人值守访问密码…" : "Enter unattended password…"}
              onChange={(ev) => onChangePassword(ev.target.value)}
              onKeyDown={(ev) => {
                if (ev.key === "Enter" && unattendedPassword.length > 0 && !connecting) {
                  onConnect();
                }
              }}
            />
          )}
        </div>

        {connecting && hostInfo?.require_session_approval && (
          <div
            role="status"
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              gap: "10px",
              padding: "8px 10px",
              borderRadius: "8px",
              border: "1px solid var(--status-derp)",
              background: "var(--status-derp-soft)",
              fontSize: "12px",
              color: "var(--text-primary)",
            }}
          >
            <span>
              {zh
                ? "正在等待被控端操作者点击「允许」或「仅观看」（最多 30 秒）…"
                : "Waiting for host operator approval (up to 30s)…"}
            </span>
            <Button
              type="button"
              className="pl-btn"
              style={{ padding: "3px 9px", minBlockSize: "26px", fontSize: "11.5px", flexShrink: 0 }}
              onClick={onCancelConnect}
            >
              {t("pin.cancel")}
            </Button>
          </div>
        )}
      </div>

      {/* Stream Profile & Primary Connect CTA */}
      <div style={{ display: "grid", gap: "12px" }}>
        <div className="pl-web-presets" style={{ display: "flex", justifyContent: "center" }}>
          <PresetSelector value={preset} onChange={onChangePreset} compact />
        </div>
        <Button
          type="button"
          className="pl-btn pl-btn-primary"
          disabled={
            connecting ||
            (authMode === "pin" ? pin.length !== 6 : unattendedPassword.length === 0)
          }
          onClick={() => onConnect()}
          style={{ inlineSize: "100%", padding: "10px 18px", fontSize: "13.5px", fontWeight: 600 }}
        >
          <Plug size={15} aria-hidden="true" />
          <span>{connecting ? t("pin.verifying") : t("hosts.connect")}</span>
        </Button>
      </div>
    </Card>
  </section>
);
