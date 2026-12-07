import { describe, expect, it } from "vitest";
import {
  clampFps,
  deleteClientProfile,
  formatShortVideoBadge,
  formatVideoSpecSummary,
  isActiveProfileModified,
  resolveEffectiveVideoTargets,
  saveCurrentAsProfile,
  selectClientProfile,
  updateActiveProfileFromCurrent,
} from "../presets";
import {
  defaultClientSettings,
  findHotkeyConflicts,
  presetKdeSafeHotkeys,
  type LocalMonitorDto,
} from "../types";

describe("client custom profiles state machine & hotkeys", () => {
  it("tracks modified state, supports overwrite update, and purges host_overrides on delete", () => {
    let st = defaultClientSettings();
    st = saveCurrentAsProfile(st, "1440p 120Hz", "prof-fps");
    expect(st.active_profile_id).toBe("prof-fps");
    expect(isActiveProfileModified(st)).toBe(false);

    // Mutate FPS -> stays selected & marked modified
    st = { ...st, video: { ...st.video, fps: 165 } };
    expect(st.active_profile_id).toBe("prof-fps");
    expect(isActiveProfileModified(st)).toBe(true);

    // Overwrite active profile clears modified flag
    st = updateActiveProfileFromCurrent(st);
    expect(isActiveProfileModified(st)).toBe(false);

    // Attach host override pointing to prof-fps, then delete prof-fps -> purges dangling ref
    st = {
      ...st,
      host_overrides: {
        "pl-host-1": { profile_id: "prof-fps", codec: "av1" },
      },
    };
    st = deleteClientProfile(st, "prof-fps");
    expect(st.active_profile_id).toBeNull();
    expect(st.profiles).toHaveLength(0);
    expect(st.host_overrides["pl-host-1"]?.profile_id).toBeNull();

    // Selecting missing id cleanly resets active_profile_id
    st = selectClientProfile(st, "nonexistent");
    expect(st.active_profile_id).toBeNull();
  });

  it("clamps custom FPS, formats video summary, and detects hotkey conflicts", () => {
    expect(clampFps(5)).toBe(15);
    expect(clampFps(500)).toBe(360);
    expect(clampFps(Number.NaN)).toBe(60);
    const st = defaultClientSettings();
    const summary = formatVideoSpecSummary(
      { ...st.video, resolution_mode: "custom", width: 2560, height: 1440, fps: 120, bitrate_kbps: 45000 },
      false,
    );
    expect(summary).toContain("2560×1440");
    expect(summary).toContain("120 FPS");
    expect(summary).toContain("45 Mbps");

    const kde = presetKdeSafeHotkeys();
    expect(findHotkeyConflicts(kde)).toHaveLength(0);
    const conflicted = { ...kde, disconnect: { ...kde.toggle_hud } };
    expect(findHotkeyConflicts(conflicted).length).toBeGreaterThan(0);
  });

  it("resolves MatchClient 2K monitor dimensions, MatchDisplay refresh rate, and CFR badge", () => {
    const monitors: LocalMonitorDto[] = [
      {
        id: "display:0:LG 27GP850",
        index: 0,
        name: "LG 27GP850",
        width: 2560,
        height: 1440,
        refresh_rate_hz: 165,
        x: 0,
        y: 0,
        scale_factor: 1,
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
        x: 2560,
        y: 0,
        scale_factor: 2,
        is_primary: false,
        is_current: false,
      },
    ];
    const st = defaultClientSettings();
    const matchVideo = {
      ...st.video,
      resolution_mode: "match_client" as const,
      width: 1920,
      height: 1080,
      fps_mode: "match_display" as const,
      frame_rate_mode: "fixed_cfr" as const,
    };

    const eff = resolveEffectiveVideoTargets(matchVideo, null, monitors);
    expect(eff.width).toBe(2560);
    expect(eff.height).toBe(1440);
    expect(eff.fps).toBe(165);
    expect(eff.matchedResolution).toBe(true);
    expect(eff.constantFps).toBe(true);
    expect(
      formatShortVideoBadge(eff.width, eff.height, eff.fps, eff.chroma, {
        matchedDisplay: eff.matchedResolution,
        constantFps: eff.constantFps,
        zh: true,
      }),
    ).toBe("1440p 165fps · CFR · 跟随屏幕");

    // Explicit target_display override resolves the secondary 4K@60 monitor
    const eff4k = resolveEffectiveVideoTargets(
      matchVideo,
      { target_display: "display:1:DELL U2723QE" },
      monitors,
    );
    expect(eff4k.width).toBe(3840);
    expect(eff4k.height).toBe(2160);
    expect(eff4k.fps).toBe(60);
  });
});
