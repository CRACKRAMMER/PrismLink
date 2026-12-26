import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { UnifiedSettingsCenter } from "../components/UnifiedSettingsCenter";
import { PrismUiProvider } from "../i18n";
import { presetDefaultHotkeys, type ClientSettings, type HostAdminAdapter } from "../types";

function makeSettings(overrides: Partial<ClientSettings> = {}): ClientSettings {
  return {
    active_profile_id: null,
    profiles: [],
    video: {
      preset: "custom",
      resolution_mode: "preset",
      width: 1920,
      height: 1080,
      fps: 60,
      fps_mode: "preset",
      frame_rate_mode: "dynamic_vfr",
      bitrate_kbps: 25_000,
      unlock_bitrate_limit: false,
      abr_enabled: true,
      codec: "auto",
      decoder_mode: "auto",
      render_backend: "auto",
      chroma: "yuv420",
      hdr10: false,
      display_mode: "windowed",
      target_display: null,
      vsync: true,
      frame_pacing: false,
      scale_mode: "aspect_fit",
      cursor_mode: "remote_game",
      show_performance_stats: false,
    },
    session: {
      view_only: false,
      keep_awake: true,
      auto_reconnect: true,
      reconnect_max_attempts: 5,
      reconnect_interval_secs: 3,
      optimize_game_settings: false,
      quit_app_on_disconnect: false,
      relay_server: "relay.example.com:48995",
      relay_key: null,
    },
    audio: {
      output_device: null,
      output_volume_percent: 100,
      channel_layout: "2.0",
      mute_host_speakers: false,
      mute_when_unfocused: false,
      input_device: null,
      input_gain_percent: 100,
      input_mode: "vad",
      vad_threshold_db: -38,
      aec3_enabled: true,
      noise_suppression: "medium",
      agc_enabled: true,
      hpf_enabled: false,
    },
    camera: { enabled: false, device: "", width: 1280, height: 720, fps: 30 },
    clipboard: { enabled: true, direction: "bidirectional", sync_images: true, max_item_mb: 10, rate_limit_mbps: 20 },
    file_transfer: { enabled: true, receive_mode: "prompt", default_save_dir: "", max_file_mb: 2048, rate_limit_mbps: 50 },
    input: {
      mouse_mode: "smart_hybrid",
      capture_system_shortcuts: "fullscreen",
      touchscreen_trackpad: false,
      swap_mouse_buttons: false,
      reverse_scroll: false,
      scroll_sensitivity_percent: 100,
      swap_cmd_ctrl: false,
      swap_opt_alt: true,
      gamepad_swap_ab_xy: false,
      gamepad_force_slot1: true,
      gamepad_start_mouse_mode: false,
      gamepad_background_input: false,
      gamepad_rumble: true,
      gamepad_gyro: true,
      gamepad_deadzone_percent: 7,
    },
    hotkeys: presetDefaultHotkeys(),
    ui: {
      theme: "dark",
      locale: "zh-CN",
      hud_default_mode: "micro_pill",
      hud_position: "top_center",
      hud_opacity_percent: 90,
      gui_display_mode: "windowed",
      show_connection_warnings: true,
      show_config_warnings: true,
      auto_discover_lan: true,
      auto_detect_blocked: true,
    },
    host_overrides: {},
    ...overrides,
  };
}

const dummyAdminAdapter = {
  getOverview: vi.fn(),
  getHealth: vi.fn().mockResolvedValue([]),
  getPinStatus: vi.fn(),
  refreshPin: vi.fn(),
  updateSettings: vi.fn(),
  listAuthorizedClients: vi.fn(),
  revokeAuthorizedClient: vi.fn(),
  kickSession: vi.fn(),
  grantControl: vi.fn(),
  setPrivacyMode: vi.fn(),
} as unknown as HostAdminAdapter;

describe("UnifiedSettingsCenter (Phase 4.3 overhaul)", () => {
  it("shows honest per-section timing badges and split VSync / Frame Pacing controls", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <UnifiedSettingsCenter
          settings={makeSettings()}
          onChange={vi.fn()}
          audioDevices={{ outputs: [], inputs: [] }}
          cameras={[]}
          initialCategory="display"
          localHostRunning={false}
          adminAdapter={dummyAdminAdapter}
        />
      </PrismUiProvider>,
    );
    expect(html).not.toContain("修改即时生效并自动持久化");
    expect(html).toContain("下次连接生效");
    expect(html).toContain("垂直同步（VSync）");
    expect(html).toContain("帧节奏平滑（Frame Pacing）");
    expect(html).toContain("关闭时自动将超过 150 Mbps 的码率回落至 150 Mbps");
  });

  it("exposes VAD threshold slider and independent AGC / HPF toggles in audio category", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <UnifiedSettingsCenter
          settings={makeSettings()}
          onChange={vi.fn()}
          audioDevices={{ outputs: [], inputs: [] }}
          cameras={[]}
          initialCategory="audio"
          localHostRunning={false}
          adminAdapter={dummyAdminAdapter}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("人声激活阈值 (VAD Threshold)");
    expect(html).toContain("-38 dB");
    expect(html).toContain("自动增益控制 (AGC)");
    expect(html).toContain("高通滤波 (HPF)");
  });

  it("exposes hidden gamepad and cross-OS input settings in input category", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <UnifiedSettingsCenter
          settings={makeSettings()}
          onChange={vi.fn()}
          audioDevices={{ outputs: [], inputs: [] }}
          cameras={[]}
          initialCategory="input"
          localHostRunning={false}
          adminAdapter={dummyAdminAdapter}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("手柄震动反馈（Rumble）");
    expect(html).toContain("手柄陀螺仪体感透传（Gyro）");
    expect(html).toContain("摇杆中心死区（Deadzone）");
    expect(html).toContain("强制占用远端手柄 1 号槽位");
    expect(html).toContain("长按 Start 切换手柄模拟鼠标");
    expect(html).toContain("互换 Option / Alt");
    expect(html).toContain("触控屏模拟触控板模式");
  });

  it("shows unified Relay configuration toggle in network category", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <UnifiedSettingsCenter
          settings={makeSettings()}
          onChange={vi.fn()}
          audioDevices={{ outputs: [], inputs: [] }}
          cameras={[]}
          initialCategory="network"
          localHostRunning={false}
          adminAdapter={dummyAdminAdapter}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("主控与本机被控共用同一中继配置");
    expect(html).toContain("统一中继服务器地址");
    expect(html).toContain("需点击保存");
  });

  it("renders Tier-1 global hotkey status and Tier-2 per-device jump in collab category", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <UnifiedSettingsCenter
          settings={makeSettings()}
          onChange={vi.fn()}
          audioDevices={{ outputs: [], inputs: [] }}
          cameras={[]}
          initialCategory="collab"
          localHostRunning={false}
          adminAdapter={dummyAdminAdapter}
          clipboardHotkey="Ctrl+Alt+V"
          clipboardHotkeyStatus={{
            spec: "Ctrl+Alt+V",
            registered: false,
            backend: "xdg-portal",
            detail: "portal unavailable",
          }}
          onSaveClipboardHotkey={vi.fn()}
          onOpenClipboardPopup={vi.fn()}
          onOpenCollaboration={vi.fn()}
        />
      </PrismUiProvider>,
    );
    expect(html).toContain("第一层：全局默认策略与独立剪贴板浮窗快捷键");
    expect(html).toContain("第二层：单设备精细覆盖");
    expect(html).toContain("prismlink --clipboard");
    expect(html).toContain("前往协同中心配置");
  });
});
