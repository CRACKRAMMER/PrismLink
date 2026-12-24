import type { MediaCommand, PeerMediaStateDto, PerPeerAclDto, PlayerTarget } from "./collaborationTypes";

export const collaborationFeatures = {
  media: "allow_media_control",
  clipboard: "allow_clipboard",
  files: "allow_file_share",
  notifications: "allow_notifications",
} as const;

export type Feature = keyof typeof collaborationFeatures;

export function permits(acl: PerPeerAclDto, feature: Feature, direction: "send" | "receive", op: string) {
  return (
    acl[collaborationFeatures[feature]] &&
    !acl.rules?.[`block.${feature}`] &&
    acl.rules?.[`${feature}.${direction}.${op}`] !== false
  );
}

export function mediaAllowed(acl: PerPeerAclDto, state: PeerMediaStateDto, cmd: MediaCommand) {
  if (!state.player_id || state.error_code || !permits(acl, "media", "receive", "state")) return false;
  const op = cmd === "pause" ? "play" : cmd === "set_volume" ? "volume" : cmd === "unmute" ? "mute" : cmd;
  if (!permits(acl, "media", "send", op)) return false;
  switch (op) {
    case "play":
      return !!state.can_play_pause;
    case "next":
      return !!state.can_next;
    case "previous":
      return !!state.can_previous;
    case "seek":
      return !!state.can_seek && state.duration_ms > 0;
    case "mute":
      return !!state.can_mute;
    case "volume":
      return !!state.can_volume;
  }
}

// Never silently fall back to a different player after the selected session ends.
export function selectPlayer(states: PeerMediaStateDto[], target?: PlayerTarget | null) {
  const active = states.filter((s) => !!s.player_id && !s.error_code);
  if (target) return active.find((s) => s.device_id === target.device_id && s.player_id === target.player_id);
  return active.length === 1 ? active[0] : undefined;
}

export function mediaFailure(code: string, zh: boolean) {
  if (code.includes("permission_denied")) return zh ? "未获得媒体控制权限" : "Media permission required";
  if (code.includes("player_unavailable")) return zh ? "播放器已关闭或不可用" : "Player is unavailable";
  if (code.includes("unsupported")) return zh ? "对端不支持此操作" : "Unsupported on this device";
  if (code.includes("timeout")) return zh ? "未收到播放器响应" : "No response from the player";
  if (code.includes("execution_failed")) return zh ? "播放器执行失败" : "Player command failed";
  return code;
}

export function shareableUrl(value: string) {
  try {
    const url = value.trim();
    if (new TextEncoder().encode(url).length > 4096 || !/^https?:\/\//i.test(url) || /[\s"'\\<>]/.test(url))
      return false;
    const parsed = new URL(url);
    return !parsed.username && !parsed.password && (parsed.protocol === "https:" || parsed.protocol === "http:");
  } catch {
    return false;
  }
}

export type Rules = Record<string, boolean>;

export function selectedRule(rules: Rules, prefix: string) {
  return (
    Object.keys(rules)
      .find((k) => rules[k] && k.startsWith(prefix))
      ?.slice(prefix.length) ?? ""
  );
}

export function replaceRule(rules: Rules, prefix: string, suffix: string) {
  const next = Object.fromEntries(Object.entries(rules).filter(([key]) => !key.startsWith(prefix)));
  if (suffix) next[prefix + suffix] = true;
  return next;
}

export function validFolder(name: string) {
  return (
    name === "" ||
    (/^[\p{L}\p{N}_-][\p{L}\p{N}_. -]{0,63}$/u.test(name) &&
      !/[. ]$/.test(name) &&
      !/^(?:CON|AUX|NUL|PRN|COM[1-9]|LPT[1-9])(?:\.|$)/i.test(name))
  );
}

export type Preset = "my_device" | "partner" | "guest" | "basic" | "media" | "private";

// Explicit per-device application only. Initial pairing ALWAYS stays fail-closed (`Ask` +
// clipboard/notifications off) until the user explicitly selects a scenario preset.
export function presetPatch(preset: Preset): Partial<PerPeerAclDto> {
  switch (preset) {
    case "my_device":
      return {
        allow_telemetry: true,
        allow_media_control: true,
        allow_file_share: true,
        allow_clipboard: true,
        allow_notifications: true,
      };
    case "partner":
      return {
        allow_telemetry: true,
        allow_media_control: true,
        allow_file_share: true,
        allow_clipboard: false,
        allow_notifications: false,
        incoming_remote_control: "ask",
      };
    case "guest":
      return {
        allow_telemetry: false,
        allow_media_control: false,
        allow_file_share: true,
        allow_clipboard: false,
        allow_notifications: false,
        incoming_remote_control: "deny",
      };
    default:
      return {
        allow_telemetry: preset !== "private",
        allow_media_control: preset !== "private",
        allow_file_share: preset === "basic",
        allow_notifications: false,
        allow_clipboard: false,
      };
  }
}
