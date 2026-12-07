import type { ClientProfile, ClientSettings } from "./types";

export const MIN_CUSTOM_FPS = 15;
export const MAX_CUSTOM_FPS = 360;

export const FPS_PRESETS: readonly number[] = [30, 60, 90, 120, 144, 165, 240];

export interface ResolutionOption {
  w: number;
  h: number;
  label: string;
}

export interface ResolutionGroup {
  ratio: string;
  labelZh: string;
  labelEn: string;
  options: readonly ResolutionOption[];
}

export const RESOLUTION_GROUPS: readonly ResolutionGroup[] = [
  {
    ratio: "16:9",
    labelZh: "16:9 标准宽屏",
    labelEn: "16:9 Standard Widescreen",
    options: [
      { w: 1280, h: 720, label: "1280×720 · 720p" },
      { w: 1600, h: 900, label: "1600×900 · 900p" },
      { w: 1920, h: 1080, label: "1920×1080 · 1080p" },
      { w: 2560, h: 1440, label: "2560×1440 · 1440p" },
      { w: 3840, h: 2160, label: "3840×2160 · 4K" },
    ],
  },
  {
    ratio: "16:10",
    labelZh: "16:10 生产力",
    labelEn: "16:10 Productivity",
    options: [
      { w: 1280, h: 800, label: "1280×800" },
      { w: 1920, h: 1200, label: "1920×1200" },
      { w: 2560, h: 1600, label: "2560×1600" },
      { w: 2880, h: 1800, label: "2880×1800" },
    ],
  },
  {
    ratio: "21:9",
    labelZh: "21:9 超宽屏",
    labelEn: "21:9 Ultrawide",
    options: [
      { w: 2560, h: 1080, label: "2560×1080" },
      { w: 3440, h: 1440, label: "3440×1440" },
      { w: 3840, h: 1600, label: "3840×1600" },
    ],
  },
  {
    ratio: "32:9",
    labelZh: "32:9 双屏超宽",
    labelEn: "32:9 Super Ultrawide",
    options: [{ w: 5120, h: 1440, label: "5120×1440" }],
  },
];

export const ALL_STANDARD_RESOLUTIONS: readonly ResolutionOption[] = RESOLUTION_GROUPS.flatMap(
  (g) => g.options,
);

export function isStandardResolution(w: number, h: number): boolean {
  return ALL_STANDARD_RESOLUTIONS.some((r) => r.w === w && r.h === h);
}

export function clampFps(fps: number): number {
  if (!Number.isFinite(fps)) return 60;
  return Math.min(MAX_CUSTOM_FPS, Math.max(MIN_CUSTOM_FPS, Math.round(fps)));
}

export function generateProfileId(): string {
  return `prof-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
}

export function snapshotProfileFromSettings(
  settings: ClientSettings,
  id: string,
  name: string,
): ClientProfile {
  return {
    id,
    name: name.trim(),
    video: { ...settings.video, preset: "custom" },
    audio_channel_layout: settings.audio.channel_layout,
    audio_input_mode: settings.audio.input_mode,
    mouse_mode: settings.input.mouse_mode,
    clipboard_enabled: settings.clipboard.enabled,
  };
}

/**
 * Switch to a saved user profile or clear selection to direct manual mode (`profileId = null`).
 */
export function selectClientProfile(
  settings: ClientSettings,
  profileId: string | null,
): ClientSettings {
  if (!profileId) {
    return {
      ...settings,
      active_profile_id: null,
      video: { ...settings.video, preset: "custom" },
    };
  }
  const found = (settings.profiles ?? []).find((p) => p.id === profileId);
  if (!found) {
    return { ...settings, active_profile_id: null };
  }
  return {
    ...settings,
    active_profile_id: found.id,
    video: {
      ...found.video,
      preset: "custom",
      target_display: found.video.target_display ?? settings.video.target_display ?? null,
    },
    audio: {
      ...settings.audio,
      channel_layout: found.audio_channel_layout,
      input_mode: found.audio_input_mode,
    },
    input: {
      ...settings.input,
      mouse_mode: found.mouse_mode,
    },
    clipboard: {
      ...settings.clipboard,
      enabled: found.clipboard_enabled,
    },
  };
}

/**
 * Guardrail #4: Detect whether live settings have diverged from the currently active user profile.
 * While modified, `active_profile_id` stays selected so the user can one-click overwrite or save-as-new.
 */
export function isActiveProfileModified(settings: ClientSettings): boolean {
  if (!settings.active_profile_id) return false;
  const prof = (settings.profiles ?? []).find((p) => p.id === settings.active_profile_id);
  if (!prof) return false;
  const a = settings.video;
  const b = prof.video;
  return (
    a.resolution_mode !== b.resolution_mode ||
    a.width !== b.width ||
    a.height !== b.height ||
    a.fps !== b.fps ||
    a.bitrate_kbps !== b.bitrate_kbps ||
    a.unlock_bitrate_limit !== b.unlock_bitrate_limit ||
    a.abr_enabled !== b.abr_enabled ||
    a.codec !== b.codec ||
    a.decoder_mode !== b.decoder_mode ||
    a.render_backend !== b.render_backend ||
    a.chroma !== b.chroma ||
    a.hdr10 !== b.hdr10 ||
    a.display_mode !== b.display_mode ||
    a.vsync !== b.vsync ||
    a.frame_pacing !== b.frame_pacing ||
    a.scale_mode !== b.scale_mode ||
    a.cursor_mode !== b.cursor_mode ||
    a.show_performance_stats !== b.show_performance_stats ||
    settings.audio.channel_layout !== prof.audio_channel_layout ||
    settings.audio.input_mode !== prof.audio_input_mode ||
    settings.input.mouse_mode !== prof.mouse_mode ||
    settings.clipboard.enabled !== prof.clipboard_enabled
  );
}

export function saveCurrentAsProfile(
  settings: ClientSettings,
  name: string,
  explicitId?: string,
): ClientSettings {
  const trimmed = name.trim();
  if (!trimmed) return settings;
  const id = explicitId || generateProfileId();
  const snap = snapshotProfileFromSettings(settings, id, trimmed);
  const existing = settings.profiles ?? [];
  const hasExisting = existing.some((p) => p.id === id);
  const nextProfiles = hasExisting
    ? existing.map((p) => (p.id === id ? snap : p))
    : [...existing, snap];
  return {
    ...settings,
    active_profile_id: id,
    profiles: nextProfiles,
  };
}

export function updateActiveProfileFromCurrent(settings: ClientSettings): ClientSettings {
  if (!settings.active_profile_id) return settings;
  const prof = (settings.profiles ?? []).find((p) => p.id === settings.active_profile_id);
  if (!prof) return settings;
  return saveCurrentAsProfile(settings, prof.name, prof.id);
}

export function renameClientProfile(
  settings: ClientSettings,
  profileId: string,
  newName: string,
): ClientSettings {
  const trimmed = newName.trim();
  if (!trimmed) return settings;
  return {
    ...settings,
    profiles: (settings.profiles ?? []).map((p) =>
      p.id === profileId ? { ...p, name: trimmed } : p,
    ),
  };
}

/**
 * Guardrail #4: Delete a user profile, reset `active_profile_id = null` if active,
 * and purge all dangling `profile_id` references across `host_overrides`.
 */
export function deleteClientProfile(
  settings: ClientSettings,
  profileId: string,
): ClientSettings {
  const nextProfiles = (settings.profiles ?? []).filter((p) => p.id !== profileId);
  const nextActive = settings.active_profile_id === profileId ? null : settings.active_profile_id;
  const nextOverrides: ClientSettings["host_overrides"] = {};
  for (const [hid, ov] of Object.entries(settings.host_overrides ?? {})) {
    nextOverrides[hid] =
      ov.profile_id === profileId ? { ...ov, profile_id: null } : ov;
  }
  return {
    ...settings,
    active_profile_id: nextActive,
    profiles: nextProfiles,
    host_overrides: nextOverrides,
  };
}

export function formatVideoSpecSummary(
  video: Pick<ClientSettings["video"], "width" | "height" | "fps" | "chroma" | "bitrate_kbps" | "resolution_mode">,
  zh: boolean,
): string {
  const res =
    video.resolution_mode === "match_client"
      ? zh
        ? "跟随显示器"
        : "Match Display"
      : `${video.width}×${video.height}`;
  const chroma = video.chroma === "yuv444" ? "4:4:4" : "4:2:0";
  const mbps = Math.round(video.bitrate_kbps / 1000);
  return `${res} · ${video.fps} FPS · ${chroma} · ${mbps} Mbps`;
}

export function formatShortVideoBadge(
  width: number,
  height: number,
  fps: number,
  chroma: "yuv420" | "yuv444",
): string {
  const resTag =
    height === 2160
      ? "4K"
      : height === 1440 && width === 2560
        ? "1440p"
        : height === 1080 && width === 1920
          ? "1080p"
          : height === 720 && width === 1280
            ? "720p"
            : `${width}×${height}`;
  return chroma === "yuv444" ? `${resTag} ${fps}fps · 4:4:4` : `${resTag} ${fps}fps`;
}
