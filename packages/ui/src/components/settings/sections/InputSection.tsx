import React from "react";
import { Button, Select, Slider } from "../../../controls";
import type {
  AdminOverviewResponse,
  ClientSettings,
  MacosAccessibilityDto,
  MouseMode,
  ShortcutCaptureScope,
  UnifiedSettingsCategory,
} from "../../../types";
import { HotkeyRecorder } from "../../HotkeyRecorder";
import { HostStoppedNotice, RangeSlider, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface InputSectionProps {
  zh: boolean;
  isSearching: boolean;
  settings: ClientSettings;
  onChange: (next: ClientSettings) => void;
  patchInput: (p: Partial<ClientSettings["input"]>) => void;
  macosAccessibility: MacosAccessibilityDto | null;
  onCheckMacosAccessibility?: () => void;
  onRequestMacosAccessibility?: () => void;
  onResetMacosAccessibility?: () => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  localHostBusy: boolean;
  onEnableLocalHost?: () => void;
  hostOverview: AdminOverviewResponse | null;
  hostForm: HostSettingsFormState;
}

export const InputSection: React.FC<InputSectionProps> = ({
  zh,
  isSearching,
  settings,
  onChange,
  patchInput,
  macosAccessibility,
  onCheckMacosAccessibility,
  onRequestMacosAccessibility,
  onResetMacosAccessibility,
  showCard,
  localHostRunning,
  localHostBusy,
  onEnableLocalHost,
  hostOverview,
  hostForm,
}) => {
  const inp = settings.input;
  const hs = hostOverview?.settings;

  return (
    <>
      {showCard("input-client", "input") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "键鼠与手柄操控" : "Keyboard, Mouse & Gamepad"} role="client" timing="next_connect" zh={zh} />
          <div className="pl-grid-2">
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "鼠标输入模式" : "Mouse Mode"}</span>
              <Select
                className="pl-select"
                value={inp.mouse_mode}
                onChange={(ev) => patchInput({ mouse_mode: ev.target.value as MouseMode })}
              >
                <option value="smart_hybrid">
                  {zh ? "智能混合（推荐：办公绝对定位 + 游戏自动锁鼠）" : "Smart Hybrid (Auto Office + Game Lock)"}
                </option>
                <option value="relative_game">{zh ? "原始相对位移（FPS 游戏锁定）" : "Raw Relative (FPS Gaming)"}</option>
                <option value="absolute_desktop">{zh ? "绝对坐标映射（办公桌面）" : "Absolute Coordinates (Desktop)"}</option>
              </Select>
            </label>
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "系统热键透传范围" : "System Shortcut Capture"}</span>
              <Select
                className="pl-select"
                value={inp.capture_system_shortcuts}
                onChange={(ev) => patchInput({ capture_system_shortcuts: ev.target.value as ShortcutCaptureScope })}
              >
                <option value="fullscreen">{zh ? "仅全屏时透传（推荐）" : "Fullscreen Only (Recommended)"}</option>
                <option value="always">{zh ? "窗口聚焦时始终透传" : "Always When Focused"}</option>
                <option value="never">{zh ? "不拦截系统热键" : "Never"}</option>
              </Select>
            </label>
          </div>
          <SwitchRow
            label={zh ? "全屏办公模式边缘锁边（MOBA / RTS 卷屏）" : "Confine Cursor to Window Edges in Fullscreen Office Mode"}
            hint={
              zh
                ? "全屏绝对定位时将鼠标限制在远控画面内，防止多屏滑出；可随时按鼠标切换热键直接切为游戏锁鼠"
                : "Prevents cursor drift to adjacent monitors in fullscreen desktop/MOBA mode while preserving 1:1 pointer coordinates"
            }
            checked={Boolean(inp.confine_cursor_in_office_fullscreen)}
            onChange={(val) => patchInput({ confine_cursor_in_office_fullscreen: val })}
          />
          {macosAccessibility?.supported && inp.capture_system_shortcuts !== "never" && (
            <div
              style={{
                display: "flex",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
                padding: "9px 12px",
                borderRadius: "8px",
                border: macosAccessibility.granted
                  ? "1px solid color-mix(in srgb, var(--accent-success, #22c55e) 35%, transparent)"
                  : "1px solid color-mix(in srgb, var(--accent-warning, #f59e0b) 45%, transparent)",
                background: macosAccessibility.granted
                  ? "color-mix(in srgb, var(--accent-success, #22c55e) 10%, transparent)"
                  : "color-mix(in srgb, var(--accent-warning, #f59e0b) 10%, transparent)",
                fontSize: "12px",
                lineHeight: 1.45,
              }}
            >
              <span>
                {macosAccessibility.granted
                  ? zh
                    ? "已获得 macOS「辅助功能」权限：无边框全屏与独占全屏下均可拦截 Win/Cmd+Space、Cmd+Tab 等系统热键并直传远端。"
                    : "macOS Accessibility granted: Cmd/Win+Space, Cmd+Tab, and system chords will be intercepted and forwarded in borderless & fullscreen."
                  : zh
                    ? "macOS 默认会在系统层拦截 Win/Cmd+Space 与 Cmd+Tab。点击「授予辅助功能权限」将自动清理旧版残留记录并弹出系统设置，勾选后在后续固定签名版本升级中会自动保留。"
                    : "macOS intercepts Cmd/Win+Space and Cmd+Tab before apps see them. Click Grant Accessibility to automatically clear any stale TCC entry and open System Settings; future signed upgrades preserve authorization."}
              </span>
              {!macosAccessibility.granted && (
                <div style={{ display: "flex", alignItems: "center", gap: "6px", flexShrink: 0, flexWrap: "wrap" }}>
                  {onRequestMacosAccessibility && (
                    <Button
                      type="button"
                      className="pl-btn pl-btn-primary"
                      style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 10px" }}
                      onClick={onRequestMacosAccessibility}
                    >
                      {zh ? "授予辅助功能权限" : "Grant Accessibility"}
                    </Button>
                  )}
                  {onResetMacosAccessibility && (
                    <Button
                      type="button"
                      className="pl-btn pl-btn-secondary"
                      style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 10px" }}
                      onClick={onResetMacosAccessibility}
                    >
                      {zh ? "重置旧版授权" : "Reset Stale TCC"}
                    </Button>
                  )}
                  {onCheckMacosAccessibility && (
                    <Button
                      type="button"
                      className="pl-btn pl-btn-ghost"
                      style={{ whiteSpace: "nowrap", fontSize: "12px", padding: "5px 8px" }}
                      onClick={onCheckMacosAccessibility}
                    >
                      {zh ? "重新检测" : "Recheck"}
                    </Button>
                  )}
                </div>
              )}
            </div>
          )}
          <div>
            <SwitchRow
              label={zh ? "翻转滚轮方向（自然滚动）" : "Reverse Scroll Direction"}
              checked={inp.reverse_scroll}
              onChange={(val) => patchInput({ reverse_scroll: val })}
            />
            <label style={{ display: "grid", gap: "6px", padding: "8px 0" }}>
              <div style={{ display: "flex", justifyContent: "space-between", fontSize: "12.5px", fontWeight: 530 }}>
                <span>{zh ? "鼠标滚轮灵敏度" : "Mouse Scroll Sensitivity"}</span>
                <span className="font-mono" style={{ color: "var(--accent-primary)", fontWeight: 600 }}>
                  {inp.scroll_sensitivity_percent ?? 100}%
                </span>
              </div>
              <Slider
                className="pl-range"
                min={50}
                max={300}
                step={10}
                value={inp.scroll_sensitivity_percent ?? 100}
                onChange={(ev) => patchInput({ scroll_sensitivity_percent: Number(ev.target.value) })}
                style={
                  {
                    "--range-val": inp.scroll_sensitivity_percent ?? 100,
                    "--range-min": 50,
                    "--range-max": 300,
                  } as React.CSSProperties
                }
              />
            </label>
            <SwitchRow
              label={zh ? "互换左右鼠标按键" : "Swap Primary / Secondary Mouse Buttons"}
              checked={inp.swap_mouse_buttons}
              onChange={(val) => patchInput({ swap_mouse_buttons: val })}
            />
            <SwitchRow
              label={zh ? "互换 Command / Ctrl（跨 macOS / Windows 办公）" : "Swap Command / Ctrl"}
              checked={inp.swap_cmd_ctrl}
              onChange={(val) => patchInput({ swap_cmd_ctrl: val })}
            />
            <SwitchRow
              label={zh ? "手柄 A/B 与 X/Y 互换（任天堂布局适配）" : "Swap Gamepad A/B & X/Y"}
              checked={inp.gamepad_swap_ab_xy}
              onChange={(val) => patchInput({ gamepad_swap_ab_xy: val })}
            />
            <SwitchRow
              label={zh ? "后台窗口继续响应手柄输入" : "Process Gamepad Input in Background"}
              checked={inp.gamepad_background_input}
              onChange={(val) => patchInput({ gamepad_background_input: val })}
            />
          </div>

          <details className="pl-disclosure" open={isSearching ? true : undefined}>
            <summary>
              {zh
                ? "手柄调优与跨系统输入（震动、陀螺仪、死区、Option/Alt、触控屏）"
                : "Gamepad & Cross-OS Input (Rumble, Gyro, Deadzone, Option/Alt)"}
            </summary>
            <div className="pl-disclosure-body">
              <SwitchRow
                label={zh ? "手柄震动反馈（Rumble）" : "Gamepad Rumble Feedback"}
                hint={zh ? "将远端游戏震动回传至本地手柄马达" : "Forwards remote rumble motors back to local controllers"}
                checked={inp.gamepad_rumble}
                onChange={(val) => patchInput({ gamepad_rumble: val })}
              />
              <SwitchRow
                label={zh ? "手柄陀螺仪体感透传（Gyro）" : "Gamepad Gyroscope Passthrough"}
                hint={zh ? "支持 DualSense / Switch Pro 体感瞄准（需被控端选择 DualSense 模拟）" : "Streams IMU gyroscope data for DualSense / Switch Pro motion aim"}
                checked={inp.gamepad_gyro}
                onChange={(val) => patchInput({ gamepad_gyro: val })}
              />
              <RangeSlider
                label={zh ? "摇杆中心死区（Deadzone）" : "Thumbstick Center Deadzone"}
                valueLabel={`${Math.round(inp.gamepad_deadzone_percent ?? 8)}%`}
                value={Math.max(0, Math.min(40, Math.round(inp.gamepad_deadzone_percent ?? 8)))}
                min={0}
                max={40}
                step={1}
                hint={zh ? "消除老旧摇杆轻微漂移；默认 8%" : "Prevents slight stick drift near center (default 8%)"}
                onChange={(val) => patchInput({ gamepad_deadzone_percent: val })}
              />
              <SwitchRow
                label={zh ? "强制占用远端手柄 1 号槽位" : "Force Gamepad Slot 1"}
                hint={zh ? "单人游戏避免被识别为 2P 控制器" : "Ensures single-player games bind your pad as Player 1"}
                checked={inp.gamepad_force_slot1}
                onChange={(val) => patchInput({ gamepad_force_slot1: val })}
              />
              <SwitchRow
                label={zh ? "长按 Start 切换手柄模拟鼠标" : "Hold Start for Gamepad Mouse Mode"}
                hint={zh ? "客厅沙发场景用右摇杆移动光标、A/B 当作左右键" : "Use thumbstick as cursor for launcher/desktop navigation"}
                checked={inp.gamepad_start_mouse_mode}
                onChange={(val) => patchInput({ gamepad_start_mouse_mode: val })}
              />
              <div className="pl-row-divider">
                <SwitchRow
                  label={zh ? "互换 Option / Alt（跨 macOS / Windows 键位）" : "Swap Option / Alt (macOS ↔ Windows)"}
                  checked={inp.swap_opt_alt}
                  onChange={(val) => patchInput({ swap_opt_alt: val })}
                />
                <SwitchRow
                  label={zh ? "触控屏模拟触控板模式" : "Touchscreen Trackpad Mode"}
                  hint={zh ? "在二合一笔记本触控屏上用相对滑动控制光标而非绝对直点" : "Treats laptop touchscreens as relative trackpads instead of direct taps"}
                  checked={inp.touchscreen_trackpad}
                  onChange={(val) => patchInput({ touchscreen_trackpad: val })}
                />
              </div>
            </div>
          </details>
        </section>
      )}

      {showCard("input-hotkeys", "input") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "串流快捷键" : "In-Stream Hotkeys"} role="client" timing="next_connect" zh={zh} />
          <HotkeyRecorder
            value={settings.hotkeys}
            onChange={(nextHotkeys) => onChange({ ...settings, hotkeys: nextHotkeys })}
          />
        </section>
      )}

      {showCard("input-host", "input") &&
        (localHostRunning && hs ? (
          <section className="pl-section">
            <SectionHeader title={zh ? "本机远程输入权限" : "Host Remote Input Permissions"} role="host" timing="instant" zh={zh} />
            <div>
              <SwitchRow
                label={zh ? "允许远程设备控制本机键鼠" : "Allow Remote Keyboard & Mouse"}
                checked={hs.allow_keyboard_mouse}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ allow_keyboard_mouse: val })}
              />
              <SwitchRow
                label={zh ? "允许远程设备注入虚拟手柄" : "Allow Remote Gamepad Injection"}
                checked={hs.allow_gamepad}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ allow_gamepad: val })}
              />
            </div>
            <details className="pl-disclosure" open={isSearching ? true : undefined}>
              <summary>{zh ? "高级外设选项（虚拟手柄模拟类型）" : "Advanced Peripheral Options"}</summary>
              <div className="pl-disclosure-body">
                <label style={{ display: "grid", gap: "5px" }}>
                  <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "虚拟手柄模拟后端" : "Gamepad Emulation"}</span>
                  <Select
                    className="pl-select"
                    value={hs.gamepad_emulation === "xbox360" ? "xbox360" : "dualsense"}
                    disabled={hostForm.busy}
                    onChange={(ev) => void hostForm.patchHost({ gamepad_emulation: ev.target.value })}
                  >
                    <option value="dualsense">DualSense / PS5 ({zh ? "陀螺仪 / 触控板" : "Gyro / Touchpad"})</option>
                    <option value="xbox360">Xbox 360 / XInput</option>
                  </Select>
                </label>
              </div>
            </details>
          </section>
        ) : (
          <HostStoppedNotice
            zh={zh}
            busy={localHostBusy}
            onEnable={onEnableLocalHost}
            description={zh ? "开启后可管理本机是否允许远程键鼠与虚拟手柄输入。" : "Enable to configure remote keyboard/mouse/gamepad permissions on this machine."}
          />
        ))}
    </>
  );
};
