import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  LAST_UPDATE_CHECK_TS_KEY,
  LAST_UPDATE_RESULT_KEY,
  loadCachedUpdateResult,
  saveCachedUpdateResult,
  shouldRunAutoUpdateCheck,
} from "../components/AppUpdateCard";
import type { AppUpdateCheckResult } from "../types";

const stable: AppUpdateCheckResult = {
  current_version: "1.2.0", latest_version: "1.2.1", has_update: true, status: "update_available",
  mode: "desktop", platform: "linux", checked_at: "2026-01-01T10:00:00Z",
};

describe("stable update cache", () => {
  const store = new Map<string, string>();
  const dispatchEvent = vi.fn();

  beforeEach(() => {
    store.clear();
    dispatchEvent.mockClear();
    vi.stubGlobal("window", {
      localStorage: { getItem: (key: string) => store.get(key) ?? null, setItem: store.set.bind(store) },
      dispatchEvent,
    });
  });
  afterEach(() => vi.unstubAllGlobals());

  it("reuses only the installed version and does not make an immediate second request", () => {
    saveCachedUpdateResult(stable);
    expect(loadCachedUpdateResult("v1.2.0")).toEqual(stable);
    expect(loadCachedUpdateResult("1.2.1")).toBeNull();
    expect(shouldRunAutoUpdateCheck()).toBe(false);
    expect(dispatchEvent).toHaveBeenCalledOnce();
  });

  it.each([{ prerelease: true }, { status: "error" }])("excludes %o from the badge and schedule", (patch) => {
    const result = { ...stable, ...patch };
    saveCachedUpdateResult(result);
    expect(dispatchEvent).not.toHaveBeenCalled();
    expect(shouldRunAutoUpdateCheck()).toBe(true);
    expect(store.size).toBe(0);
    store.set(LAST_UPDATE_RESULT_KEY, JSON.stringify(result));
    expect(loadCachedUpdateResult(stable.current_version)).toBeNull();
  });

  it("does not suppress checks indefinitely after a clock adjustment", () => {
    store.set(LAST_UPDATE_CHECK_TS_KEY, String(Date.now() + 100_000));
    expect(shouldRunAutoUpdateCheck()).toBe(true);
  });
});
