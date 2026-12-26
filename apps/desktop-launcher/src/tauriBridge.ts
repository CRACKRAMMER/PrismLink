import {
  defaultClientSettings,
  type AdminHealthItem,
  type AdminOverviewResponse,
  type AdminSettingsPatch,
  type AppUpdateCheckResult,
  type AuditLogEntry,
  type AuthorizedClient,
  type ChatLogEntry,
  type ClientSettings,
  type ClipboardHotkeyStatus,
  type HostAdminAdapter,
  type HudDisplayMode,
  type LocalAudioDevicesDto,
  type LocalCameraDto,
  type LocalMonitorDto,
  type MacosAccessibilityDto,
  type PendingApprovalInfo,
  type PersistedHostSettings,
  type PinStatusSnapshot,
  type RoomChatSnapshot,
  type ScenePresetId,
  type SessionPermissionsDto,
  type UnifiedHostCardDto,
} from "@prismlink/ui";
import launcherPackage from "../package.json";

export const LAUNCHER_VERSION =
  typeof __PRISMLINK_VERSION__ === "string" && __PRISMLINK_VERSION__.trim()
    ? __PRISMLINK_VERSION__.trim()
    : launcherPackage.version;

export interface LocalHostServiceStatus {
  running: boolean;
  adminPort: number | null;
  managedBy: "systemd-user" | "child-process" | "external" | "stopped";
}

export interface LauncherActiveSessionInfo {
  sessionId: string;
  hostName: string;
  target: string;
  hostKey?: string;
  state?: "connecting" | "connected";
}

export interface SessionIpcEvent {
  session_id?: string;
  ev:
    | "ready"
    | "connecting"
    | "pin_required"
    | "pin_rejected"
    | "pending_approval"
    | "approval_denied"
    | "handshake_accepted"
    | "session_permissions_updated"
    | "reconnecting"
    | "reconnected"
    | "stream_started"
    | "file_progress"
    | "file_completed"
    | "file_failed"
    | "camera_state"
    | "power_result"
    | "show_launcher"
    | "error"
    | "disconnected";
  target?: string;
  host_name?: string;
  fingerprint?: string;
  unattended_password_accepted?: boolean;
  reason?: string;
  retry_after_secs?: number | null;
  attempt?: number;
  max_attempts?: number;
  retry_in_secs?: number;
  link_profile?: string;
  rtt_ms?: number;
  derp_region?: string | null;
  code?: string;
  message?: string;
  transfer_id?: number;
  filename?: string;
  bytes?: number;
  total?: number;
  saved_path?: string;
  enabled?: boolean;
  allow_keyboard_mouse?: boolean;
  allow_gamepad?: boolean;
  allow_clipboard?: boolean;
  allow_file_transfer?: boolean;
  allow_remote_power?: boolean;
  view_only?: boolean;
}

export interface LaunchSessionPayload {
  sessionId?: string;
  target: string;
  candidateAddrs: string[];
  preferredIp?: string | null;
  udpPort: number;
  hostId: string | null;
  hostName: string | null;
  preset: ScenePresetId;
  pin: string | null;
  unattendedPassword?: string | null;
  appId?: string | null;
  theme: "dark" | "light";
  locale: "zh-CN" | "en";
  hudMode: HudDisplayMode;
  keepLauncherOpen?: boolean;
  settings?: ClientSettings;
}

const PREVIEW_SETTINGS_KEY = "prismlink-preview-client-settings-v7";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

async function tauriInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke } = await import("@tauri-apps/api/core");
  return invoke<T>(cmd, args);
}

function hasTauriEventBridge(): boolean {
  if (typeof window === "undefined") return false;
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { transformCallback?: unknown; invoke?: unknown };
    __TAURI_EVENT_PLUGIN_INTERNALS__?: { unregisterListener?: unknown };
  };
  return (
    typeof win.__TAURI_INTERNALS__?.transformCallback === "function" &&
    typeof win.__TAURI_INTERNALS__?.invoke === "function" &&
    typeof win.__TAURI_EVENT_PLUGIN_INTERNALS__?.unregisterListener === "function"
  );
}

async function safeTauriListen<T>(
  eventName: string,
  handler: (payload: T) => void,
): Promise<() => void> {
  if (!hasTauriEventBridge()) {
    return () => {};
  }
  try {
    const { listen } = await import("@tauri-apps/api/event");
    const unlisten = await listen<T>(eventName, (event) => {
      handler(event.payload);
    });
    return () => {
      if (!hasTauriEventBridge()) return;
      try {
        unlisten();
      } catch {
        // Ignore teardown races if the host runtime or test fixture cleared Tauri internals.
      }
    };
  } catch {
    return () => {};
  }
}

export async function listenSessionEvents(
  handler: (ev: SessionIpcEvent) => void,
): Promise<() => void> {
  return safeTauriListen<SessionIpcEvent>("prismlink://session-event", handler);
}

export async function setTrayLocale(locale: "zh-CN" | "en"): Promise<void> {
  if (!hasTauriEventBridge()) return;
  const { emit } = await import("@tauri-apps/api/event");
  await emit("prismlink-tray-locale", locale);
}

const trayActions = ["toggle_host", "pin_qr", "collaboration", "toggle_sync", "media_previous", "media_play", "media_next"] as const;
export type TrayAction = (typeof trayActions)[number];

export interface HostAccessNotice {
  kind: "pair" | "approve" | "connected";
  name: string;
  address: string;
  remaining_secs: number;
}

export async function listenHostAccess(
  handler: (notice: HostAccessNotice) => void,
): Promise<() => void> {
  return safeTauriListen<HostAccessNotice>("prismlink://host-access", handler);
}

export async function listenTrayActions(
  handler: (action: TrayAction) => void,
): Promise<() => void> {
  return safeTauriListen<string>("prismlink-tray-action", (payload) => {
    if (trayActions.some((a) => a === payload)) {
      handler(payload as TrayAction);
    }
  });
}

const PREVIEW_HOSTS: UnifiedHostCardDto[] = [
  {
    hostId: "pl-7a4b9c12-e8f1-4092-9c31-01ab884f2e10",
    shortFingerprint: "7A4B-9C12",
    displayName: "Linux-Desktop",
    platformOs: "linux",
    linkKind: "lan",
    rttMs: 0.4,
    primaryTcpAddr: "192.168.1.100:48989",
    udpPort: 48990,
    candidateAddrs: ["192.168.1.100"],
    wolMac: "02:00:00:00:00:01",
    online: true,
    paired: true,
  },
  {
    hostId: "pl-3e88a102-9b44-41c0-88d2-90ff12a7e511",
    shortFingerprint: "3E88-A102",
    displayName: "Studio-MacBookPro",
    platformOs: "macos",
    linkKind: "tailscale_p2p",
    rttMs: 14.2,
    primaryTcpAddr: "100.88.12.34:48989",
    udpPort: 48990,
    candidateAddrs: ["100.88.12.34"],
    online: true,
    paired: true,
  },
  {
    hostId: "pl-9c10fe44-1a20-48aa-b071-11cc83d92201",
    shortFingerprint: "9C10-FE44",
    displayName: "LivingRoom-RTX",
    platformOs: "windows",
    linkKind: "offline",
    primaryTcpAddr: "192.168.1.18:48989",
    udpPort: 48990,
    candidateAddrs: ["192.168.1.18"],
    wolMac: "02:00:00:00:00:02",
    online: false,
    paired: true,
  },
];

export async function listDiscoveredHosts(
  enableLanMdns = true,
  includeSelf = false,
): Promise<UnifiedHostCardDto[]> {
  if (!isTauriRuntime()) {
    return PREVIEW_HOSTS;
  }
  return tauriInvoke<UnifiedHostCardDto[]>("list_hosts", { enableLanMdns, includeSelf });
}

export interface UpdateKnownHostPayload {
  hostId: string;
  displayName?: string;
  customAlias?: string;
  tags?: string[];
  favorite?: boolean;
  notes?: string;
  address?: string;
  tcpPort?: number;
  udpPort?: number;
  wolMac?: string | null;
  preferredIp?: string;
}

export async function updateKnownHost(
  params: UpdateKnownHostPayload,
): Promise<UnifiedHostCardDto[]> {
  if (!isTauriRuntime()) {
    return PREVIEW_HOSTS.map((h) =>
      h.hostId === params.hostId
        ? {
            ...h,
            displayName: params.displayName?.trim() || h.displayName,
            customAlias: params.customAlias !== undefined ? params.customAlias : h.customAlias,
            tags: params.tags !== undefined ? params.tags : h.tags,
            favorite: params.favorite !== undefined ? params.favorite : h.favorite,
            notes: params.notes !== undefined ? params.notes : h.notes,
            primaryTcpAddr:
              params.address && params.tcpPort
                ? `${params.address.includes(":") && !params.address.startsWith("[") ? `[${params.address}]` : params.address}:${params.tcpPort}`
                : h.primaryTcpAddr,
            udpPort: params.udpPort || h.udpPort,
            wolMac: params.wolMac !== undefined ? params.wolMac || undefined : h.wolMac,
            preferredIp:
              params.preferredIp !== undefined
                ? params.preferredIp.trim() || null
                : h.preferredIp,
          }
        : h,
    );
  }
  return tauriInvoke<UnifiedHostCardDto[]>("update_known_host", {
    params: {
      ...params,
      address: params.address ?? "",
      tcpPort: params.tcpPort ?? 0,
      udpPort: params.udpPort ?? 0,
    },
  });
}

export async function removeKnownHost(hostId: string): Promise<UnifiedHostCardDto[]> {
  if (!isTauriRuntime()) {
    return PREVIEW_HOSTS.filter((h) => h.hostId !== hostId);
  }
  return tauriInvoke<UnifiedHostCardDto[]>("remove_known_host", { hostId });
}

export async function wakeHostByMac(mac: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("wake_host", { mac });
}

export async function launchNativeSession(params: LaunchSessionPayload): Promise<string> {
  if (!isTauriRuntime()) {
    throw new Error("Preview mode: launch inside PrismLink Desktop Launcher to stream natively.");
  }
  return tauriInvoke<string>("start_session", { params });
}

export async function submitSessionPin(pin: string, sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("submit_session_pin", { pin, sessionId: sessionId ?? null });
}

export async function submitSessionPassword(password: string, sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("submit_session_password", { password, sessionId: sessionId ?? null });
}

export async function listActiveSessions(): Promise<LauncherActiveSessionInfo[]> {
  if (!isTauriRuntime()) return [];
  return tauriInvoke<LauncherActiveSessionInfo[]>("list_active_sessions");
}

export async function sendSessionFile(path: string, sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("send_session_file", { path, sessionId: sessionId ?? null });
}

export async function cancelSessionFile(transferId: number, sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("cancel_session_file", { transferId, sessionId: sessionId ?? null });
}

export async function toggleSessionCamera(enabled: boolean, sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("toggle_session_camera", { enabled, sessionId: sessionId ?? null });
}

export async function focusNativeSession(sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("focus_session", { sessionId: sessionId ?? null });
}

export async function cancelNativeSession(sessionId?: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("cancel_session", { sessionId: sessionId ?? null });
}

export async function checkAppUpdate(
  includePrerelease = false,
  mode = "desktop",
): Promise<AppUpdateCheckResult> {
  if (!isTauriRuntime()) {
    return {
      current_version: LAUNCHER_VERSION,
      latest_version: null,
      has_update: false,
      status: "up_to_date",
      platform: "preview",
      mode,
      checked_at: new Date().toISOString(),
    };
  }
  return tauriInvoke<AppUpdateCheckResult>("check_app_update", {
    mode,
    includePrerelease,
  });
}

export async function getClientSettings(): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    const defaults = defaultClientSettings();
    try {
      const raw = localStorage.getItem(PREVIEW_SETTINGS_KEY);
      if (raw) {
        const parsed = JSON.parse(raw) as Partial<ClientSettings>;
        return {
          ...defaults,
          ...parsed,
          video: { ...defaults.video, ...(parsed.video ?? {}) },
          session: { ...defaults.session, ...(parsed.session ?? {}) },
          audio: { ...defaults.audio, ...(parsed.audio ?? {}) },
          camera: { ...defaults.camera, ...(parsed.camera ?? {}) },
          clipboard: { ...defaults.clipboard, ...(parsed.clipboard ?? {}) },
          file_transfer: { ...defaults.file_transfer, ...(parsed.file_transfer ?? {}) },
          input: { ...defaults.input, ...(parsed.input ?? {}) },
          hotkeys: { ...defaults.hotkeys, ...(parsed.hotkeys ?? {}) },
          notifications: { ...defaults.notifications!, ...(parsed.notifications ?? {}) },
          ui: { ...defaults.ui, ...(parsed.ui ?? {}) },
        };
      }
    } catch {
      // ignore
    }
    return defaults;
  }
  return tauriInvoke<ClientSettings>("get_client_settings");
}

export async function saveClientSettings(settings: ClientSettings): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    localStorage.setItem(PREVIEW_SETTINGS_KEY, JSON.stringify(settings));
    return settings;
  }
  return tauriInvoke<ClientSettings>("save_client_settings", { settings });
}

export async function exportClientSettings(): Promise<string> {
  if (!isTauriRuntime()) {
    return JSON.stringify(await getClientSettings(), null, 2);
  }
  return tauriInvoke<string>("export_client_settings");
}

export async function importClientSettings(raw: string): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    const parsed = { ...defaultClientSettings(), ...(JSON.parse(raw) as Partial<ClientSettings>) };
    return saveClientSettings(parsed);
  }
  return tauriInvoke<ClientSettings>("import_client_settings", { raw });
}

export async function resetClientSettings(): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    return saveClientSettings(defaultClientSettings());
  }
  return tauriInvoke<ClientSettings>("reset_client_settings");
}

export async function listLocalAudioDevices(): Promise<LocalAudioDevicesDto> {
  if (!isTauriRuntime()) {
    return {
      outputs: ["alsa_output.pci-0000_c1_00.6.analog-stereo", "bluez_output.WH-1000XM5"],
      inputs: ["alsa_input.pci-0000_c1_00.6.analog-stereo", "usb_mic.Shure-MV7"],
    };
  }
  return tauriInvoke<LocalAudioDevicesDto>("list_local_audio_devices");
}

export async function listLocalCameras(): Promise<LocalCameraDto[]> {
  if (!isTauriRuntime()) {
    return [
      {
        id: "synthetic_test",
        name: "Synthetic Color-Bar Test Source (720p30 SMPTE)",
        synthetic: true,
      },
    ];
  }
  return tauriInvoke<LocalCameraDto[]>("list_local_cameras");
}

export async function getAppVersion(): Promise<string> {
  if (!isTauriRuntime()) return LAUNCHER_VERSION;
  try {
    const mod = await import("@tauri-apps/api/app");
    const ver = await mod.getVersion();
    if (ver && ver.trim().length > 0) return ver.trim();
  } catch {
    // Fall back to build-time package.json version
  }
  return LAUNCHER_VERSION;
}

export async function listLocalMonitors(): Promise<LocalMonitorDto[]> {
  if (!isTauriRuntime()) {
    return [
      {
        id: "display:0:Built-in Retina Display",
        index: 0,
        name: "Built-in Retina Display",
        width: 3024,
        height: 1964,
        refresh_rate_hz: 120,
        x: 0,
        y: 0,
        scale_factor: 2,
        is_primary: true,
        is_current: true,
      },
      {
        id: "display:1:DELL U2723QE",
        index: 1,
        name: "DELL U2723QE",
        width: 3840,
        height: 2160,
        refresh_rate_hz: 60,
        x: 1512,
        y: 0,
        scale_factor: 2,
        is_primary: false,
        is_current: false,
      },
    ];
  }
  return tauriInvoke<LocalMonitorDto[]>("list_local_monitors");
}

export async function checkMacosAccessibility(): Promise<MacosAccessibilityDto> {
  if (!isTauriRuntime()) {
    return { supported: false, granted: true };
  }
  return tauriInvoke<MacosAccessibilityDto>("check_macos_accessibility");
}

export async function requestMacosAccessibility(): Promise<MacosAccessibilityDto> {
  if (!isTauriRuntime()) {
    return { supported: false, granted: true };
  }
  return tauriInvoke<MacosAccessibilityDto>("request_macos_accessibility");
}

export async function resetMacosAccessibility(): Promise<MacosAccessibilityDto> {
  if (!isTauriRuntime()) {
    return { supported: false, granted: true };
  }
  return tauriInvoke<MacosAccessibilityDto>("reset_macos_accessibility");
}

let previewLocalHostRunning =
  typeof window !== "undefined" &&
  (window.location.hash.includes("host=on") || window.location.hash.startsWith("#admin="));
let previewHostAutostart = false;

export async function getLocalHostStatus(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    return previewLocalHostRunning
      ? { running: true, adminPort: 48992, managedBy: "systemd-user" }
      : { running: false, adminPort: null, managedBy: "stopped" };
  }
  return tauriInvoke<LocalHostServiceStatus>("local_host_status");
}

export async function startLocalHostService(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    previewLocalHostRunning = true;
    return { running: true, adminPort: 48992, managedBy: "systemd-user" };
  }
  return tauriInvoke<LocalHostServiceStatus>("start_local_host");
}

export async function stopLocalHostService(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    previewLocalHostRunning = false;
    return { running: false, adminPort: null, managedBy: "stopped" };
  }
  return tauriInvoke<LocalHostServiceStatus>("stop_local_host");
}

export async function getHostAutostart(): Promise<boolean> {
  if (!isTauriRuntime()) {
    return previewHostAutostart;
  }
  return tauriInvoke<boolean>("get_host_autostart");
}

export async function setHostAutostart(enabled: boolean): Promise<boolean> {
  if (!isTauriRuntime()) {
    previewHostAutostart = enabled;
    return enabled;
  }
  return tauriInvoke<boolean>("set_host_autostart", { enabled });
}

export function createLocalHostAdminAdapter(): HostAdminAdapter {
  if (!isTauriRuntime()) {
    let pinActive = true;
    let currentPin = "482910";
    let settings: PersistedHostSettings = {
      host_name: "Arch-Workstation",
      ui_language: "zh-CN",
      log_level: "info",
      autostart_enabled: false,
      start_minimized_tray: true,
      bind_ip: "0.0.0.0",
      tcp_port: 48989,
      udp_port: 48990,
      web_port: 48991,
      admin_port: 48992,
      enable_mdns: true,
      enable_tailscale_discovery: true,
      require_pin_always: false,
      enable_webrtc_gateway: true,
      web_tls_cert: null,
      web_tls_key: null,
      max_bitrate_kbps: 150000,
      fec_mode: "auto",
      fec_min_parity_percent: 10,
      link_profile_override: "auto",
      mtu_override: null,
      wayland_backend: "auto",
      selected_display_id: 0,
      virtual_display_enabled: false,
      virtual_display_width: 2560,
      virtual_display_height: 1440,
      virtual_display_refresh_hz: 120,
      virtual_display_hdr: false,
      forced_encoder: "auto",
      sw_preset: "ultrafast",
      sw_threads: 0,
      sw_rate_control: "cbr",
      sw_crf: 23,
      sw_vbv_ms: 40,
      hw_low_latency: true,
      static_frame_downclock: true,
      lock_on_disconnect: false,
      privacy_black_screen: false,
      preferred_audio_device: null,
      mute_host_on_connect: false,
      virtual_mic_enabled: true,
      virtual_camera_enabled: true,
      allow_keyboard_mouse: true,
      allow_gamepad: true,
      gamepad_emulation: "dualsense",
      clipboard_enabled: true,
      clipboard_direction: "bidirectional",
      clipboard_max_mb: 16,
      file_transfer_enabled: true,
      file_save_dir: "/home/user/Downloads/PrismLink-Received",
      file_max_mb: 2048,
      file_rate_limit_mbps: 25,
      global_prep_cmd: null,
      global_undo_cmd: null,
      apps: [{ id: "desktop", name: "Desktop", launch_cmd: null, prep_cmd: null, undo_cmd: null, working_dir: null }],
    };

    const mockAudit: AuditLogEntry[] = [
      {
        timestamp_unix: Math.floor(Date.now() / 1000) - 42,
        event: "connected",
        client_name: "Studio-MacBookPro",
        client_id: "pl-3e88a102",
        peer_addr: "192.168.1.42:54112",
        link_profile: "LanDirect",
        detail: "H264 1920x1080@60fps 40Mbps",
      },
      {
        timestamp_unix: Math.floor(Date.now() / 1000) - 180,
        event: "file_transfer",
        client_name: "Studio-MacBookPro",
        client_id: "pl-3e88a102",
        peer_addr: "192.168.1.42:54112",
        link_profile: "LanDirect",
        detail: "design-spec.pdf (4.2 MB, SHA-256 OK)",
      },
    ];

    const mockOverview = (): AdminOverviewResponse => ({
      host_id: "pl-7a4b9c12-e8f1-4092-9c31-01ab884f2e10",
      short_fingerprint: "7A4B-9C12",
      host_name: settings.host_name,
      platform_os: "linux",
      bind_ip: settings.bind_ip,
      tcp_port: settings.tcp_port,
      udp_port: settings.udp_port,
      admin_port: settings.admin_port,
      web_enabled: settings.enable_webrtc_gateway,
      web_port: settings.web_port,
      web_is_https: Boolean(settings.web_tls_cert && settings.web_tls_key),
      web_url: settings.enable_webrtc_gateway ? `http://192.168.1.10:${settings.web_port}` : null,
      local_addrs: ["192.168.1.10", "100.88.12.10"],
      tailscale_ip: "100.88.12.10",
      tailscale_state: "Running",
      tailscale_derp_region: null,
      require_pin_always: settings.require_pin_always,
      unattended_password_configured: Boolean(settings.unattended_password_configured),
      pending_approvals: [],
      virtual_display_supported: true,
      active_virtual_display_id: null,
      virtual_camera_supported: true,
      virtual_camera_frames: 420,
      displays: [
        {
          display_id: 0,
          name: "DP-1 Primary 2560x1440",
          width: 2560,
          height: 1440,
          refresh_mhz: 120000,
          primary: true,
          hdr_capable: true,
          virtual_display: false,
        },
      ],
      audio_outputs: ["alsa_output.pci-0000_c1_00.6.analog-stereo"],
      active_sessions: [
        {
          session_id: "90418273",
          client_name: "Studio-MacBookPro",
          peer_addr: "192.168.1.42:54112",
          link_profile: "LanDirect",
          transport: "native-udp",
          connected_since_unix: Math.floor(Date.now() / 1000) - 180,
        },
      ],
      web_active_peers: 0,
      hardware_codecs: ["H.264", "HEVC", "AV1"],
      supports_hw_444: false,
      supports_sw_444: true,
      settings: { ...settings },
    });
    let mockDevices: AuthorizedClient[] = [
      {
        client_id: "pl-3e88a102-9b44-41c0-88d2-90ff12a7e511",
        client_name: "Studio-MacBookPro",
        ed25519_pubkey_hex: "0123456789abcdef",
        trust_source: "TailscaleWhoIs",
        allow_auto_unlock: true,
        skip_approval: true,
      },
      {
        client_id: "pl-aa91d204-21f4-4c09-a201-77bc3180f219",
        client_name: "Pixel-9-Pro",
        ed25519_pubkey_hex: "fedcba9876543210",
        trust_source: "PairingPin",
        allow_auto_unlock: false,
        skip_approval: true,
      },
    ];
    let mockRoomChat: ChatLogEntry[] = [
      {
        message_id: 1,
        sender_name: "Studio-MacBookPro",
        sender_session_id: "90418273",
        from_host: false,
        text: "Connected — testing broadcast room chat",
        timestamp_unix: Math.floor(Date.now() / 1000) - 60,
      },
    ];
    let mockNextMsgId = 2;
    return {
      getOverview: async () => mockOverview(),
      getPinStatus: async (): Promise<PinStatusSnapshot> => ({
        active: pinActive,
        consumed: !pinActive,
        pin: pinActive ? currentPin : null,
        remaining_secs: pinActive ? 48 : 0,
        total_ttl_secs: 60,
        expires_unix_secs: Math.floor(Date.now() / 1000) + 48,
        qr_payload: pinActive
          ? `prismlink://pair?v=1&hid=ekucEujxQJKcMQGriE8uEA&name=${encodeURIComponent(settings.host_name)}&addrs=192.168.1.10,100.88.12.10&pin=${currentPin}`
          : null,
        web_qr_payload:
          pinActive && settings.enable_webrtc_gateway
            ? `http://192.168.1.10:${settings.web_port}/#pin=${currentPin}`
            : null,
      }),
      issuePin: async (): Promise<PinStatusSnapshot> => {
        pinActive = true;
        currentPin = String(Math.floor(100000 + Math.random() * 900000));
        return {
          active: true,
          consumed: false,
          pin: currentPin,
          remaining_secs: 60,
          total_ttl_secs: 60,
          expires_unix_secs: Math.floor(Date.now() / 1000) + 60,
          qr_payload: `prismlink://pair?v=1&hid=ekucEujxQJKcMQGriE8uEA&name=${encodeURIComponent(settings.host_name)}&addrs=192.168.1.10,100.88.12.10&pin=${currentPin}`,
          web_qr_payload: settings.enable_webrtc_gateway
            ? `http://192.168.1.10:${settings.web_port}/#pin=${currentPin}`
            : null,
        };
      },
      listDevices: async (): Promise<AuthorizedClient[]> => mockDevices.map((d) => ({ ...d })),
      updateDevicePolicy: async (clientId, patch): Promise<AuthorizedClient> => {
        let updated: AuthorizedClient | null = null;
        mockDevices = mockDevices.map((d) => {
          if (d.client_id !== clientId) return d;
          updated = {
            ...d,
            ...(patch.allow_auto_unlock !== undefined
              ? { allow_auto_unlock: patch.allow_auto_unlock }
              : {}),
            ...(patch.skip_approval !== undefined ? { skip_approval: patch.skip_approval } : {}),
            ...(patch.client_name !== undefined && patch.client_name.trim()
              ? { client_name: patch.client_name.trim() }
              : {}),
          };
          return updated;
        });
        if (!updated) throw new Error("Device not found");
        return updated;
      },
      revokeDevice: async (id) => {
        mockDevices = mockDevices.filter((d) => d.client_id !== id);
        return true;
      },
      disconnectSession: async () => true,
      getHealth: async (): Promise<AdminHealthItem[]> => [
        {
          component: "kde-restricted-desktop-entry",
          title: "KDE Plasma 6 Prompt-Free Capture",
          ok: true,
          severity: "ok",
          detail: "System .desktop entry installed (P1 prompt-free KDE active)",
          fix_guide: null,
          fix_command: null,
        },
        {
          component: "hardware-encoder",
          title: "GPU Hardware Encoding",
          ok: true,
          severity: "ok",
          detail: "Active codecs: H.264, HEVC, AV1 · 4:4:4 mode: SW 4:4:4 (Sharp Text)",
          fix_guide: null,
          fix_command: null,
        },
        {
          component: "virtual-microphone",
          title: "Virtual Microphone & Virtual Camera",
          ok: true,
          severity: "ok",
          detail: "PipeWire Virtual Microphone & PrismLink Virtual Camera ready",
          fix_guide: null,
          fix_command: null,
        },
      ],
      updateSettings: async (patch: AdminSettingsPatch) => {
        settings = { ...settings, ...(patch as Partial<PersistedHostSettings>) };
        return mockOverview();
      },
      getAuditLog: async () => mockAudit,
      exportConfig: async () => JSON.stringify(settings, null, 2),
      importConfig: async (raw) => {
        settings = { ...settings, ...(JSON.parse(raw) as Partial<PersistedHostSettings>) };
        return mockOverview();
      },
      resetConfig: async () => mockOverview(),
      sendFileToSession: async (_path, sid) => ({
        transfer_started: true,
        session_id: sid ?? "90418273",
        sha256: "e3b0c44298fc1c149afbf4c8996fb924",
      }),
      setUnattendedPassword: async (password) => {
        const configured = Boolean(password && password.length > 0);
        settings = { ...settings, unattended_password_configured: configured };
        return { unattended_password_configured: configured };
      },
      listApprovals: async () => [],
      decideApproval: async () => ({ decided: true }),
      updateSessionPermissions: async (_sid, perms) => ({
        allow_keyboard_mouse: perms.allow_keyboard_mouse ?? true,
        allow_gamepad: perms.allow_gamepad ?? true,
        allow_clipboard: perms.allow_clipboard ?? true,
        allow_file_transfer: perms.allow_file_transfer ?? true,
        allow_remote_power: perms.allow_remote_power ?? false,
        view_only: perms.view_only ?? false,
      }),
      grantControl: async () => true,
      checkAppUpdate: async (includePre) => checkAppUpdate(Boolean(includePre), "host"),
      listSessionChat: async () => mockRoomChat.map((m) => ({ ...m })),
      sendSessionChat: async (_sid, text) => {
        const entry: ChatLogEntry = {
          message_id: mockNextMsgId++,
          sender_name: settings.host_name,
          sender_session_id: null,
          from_host: true,
          text,
          timestamp_unix: Math.floor(Date.now() / 1000),
        };
        mockRoomChat = [...mockRoomChat, entry];
        return entry;
      },
      listRoomChat: async (): Promise<RoomChatSnapshot> => ({
        messages: mockRoomChat.map((m) => ({ ...m })),
        participants: mockOverview().active_sessions.map((s) => ({
          session_id: s.session_id,
          client_name: s.client_name,
          transport: s.transport,
          is_controller: s.is_controller ?? true,
        })),
        idle_clear_secs: 300,
      }),
      sendRoomChat: async (text) => {
        const entry: ChatLogEntry = {
          message_id: mockNextMsgId++,
          sender_name: settings.host_name,
          sender_session_id: null,
          from_host: true,
          text,
          timestamp_unix: Math.floor(Date.now() / 1000),
        };
        mockRoomChat = [...mockRoomChat, entry];
        return entry;
      },
      clearRoomChat: async () => {
        const cleared = mockRoomChat.length;
        mockRoomChat = [];
        return { cleared };
      },
    };
  }

  const proxy = <T,>(method: string, path: string, body?: unknown) =>
    tauriInvoke<T>("local_admin_request", {
      method,
      path,
      body: body !== undefined ? (typeof body === "string" ? body : JSON.stringify(body)) : null,
    });

  return {
    getOverview: () => proxy<AdminOverviewResponse>("GET", "/admin/api/overview"),
    getPinStatus: () => proxy<PinStatusSnapshot>("GET", "/admin/api/pin"),
    issuePin: () => proxy<PinStatusSnapshot>("POST", "/admin/api/pin", {}),
    listDevices: () => proxy<AuthorizedClient[]>("GET", "/admin/api/devices"),
    updateDevicePolicy: (id, patch) =>
      proxy<AuthorizedClient>("PATCH", `/admin/api/devices/${encodeURIComponent(id)}`, patch),
    revokeDevice: async (id) => {
      const r = await proxy<{ removed: boolean }>(
        "DELETE",
        `/admin/api/devices/${encodeURIComponent(id)}`,
      );
      return r.removed;
    },
    disconnectSession: async (id) => {
      const r = await proxy<{ disconnected: boolean }>(
        "POST",
        `/admin/api/sessions/${encodeURIComponent(id)}/disconnect`,
        {},
      );
      return r.disconnected;
    },
    getHealth: () => proxy<AdminHealthItem[]>("GET", "/admin/api/health"),
    updateSettings: (patch) => proxy<AdminOverviewResponse>("PATCH", "/admin/api/settings", patch),
    getAuditLog: () => proxy<AuditLogEntry[]>("GET", "/admin/api/audit"),
    exportConfig: async () => {
      const obj = await proxy<PersistedHostSettings>("GET", "/admin/api/config/export");
      return JSON.stringify(obj, null, 2);
    },
    importConfig: (rawJson) => proxy<AdminOverviewResponse>("POST", "/admin/api/config/import", rawJson),
    resetConfig: () => proxy<AdminOverviewResponse>("POST", "/admin/api/config/reset", {}),
    sendFileToSession: (path, sessionId) =>
      proxy<{ transfer_started: boolean; session_id: string; sha256: string }>(
        "POST",
        "/admin/api/files/send",
        { path, session_id: sessionId ?? null },
      ),
    setUnattendedPassword: (password) =>
      proxy<{ unattended_password_configured: boolean }>("POST", "/admin/api/password", {
        password: password ?? "",
      }),
    listApprovals: () => proxy<PendingApprovalInfo[]>("GET", "/admin/api/approvals"),
    decideApproval: (approvalId, decision) =>
      proxy<{ decided: boolean }>(
        "POST",
        `/admin/api/approvals/${encodeURIComponent(approvalId)}/decide`,
        decision,
      ),
    updateSessionPermissions: async (sessionId, permissions) => {
      const res = await proxy<{ updated: boolean; permissions: SessionPermissionsDto }>(
        "PATCH",
        `/admin/api/sessions/${encodeURIComponent(sessionId)}/permissions`,
        permissions,
      );
      return res.permissions;
    },
    grantControl: async (sessionId) => {
      const res = await proxy<{ granted: boolean }>(
        "POST",
        `/admin/api/sessions/${encodeURIComponent(sessionId)}/grant-control`,
        {},
      );
      return res.granted;
    },
    checkAppUpdate: (includePrerelease) =>
      proxy<AppUpdateCheckResult>(
        "GET",
        `/admin/api/update-check?mode=host&include_prerelease=${includePrerelease ? "1" : "0"}`,
      ),
    listSessionChat: (sessionId) =>
      proxy<ChatLogEntry[]>(
        "GET",
        `/admin/api/sessions/${encodeURIComponent(sessionId)}/chat`,
      ),
    sendSessionChat: (sessionId, text) =>
      proxy<ChatLogEntry>(
        "POST",
        `/admin/api/sessions/${encodeURIComponent(sessionId)}/chat`,
        { text },
      ),
    listRoomChat: () => proxy<RoomChatSnapshot>("GET", "/admin/api/chat"),
    sendRoomChat: (text) => proxy<ChatLogEntry>("POST", "/admin/api/chat", { text }),
    clearRoomChat: () => proxy<{ cleared: number }>("DELETE", "/admin/api/chat"),
    subscribeEvents: (onEvent) => {
      let stopped = false;
      let unlisten: (() => void) | null = null;
      void listenHostEvents((kind) => {
        if (!stopped) onEvent(kind);
      }).then((fn) => {
        if (stopped) {
          fn();
        } else {
          unlisten = fn;
        }
      });
      return () => {
        stopped = true;
        unlisten?.();
      };
    },
  };
}

export async function listenHostEvents(handler: (kind: string) => void): Promise<() => void> {
  return safeTauriListen<{ kind?: string }>("prismlink://host-event", (payload) => {
    handler(payload?.kind ?? "overview");
  });
}

export type DaemonEventKind =
  | "peers_changed"
  | "clipboard_changed"
  | "inbox_changed"
  | "media_changed"
  | "notification_changed"
  | "pairing_generation_changed"
  | "config_reloaded"
  | "host_availability_changed";

export interface DaemonEventPayload {
  event: DaemonEventKind;
}

const VALID_DAEMON_EVENTS = new Set<DaemonEventKind>([
  "peers_changed",
  "clipboard_changed",
  "inbox_changed",
  "media_changed",
  "notification_changed",
  "pairing_generation_changed",
  "config_reloaded",
  "host_availability_changed",
]);

const LEGACY_DAEMON_EVENT_MAP: Record<string, DaemonEventKind> = {
  PeersChanged: "peers_changed",
  ClipboardChanged: "clipboard_changed",
  InboxChanged: "inbox_changed",
  MediaChanged: "media_changed",
  NotificationChanged: "notification_changed",
  PairingGenerationChanged: "pairing_generation_changed",
  ConfigReloaded: "config_reloaded",
  HostAvailabilityChanged: "host_availability_changed",
};

/**
 * Normalize Rust `DaemonIpcEvent` wire payloads (`{"event":"clipboard_changed"}`) into a
 * single canonical event shape, ignoring heartbeats and unrecognized frames.
 */
export function normalizeDaemonEvent(payload: unknown): DaemonEventPayload | null {
  if (!payload || typeof payload !== "object") return null;
  const record = payload as { event?: unknown; type?: unknown };
  if (typeof record.event === "string") {
    if (VALID_DAEMON_EVENTS.has(record.event as DaemonEventKind)) {
      return { event: record.event as DaemonEventKind };
    }
    return null;
  }
  if (typeof record.type === "string" && record.type in LEGACY_DAEMON_EVENT_MAP) {
    return { event: LEGACY_DAEMON_EVENT_MAP[record.type] };
  }
  return null;
}

export async function listenDaemonEvents(handler: (event: DaemonEventPayload) => void): Promise<() => void> {
  return safeTauriListen<unknown>("prismlink:daemon-event", (payload) => {
    const normalized = normalizeDaemonEvent(payload);
    if (normalized) {
      handler(normalized);
    }
  });
}

// ---- PrismLink 2.0 Persistent User-Session Peer Daemon IPC Bridge ----

export interface CollaborationStatus {
  pairing_generation?: string | null;
  device_id?: string;
  device_name?: string;
  listen_addr?: string;
  collaboration_enabled: boolean;
  connected_peer_count: number;
}

export interface RemoteRequest {
  request_id: string;
  peer_id: string;
  peer_name: string;
  remaining_secs: number;
}

export async function showCollaborationWindow(): Promise<void> {
  if (isTauriRuntime()) await tauriInvoke("show_collaboration_window");
}

export async function openExternalUrl(url: string): Promise<void> {
  if (!isTauriRuntime()) {
    window.open(url, "_blank", "noopener,noreferrer");
    return;
  }
  await tauriInvoke("open_external_url", { url });
}

export async function daemonSetCollaboration(enabled: boolean): Promise<void> {
  await tauriInvoke("daemon_set_collaboration", { enabled });
}

export async function daemonConnectPeer(tcpAddr: string, pairingPin?: string, expectedDeviceId?: string): Promise<{device_id:string}> {
  return tauriInvoke("daemon_connect_peer", { tcpAddr, pairingPin, expectedDeviceId });
}

export async function daemonRevokePeer(deviceId: string): Promise<void> {
  await tauriInvoke("daemon_revoke_peer", { deviceId });
}

export async function daemonPickFile(): Promise<string | null> {
  return tauriInvoke("daemon_pick_file");
}

export async function daemonListApprovals(): Promise<RemoteRequest[]> {
  if (!isTauriRuntime()) return [];
  return tauriInvoke("daemon_list_pending_approvals");
}

export async function daemonResolveApproval(requestId: string, approved: boolean): Promise<{resolved: boolean}> {
  return tauriInvoke("daemon_resolve_media_approval", { requestId, approved });
}

export async function daemonGetStatus(): Promise<CollaborationStatus> {
  if (!isTauriRuntime()) {
    return { collaboration_enabled: false, connected_peer_count: 0 };
  }
  return tauriInvoke("daemon_get_status");
}

export async function daemonIssuePin(): Promise<{ pin?: string; ttl_secs?: number; addresses?: string[]; pairing_generation?: string | null }> {
  if (!isTauriRuntime()) throw new Error("Desktop app required");
  return tauriInvoke("daemon_issue_pin");
}

export async function daemonListPairedDevices(): Promise<
  Array<{
    record: {
      device_id: string;
      display_name: string;
      custom_alias?: string | null;
      platform_os: string;
      trust_source?: string;
      revoked: boolean;
      acl: import("@prismlink/ui").PerPeerAclDto;
      addresses?: string[];
      tcp_port?: number;
      last_seen_unix?: number;
    };
    connected: boolean;
    via_relay: boolean;
    last_dial_error?: string | null;
    telemetry?: import("@prismlink/ui").PeerDeviceTelemetryDto | null;
  }>
> {
  if (!isTauriRuntime()) return [];
  return tauriInvoke("daemon_list_paired_devices");
}

export async function daemonRenamePeer(deviceId: string, alias: string | null): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_rename_peer", { deviceId, alias });
}

export async function daemonSetLocalDeviceName(name: string): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_set_local_device_name", { name });
}

export async function daemonReconnectAll(): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_reconnect_all");
}

export interface DaemonConfigDto {
  listen_port: number;
  device_name: string;
  collaboration_enabled: boolean;
  clipboard_enabled: boolean;
  clipboard_hotkey: string;
  clipboard_cache_max_mb: number;
  clipboard_lan_auto_fetch_mb: number;
  clipboard_in_app_only: boolean;
  file_save_dir: string;
  file_rate_limit_mbps: number;
  discovery_mdns: boolean;
  discovery_tailscale: boolean;
}

export async function daemonGetConfig(): Promise<DaemonConfigDto> {
  if (!isTauriRuntime()) {
    return {
      listen_port: 48990,
      device_name: "",
      collaboration_enabled: true,
      clipboard_enabled: true,
      clipboard_hotkey: "Ctrl+Alt+V",
      clipboard_cache_max_mb: 150,
      clipboard_lan_auto_fetch_mb: 4,
      clipboard_in_app_only: false,
      file_save_dir: "",
      file_rate_limit_mbps: 50,
      discovery_mdns: true,
      discovery_tailscale: true,
    };
  }
  return tauriInvoke("daemon_get_config");
}

export type DaemonConfigPatchDto = Partial<DaemonConfigDto>;

export interface DaemonConfigPatchResultDto {
  config: DaemonConfigDto;
  daemon_reloaded: boolean;
  daemon_reload_error: string | null;
  hotkey_status: ClipboardHotkeyStatus | null;
}

export async function daemonPatchConfig(patch: DaemonConfigPatchDto): Promise<DaemonConfigPatchResultDto> {
  if (!isTauriRuntime()) {
    const current = await daemonGetConfig();
    return {
      config: { ...current, ...patch },
      daemon_reloaded: true,
      daemon_reload_error: null,
      hotkey_status: patch.clipboard_hotkey
        ? { spec: patch.clipboard_hotkey, registered: true, backend: "preview", detail: null }
        : null,
    };
  }
  return tauriInvoke<DaemonConfigPatchResultDto>("daemon_patch_config", { patch });
}

export async function daemonUpdateConfig(config: DaemonConfigDto): Promise<DaemonConfigDto> {
  if (!isTauriRuntime()) return config;
  return tauriInvoke("daemon_update_config", { config });
}

export async function toggleClipboardPopup(): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("toggle_clipboard_popup");
}

export async function setClipboardPopupPinned(pinned: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("set_clipboard_popup_pinned", { pinned });
}

export async function getClipboardHotkeyStatus(): Promise<ClipboardHotkeyStatus> {
  if (!isTauriRuntime()) {
    return {
      spec: "Ctrl+Alt+V",
      registered: true,
      backend: "preview",
      detail: null,
    };
  }
  return tauriInvoke<ClipboardHotkeyStatus>("get_clipboard_hotkey_status");
}

export async function daemonUpdatePeerAcl(
  deviceId: string,
  acl: import("@prismlink/ui").PerPeerAclDto,
): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_update_peer_acl", { deviceId, acl });
}

export async function daemonRingPeer(deviceId: string, durationSecs = 10, stop = false): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_ring_peer", { deviceId, durationSecs, stop });
}

export async function daemonPluginAction(
  pluginId: string,
  action: string,
  params: Record<string, unknown> = {},
): Promise<unknown> {
  if (!isTauriRuntime()) return null;
  return tauriInvoke("daemon_plugin_action", { pluginId, action, params });
}

export async function daemonSuppressClipboardText(text: string): Promise<void> {
  if (!isTauriRuntime() || !text) return;
  try {
    await daemonPluginAction("core.clipboard", "suppress_text", { text });
  } catch {
    // Best-effort suppression if daemon is stopped; clipboard monitor only runs while daemon is active.
  }
}
