import React from "react";
import { X } from "lucide-react";
import {
  Button,
  Modal,
  QrPairingPanel,
  usePrismUi,
  type AdminOverviewResponse,
  type PinStatusSnapshot,
} from "@prismlink/ui";
import { daemonSuppressClipboardText } from "../tauriBridge";

export interface HostQrModalProps {
  zh: boolean;
  open: boolean;
  onClose: () => void;
  hostOverview: AdminOverviewResponse | null;
  hostPin: PinStatusSnapshot | null;
  hostPinBusy: boolean;
  onGenerate: () => void;
}

export const HostQrModal: React.FC<HostQrModalProps> = ({
  zh,
  open,
  onClose,
  hostOverview,
  hostPin,
  hostPinBusy,
  onGenerate,
}) => {
  const { t } = usePrismUi();
  const qrTitle = zh ? "扫码或输入配对码连接本机" : "Scan QR or Enter PIN to Connect";

  return (
    <Modal
      open={open}
      onClose={onClose}
      label={qrTitle}
      dismissOutside={false}
      style={{ inlineSize: "min(460px, calc(100vw - 2rem))" }}
    >
      <div style={{ padding: "20px", display: "grid", gap: "14px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <div>
            <h2 style={{ margin: 0, fontSize: "16px", fontWeight: 700 }}>{qrTitle}</h2>
            <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px" }}>
              {hostOverview?.host_name ?? "PrismLink"}
              {hostOverview?.short_fingerprint ? ` · ID ${hostOverview.short_fingerprint}` : ""}
            </div>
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

        <QrPairingPanel
          status={hostPin}
          busy={hostPinBusy}
          onGenerate={onGenerate}
          onBeforeCopy={daemonSuppressClipboardText}
        />
      </div>
    </Modal>
  );
};
