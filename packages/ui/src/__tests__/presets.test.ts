import { describe, expect, it } from "vitest";
import {
  clampFps,
  deleteClientProfile,
  formatVideoSpecSummary,
  isActiveProfileModified,
  saveCurrentAsProfile,
  selectClientProfile,
  updateActiveProfileFromCurrent,
} from "../presets";
import {
  defaultClientSettings,
  findHotkeyConflicts,
  presetKdeSafeHotkeys,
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
});
