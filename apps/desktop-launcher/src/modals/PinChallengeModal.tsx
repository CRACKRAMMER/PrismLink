import React from "react";
import { KeyRound, X } from "lucide-react";
import {
  Button,
  Input,
  Modal,
  PinSixBox,
  translateErrorToGuide,
  usePrismUi,
} from "@prismlink/ui";
import type { PinChallengeState } from "../hooks/useSessionLifecycle";

export interface PinChallengeModalProps {
  zh: boolean;
  pinChallenge: PinChallengeState | null;
  pinAuthMode: "pin" | "password";
  setPinAuthMode: (mode: "pin" | "password") => void;
  pinValue: string;
  setPinValue: (v: string) => void;
  passwordValue: string;
  setPasswordValue: (v: string) => void;
  pinBusy: boolean;
  onSubmitPin: (six: string) => void;
  onSubmitPassword: () => void;
  onCancel: () => void;
}

export const PinChallengeModal: React.FC<PinChallengeModalProps> = ({
  zh,
  pinChallenge,
  pinAuthMode,
  setPinAuthMode,
  pinValue,
  setPinValue,
  passwordValue,
  setPasswordValue,
  pinBusy,
  onSubmitPin,
  onSubmitPassword,
  onCancel,
}) => {
  const { locale, t } = usePrismUi();
  const pinTitle =
    pinAuthMode === "password"
      ? zh
        ? "输入无人值守访问密码"
        : "Enter Unattended Password"
      : t("pin.title");

  return (
    <Modal open={pinChallenge !== null} onClose={onCancel} label={pinTitle}>
      <div style={{ display: "grid", gap: "16px", padding: "22px 24px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
            <span className="pl-section-icon">
              <KeyRound size={15} aria-hidden="true" />
            </span>
            <h2 id="launcher-pin-title" style={{ margin: 0, fontSize: "16.5px", fontWeight: 600 }}>
              {pinTitle}
            </h2>
          </div>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            aria-label={t("common.close")}
            onClick={onCancel}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </Button>
        </div>

        <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-secondary)" }}>
          {pinChallenge
            ? `${pinChallenge.hostName} (${pinChallenge.fingerprint}) — ${
                pinAuthMode === "password"
                  ? zh
                    ? "使用主机配置的固定访问密码（Argon2id 验证）"
                    : "Authenticate with the host's configured unattended password"
                  : t("pin.subtitle")
              }`
            : t("pin.subtitle")}
        </p>

        {pinChallenge?.unattendedPasswordAccepted && (
          <div className="pl-segmented" style={{ inlineSize: "100%" }}>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={pinAuthMode === "pin"}
              style={{ flex: 1 }}
              onClick={() => setPinAuthMode("pin")}
            >
              {zh ? "6 位一次性配对码" : "6-Digit PIN"}
            </Button>
            <Button
              type="button"
              className="pl-segmented-btn"
              aria-pressed={pinAuthMode === "password"}
              style={{ flex: 1 }}
              onClick={() => setPinAuthMode("password")}
            >
              {zh ? "无人值守密码" : "Unattended Password"}
            </Button>
          </div>
        )}

        {pinAuthMode === "pin" ? (
          <PinSixBox
            value={pinValue}
            onChange={setPinValue}
            onComplete={onSubmitPin}
            disabled={pinBusy}
            error={Boolean(pinChallenge?.error)}
          />
        ) : (
          <Input
            type="password"
            visibilityToggle={false}
            nativeAppearance
            className="pl-input"
            value={passwordValue}
            disabled={pinBusy}
            placeholder={zh ? "输入无人值守密码…" : "Enter unattended password…"}
            onChange={(ev) => setPasswordValue(ev.target.value)}
            onKeyDown={(ev) => {
              if (ev.key === "Enter" && passwordValue.length > 0 && !pinBusy) {
                onSubmitPassword();
              }
            }}
          />
        )}

        {pinChallenge?.error && (
          <div style={{ fontSize: "12.5px", color: "var(--status-danger)" }}>
            {translateErrorToGuide(pinChallenge.error, locale).title}
          </div>
        )}

        <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
          <Button type="button" className="pl-btn" onClick={onCancel}>
            {t("pin.cancel")}
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={
              pinBusy ||
              (pinAuthMode === "pin" ? pinValue.length !== 6 : passwordValue.length === 0)
            }
            onClick={() => (pinAuthMode === "pin" ? onSubmitPin(pinValue) : onSubmitPassword())}
          >
            {pinBusy ? t("pin.verifying") : t("pin.submit")}
          </Button>
        </div>
      </div>
    </Modal>
  );
};
