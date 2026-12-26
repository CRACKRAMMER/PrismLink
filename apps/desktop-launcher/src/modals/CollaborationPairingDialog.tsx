import { useEffect, useRef, useState } from "react";
import { KeyRound, X } from "lucide-react";
import {
  Button,
  Input,
  QrPairingPanel,
  parsePairUri,
  useToast,
  type PairedPeerDeviceDto,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import {
  daemonConnectPeer,
  daemonGetStatus,
  daemonIssuePin,
  daemonSuppressClipboardText,
  listenDaemonEvents,
} from "../tauriBridge";
import {
  collaborationFailure,
  inviteIsCurrent,
  joinTarget,
  knownPeerAt,
  pairingRequest,
  pairingTarget,
  peerAddress,
  type JoinTarget,
} from "../collaboration";

function extractHostIp(tcpAddr?: string | null): string {
  const s = (tcpAddr || "").trim();
  if (!s) return "";
  if (s.startsWith("[")) {
    const end = s.indexOf("]");
    return end > 1 ? s.slice(1, end) : "";
  }
  const first = s.indexOf(":");
  const last = s.lastIndexOf(":");
  if (first > 0 && first === last) return s.slice(0, last);
  return s;
}

export interface CollaborationPairingDialogProps {
  zh: boolean;
  localPort: string;
  localDeviceId?: string;
  localDeviceName?: string;
  discoveredHosts?: UnifiedHostCardDto[];
  initial: JoinTarget;
  peers: PairedPeerDeviceDto[];
  close: () => void;
  refresh: () => Promise<void>;
}

export function CollaborationPairingDialog({
  zh,
  initial,
  peers,
  close,
  refresh,
  localPort,
  localDeviceId,
  localDeviceName,
  discoveredHosts = [],
}: CollaborationPairingDialogProps) {
  const [host, setHost] = useState(initial.host);
  const [port, setPort] = useState(initial.port);
  const [pin, setPin] = useState(initial.pin ?? "");
  const [pastedExpectedId, setPastedExpectedId] = useState<string>(initial.expectedId ?? "");
  const [invite, setInvite] = useState<{
    pin: string;
    generation: string;
    expiry: number;
    ttlSecs: number;
    addresses: string[];
  } | null>(null);
  const [seconds, setSeconds] = useState(0);
  const [busy, setBusy] = useState(false);
  const { pushToast } = useToast();
  const [failure, setFailure] = useState<ReturnType<typeof collaborationFailure> | null>(null);
  const [pasteRejected, setPasteRejected] = useState(false);
  const [pairAgain, setPairAgain] = useState(false);
  const [verification, setVerification] = useState<"check" | "confirmed" | null>(null);
  const [matched, setMatched] = useState<JoinTarget>();
  const pinInputRef = useRef<HTMLInputElement>(null);
  const addr = peerAddress(host, port);
  const candidate = initial.id || matched ? undefined : knownPeerAt(addr, peers);

  useEffect(() => {
    if (candidate) setMatched(joinTarget(candidate));
  }, [candidate]);

  const original = matched ?? (candidate && joinTarget(candidate));
  const selected = pairingTarget(initial, original, verification === "confirmed");
  const known = peers.find((p) => p.device_id === selected.id);
  const target = known ? joinTarget(known, pairAgain || selected.mode === "pair-again") : selected;
  const reconnect = target.mode === "reconnect";
  const request =
    verification === "check" || pasteRejected ? null : pairingRequest(target, host, port, pin);

  const editAddress = () => {
    setFailure(null);
    setPasteRejected(false);
    if (initial.id) {
      setPin("");
      return;
    }
    setMatched(undefined);
    setVerification(null);
    setPairAgain(false);
    setPin("");
    setPastedExpectedId("");
  };

  const applyPastedPairUri = (raw: string): boolean => {
    const parsed = parsePairUri(raw);
    if (!parsed) return false;
    if (parsed.scope !== "collab") {
      setPin("");
      setPasteRejected(true);
      setFailure({
        message: zh
          ? "这是远程控制配对链接，请到「工作台」的远控配对入口中使用。"
          : "This is a Remote Control pairing link. Paste it in the Workbench Remote Pair modal instead.",
        pairAgain: false,
      });
      return true;
    }
    if (parsed.expired) {
      setPin("");
      setPasteRejected(true);
      setFailure({
        message: zh
          ? "该协同配对链接已过期，请在对方设备重新生成 60 秒协同码。"
          : "This collaboration link has expired. Generate a fresh 60-second code on the other device.",
        pairAgain: false,
      });
      return true;
    }
    const nextHost = parsed.addrs.map((a) => a.trim()).find(Boolean) ?? "";
    const nextPort = String(parsed.tcpPort || 48990);
    const nextPin = /^\d{6}$/.test(parsed.pin ?? "") ? (parsed.pin ?? "") : "";
    const nextExpectedId = parsed.hid.trim();
    if (!nextHost) {
      setPin("");
      setPasteRejected(true);
      setFailure({
        message: zh
          ? "配对链接中缺少对方地址，请手动输入 IP 或重新生成链接。"
          : "Pairing link is missing a peer address. Enter the IP manually or regenerate the link.",
        pairAgain: false,
      });
      return true;
    }
    setPasteRejected(false);
    const existingById = nextExpectedId
      ? peers.find((p) => p.device_id === nextExpectedId)
      : undefined;
    const existingByAddr = knownPeerAt(peerAddress(nextHost, nextPort), peers);
    setHost(nextHost);
    setPort(nextPort);
    setPin(nextPin);
    setPastedExpectedId(nextExpectedId);
    if (existingById) {
      setMatched(joinTarget(existingById, true));
      setVerification(null);
      setPairAgain(true);
    } else if (existingByAddr && nextExpectedId && existingByAddr.device_id !== nextExpectedId) {
      setMatched(undefined);
      setVerification("confirmed");
      setPairAgain(false);
    } else {
      setMatched(undefined);
      setVerification(null);
      setPairAgain(false);
    }
    setFailure(null);
    return true;
  };

  useEffect(() => {
    if (!invite) return;
    let active = true;
    let pending = false;
    const hide = () => setInvite((current) => (current === invite ? null : current));
    const verifyGeneration = async () => {
      if (document.hidden || pending) return;
      pending = true;
      try {
        const status = await daemonGetStatus();
        if (active && !inviteIsCurrent(invite.generation, status)) hide();
      } catch {
        // Ignore transient IPC hiccups; TTL or next check will hide consumed invites.
      } finally {
        pending = false;
      }
    };
    const tick = () => {
      const remaining = Math.ceil((invite.expiry - Date.now()) / 1000);
      if (remaining <= 0) return hide();
      setSeconds(remaining);
    };
    tick();
    const t = window.setInterval(tick, 1000);
    const onVis = () => {
      tick();
      void verifyGeneration();
    };
    document.addEventListener("visibilitychange", onVis);
    let unlistenDaemonFn: (() => void) | null = null;
    void listenDaemonEvents((ev) => {
      if (ev.event === "pairing_generation_changed" || ev.event === "peers_changed") {
        void verifyGeneration();
      }
    }).then((fn) => {
      if (!active) fn();
      else unlistenDaemonFn = fn;
    });
    return () => {
      active = false;
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", onVis);
      unlistenDaemonFn?.();
    };
  }, [invite]);

  const issue = async () => {
    setBusy(true);
    setInvite(null);
    try {
      const { pin: code, ttl_secs = 60, addresses = [], pairing_generation: generation } = await daemonIssuePin();
      if (!generation) throw new Error("older daemon");
      if (!code || !/^\d{6}$/.test(code)) throw new Error("Invalid PIN");
      const expiry = Date.now() + ttl_secs * 1000;
      const status = await daemonGetStatus();
      if (!inviteIsCurrent(generation, status) || expiry <= Date.now()) return;
      setSeconds(Math.ceil((expiry - Date.now()) / 1000));
      setInvite({ pin: code, generation, expiry, ttlSecs: ttl_secs, addresses });
    } catch (e) {
      pushToast({
        tone: "error",
        title: zh ? "无法生成配对码" : "Could not generate PIN",
        message: collaborationFailure(e, zh).message,
      });
    } finally {
      setBusy(false);
    }
  };

  const connect = async () => {
    if (busy || !request) return;
    setBusy(true);
    setFailure(null);
    try {
      const expectedId = request.expectedDeviceId ?? (pastedExpectedId.trim() || undefined);
      const result = await daemonConnectPeer(request.tcpAddr, request.pairingPin, expectedId);
      if (!result.device_id) throw new Error(zh ? "未收到设备确认" : "Missing device confirmation");
      pushToast({ tone: "success", title: zh ? "已连接设备" : "Device connected" });
      close();
      await refresh();
    } catch (e) {
      setFailure(collaborationFailure(e, zh));
      window.setTimeout(() => pinInputRef.current?.focus(), 0);
    } finally {
      setBusy(false);
      setPin("");
    }
  };

  return (
    <section className="pl-section">
      <div className="pl-co-row">
        <h3 className="pl-section-title pl-co-grow">
          {verification === "check"
            ? zh
              ? "核对新设备"
              : "Verify new device"
            : reconnect
              ? (zh ? "重新连接 · " : "Reconnect · ") + target.name
              : target.mode === "pair-again"
                ? (zh ? "重新配对 · " : "Pair again · ") + target.name
                : zh
                  ? "添加协同设备"
                  : "Pair a device"}
        </h3>
        <Button type="button" className="pl-btn pl-btn-ghost" aria-label={zh ? "关闭" : "Close"} onClick={close}>
          <X size={16} />
        </Button>
      </div>
      {verification === "check" && (
        <small>
          {zh ? "原设备" : "Original device"} · <bdi>{target.name}</bdi> · <bdi>{target.id}</bdi>
        </small>
      )}
      {target.id && verification !== "check" && (
        <small>
          <bdi>{target.id}</bdi> ·{" "}
          {failure?.pairAgain && reconnect
            ? zh
              ? "对方要求重新验证。"
              : "The peer requires verification."
            : reconnect
              ? zh
                ? "已配对，直接连接即可。"
                : "Already paired. Connect without entering a PIN."
              : zh
                ? "在对方协同页生成新码，核对设备 ID 后再输入。"
                : "Check the device ID and enter a fresh PIN from its Collaboration page."}
        </small>
      )}
      {original && !initial.id && (
        <div className="pl-co-row">
          <small className="pl-co-grow">
            {verification === "check"
              ? zh
                ? "请在新设备的协同页核对以下地址。确认后需输入新设备生成的配对码，原设备记录保留。"
                : "Check this address on the new device’s Collaboration page. Use its fresh PIN after confirming. The original record will be kept."
              : verification === "confirmed"
                ? zh
                  ? "正在添加新设备。请输入新设备生成的协同配对码。"
                  : "Adding a new device. Enter its collaboration PIN."
                : zh
                  ? "若此地址已分配给其他设备，请先核对身份。"
                  : "If this address was reassigned, verify the new device first."}
            {verification === "check" && <bdi> {addr}</bdi>}
          </small>
          {verification !== "confirmed" && (
            <Button
              className="pl-btn"
              type="button"
              disabled={busy}
              onClick={() => {
                setPin("");
                setVerification(verification === "check" ? "confirmed" : "check");
              }}
            >
              {verification === "check"
                ? zh
                  ? "已核对，添加新设备"
                  : "Verified, add new device"
                : zh
                  ? "作为新设备配对"
                  : "Pair as a new device"}
            </Button>
          )}
          {verification && (
            <Button
              className="pl-btn pl-btn-ghost"
              type="button"
              disabled={busy}
              onClick={() => setVerification(null)}
            >
              {zh ? "返回原设备" : "Use original device"}
            </Button>
          )}
        </div>
      )}
      {target.mode === "pair" && !original && (
        <div className="pl-co-row">
          <Button type="button" className="pl-btn" disabled={busy} onClick={() => void issue()}>
            <KeyRound size={15} />
            {invite ? (zh ? "重新生成" : "Generate again") : zh ? "生成配对码" : "Generate PIN"}
          </Button>
          {invite ? (
            <span className="pl-co-pin">
              {invite.pin} · {seconds}s
            </span>
          ) : (
            <small>
              {zh
                ? "在另一端输入本机 IP 地址和此配对码，或在下方输入对方的配对信息。"
                : "Enter this computer’s IP and PIN on the other device, or enter its details below."}
            </small>
          )}
        </div>
      )}
      {invite && target.mode === "pair" && !original && (
        <>
          <small>
            {zh ? "本机 IP" : "Local IP"} ·{" "}
            {invite.addresses.join(" / ") || (zh ? "请查看网络设置" : "See network settings")} ·{" "}
            {zh ? "协同端口" : "Port"} {localPort}
          </small>
          {invite.addresses.length > 0 && (
            <QrPairingPanel
              status={{
                active: true,
                pin: invite.pin,
                remaining_secs: seconds,
                total_ttl_secs: invite.ttlSecs,
                expires_unix_secs: Math.floor(invite.expiry / 1000),
                consumed: false,
                qr_payload: `prismlink://pair?v=1&hid=${encodeURIComponent(localDeviceId || "collab-device")}&name=${encodeURIComponent(localDeviceName || "PrismLink")}&addrs=${encodeURIComponent(invite.addresses.join(","))}&tcp=${encodeURIComponent(localPort)}&udp=${encodeURIComponent(localPort)}&pin=${invite.pin}&exp=${Math.floor(invite.expiry / 1000)}&scope=collab`,
                web_qr_payload: null,
              }}
              busy={busy}
              onGenerate={() => void issue()}
              onBeforeCopy={daemonSuppressClipboardText}
            />
          )}
        </>
      )}
      {target.mode === "pair" && !initial.id && discoveredHosts.length > 0 && (
        <div className="pl-co-row" style={{ flexWrap: "wrap", gap: "6px" }}>
          <small>{zh ? "局域网已发现：" : "Discovered on LAN:"}</small>
          {discoveredHosts
            .filter((h) => Boolean(extractHostIp(h.primaryTcpAddr)) && h.hostId !== localDeviceId)
            .slice(0, 6)
            .map((h) => {
              const ip = extractHostIp(h.primaryTcpAddr);
              return (
                <Button
                  key={h.hostId + ":" + ip}
                  type="button"
                  className="pl-btn"
                  style={{ padding: "3px 9px", fontSize: "12px" }}
                  onClick={() => {
                    setHost(ip);
                    setPort("48990");
                    editAddress();
                  }}
                >
                  {h.customAlias?.trim() || h.displayName} ({ip})
                </Button>
              );
            })}
        </div>
      )}
      <form
        className="pl-co-pair"
        onSubmit={(e) => {
          e.preventDefault();
          void connect();
        }}
      >
        <label className="pl-co-grow">
          {zh ? "对方 IP 地址或配对链接" : "Peer IP address or pair link"}
          <Input
            className="pl-input"
            placeholder={zh ? "192.168.1.10 或粘贴 prismlink://pair?…" : "192.168.1.10 or paste prismlink://pair?…"}
            value={host}
            disabled={busy}
            onChange={(e) => {
              const nextVal = e.currentTarget.value;
              if (/^prismlink:\/\/pair\?/i.test(nextVal.trim()) && applyPastedPairUri(nextVal)) return;
              setHost(nextVal);
              editAddress();
            }}
          />
        </label>
        <label>
          {zh ? "协同端口" : "Port"}
          <Input
            className="pl-input"
            inputMode="numeric"
            value={port}
            disabled={busy}
            onChange={(e) => {
              setPort(e.currentTarget.value.replace(/\D/g, "").slice(0, 5));
              editAddress();
            }}
          />
        </label>
        {!reconnect && (
          <label>
            {zh ? "对方配对码" : "Peer PIN"}
            <Input
              ref={pinInputRef}
              className="pl-input"
              type="password"
              inputMode="numeric"
              autoComplete="off"
              value={pin}
              disabled={busy || verification === "check"}
              placeholder="••••••"
              onChange={(e) => {
                setFailure(null);
                setPasteRejected(false);
                setPin(e.currentTarget.value.replace(/\D/g, "").slice(0, 6));
              }}
            />
          </label>
        )}
        <Button className="pl-btn pl-btn-primary" type="submit" disabled={busy || !request}>
          {busy ? (zh ? "请稍候…" : "Working…") : zh ? "连接" : "Connect"}
        </Button>
      </form>
      {failure && (
        <div className="pl-co-row" role="alert">
          <small className="pl-co-grow pl-co-review">{failure.message}</small>
          {failure.pairAgain && reconnect && (
            <Button
              className="pl-btn"
              type="button"
              onClick={() => {
                setPin("");
                setFailure(null);
                setPairAgain(true);
              }}
            >
              {zh ? "重新配对" : "Pair again"}
            </Button>
          )}
        </div>
      )}
      <small>
        {zh
          ? "请使用协同页的 TCP 端口与配对码。远控码、无线调试码均不适用。协同配对不会开启本机被控。"
          : "Use the TCP port and PIN from Collaboration. Remote access and wireless debugging use separate codes. Pairing does not enable remote access."}
      </small>
    </section>
  );
}
