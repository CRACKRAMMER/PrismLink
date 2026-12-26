import React, { useEffect, useState } from "react";
import { Network, RotateCcw, SlidersHorizontal, Trash2, X } from "lucide-react";
import { Button, Modal } from "../controls";
import { usePrismUi } from "../i18n";
import type { ClientProfile, HostOverrideSettings, UnifiedHostCardDto } from "../types";
import { ConnectionTab } from "./overrideDrawer/ConnectionTab";
import { OverridesTab } from "./overrideDrawer/OverridesTab";

export interface HostConnectionUpdate {
  hostId: string;
  displayName: string;
  customAlias?: string;
  tags?: string[];
  favorite?: boolean;
  notes?: string;
  address: string;
  tcpPort: number;
  udpPort: number;
  wolMac: string;
  /** `""` clears pinned IP back to automatic Happy Eyeballs; non-empty pins a specific IP. */
  preferredIp?: string;
}

export interface HostOverrideDrawerProps {
  host: UnifiedHostCardDto | null;
  value: HostOverrideSettings;
  profiles?: ClientProfile[];
  onChange: (next: HostOverrideSettings) => void;
  onClear: () => void;
  onSaveConnection?: (patch: HostConnectionUpdate) => Promise<void>;
  onRemoveHost?: (hostId: string) => Promise<void>;
  onClose: () => void;
}

function splitHostPort(primaryTcpAddr?: string | null): { address: string; tcpPort: number } {
  if (!primaryTcpAddr) return { address: "", tcpPort: 48989 };
  const s = primaryTcpAddr.trim();
  if (s.startsWith("[")) {
    const close = s.indexOf("]");
    if (close > 0) {
      const address = s.slice(1, close);
      const parsed = Number(s.slice(close + 2));
      return { address, tcpPort: Number.isFinite(parsed) && parsed > 0 ? parsed : 48989 };
    }
  }
  const lastColon = s.lastIndexOf(":");
  if (lastColon > 0 && s.indexOf(":") === lastColon) {
    const address = s.slice(0, lastColon);
    const parsed = Number(s.slice(lastColon + 1));
    return { address, tcpPort: Number.isFinite(parsed) && parsed > 0 ? parsed : 48989 };
  }
  return { address: s, tcpPort: 48989 };
}

type DrawerTab = "overrides" | "connection";

export const HostOverrideDrawer: React.FC<HostOverrideDrawerProps> = ({
  host,
  value,
  profiles = [],
  onChange,
  onClear,
  onSaveConnection,
  onRemoveHost,
  onClose,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";

  const [drawerTab, setDrawerTab] = useState<DrawerTab>("overrides");
  const [connName, setConnName] = useState("");
  const [connAlias, setConnAlias] = useState("");
  const [connTags, setConnTags] = useState("");
  const [connFavorite, setConnFavorite] = useState(false);
  const [connNotes, setConnNotes] = useState("");
  const [connAddress, setConnAddress] = useState("");
  const [connTcpPort, setConnTcpPort] = useState("48989");
  const [connUdpPort, setConnUdpPort] = useState("48990");
  const [connWolMac, setConnWolMac] = useState("");
  const [connPreferredIp, setConnPreferredIp] = useState("");
  const [connBusy, setConnBusy] = useState(false);
  const [connFeedback, setConnFeedback] = useState<{ kind: "ok" | "err"; text: string } | null>(null);
  const [confirmRemove, setConfirmRemove] = useState(false);

  useEffect(() => {
    if (!host) return;
    const { address, tcpPort } = splitHostPort(host.primaryTcpAddr);
    setConnName(host.displayName);
    setConnAlias(host.customAlias ?? "");
    setConnTags((host.tags ?? []).join(", "));
    setConnFavorite(Boolean(host.favorite));
    setConnNotes(host.notes ?? "");
    setConnAddress(address);
    setConnTcpPort(String(tcpPort));
    setConnUdpPort(String(host.udpPort || 48990));
    setConnWolMac(host.wolMac ?? "");
    setConnPreferredIp(host.preferredIp ?? "");
    setConnFeedback(null);
    setConfirmRemove(false);
    setDrawerTab("overrides");
  }, [
    host?.hostId,
    host?.primaryTcpAddr,
    host?.udpPort,
    host?.displayName,
    host?.customAlias,
    host?.favorite,
    host?.notes,
    host?.wolMac,
    host?.preferredIp,
  ]);

  return (
    <Modal
      open={Boolean(host)}
      onClose={onClose}
      label={host?.customAlias?.trim() || host?.displayName || "PrismLink"}
      drawer
    >
      {host && (
        <>
          <header
            style={{
              display: "grid",
              gap: "12px",
              padding: "18px 22px 14px",
              borderBlockEnd: "1px solid var(--border-subtle)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "12px" }}>
              <div style={{ display: "flex", alignItems: "center", gap: "10px", minInlineSize: 0 }}>
                <span className="pl-section-icon">
                  <SlidersHorizontal size={15} aria-hidden="true" />
                </span>
                <div style={{ minInlineSize: 0 }}>
                  <h2
                    id="host-override-title"
                    style={{
                      margin: 0,
                      fontSize: "15.5px",
                      fontWeight: 600,
                      overflow: "hidden",
                      textOverflow: "ellipsis",
                      whiteSpace: "nowrap",
                    }}
                  >
                    {host.customAlias?.trim() || host.displayName}
                  </h2>
                  <div className="font-mono" style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                    {host.shortFingerprint} · {host.primaryTcpAddr ?? "LAN"}
                  </div>
                </div>
              </div>
              <Button
                type="button"
                className="pl-btn pl-btn-ghost"
                aria-label={zh ? "关闭" : "Close"}
                onClick={onClose}
                style={{ padding: "4px", minInlineSize: "28px", minBlockSize: "28px" }}
              >
                <X size={16} aria-hidden="true" />
              </Button>
            </div>

            {onSaveConnection && (
              <div className="pl-segmented" role="tablist" aria-label={zh ? "主机配置分页" : "Host configuration tabs"} style={{ inlineSize: "100%" }}>
                <Button
                  type="button"
                  role="tab"
                  className="pl-segmented-btn"
                  aria-selected={drawerTab === "overrides"}
                  onClick={() => setDrawerTab("overrides")}
                  style={{ flex: 1 }}
                >
                  <SlidersHorizontal size={13} aria-hidden="true" />
                  <span>{zh ? "串流参数覆写" : "Stream Overrides"}</span>
                </Button>
                <Button
                  type="button"
                  role="tab"
                  className="pl-segmented-btn"
                  aria-selected={drawerTab === "connection"}
                  onClick={() => setDrawerTab("connection")}
                  style={{ flex: 1 }}
                >
                  <Network size={13} aria-hidden="true" />
                  <span>{zh ? "连接与备注" : "Connection & Info"}</span>
                </Button>
              </div>
            )}
          </header>

          <div
            style={{
              flex: 1,
              overflowY: "auto",
              padding: "18px 22px",
              display: "grid",
              gap: "16px",
              alignContent: "start",
            }}
          >
            {drawerTab === "connection" && onSaveConnection && (
              <ConnectionTab
                zh={zh}
                host={host}
                connName={connName}
                setConnName={setConnName}
                connAlias={connAlias}
                setConnAlias={setConnAlias}
                connTags={connTags}
                setConnTags={setConnTags}
                connFavorite={connFavorite}
                setConnFavorite={setConnFavorite}
                connNotes={connNotes}
                setConnNotes={setConnNotes}
                connAddress={connAddress}
                setConnAddress={setConnAddress}
                connTcpPort={connTcpPort}
                setConnTcpPort={setConnTcpPort}
                connUdpPort={connUdpPort}
                setConnUdpPort={setConnUdpPort}
                connWolMac={connWolMac}
                setConnWolMac={setConnWolMac}
                connPreferredIp={connPreferredIp}
                setConnPreferredIp={setConnPreferredIp}
                connBusy={connBusy}
                setConnBusy={setConnBusy}
                connFeedback={connFeedback}
                setConnFeedback={setConnFeedback}
                onSaveConnection={onSaveConnection}
              />
            )}

            {(drawerTab === "overrides" || !onSaveConnection) && (
              <OverridesTab zh={zh} host={host} value={value} profiles={profiles} onChange={onChange} />
            )}
          </div>

          <footer
            style={{
              display: "flex",
              alignItems: "center",
              justifyContent: "space-between",
              flexWrap: "wrap",
              gap: "8px",
              padding: "14px 22px",
              borderBlockStart: "1px solid var(--border-subtle)",
              background: "var(--bg-sidebar)",
            }}
          >
            <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
              <Button type="button" className="pl-btn" onClick={onClear}>
                <RotateCcw size={13} aria-hidden="true" />
                <span>{zh ? "清除覆写" : "Reset Overrides"}</span>
              </Button>
              {onRemoveHost && host.paired && (
                <Button
                  type="button"
                  className={confirmRemove ? "pl-btn pl-btn-danger" : "pl-btn"}
                  style={{ color: "var(--status-danger)" }}
                  onClick={async () => {
                    if (!confirmRemove) {
                      setConfirmRemove(true);
                      return;
                    }
                    setConnBusy(true);
                    try {
                      await onRemoveHost(host.hostId);
                      onClose();
                    } catch (err) {
                      setConnFeedback({
                        kind: "err",
                        text: err instanceof Error ? err.message : String(err),
                      });
                    } finally {
                      setConnBusy(false);
                      setConfirmRemove(false);
                    }
                  }}
                >
                  <Trash2 size={13} aria-hidden="true" />
                  <span>
                    {confirmRemove
                      ? zh
                        ? "再次点击确认移除"
                        : "Click Again to Remove"
                      : zh
                        ? "忘记主机"
                        : "Forget Host"}
                  </span>
                </Button>
              )}
            </div>
            <Button type="button" className="pl-btn pl-btn-primary" onClick={onClose}>
              {zh ? "完成" : "Done"}
            </Button>
          </footer>
        </>
      )}
    </Modal>
  );
};
