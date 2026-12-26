import { Button } from "../controls";
import React, { useEffect, useMemo, useState } from "react";
import { Keyboard, RotateCcw, ShieldCheck, TriangleAlert } from "lucide-react";
import { usePrismUi } from "../i18n";
import {
  HOTKEY_ACTIONS,
  type ClientHotkeySettings,
  type HotkeyActionKey,
  type KeyChord,
  findHotkeyConflicts,
  formatKeyChord,
  presetDefaultHotkeys,
  presetKdeSafeHotkeys,
} from "../types";

export interface HotkeyRecorderProps {
  value: ClientHotkeySettings;
  onChange: (next: ClientHotkeySettings) => void;
}

const ACTION_LABELS: Record<HotkeyActionKey, { zh: string; en: string; hintZh: string; hintEn: string }> = {
  toggle_hud: {
    zh: "展开 / 折叠控制中心面板",
    en: "Toggle HUD Control Center",
    hintZh: "展开或收起串流控制中心与遥测抽屉",
    hintEn: "Expand or collapse quick controls & telemetry drawer",
  },
  toggle_hud_visibility: {
    zh: "隐藏 / 显示悬浮球 HUD",
    en: "Hide / Show Floating HUD",
    hintZh: "一键切换悬浮球完全隐藏与显示（支持鼠标锁定）",
    hintEn: "Instantly hide or show the floating HUD pill even while mouse is locked",
  },
  toggle_mouse_lock: {
    zh: "切换办公 / 游戏鼠标模式",
    en: "Switch Office / Game Mouse Mode",
    hintZh: "办公绝对定位与游戏独占锁鼠直接切换（智能模式下临时覆盖）",
    hintEn: "Directly toggle between Office absolute cursor and Game exclusive relative lock",
  },
  show_launcher: {
    zh: "切回主控控制台（不断开）",
    en: "Switch to Console (Keep Streaming)",
    hintZh: "释放鼠键并切回控制台以连接或管理其他设备，保持当前远控不断开",
    hintEn: "Release input grab and bring up Console to control multiple devices without disconnecting",
  },
  disconnect: {
    zh: "安全断开当前会话",
    en: "Disconnect Active Session",
    hintZh: "断开连接并恢复启动器窗口",
    hintEn: "End session and restore launcher",
  },
  toggle_mic_mute: {
    zh: "静音 / 取消静音麦克风",
    en: "Toggle Microphone Mute",
    hintZh: "快速切换虚拟麦克风上行",
    hintEn: "Mute or unmute virtual mic uplink",
  },
  push_to_talk: {
    zh: "按住说话",
    en: "Push-to-Talk",
    hintZh: "支持单键或组合键，如 RightAlt",
    hintEn: "Supports a single key or chord, e.g. RightAlt",
  },
  voice_typing: {
    zh: "本地语音打字",
    en: "Local Voice Typing",
    hintZh: "开始 / 结束语音转 UTF-8 注入",
    hintEn: "Start or stop speech-to-text injection",
  },
  toggle_fullscreen: {
    zh: "切换全屏 / 窗口模式",
    en: "Toggle Fullscreen / Windowed",
    hintZh: "热切换独占全屏与窗口",
    hintEn: "Switch windowed and fullscreen live",
  },
  switch_display: {
    zh: "循环切换被控端显示器",
    en: "Cycle Remote Monitor",
    hintZh: "多屏被控端一键轮换采集输出",
    hintEn: "Cycle physical or virtual host monitors",
  },
  force_idr: {
    zh: "强制请求关键帧",
    en: "Force Keyframe",
    hintZh: "画面异常或弱网恢复后即时刷新",
    hintEn: "Request an immediate clean IDR keyframe",
  },
  toggle_shortcut_passthrough: {
    zh: "暂停 / 恢复系统热键透传",
    en: "Toggle System Shortcut Passthrough",
    hintZh: "临时释放 Alt+Tab / Meta 回宿主机",
    hintEn: "Temporarily toggle host shortcut capture",
  },
  toggle_clipboard: {
    zh: "唤出 / 隐藏剪贴板历史浮窗",
    en: "Toggle Clipboard History Popup",
    hintZh: "远控窗口内随时呼出独立剪贴板历史浮窗",
    hintEn: "Summon or hide the standalone clipboard history popup while streaming",
  },
};

function eventToKeyChord(ev: KeyboardEvent): KeyChord | null {
  if (ev.code === "Escape") return null;
  if (ev.code === "AltRight") {
    return { ctrl: false, alt: false, shift: false, super_key: false, key: "RightAlt" };
  }
  if (ev.code === "ControlRight") {
    return { ctrl: false, alt: false, shift: false, super_key: false, key: "RightCtrl" };
  }
  if (["ControlLeft", "AltLeft", "ShiftLeft", "ShiftRight", "MetaLeft", "MetaRight"].includes(ev.code)) {
    return null;
  }

  let key = ev.key;
  if (ev.code.startsWith("Key") && ev.code.length === 4) {
    key = ev.code.slice(3).toUpperCase();
  } else if (ev.code.startsWith("Digit") && ev.code.length === 6) {
    key = ev.code.slice(5);
  } else if (/^F([1-9]|1[0-2])$/.test(ev.code)) {
    key = ev.code;
  } else if (ev.code === "Pause" || ev.code === "Insert" || ev.code === "ScrollLock" || ev.code === "Home" || ev.code === "End") {
    key = ev.code;
  } else if (key.length === 1) {
    key = key.toUpperCase();
  }

  return {
    ctrl: ev.ctrlKey,
    alt: ev.altKey,
    shift: ev.shiftKey,
    super_key: ev.metaKey,
    key,
  };
}

export const HotkeyRecorder: React.FC<HotkeyRecorderProps> = ({ value, onChange }) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const [recordingAction, setRecordingAction] = useState<HotkeyActionKey | null>(null);

  const conflicts = useMemo(() => findHotkeyConflicts(value), [value]);

  useEffect(() => {
    if (!recordingAction) return;
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.isComposing || ev.keyCode === 229) return;
      ev.preventDefault();
      ev.stopPropagation();
      if (ev.code === "Escape") {
        setRecordingAction(null);
        return;
      }
      const chord = eventToKeyChord(ev);
      if (!chord) return;
      onChange({
        ...value,
        profile: "custom",
        [recordingAction]: chord,
      });
      setRecordingAction(null);
    };
    window.addEventListener("keydown", onKeyDown, true);
    return () => window.removeEventListener("keydown", onKeyDown, true);
  }, [recordingAction, value, onChange]);

  return (
    <div style={{ display: "grid", gap: "14px" }}>
      <section className="pl-section">
        <div
          style={{
            display: "flex",
            flexWrap: "wrap",
            alignItems: "center",
            justifyContent: "space-between",
            gap: "10px",
          }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
            <Keyboard size={16} style={{ color: "var(--accent-primary)" }} aria-hidden="true" />
            <div>
              <h3 className="pl-section-title">
                {zh ? "快捷键方案与防冲突配置" : "Hotkey Layouts & Conflict Prevention"}
              </h3>
              <div style={{ fontSize: "12px", color: "var(--text-secondary)", marginTop: "2px" }}>
                {zh
                  ? "点击任意快捷键即可直接按键录制，按 Esc 取消。"
                  : "Click any binding to record a new chord; press Esc to cancel."}
              </div>
            </div>
          </div>

          <div style={{ display: "flex", flexWrap: "wrap", gap: "8px" }}>
            <Button
              type="button"
              className="pl-btn"
              aria-pressed={value.profile === "kde_safe"}
              onClick={() => {
                setRecordingAction(null);
                onChange(presetKdeSafeHotkeys());
              }}
            >
              <ShieldCheck size={14} aria-hidden="true" />
              <span>
                {zh ? "KDE 防冲突方案" : "KDE-Safe F-Key Layout"}
              </span>
            </Button>
            <Button
              type="button"
              className="pl-btn"
              aria-pressed={value.profile === "default"}
              onClick={() => {
                setRecordingAction(null);
                onChange(presetDefaultHotkeys());
              }}
            >
              <RotateCcw size={14} aria-hidden="true" />
              <span>{zh ? "恢复默认" : "Restore Default"}</span>
            </Button>
          </div>
        </div>

        {value.profile === "kde_safe" && (
          <div
            style={{
              padding: "10px 12px",
              borderRadius: "9px",
              border: "1px solid var(--status-lan)",
              background: "var(--status-lan-soft)",
              color: "var(--status-lan)",
              fontSize: "12px",
            }}
          >
            {zh
              ? "已启用 KDE 防冲突方案：使用 Ctrl+Shift+F1..F11 与 RightAlt，完全释放 Ctrl+Alt+Shift 并避开 Super 键与 KWin 系统热键。"
              : "KDE-Safe layout active: uses Ctrl+Shift+F1..F11 & RightAlt, leaving Ctrl+Alt+Shift and desktop shortcuts untouched."}
          </div>
        )}

        {conflicts.length > 0 && (
          <div
            role="alert"
            style={{
              display: "flex",
              alignItems: "center",
              gap: "8px",
              padding: "10px 12px",
              borderRadius: "9px",
              border: "1px solid var(--status-danger)",
              background: "var(--status-danger-soft)",
              color: "var(--status-danger)",
              fontSize: "12.5px",
            }}
          >
            <TriangleAlert size={15} aria-hidden="true" style={{ flexShrink: 0 }} />
            <span>
              {zh ? "检测到快捷键冲突：" : "Conflicting bindings detected: "}
              {conflicts
                .map(
                  ([a, b, label]) =>
                    `${zh ? ACTION_LABELS[a].zh : ACTION_LABELS[a].en} ↔ ${zh ? ACTION_LABELS[b].zh : ACTION_LABELS[b].en} (${label})`,
                )
                .join(" · ")}
            </span>
          </div>
        )}
      </section>

      <section className="pl-section" style={{ gap: "8px" }}>
        {HOTKEY_ACTIONS.map((action) => {
          const meta = ACTION_LABELS[action];
          const isRecording = recordingAction === action;
          const chord = (
            value[action] ??
            (value.profile === "kde_safe" ? presetKdeSafeHotkeys()[action] : presetDefaultHotkeys()[action])
          )!;
          const hasConflict = conflicts.some(([a, b]) => a === action || b === action);
          return (
            <div
              key={action}
              style={{
                display: "flex",
                flexWrap: "wrap",
                alignItems: "center",
                justifyContent: "space-between",
                gap: "12px",
                padding: "10px 12px",
                borderRadius: "9px",
                border: hasConflict
                  ? "1px solid var(--status-danger)"
                  : isRecording
                    ? "1px solid var(--accent-primary)"
                    : "1px solid var(--border-subtle)",
                background: isRecording ? "var(--accent-soft)" : "var(--bg-input)",
              }}
            >
              <div style={{ minInlineSize: "180px", flex: "1 1 220px" }}>
                <div style={{ fontWeight: 560, fontSize: "13px" }}>{zh ? meta.zh : meta.en}</div>
                <div style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>
                  {zh ? meta.hintZh : meta.hintEn}
                </div>
              </div>

              <Button
                type="button"
                className={isRecording ? "pl-btn pl-btn-primary" : "pl-btn"}
                onClick={() => setRecordingAction(isRecording ? null : action)}
                aria-label={`${zh ? meta.zh : meta.en}: ${formatKeyChord(chord)}`}
              >
                {isRecording ? (
                  <span>{zh ? "请按下新组合键…" : "Press keys…"}</span>
                ) : (
                  <kbd className="pl-kbd" style={{ border: "none", background: "transparent", padding: 0 }}>
                    {formatKeyChord(chord)}
                  </kbd>
                )}
              </Button>
            </div>
          );
        })}
      </section>
    </div>
  );
};
