import {
  defaultClientSettings,
  type AdminHealthItem,
  type AdminOverviewResponse,
  type AdminSettingsPatch,
  type AuditLogEntry,
  type AuthorizedClient,
  type ClientSettings,
  type HostAdminAdapter,
  type HudDisplayMode,
  type LocalAudioDevicesDto,
  type LocalCameraDto,
  type PersistedHostSettings,
  type PinStatusSnapshot,
  type ScenePresetId,
  type UnifiedHostCardDto,
} from "@prismlink/ui";

export interface LocalHostServiceStatus {
  running: boolean;
  adminPort: number | null;
  managedBy: "systemd-user" | "child-process" | "external" | "stopped";
}

export interface SessionIpcEvent {
  ev:
    | "ready"
    | "connecting"
    | "pin_required"
    | "pin_rejected"
    | "handshake_accepted"
    | "stream_started"
    | "file_progress"
    | "file_completed"
    | "file_failed"
    | "camera_state"
    | "power_result"
    | "error"
    | "disconnected";
  target?: string;
  host_name?: string;
  fingerprint?: string;
  reason?: string;
  retry_after_secs?: number | null;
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
}

export interface LaunchSessionPayload {
  target: string;
  candidateAddrs: string[];
  udpPort: number;
  hostId: string | null;
  hostName: string | null;
  preset: ScenePresetId;
  pin: string | null;
  theme: "dark" | "light";
  locale: "zh-CN" | "en";
  hudMode: HudDisplayMode;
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

export async function listenSessionEvents(
  handler: (ev: SessionIpcEvent) => void,
): Promise<() => void> {
  if (!isTauriRuntime()) {
    return () => {};
  }
  const { listen } = await import("@tauri-apps/api/event");
  const unlisten = await listen<SessionIpcEvent>("prismlink://session-event", (event) => {
    handler(event.payload);
  });
  return unlisten;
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

export async function listDiscoveredHosts(): Promise<UnifiedHostCardDto[]> {
  if (!isTauriRuntime()) {
    return PREVIEW_HOSTS;
  }
  return tauriInvoke<UnifiedHostCardDto[]>("list_hosts");
}

export interface UpdateKnownHostPayload {
  hostId: string;
  displayName?: string;
  address: string;
  tcpPort: number;
  udpPort: number;
  wolMac?: string | null;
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
            primaryTcpAddr: `${params.address}:${params.tcpPort}`,
            udpPort: params.udpPort,
            wolMac: params.wolMac || undefined,
          }
        : h,
    );
  }
  return tauriInvoke<UnifiedHostCardDto[]>("update_known_host", { params });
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

export async function launchNativeSession(params: LaunchSessionPayload): Promise<void> {
  if (!isTauriRuntime()) {
    throw new Error("Preview mode: launch inside PrismLink Desktop Launcher to stream natively.");
  }
  await tauriInvoke("start_session", { params });
}

export async function submitSessionPin(pin: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("submit_session_pin", { pin });
}

export async function sendSessionFile(path: string): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("send_session_file", { path });
}

export async function cancelSessionFile(transferId: number): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("cancel_session_file", { transferId });
}

export async function toggleSessionCamera(enabled: boolean): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("toggle_session_camera", { enabled });
}

export async function cancelNativeSession(): Promise<void> {
  if (!isTauriRuntime()) return;
  await tauriInvoke("cancel_session");
}

export async function getClientSettings(): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    try {
      const raw = localStorage.getItem(PREVIEW_SETTINGS_KEY);
      if (raw) {
        return { ...defaultClientSettings(), ...(JSON.parse(raw) as Partial<ClientSettings>) };
      }
    } catch {
      // ignore
    }
    return defaultClientSettings();
  }
  return tauriInvoke<ClientSettings>("get_client_settings");
}

export async function saveClientSettings(settings: ClientSettings): Promise<ClientSettings> {
  if (!isTauriRuntime()) {
    try {
      localStorage.setItem(PREVIEW_SETTINGS_KEY, JSON.stringify(settings));
    } catch {
      // ignore
    }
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

export async function getLocalHostStatus(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    return { running: true, adminPort: 48992, managedBy: "systemd-user" };
  }
  return tauriInvoke<LocalHostServiceStatus>("local_host_status");
}

export async function startLocalHostService(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    return { running: true, adminPort: 48992, managedBy: "systemd-user" };
  }
  return tauriInvoke<LocalHostServiceStatus>("start_local_host");
}

export async function stopLocalHostService(): Promise<LocalHostServiceStatus> {
  if (!isTauriRuntime()) {
    return { running: false, adminPort: null, managedBy: "stopped" };
  }
  return tauriInvoke<LocalHostServiceStatus>("stop_local_host");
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
      listDevices: async (): Promise<AuthorizedClient[]> => [
        {
          client_id: "pl-3e88a102-9b44-41c0-88d2-90ff12a7e511",
          client_name: "Studio-MacBookPro",
          ed25519_pubkey_hex: "0123456789abcdef",
          trust_source: "TailscaleWhoIs",
        },
        {
          client_id: "pl-aa91d204-21f4-4c09-a201-77bc3180f219",
          client_name: "Pixel-9-Pro",
          ed25519_pubkey_hex: "fedcba9876543210",
          trust_source: "PairingPin",
        },
      ],
      revokeDevice: async () => true,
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
  };
}
