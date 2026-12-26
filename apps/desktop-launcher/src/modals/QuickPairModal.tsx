import React from "react";
import { Plus, X } from "lucide-react";
import {
  Button,
  Input,
  Modal,
  PinSixBox,
  formatHostPort,
  parsePairUri,
  usePrismUi,
  type ParsedPairUri,
} from "@prismlink/ui";

export interface QuickPairModalProps {
  zh: boolean;
  open: boolean;
  onClose: () => void;
  quickInput: string;
  setQuickInput: (v: string) => void;
  quickUdpPort: string;
  setQuickUdpPort: (v: string) => void;
  quickPin: string;
  setQuickPin: (v: string) => void;
  quickPassword: string;
  setQuickPassword: (v: string) => void;
  quickParsed: ParsedPairUri | null;
  setQuickParsed: (v: ParsedPairUri | null) => void;
  dispatchCollabPairUri: (parsed: ParsedPairUri) => boolean;
  onSubmit: () => void;
}

export const QuickPairModal: React.FC<QuickPairModalProps> = ({
  zh,
  open,
  onClose,
  quickInput,
  setQuickInput,
  quickUdpPort,
  setQuickUdpPort,
  quickPin,
  setQuickPin,
  quickPassword,
  setQuickPassword,
  quickParsed,
  setQuickParsed,
  dispatchCollabPairUri,
  onSubmit,
}) => {
  const { t } = usePrismUi();
  return (
    <Modal open={open} onClose={onClose} label={t("hosts.add_pair")}>
      <form
        style={{ display: "grid", gap: "16px", padding: "22px 24px" }}
        onSubmit={(ev) => {
          ev.preventDefault();
          if (!quickInput.trim() || (quickPin.length > 0 && quickPin.length !== 6)) return;
          onSubmit();
        }}
      >
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
            <span className="pl-section-icon">
              <Plus size={15} aria-hidden="true" />
            </span>
            <h2 id="quick-pair-title" style={{ margin: 0, fontSize: "16.5px", fontWeight: 600 }}>
              {t("hosts.add_pair")}
            </h2>
          </div>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            aria-label={t("common.close")}
            onClick={onClose}
            style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
          >
            <X size={15} aria-hidden="true" />
          </Button>
        </div>

        <div style={{ display: "grid", gridTemplateColumns: "1fr 104px", gap: "10px" }}>
          <label style={{ display: "grid", gap: "5px" }}>
            <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
              {t("pin.paste_uri")}
            </span>
            <Input
              type="text"
              className="pl-input font-mono"
              value={quickInput}
              onChange={(ev) => {
                const v = ev.target.value;
                const parsed = parsePairUri(v);
                if (parsed && dispatchCollabPairUri(parsed)) return;
                setQuickInput(v);
                setQuickParsed(parsed);
                setQuickPin(parsed?.pin ?? "");
                setQuickPassword("");
                if (parsed?.udpPort) setQuickUdpPort(String(parsed.udpPort));
              }}
              placeholder={
                zh
                  ? "prismlink://pair?v=1&hid=... 或 192.168.1.100:48989"
                  : "prismlink://pair?v=1&hid=... or 192.168.1.100:48989"
              }
            />
          </label>

          <label style={{ display: "grid", gap: "5px" }}>
            <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
              {zh ? "UDP 端口" : "UDP Port"}
            </span>
            <Input
              type="number"
              className="pl-input font-mono"
              min={1}
              max={65535}
              value={quickUdpPort}
              onChange={(ev) => setQuickUdpPort(ev.target.value)}
              placeholder="48990"
            />
          </label>
        </div>

        {quickParsed && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: "var(--radius-md)",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-elevated)",
              fontSize: "12px",
              color: "var(--text-secondary)",
            }}
          >
            <strong>{quickParsed.hostName ?? "PrismLink Host"}</strong> ·{" "}
            <span className="font-mono">{quickParsed.addrs.join(", ") || "LAN"}</span>
          </div>
        )}

        <details key={quickParsed ? "uri" : "manual"} open={!!quickParsed?.pin}>
          <summary style={{ cursor: "pointer", fontSize: "13px" }}>
            {zh ? "填写配对码或访问密码（可选）" : "Enter a PIN or password (optional)"}
          </summary>
          <div style={{ display: "grid", gap: "12px", marginTop: "10px" }}>
            <div style={{ display: "grid", gap: "7px" }}>
              <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                {zh ? "远控配对码" : "Remote access PIN"}
              </span>
              <PinSixBox
                value={quickPin}
                onChange={(value) => {
                  setQuickPin(value);
                  if (value) setQuickPassword("");
                }}
                onPairUriPasted={(parsed) => {
                  if (dispatchCollabPairUri(parsed)) return;
                  setQuickParsed(parsed);
                  setQuickPin(parsed.pin ?? "");
                  setQuickPassword("");
                  setQuickUdpPort(String(parsed.udpPort));
                  if (!parsed.addrs.length) setQuickInput("");
                  else setQuickInput(formatHostPort(parsed.addrs[0], parsed.tcpPort));
                }}
                autoFocus={false}
              />
            </div>

            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12px", fontWeight: 500, color: "var(--text-secondary)" }}>
                {zh ? "无人值守密码（可选，与 6 位 PIN 二选一）" : "Unattended Password (optional alternative to PIN)"}
              </span>
              <Input
                type="password"
                visibilityToggle={false}
                nativeAppearance
                className="pl-input"
                value={quickPassword}
                onChange={(ev) => {
                  setQuickPassword(ev.target.value);
                  if (ev.target.value) setQuickPin("");
                }}
                placeholder={zh ? "若主机配置了固定密码可直接输入…" : "Optional host unattended password…"}
              />
            </label>
          </div>
        </details>

        <small style={{ color: "var(--text-secondary)" }}>
          {zh
            ? "已配对的设备可直接连接。首次连接或解除配对后，按对方提示完成验证。"
            : "Connect directly to paired devices. Complete verification if prompted for a new or revoked pairing."}
        </small>

        <div style={{ display: "flex", justifyContent: "flex-end", gap: "8px" }}>
          <Button type="button" className="pl-btn" onClick={onClose}>
            {t("pin.cancel")}
          </Button>
          <Button
            type="submit"
            className="pl-btn pl-btn-primary"
            disabled={!quickInput.trim() || (quickPin.length > 0 && quickPin.length !== 6)}
          >
            {t("hosts.connect")}
          </Button>
        </div>
      </form>
    </Modal>
  );
};
