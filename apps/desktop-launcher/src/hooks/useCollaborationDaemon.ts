import { useCallback, useEffect, useRef, useState } from "react";
import {
  mediaAllowed,
  mediaFailure,
  selectPlayer,
  useToast,
  type ClipboardHistoryItemDto,
  type MediaCommand,
  type PairedPeerDeviceDto,
  type PeerMediaStateDto,
  type PlayerTarget,
  type SyncedNotificationDto,
} from "@prismlink/ui";
import {
  daemonGetStatus,
  daemonListApprovals,
  daemonListPairedDevices,
  daemonPickFile,
  daemonPluginAction,
  daemonSetCollaboration,
  listenDaemonEvents,
  listenTrayActions,
  showCollaborationWindow,
  type CollaborationStatus,
  type RemoteRequest,
} from "../tauriBridge";
import {
  collaborationFailure,
  mapClipboardItems,
  mapMediaStates,
  mapNotifications,
  pendingFiles,
  receivedShares,
  type PendingFile,
  type ReceivedShare,
} from "../collaboration";

export interface UseCollaborationDaemonOptions {
  zh: boolean;
  visible: boolean;
  onVisitCollaboration: () => void;
}

/**
 * Keeps background approval/file-offer toasts and tray media controls alive even when the
 * Collaboration page itself is lazy-loaded and unmounted.
 */
export function useCollaborationDaemon({
  zh,
  visible,
  onVisitCollaboration,
}: UseCollaborationDaemonOptions) {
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
  const [busy, setBusy] = useState(false);
  const [mediaBusy, setMediaBusy] = useState(false);
  const [sendingTo, setSendingTo] = useState<string | null>(null);
  const [failed, setFailed] = useState<string[]>([]);

  const epoch = useRef(0);
  const pending = useRef<Set<string>>(new Set());
  const wasVisible = useRef(visible);

  useEffect(() => {
    wasVisible.current = visible;
    if (!visible) {
      setReceived([]);
      setClips([]);
      setPlayers([]);
      setNotifications([]);
    }
  }, [visible]);

  const refresh = useCallback(async () => {
    if (visible !== wasVisible.current) return;
    const run = ++epoch.current;
    const valid = () => run === epoch.current;
    try {
      const state = await daemonGetStatus();
      if (!valid()) return;
      if (typeof state.collaboration_enabled !== "boolean") {
        throw new Error(zh ? "请重启旧版协同后台" : "Restart the older collaboration daemon");
      }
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
          action: { label: zh ? "查看请求" : "Review", onClick: onVisitCollaboration },
        });
      }
      pending.current = ids;
      setFiles(rows);
      setApprovals(approvalList);
      if (visible) {
        setPeers(
          rawPeers.map(({ record, connected, via_relay, last_dial_error, telemetry }) => ({
            ...record,
            connected,
            via_relay,
            last_dial_error,
            telemetry,
          })),
        );
      }
      if (!active || !visible) {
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
      setReceived([]);
      setFiles([]);
      setApprovals([]);
      setPeers([]);
      setPlayers([]);
      setClips([]);
      setNotifications([]);
    }
  }, [visible, zh, pushToast, onVisitCollaboration]);

  useEffect(() => {
    let active = true;
    let timer = 0;
    let debounceTimer = 0;
    const triggerDebounced = () => {
      window.clearTimeout(debounceTimer);
      debounceTimer = window.setTimeout(() => {
        if (active) void refresh();
      }, 45);
    };
    const schedule = () => {
      window.clearTimeout(timer);
      if (!active) return;
      const intervalMs = visible ? 15000 : 30000;
      timer = window.setTimeout(async () => {
        if (document.visibilityState === "visible") {
          await refresh();
        }
        schedule();
      }, intervalMs);
    };
    void refresh().then(schedule);
    let unlistenDaemonFn: (() => void) | null = null;
    void listenDaemonEvents((ev) => {
      if (!active) return;
      if (
        visible ||
        ev.event === "inbox_changed" ||
        ev.event === "peers_changed" ||
        ev.event === "host_availability_changed" ||
        ev.event === "config_reloaded"
      ) {
        triggerDebounced();
      }
    }).then((fn) => {
      if (!active) fn();
      else unlistenDaemonFn = fn;
    });
    const onVis = () => {
      if (document.visibilityState === "visible") triggerDebounced();
    };
    document.addEventListener("visibilitychange", onVis);
    return () => {
      active = false;
      ++epoch.current;
      window.clearTimeout(timer);
      window.clearTimeout(debounceTimer);
      document.removeEventListener("visibilitychange", onVis);
      unlistenDaemonFn?.();
    };
  }, [refresh, visible]);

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

  const save = useCallback(
    async (task: () => Promise<unknown>, success?: string) => {
      if (busy) return;
      setBusy(true);
      try {
        await act(task, zh ? "更改未生效" : "Change failed", success);
      } finally {
        setBusy(false);
      }
    },
    [act, busy, zh],
  );

  const toggleLock = useRef(false);
  const toggle = useCallback(async () => {
    if (toggleLock.current) return;
    toggleLock.current = true;
    setBusy(true);
    try {
      const old = await daemonGetStatus();
      if (typeof old.collaboration_enabled !== "boolean") {
        throw new Error(zh ? "请重启协同后台" : "Restart the collaboration daemon");
      }
      await daemonSetCollaboration(!old.collaboration_enabled);
      if (old.collaboration_enabled) {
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
    if (!receipt || typeof receipt !== "object" || !("confirmed" in receipt) || receipt.confirmed !== true) {
      throw new Error("timeout");
    }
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
          onVisitCollaboration();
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
    [refresh, pushToast, onVisitCollaboration, zh],
  );

  const trayRef = useRef({ target, visit: onVisitCollaboration, toggle, runMedia, control, zh });
  trayRef.current = { target, visit: onVisitCollaboration, toggle, runMedia, control, zh };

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
          if (!player?.player_id) {
            throw new Error(trayRef.current.zh ? "请先选择一个在线播放器。" : "Select an available player first.");
          }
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
          if (!device || !mediaAllowed(device.record.acl, player, command)) {
            throw new Error(
              trayRef.current.zh ? "权限不足或播放器不支持此操作。" : "Action not permitted or supported.",
            );
          }
          await trayRef.current.runMedia({ device_id: player.device_id, player_id: player.player_id }, command);
        }, true);
      }
    });
    return () => {
      stopped = true;
      void unlisten.then((stop) => stop());
    };
  }, []);

  const shareFile = useCallback(
    async (id: string) => {
      if (sendingTo) return;
      setSendingTo(id);
      try {
        const path = await daemonPickFile();
        if (path) {
          await act(
            () => daemonPluginAction("core.fileshare", "send_file", { device_id: id, path }),
            zh ? "文件传输失败" : "File transfer failed",
            zh ? "文件已发送" : "File sent",
          );
        }
      } catch (e) {
        pushToast({
          tone: "error",
          title: zh ? "无法选择文件" : "File picker unavailable",
          message: collaborationFailure(e, zh).message,
        });
      } finally {
        setSendingTo(null);
      }
    },
    [act, pushToast, sendingTo, zh],
  );

  const copyItem = useCallback(
    async (item: ClipboardHistoryItemDto) => {
      await act(
        async () => {
          await daemonPluginAction("core.clipboard", "apply_item", { item_id: item.item_id });
        },
        zh ? "复制失败" : "Failed to copy",
        zh ? "已复制到本机剪贴板" : "Copied to clipboard",
      );
    },
    [act, zh],
  );

  return {
    status,
    error,
    peers,
    clips,
    notifications,
    players,
    target,
    setTarget,
    received,
    files,
    approvals,
    busy,
    mediaBusy,
    sendingTo,
    failed,
    refresh,
    act,
    save,
    toggle,
    runMedia,
    control,
    shareFile,
    copyItem,
  };
}

export type CollaborationDaemonState = ReturnType<typeof useCollaborationDaemon>;
