import { describe, expect, it } from "vitest";
import launcherPackage from "../../package.json";
import { checkAppUpdate, getAppVersion, LAUNCHER_VERSION } from "../tauriBridge";

describe("desktop preview version", () => {
  it("uses the launcher package version for startup, fallback and offline update results", async () => {
    expect(LAUNCHER_VERSION).toBe(launcherPackage.version);
    await expect(getAppVersion()).resolves.toBe(launcherPackage.version);
    await expect(checkAppUpdate()).resolves.toMatchObject({
      platform: "preview",
      current_version: launcherPackage.version,
    });
  });
});
