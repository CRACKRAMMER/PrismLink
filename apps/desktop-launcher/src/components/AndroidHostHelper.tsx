import { useEffect, useRef, useState } from "react";
import { Play, Smartphone, Wifi } from "lucide-react";
import { Button, Input, useToast } from "@prismlink/ui";
import {
  adbActivateAndroidHost,
  adbDetectUsbDevices,
  adbDiscoverWireless,
  adbPairWireless,
} from "../tauriBridge";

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

  // Step 1: Wireless ADB Pairing
  const [adbHost, setAdbHost] = useState("");
  const [adbPort, setAdbPort] = useState("");
  const [adbCode, setAdbCode] = useState("");

  // Step 2: One-Click Activate Android Host
  const [connectHost, setConnectHost] = useState("");
  const [connectPort, setConnectPort] = useState("");
  const [binderToken, setBinderToken] = useState("");

  const handleSelectPairingEndpoint = (addr: string) => {
    const idx = addr.lastIndexOf(":");
    if (idx <= 0) return;
    const host = addr.slice(0, idx).replace(/^\[|\]$/g, "");
    setAdbHost(host);
    setAdbPort(addr.slice(idx + 1));
    if (!connectHost) setConnectHost(host);
  };

  const handleSelectConnectEndpoint = (addr: string) => {
    const idx = addr.lastIndexOf(":");
    if (idx <= 0) return;
    setConnectHost(addr.slice(0, idx).replace(/^\[|\]$/g, ""));
    setConnectPort(addr.slice(idx + 1));
  };

  const handleDiscoverAdb = async () => {
    setAdbBusy(true);
    try {
      const [wireless, usb] = await Promise.all([
        adbDiscoverWireless(2000),
        adbDetectUsbDevices().catch(() => []),
      ]);
      if (!mountedRef.current) return;
      const pairing = wireless.pairing ?? [];
      const connect = wireless.connect ?? [];
      setAdbPairingList(pairing);
      setAdbConnectList(connect);
      setUsbDevices(usb ?? []);
      if (connect.length === 1 && connect[0].addrs.length > 0 && !connectHost) {
        handleSelectConnectEndpoint(connect[0].addrs[0]);
      }
      pushToast({
        tone: "info",
        title: zh
          ? `发现 ${pairing.length} 个配对端点 / ${connect.length} 个连接端点`
          : `Found ${pairing.length} pairing / ${connect.length} connect ADB endpoints`,
      });
    } catch (err) {
      reportActionError("扫描无线 ADB 失败", "Wireless ADB discovery failed", err);
    } finally {
      if (mountedRef.current) setAdbBusy(false);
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
      if (!connectHost) setConnectHost(adbHost.trim());
      pushToast({
        tone: "success",
        title: zh ? "无线 ADB 配对成功，可执行第 2 步一键激活" : "Wireless ADB paired — ready for Step 2 activation",
        message: res.peer_device_guid ? `GUID: ${res.peer_device_guid}` : undefined,
      });
    } catch (err) {
      reportActionError("无线 ADB 配对失败", "Wireless ADB pairing failed", err);
    } finally {
      if (mountedRef.current) setAdbBusy(false);
    }
  };

  const handleActivateHost = async () => {
    const portNum = Number.parseInt(connectPort, 10);
    if (!connectHost.trim() || !Number.isFinite(portNum) || portNum < 1 || portNum > 65535) {
      pushToast({
        tone: "warn",
        title: zh ? "请填写手机的无线调试连接 IP 与端口" : "Enter phone wireless debugging connect IP and port",
      });
      return;
    }
    if (binderToken.trim().length < 16) {
      pushToast({
        tone: "warn",
        title: zh
          ? "请粘贴手机 PrismLink「被控」页显示的激活令牌 (Binder Token)"
          : "Paste the activation token shown in the Android app's Host tab",
      });
      return;
    }
    setAdbBusy(true);
    try {
      const res = await adbActivateAndroidHost(connectHost.trim(), portNum, binderToken.trim());
      if (!mountedRef.current) return;
      setBinderToken("");
      pushToast({
        tone: "success",
        title: zh ? "已向手机下发被控激活指令" : "Android Host activation sent",
        message: res.output?.trim() ? res.output.trim().slice(0, 120) : undefined,
      });
    } catch (err) {
      reportActionError("激活 Android 被控失败", "Android Host activation failed", err);
    } finally {
      if (mountedRef.current) setAdbBusy(false);
    }
  };

  return (
    <details className="pl-section pl-co-helper">
      <summary>
        <Smartphone size={16} aria-hidden="true" />{" "}
        {zh ? "连接并激活 Android 手机投屏（无线 ADB 助手）" : "Activate Android Phone Casting (Wireless ADB Helper)"}
      </summary>
      <section className="pl-section" style={{ padding: "16px 20px", display: "grid", gap: "14px" }}>
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "10px", flexWrap: "wrap" }}>
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Smartphone size={16} aria-hidden="true" />
            <h3 style={{ margin: 0, fontSize: "14.5px", fontWeight: 600 }}>
              {zh ? "免数据线激活 Android 被控（两步向导）" : "Activate Android Host Wirelessly (2-Step Wizard)"}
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
            ? "在手机开启开发者选项「无线调试」后，点上方扫描即可发现端点；首次需完成第 1 步无线配对，随后使用第 2 步一键拉起手机被控进程（激活后手机会自动出现在本页设备列表中）。"
            : "Enable Wireless Debugging on your Android phone and scan above. Complete Step 1 pairing once, then run Step 2 to activate the Android Host process (the phone will appear in My Devices automatically)."}
        </p>

        {(adbPairingList.length > 0 || adbConnectList.length > 0 || usbDevices.length > 0) && (
          <div style={{ display: "grid", gap: "6px", fontSize: "12px", fontFamily: "monospace" }}>
            {adbPairingList.map((s) => (
              <div
                key={`p:${s.instance_name}`}
                style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}
              >
                <span>
                  {zh ? "[配对端点]" : "[Pairing]"} {s.instance_name}:
                </span>
                {s.addrs.map((addr) => (
                  <Button
                    key={`pbtn:${s.instance_name}:${addr}`}
                    type="button"
                    className="pl-btn pl-btn-secondary"
                    style={{ padding: "2px 8px", fontSize: "11.5px" }}
                    onClick={() => handleSelectPairingEndpoint(addr)}
                  >
                    {addr}
                  </Button>
                ))}
              </div>
            ))}
            {adbConnectList.map((s) => (
              <div
                key={`c:${s.instance_name}`}
                style={{ display: "flex", flexWrap: "wrap", gap: "6px", alignItems: "center" }}
              >
                <span>
                  {zh ? "[连接端点]" : "[Connect]"} {s.instance_name}:
                </span>
                {s.addrs.map((addr) => (
                  <Button
                    key={`cbtn:${s.instance_name}:${addr}`}
                    type="button"
                    className="pl-btn pl-btn-secondary"
                    style={{ padding: "2px 8px", fontSize: "11.5px" }}
                    onClick={() => handleSelectConnectEndpoint(addr)}
                  >
                    {addr}
                  </Button>
                ))}
              </div>
            ))}
            {usbDevices.length > 0 && <div>[USB ADB] {usbDevices.join(", ")}</div>}
          </div>
        )}

        <div style={{ display: "grid", gap: "6px" }}>
          <strong style={{ fontSize: "12.5px" }}>
            {zh ? "第 1 步：首次无线 ADB 配对（已配对可跳过）" : "Step 1: One-Time Wireless ADB Pairing (skip if already paired)"}
          </strong>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "center" }}>
            <Input
              className="pl-input"
              value={adbHost}
              onChange={(e) => setAdbHost(e.currentTarget.value)}
              placeholder={zh ? "手机局域网 IP (如 192.168.1.50)" : "Phone LAN IP"}
              style={{ minWidth: "170px", flex: 1 }}
            />
            <Input
              className="pl-input"
              value={adbPort}
              onChange={(e) => setAdbPort(e.currentTarget.value.replace(/\D/g, "").slice(0, 5))}
              placeholder={zh ? "配对端口" : "Pair Port"}
              style={{ width: "105px" }}
            />
            <Input
              className="pl-input"
              value={adbCode}
              onChange={(e) => setAdbCode(e.currentTarget.value.replace(/\D/g, "").slice(0, 6))}
              type="password"
              autoComplete="off"
              placeholder={zh ? "6 位配对码" : "6-Digit Code"}
              style={{ width: "115px" }}
            />
            <Button
              type="button"
              className="pl-btn"
              disabled={adbBusy}
              onClick={() => void handlePairAdb()}
            >
              {zh ? "无线配对" : "Pair ADB"}
            </Button>
          </div>
        </div>

        <div style={{ display: "grid", gap: "6px" }}>
          <strong style={{ fontSize: "12.5px" }}>
            {zh ? "第 2 步：一键激活 Android 被控守护进程" : "Step 2: One-Click Activate Android Host"}
          </strong>
          <div style={{ display: "flex", flexWrap: "wrap", gap: "8px", alignItems: "center" }}>
            <Input
              className="pl-input"
              value={connectHost}
              onChange={(e) => setConnectHost(e.currentTarget.value)}
              placeholder={zh ? "无线调试 IP" : "Connect IP"}
              style={{ minWidth: "150px", flex: 1 }}
            />
            <Input
              className="pl-input"
              value={connectPort}
              onChange={(e) => setConnectPort(e.currentTarget.value.replace(/\D/g, "").slice(0, 5))}
              placeholder={zh ? "连接端口" : "Connect Port"}
              style={{ width: "110px" }}
            />
            <Input
              className="pl-input"
              type="password"
              autoComplete="off"
              value={binderToken}
              onChange={(e) => setBinderToken(e.currentTarget.value)}
              placeholder={zh ? "手机被控页激活令牌" : "Phone Binder Token"}
              style={{ minWidth: "170px", flex: 1 }}
            />
            <Button
              type="button"
              className="pl-btn pl-btn-primary"
              disabled={adbBusy}
              onClick={() => void handleActivateHost()}
            >
              <Play size={13} aria-hidden="true" />
              <span>{zh ? "激活 Android 被控" : "Activate Android Host"}</span>
            </Button>
          </div>
        </div>
      </section>
    </details>
  );
}
