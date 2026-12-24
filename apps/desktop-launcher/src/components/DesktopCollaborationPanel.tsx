import { useCallback, useEffect, useRef, useState } from "react";
import { KeyRound, MonitorSmartphone, Plus, RefreshCw, X } from "lucide-react";
import {
  Button,
  CollaborationHub,
  Input,
  QrPairingPanel,
  Switch,
  mediaAllowed,
  mediaFailure,
  selectPlayer,
  useToast,
  type ClipboardHistoryItemDto,
  type MediaCommand,
  type PairedPeerDeviceDto,
  type PeerMediaStateDto,
  type PerPeerAclDto,
  type PlayerTarget,
  type SyncedNotificationDto,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import {
  daemonConnectPeer,
  daemonGetStatus,
  daemonIssuePin,
  daemonListApprovals,
  daemonListPairedDevices,
  daemonPickFile,
  daemonPluginAction,
  daemonResolveApproval,
  daemonRevokePeer,
  daemonRingPeer,
  daemonSetCollaboration,
  daemonSuppressClipboardText,
  daemonUpdatePeerAcl,
  isTauriRuntime,
  listenTrayActions,
  showCollaborationWindow,
  type CollaborationStatus,
  type RemoteRequest,
} from "../tauriBridge";
import {
  collaborationFailure,
  joinTarget,
  knownPeerAt,
  pairingRequest,
  pairingTarget,
  inviteIsCurrent,
  type JoinTarget,
  mapClipboardItems,
  mapMediaStates,
  mapNotifications,
  peerAddress,
  pendingFiles,
  receivedShares,
  type ReceivedShare,
  type PendingFile,
} from "../collaboration";

interface PanelProps {
  zh: boolean;
  visible: boolean;
  navigate: (page: "collaboration") => void;
  discoveredHosts?: UnifiedHostCardDto[];
  focusDeviceId?: string | null;
  onOpenRemotePeer?: (deviceId: string, preferredAddr?: string) => void;
}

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

function Pairing({
  zh,
  initial,
  peers,
  close,
  refresh,
  localPort,
  localDeviceId,
  localDeviceName,
  discoveredHosts = [],
}: {
  zh: boolean;
  localPort: string;
  localDeviceId?: string;
  localDeviceName?: string;
  discoveredHosts?: UnifiedHostCardDto[];
  initial: JoinTarget;
  peers: PairedPeerDeviceDto[];
  close: () => void;
  refresh: () => Promise<void>;
}) {
  const [host, setHost] = useState(initial.host);
  const [port, setPort] = useState(initial.port);
  const [pin, setPin] = useState("");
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
  const [pairAgain, setPairAgain] = useState(false);
  const [verification, setVerification] = useState<"check" | "confirmed" | null>(null);
  const [matched, setMatched] = useState<JoinTarget>();
  const addr = peerAddress(host, port);
  const candidate = initial.id || matched ? undefined : knownPeerAt(addr, peers);
  // Keep the original identity even when a background refresh removes or
  // changes the record. Only editing the address starts a new lookup.
  useEffect(() => {
    if (candidate) setMatched(joinTarget(candidate));
  }, [candidate]);
  const original = matched ?? (candidate && joinTarget(candidate));
  const selected = pairingTarget(initial, original, verification === "confirmed");
  const known = peers.find((p) => p.device_id === selected.id);
  const target = known ? joinTarget(known, pairAgain || selected.mode === "pair-again") : selected;
  const reconnect = target.mode === "reconnect";
  const request = verification === "check" ? null : pairingRequest(target, host, port, pin);

  const editAddress = () => {
    if (initial.id) return;
    setMatched(undefined);
    setVerification(null);
    setPairAgain(false);
    setPin("");
  };

  useEffect(() => {
    setFailure(null);
    setPin("");
  }, [host, port, target.id, target.mode]);

  useEffect(() => {
    if (!invite) return;
    let active = true;
    let pending = false;
    const hide = () => setInvite((current) => (current === invite ? null : current));
    const check = async () => {
      const remaining = Math.ceil((invite.expiry - Date.now()) / 1000);
      if (remaining <= 0) return hide();
      setSeconds(remaining);
      if (document.hidden || pending) return;
      pending = true;
      // Never resend the PIN or a derived value. The daemon invalidates
      // this unrelated generation on consumption, replacement or revocation.
      try {
        const status = await daemonGetStatus();
        if (active && !inviteIsCurrent(invite.generation, status)) hide();
      } catch {
        // Ignore transient IPC hiccups; TTL or next successful poll will hide consumed invites.
      } finally {
        pending = false;
      }
    };
    const t = window.setInterval(check, 500);
    document.addEventListener("visibilitychange", check);
    return () => {
      active = false;
      window.clearInterval(t);
      document.removeEventListener("visibilitychange", check);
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
      const result = await daemonConnectPeer(request.tcpAddr, request.pairingPin, request.expectedDeviceId);
      if (!result.device_id) throw new Error(zh ? "未收到设备确认" : "Missing device confirmation");
      pushToast({ tone: "success", title: zh ? "已连接设备" : "Device connected" });
      close();
      await refresh();
    } catch (e) {
      setFailure(collaborationFailure(e, zh));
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
          {zh ? "对方 IP 地址" : "Peer IP address"}
          <Input
            className="pl-input"
            placeholder="192.168.1.10"
            value={host}
            disabled={busy}
            onChange={(e) => {
              setHost(e.currentTarget.value);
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
              className="pl-input"
              type="password"
              inputMode="numeric"
              autoComplete="off"
              value={pin}
              disabled={busy || verification === "check"}
              placeholder="••••••"
              onChange={(e) => setPin(e.currentTarget.value.replace(/\D/g, "").slice(0, 6))}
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
            <Button className="pl-btn" type="button" onClick={() => setPairAgain(true)}>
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

export function DesktopCollaborationPanel({
  zh,
  visible,
  navigate,
  discoveredHosts = [],
  focusDeviceId = null,
  onOpenRemotePeer,
}: PanelProps) {
  const { pushToast } = useToast();
  const [status, setStatus] = useState<CollaborationStatus | null>(null);
  const [error, setError] = useState("");
  const [peers, setPeers] = useState<PairedPeerDeviceDto[]>([]);
  const [clips, setClips] = useState<ClipboardHistoryItemDto[]>([]);
  const [notifications, setNotifications] = useState<SyncedNotificationDto[]>([]);
  const [players, setPlayers] = useState<PeerMediaStateDto[]>([]);
  const [target, setTarget] = useState<PlayerTarget | null>(null);
  const [received, setReceived] = useState<ReceivedShare[]>([]);
  const [files, setFiles] = useState<PendingFile[]>([]);
  const [approvals, setApprovals] = useState<RemoteRequest[]>([]);
  const [joining, setJoining] = useState<JoinTarget | null>(null);
  const [busy, setBusy] = useState(false);
  const [mediaBusy, setMediaBusy] = useState(false);
  const [sendingTo, setSendingTo] = useState<string | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const epoch = useRef(0);
  const pending = useRef<Set<string>>(new Set());
  const [failed, setFailed] = useState<string[]>([]);
  const wasVisible = useRef(visible);
  useEffect(() => {
    wasVisible.current = visible;
    if (!visible) {
      setJoining(null);
      setReceived([]);
      setClips([]);
      setPlayers([]);
      setNotifications([]);
    }
  }, [visible]);
  const enabled = !!status?.collaboration_enabled;
  const visit = useCallback(() => navigate("collaboration"), [navigate]);
  const refresh = useCallback(async () => {
    if (visible !== wasVisible.current) return;
    const run = ++epoch.current;
    const valid = () => run === epoch.current;
    try {
      const state = await daemonGetStatus();
      if (!valid()) return;
      if (typeof state.collaboration_enabled !== "boolean")
        throw new Error(zh ? "请重启旧版协同后台" : "Restart the older collaboration daemon");
      setStatus(state);
      const active = state.collaboration_enabled;
      const failures: string[] = [];
      const list = async (name: string, id: string, action = "list") => {
        try {
          return await daemonPluginAction(id, action);
        } catch (e) {
          failures.push(name + " · " + collaborationFailure(e, zh).message);
          return [];
        }
      };
      const [rawPeers, fileList, approvalList] = await Promise.all([
        visible ? daemonListPairedDevices() : [],
        active ? list(zh ? "文件" : "Files", "core.fileshare", "pending") : [],
        daemonListApprovals().catch((e) => {
          failures.push((zh ? "审批 · " : "Approvals · ") + collaborationFailure(e, zh).message);
          return [];
        }),
      ]);
      if (!valid()) return;
      const rows = pendingFiles(fileList);
      const ids = new Set([
        ...rows.map((f) => f.device_id + ":" + f.transfer_id),
        ...approvalList.map((a) => a.peer_id + ":" + a.request_id),
      ]);
      if (!visible && [...ids].some((i) => !pending.current.has(i))) {
        pushToast({
          tone: "info",
          title: zh ? "有新的设备请求" : "New device request",
          action: { label: zh ? "查看请求" : "Review", onClick: visit },
        });
      }
      pending.current = ids;
      setFiles(rows);
      setApprovals(approvalList);
      if (visible)
        setPeers(
          rawPeers.map(({ record, connected, via_relay, telemetry }) => ({
            ...record,
            connected,
            via_relay,
            telemetry,
          })),
        );
      if (!active || !visible) {
        setJoining(null);
        setReceived([]);
        setClips([]);
        setNotifications([]);
        setPlayers([]);
      } else {
        const [history, alerts, media, shares] = await Promise.all([
          list(zh ? "剪贴板" : "Clipboard", "core.clipboard"),
          list(zh ? "通知" : "Notifications", "core.notification"),
          list(zh ? "媒体" : "Media", "core.media"),
          list(zh ? "分享" : "Shares", "core.fileshare", "received"),
        ]);
        if (!valid()) return;
        setClips(mapClipboardItems(history));
        setNotifications(mapNotifications(alerts));
        setPlayers(mapMediaStates(media));
        setReceived(receivedShares(shares));
      }
      setError("");
      setFailed(failures);
    } catch (e) {
      if (!valid()) return;
      setError(collaborationFailure(e, zh).message);
      setStatus(null);
      setFailed([]);
      setJoining(null);
      setReceived([]);
      setFiles([]);
      setApprovals([]);
      setPeers([]);
      setPlayers([]);
      setClips([]);
      setNotifications([]);
    }
  }, [visible, zh, pushToast, visit]);

  useEffect(() => {
    let active = true;
    let timer = 0;
    const tick = async () => {
      await refresh();
      if (active) timer = window.setTimeout(tick, visible && document.visibilityState === "visible" ? 1800 : 5000);
    };
    void tick();
    return () => {
      active = false;
      ++epoch.current;
      window.clearTimeout(timer);
    };
  }, [refresh]);

  const act = useCallback(
    async (task: () => Promise<unknown>, title: string, success?: string) => {
      try {
        await task();
        if (success) pushToast({ tone: "success", title: success });
      } catch (e) {
        pushToast({ tone: "error", title, message: collaborationFailure(e, zh).message });
      } finally {
        await refresh();
      }
    },
    [refresh, pushToast, zh],
  );

  const save = async (task: () => Promise<unknown>, success?: string) => {
    if (busy) return;
    setBusy(true);
    try {
      await act(task, zh ? "更改未生效" : "Change failed", success);
    } finally {
      setBusy(false);
    }
  };

  const toggleLock = useRef(false);
  const toggle = useCallback(async () => {
    if (toggleLock.current) return;
    toggleLock.current = true;
    setBusy(true);
    try {
      const old = await daemonGetStatus();
      if (typeof old.collaboration_enabled !== "boolean")
        throw new Error(zh ? "请重启协同后台" : "Restart the collaboration daemon");
      await daemonSetCollaboration(!old.collaboration_enabled);
      if (old.collaboration_enabled) {
        setJoining(null);
        setTarget(null);
      }
      await refresh();
      pushToast({
        tone: "info",
        title: old.collaboration_enabled
          ? zh
            ? "已暂停协同"
            : "Collaboration paused"
          : zh
            ? "已恢复协同"
            : "Collaboration resumed",
      });
    } catch (e) {
      pushToast({
        tone: "error",
        title: zh ? "无法切换协同" : "Could not toggle collaboration",
        message: collaborationFailure(e, zh).message,
      });
    } finally {
      toggleLock.current = false;
      setBusy(false);
    }
  }, [refresh, pushToast, zh]);

  const runMedia = useCallback(async (t: PlayerTarget, command: MediaCommand, value?: number) => {
    const payload: Record<string, unknown> = { device_id: t.device_id, player_id: t.player_id, command };
    if (command === "seek") payload.position_ms = Math.max(0, Math.round(value ?? 0));
    if (command === "set_volume") payload.volume_pct = Math.max(0, Math.min(100, Math.round(value ?? 0)));
    setTarget(t);
    const receipt = await daemonPluginAction("core.media", "control", payload);
    if (!receipt || typeof receipt !== "object" || !("confirmed" in receipt) || receipt.confirmed !== true)
      throw new Error("timeout");
  }, []);

  const mediaLock = useRef(false);
  const control = useCallback(
    async (task: () => Promise<void>, tray = false) => {
      if (mediaLock.current) return;
      mediaLock.current = true;
      setMediaBusy(true);
      try {
        await task();
      } catch (e) {
        if (tray) {
          visit();
          void showCollaborationWindow().catch(() => {});
        }
        pushToast({
          tone: "error",
          title: zh ? "无法控制播放器" : "Cannot control player",
          message: mediaFailure(String(e), zh),
        });
      } finally {
        mediaLock.current = false;
        setMediaBusy(false);
        await refresh();
      }
    },
    [refresh, pushToast, visit, zh],
  );

  const trayRef = useRef({ target, visit, toggle, runMedia, control, zh });
  trayRef.current = { target, visit, toggle, runMedia, control, zh };

  useEffect(() => {
    let stopped = false;
    const unlisten = listenTrayActions((action) => {
      if (stopped) return;
      const cur = trayRef.current;
      if (action === "collaboration") cur.visit();
      else if (action === "toggle_sync") void cur.toggle();
      else if (action === "media_previous" || action === "media_play" || action === "media_next") {
        void cur.control(async () => {
          const [list, devices] = await Promise.all([
            daemonPluginAction("core.media", "list"),
            daemonListPairedDevices(),
          ]);
          const player = selectPlayer(mapMediaStates(list), trayRef.current.target);
          if (!player?.player_id)
            throw new Error(trayRef.current.zh ? "请先选择一个在线播放器。" : "Select an available player first.");
          const device = devices.find(
            (p) => p.record.device_id === player.device_id && p.connected && !p.record.revoked,
          );
          const command =
            action === "media_play"
              ? player.playback_state === "playing"
                ? "pause"
                : "play"
              : action === "media_previous"
                ? "previous"
                : "next";
          if (!device || !mediaAllowed(device.record.acl, player, command))
            throw new Error(
              trayRef.current.zh ? "权限不足或播放器不支持此操作。" : "Action not permitted or supported.",
            );
          await trayRef.current.runMedia({ device_id: player.device_id, player_id: player.player_id }, command);
        }, true);
      }
    });
    return () => {
      stopped = true;
      void unlisten.then((stop) => stop());
    };
  }, []);

  const shareFile = async (id: string) => {
    if (sendingTo) return;
    setSendingTo(id);
    try {
      const path = await daemonPickFile();
      if (path)
        await act(
          () => daemonPluginAction("core.fileshare", "send_file", { device_id: id, path }),
          zh ? "文件传输失败" : "File transfer failed",
          zh ? "文件已发送" : "File sent",
        );
    } catch (e) {
      pushToast({
        tone: "error",
        title: zh ? "无法选择文件" : "File picker unavailable",
        message: collaborationFailure(e, zh).message,
      });
    } finally {
      setSendingTo(null);
    }
  };

  const copyItem = async (item: ClipboardHistoryItemDto) => {
    await act(
      async () => {
        await daemonPluginAction("core.clipboard", "fetch_blob", {
          device_id: item.origin_device_id,
          item_id: item.item_id,
          apply_to_os: true,
        });
      },
      zh ? "复制失败" : "Failed to copy",
      zh ? "已复制到本机剪贴板" : "Copied to clipboard",
    );
  };

  if (!visible) return null;
  const showJoin = (p: PairedPeerDeviceDto, pairAgain: boolean) => {
    setJoining(joinTarget(p, pairAgain));
    document.querySelector(".pl-co")?.scrollIntoView({ block: "start" });
  };
  const peerName = (id: string) => peers.find((p) => p.device_id === id)?.display_name || id;
  const approvalButtons = (resolve: (accepted: boolean) => Promise<unknown>) => (
    <div className="pl-co-row">
      <Button className="pl-btn" disabled={busy} onClick={() => void save(() => resolve(false))}>
        {zh ? "拒绝" : "Decline"}
      </Button>
      <Button className="pl-btn pl-btn-primary" disabled={busy} onClick={() => void save(() => resolve(true))}>
        {zh ? "允许本次" : "Allow once"}
      </Button>
    </div>
  );
  return (
    <div className="pl-main-pad pl-view-enter pl-co">
      <section className="pl-section">
        <div className="pl-co-row">
          <span className="pl-section-icon">
            <MonitorSmartphone size={19} />
          </span>
          <div className="pl-co-grow">
            <h2>{zh ? "协同中心" : "Collaboration"}</h2>
            <small role="status">
              {error ||
                (!status
                  ? zh
                    ? "正在连接…"
                    : "Connecting…"
                  : enabled
                    ? zh
                      ? `已连接 ${status.connected_peer_count} 台设备 · 与本机被控分别启停`
                      : `${status.connected_peer_count} connected · Independent of remote access`
                    : zh
                      ? "协同已暂停。打开「启用协同」恢复连接，远控设置保持不变。"
                      : "Enable collaboration to reconnect. Remote access settings are unchanged.")}
            </small>
            {failed.length > 0 && (
              <small role="status">{(zh ? "暂时不可用 · " : "Unavailable · ") + failed.join(" / ")}</small>
            )}
          </div>
          <label className="pl-co-row">
            {zh ? "启用协同" : "Enable collaboration"}
            <Switch
              className="pl-switch"
              checked={enabled}
              disabled={busy || !status || !isTauriRuntime()}
              onChange={() => void toggle()}
            />
          </label>
          <Button
            type="button"
            className="pl-btn"
            aria-label={error || failed.length ? (zh ? "重试连接" : "Retry") : zh ? "刷新" : "Refresh"}
            disabled={refreshing}
            onClick={() => {
              setRefreshing(true);
              void refresh().finally(() => setRefreshing(false));
            }}
          >
            <RefreshCw size={14} />
            {(error || failed.length > 0) && (zh ? "重试连接" : "Retry")}
          </Button>
          <Button
            type="button"
            className="pl-btn pl-btn-primary"
            disabled={!enabled || busy || !!error}
            onClick={() => setJoining({ mode: "pair", id: "", name: "", host: "", port: "48990" })}
          >
            <Plus size={15} />
            {zh ? "添加设备" : "Add device"}
          </Button>
        </div>
      </section>
      {joining && enabled && (
        <Pairing
          localPort={status?.listen_addr?.split(":").at(-1) || "48990"}
          localDeviceId={status?.device_id}
          localDeviceName={status?.device_name}
          discoveredHosts={discoveredHosts}
          key={joining.mode + joining.id}
          peers={peers}
          initial={joining}
          zh={zh}
          close={() => setJoining((old) => (old === joining ? null : old))}
          refresh={refresh}
        />
      )}
      {(files.length > 0 || approvals.length > 0) && (
        <section className="pl-section">
          <h3 className="pl-section-title">{zh ? "待确认请求" : "Pending requests"}</h3>
          {files.map((f) => (
            <div className="pl-co-row" key={f.device_id + ":" + f.transfer_id}>
              <div className="pl-co-grow">
                <bdi>{f.filename}</bdi>
                <small>
                  {peerName(f.device_id)} · {f.total_bytes.toLocaleString()} {zh ? "字节" : "bytes"}
                </small>
              </div>
              {approvalButtons((accepted) =>
                daemonPluginAction("core.fileshare", "resolve", {
                  device_id: f.device_id,
                  transfer_id: f.transfer_id,
                  accepted,
                }),
              )}
            </div>
          ))}
          {approvals.map((a) => (
            <div className="pl-co-row" key={a.request_id}>
              <div className="pl-co-grow">
                <bdi>{a.peer_name}</bdi>
                <small>
                  {zh ? "请求远控本机" : "Requests remote access"} · {a.remaining_secs}s
                </small>
              </div>
              {approvalButtons(async (approved) => {
                if (!(await daemonResolveApproval(a.request_id, approved)).resolved)
                  throw new Error(zh ? "请求已过期" : "Request expired");
              })}
            </div>
          ))}
        </section>
      )}
      {enabled && received.length > 0 && (
        <section className="pl-section">
          <h3 className="pl-section-title">{zh ? "收到的链接和文本" : "Received links & text"}</h3>
          <div className="pl-co-scroll">
            {received.map((s) => (
              <div className="pl-co-row" key={s.id}>
                <div className="pl-co-grow">
                  <small>{peerName(s.device_id)}</small>
                  <bdi className="pl-co-share">{s.content}</bdi>
                </div>
                {s.is_url && (
                  <Button
                    className="pl-btn"
                    onClick={() =>
                      void act(
                        () => daemonPluginAction("core.fileshare", "open_received", { id: s.id }),
                        zh ? "打开链接失败" : "Could not open link",
                      )
                    }
                  >
                    {zh ? "在浏览器中打开" : "Open in browser"}
                  </Button>
                )}
                <Button
                  className="pl-btn"
                  onClick={() =>
                    void act(
                      async () => {
                        await daemonSuppressClipboardText(s.content);
                        await navigator.clipboard.writeText(s.content);
                      },
                      zh ? "复制失败" : "Could not copy",
                      zh ? "已复制" : "Copied",
                    )
                  }
                >
                  {zh ? "复制" : "Copy"}
                </Button>
                <Button
                  className="pl-btn"
                  onClick={() =>
                    void act(
                      () => daemonPluginAction("core.fileshare", "dismiss_received", { id: s.id }),
                      zh ? "清除失败" : "Could not dismiss",
                    )
                  }
                >
                  {zh ? "清除" : "Dismiss"}
                </Button>
              </div>
            ))}
          </div>
        </section>
      )}
      {status && !error && (
        <CollaborationHub
          zh={zh}
          busy={busy}
          peers={peers}
          focusDeviceId={focusDeviceId}
          enabled={enabled}
          mediaBusy={mediaBusy}
          mediaStates={players}
          target={target}
          onTargetChange={setTarget}
          sendingTo={sendingTo}
          clipboardItems={clips}
          notifications={notifications}
          onReconnect={(p) => showJoin(p, false)}
          onPairAgain={(p) => showJoin(p, true)}
          onUpdatePeerAcl={(id: string, acl: PerPeerAclDto) => void save(() => daemonUpdatePeerAcl(id, acl))}
          onRevokePeer={(id) => void save(() => daemonRevokePeer(id), zh ? "已解除配对" : "Device unpaired")}
          onRingPeer={(id) =>
            void act(
              () => daemonRingPeer(id, 10, false),
              zh ? "响铃失败" : "Failed to ring",
              zh ? "已发送响铃请求" : "Ring requested",
            )
          }
          onSelectClipboardItem={(item) => void copyItem(item)}
          onDismissNotification={(id, key) =>
            void act(
              () => daemonPluginAction("core.notification", "dismiss", { device_id: id, notif_key: key }),
              zh ? "清除通知失败" : "Failed to dismiss notification",
            )
          }
          onReplyNotification={(id, key, actionId, text) =>
            void act(
              () =>
                daemonPluginAction("core.notification", "reply", {
                  device_id: id,
                  notif_key: key,
                  action_id: actionId,
                  reply_text: text,
                }),
              zh ? "回复失败" : "Reply failed",
              zh ? "已发送回复请求" : "Reply requested",
            )
          }
          onOpenNotificationRemote={(deviceId, notifKey, packageName) => {
            void (async () => {
              try {
                await daemonPluginAction("core.notification", "open_remote", {
                  device_id: deviceId,
                  notif_key: notifKey,
                  package_name: packageName,
                  prefer_virtual_display: true,
                });
              } catch (e) {
                const msg = String(e).toLowerCase();
                if (msg.includes("permission") || msg.includes("acl") || msg.includes("unattended")) {
                  pushToast({
                    tone: "info",
                    title: zh ? "正在拉起远控会话" : "Opening remote session",
                    message: zh
                      ? "对方远控策略为「每次询问」，已为您建立远控连接，请在手机确认后进入应用。"
                      : "Peer requires remote approval; opening remote session so you can approve on the phone.",
                  });
                } else {
                  pushToast({
                    tone: "warn",
                    title: zh ? "应用直达未完成，正在打开远控" : "App deep-link unavailable; opening remote",
                    message: collaborationFailure(e, zh).message,
                  });
                }
              }
              const peer = peers.find((p) => p.device_id === deviceId);
              onOpenRemotePeer?.(deviceId, peer?.addresses?.[0]);
            })();
          }}
          onMediaControl={(device_id, cmd, value, player_id) => {
            if (player_id) void control(() => runMedia({ device_id, player_id }, cmd, value));
          }}
          onShareFile={(id) => void shareFile(id)}
          onShareText={(id, content) =>
            void act(
              () =>
                daemonPluginAction("core.fileshare", "share_url", {
                  device_id: id,
                  is_url: false,
                  content,
                  title: "",
                  auto_open: false,
                }),
              zh ? "文本发送失败" : "Failed to share text",
              zh ? "已发出文本分享请求" : "Text sharing requested",
            )
          }
          onShareUrl={(id, url) =>
            void act(
              () =>
                daemonPluginAction("core.fileshare", "share_url", {
                  device_id: id,
                  is_url: true,
                  content: url,
                  title: url,
                  auto_open: false,
                }),
              zh ? "链接发送失败" : "Failed to share link",
              zh ? "已发出链接分享请求" : "Link sharing requested",
            )
          }
        />
      )}
    </div>
  );
}
