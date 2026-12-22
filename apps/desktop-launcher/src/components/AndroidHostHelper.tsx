import { useEffect, useRef, useState } from "react";
import { Smartphone, Wifi } from "lucide-react";
import { Button, Input, useToast } from "@prismlink/ui";
import { adbDetectUsbDevices, adbDiscoverWireless, adbPairWireless } from "../tauriBridge";

interface DiscoveredAdbEndpoint {
  instance_name: string;
  addrs: string[];
}

export function AndroidHostHelper({ zh }: { zh: boolean }) {
  const { pushToast } = useToast();
  const mountedRef = useRef(true);
  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
    };
  }, []);
  const reportActionError = (cn: string, en: string, err: unknown) =>
    pushToast({
      tone: "error",
      title: zh ? cn : en,
      message: String(err),
    });
  const [adbBusy, setAdbBusy] = useState(false);
  const [adbPairingList, setAdbPairingList] = useState<DiscoveredAdbEndpoint[]>([]);
  const [adbConnectList, setAdbConnectList] = useState<DiscoveredAdbEndpoint[]>([]);
  const [usbDevices, setUsbDevices] = useState<string[]>([]);
  const [adbHost, setAdbHost] = useState("");
  const [adbPort, setAdbPort] = useState("");
  const [adbCode, setAdbCode] = useState("");

  const handleSelectAdbEndpoint = (addr: string) => {
    const idx = addr.lastIndexOf(":");
    if (idx <= 0) return;
    setAdbHost(addr.slice(0, idx).replace(/^\[|\]$/g, ""));
    setAdbPort(addr.slice(idx + 1));
  };

  const handleDiscoverAdb = async () => {
    setAdbBusy(true);
    try {
      const [wireless, usb] = await Promise.all([
        adbDiscoverWireless(2000),
        adbDetectUsbDevices().catch(() => []),
      ]);
      if (!mountedRef.current) return;
      setAdbPairingList(wireless.pairing ?? []);
      setAdbConnectList(wireless.connect ?? []);
      setUsbDevices(usb ?? []);
      pushToast({
        tone: "info",
        title: zh
          ? `发现 ${(wireless.pairing ?? []).length} 个配对端点 / ${(wireless.connect ?? []).length} 个连接端点`
          : `Found ${(wireless.pairing ?? []).length} pairing / ${(wireless.connect ?? []).length} connect ADB endpoints`,
      });
    } catch (err) {
      reportActionError("扫描无线 ADB 失败", "Wireless ADB discovery failed", err);
    } finally {
      if (mountedRef.current) {
        setAdbBusy(false);
      }
    }
  };

  const handlePairAdb = async () => {
    const portNum = Number.parseInt(adbPort, 10);
    if (
      !adbHost.trim() ||
      !Number.isFinite(portNum) ||
      portNum < 1 ||
      portNum > 65535 ||
      adbCode.trim().length !== 6
    ) {
      pushToast({
        tone: "warn",
        title: zh
          ? "请填写有效的手机局域网 IP、配对端口和 6 位配对码"
          : "Enter valid LAN host IP, port, and 6-digit pairing code",
      });
      return;
    }
    setAdbBusy(true);
    try {
      const res = await adbPairWireless(adbHost.trim(), portNum, adbCode.trim());
      if (!mountedRef.current) return;
      setAdbCode("");
      pushToast({
        tone: "success",
        title: zh ? "无线 ADB 配对成功" : "Wireless ADB paired",
        message: res.peer_device_guid ? `GUID: ${res.peer_device_guid}` : undefined,
      });
    } catch (err) {
      reportActionError("无线 ADB 配对失败", "Wireless ADB pairing failed", err);
    } finally {
      if (mountedRef.current) {
        setAdbBusy(false);
      }
    }
  };

  return (
    <details className="pl-section pl-co-helper">
      <summary>
        <Smartphone size={16} aria-hidden="true" /> {zh ? "Android 被控设置助手" : "Android host setup"}
      </summary>
      <section className="pl-section" style={{ padding: "16px 20px", display: "grid", gap: "12px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Smartphone size={16} aria-hidden="true" />
            <h3 style={{ margin: 0, fontSize: "15px", fontWeight: 600 }}>
              {zh ? "无线 ADB 配对" : "Wireless ADB pairing"}
            </h3>
          </div>
          <Button
            type="button"
            className="pl-btn pl-btn-secondary"
            disabled={adbBusy}
            onClick={() => void handleDiscoverAdb()}
          >
            <Wifi size={14} aria-hidden="true" />
            <span>{zh ? "扫描局域网无线调试" : "Scan LAN Wireless ADB"}</span>
          </Button>
        </div>

        <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-secondary)" }}>
          {zh
            ? "在 Android 手机 PrismLink 的「被控」页开启被控后，手机会通过局域网 mDNS 自动出现在左侧「我的设备」中。如需从电脑辅助配对手机无线调试，请核对手机 IP 后点击下方发现的配对端点或手动填写。"
            : "Once Android Host is enabled in the Android app's Host tab, your phone automatically appears in My Devices via LAN mDNS. Verify your phone's LAN IP before selecting a discovered pairing endpoint below."}
        </p>

        {(adbPairingList.length > 0 || adbConnectList.length > 0 || usbDevices.length > 0) && (
          <div style={{ display: "grid", gap: "6px", fontSize: "12px", fontFamily: "monospace" }}>
            {adbPairingList.map((s) => (
              <div
                key={`p:${s.instance_name}`}
                style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}
              >
                <span>
                  {zh ? "[配对]" : "[Pairing]"} {s.instance_name}:
                </span>
                {s.addrs.map((addr) => (
                  <Button
                    key={`pbtn:${s.instance_name}:${addr}`}
                    type="button"
                    className="pl-btn pl-btn-secondary"
                    style={{ padding: "2px 8px", fontSize: "11.5px" }}
                    onClick={() => handleSelectAdbEndpoint(addr)}
                  >
                    {addr}
                  </Button>
                ))}
              </div>
            ))}
            {adbConnectList.map((s) => (
              <div key={`c:${s.instance_name}`}>
                {zh ? "[连接]" : "[Connect]"} {s.instance_name}: {s.addrs.join(", ")}
              </div>
            ))}
            {usbDevices.length > 0 && <div>[USB ADB] {usbDevices.join(", ")}</div>}
          </div>
        )}

        <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "center" }}>
          <Input
            className="pl-input"
            value={adbHost}
            onChange={(e) => setAdbHost(e.currentTarget.value)}
            placeholder={zh ? "手机局域网 IP (如 192.168.1.50)" : "Phone LAN IP"}
            style={{ minWidth: "180px", flex: 1 }}
          />
          <Input
            className="pl-input"
            value={adbPort}
            onChange={(e) => setAdbPort(e.currentTarget.value.replace(/\D/g, "").slice(0, 5))}
            placeholder={zh ? "配对端口" : "Pair Port"}
            style={{ width: "110px" }}
          />
          <Input
            className="pl-input"
            value={adbCode}
            onChange={(e) => setAdbCode(e.currentTarget.value.replace(/\D/g, "").slice(0, 6))}
            type="password"
            autoComplete="off"
            placeholder={zh ? "6 位配对码" : "6-Digit Code"}
            style={{ width: "120px" }}
          />
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={adbBusy}
            onClick={() => void handlePairAdb()}
          >
            {zh ? "无线配对" : "Pair"}
          </Button>
        </div>
      </section>
    </details>
  );
}
