import type {
  AdminTab,
  HostOverrideSettings,
  UnifiedHostCardDto,
  UnifiedSettingsCategory,
} from "@prismlink/ui";

export type NavPage = "hosts" | "this_device" | "collaboration" | "settings";
export type HostViewMode = "grid" | "list";

export function mapLegacySettingsCategory(raw: string): UnifiedSettingsCategory {
  if (raw === "video" || raw === "display") return "display";
  if (raw === "audio" || raw === "camera") return "audio";
  if (raw === "input" || raw === "hotkeys") return "input";
  if (raw === "collab") return "collab";
  if (raw === "network" || raw === "security") return "network";
  return "general";
}

export function resolveInitialNav(): {
  page: NavPage;
  settingsCategory: UnifiedSettingsCategory;
  adminTab?: AdminTab;
} {
  if (typeof window === "undefined") {
    return { page: "hosts", settingsCategory: "general" };
  }
  const h = window.location.hash.replace("#", "");
  if (h === "this_device") return { page: "this_device", settingsCategory: "general" };
  if (h === "collaboration" || h === "sync") return { page: "collaboration", settingsCategory: "general" };
  if (h.startsWith("admin=")) {
    return {
      page: "this_device",
      settingsCategory: "general",
      adminTab: h.slice("admin=".length) as AdminTab,
    };
  }
  if (h === "audio_input") return { page: "settings", settingsCategory: "audio" };
  if (h === "settings") return { page: "settings", settingsCategory: "general" };
  if (h.startsWith("settings=")) {
    return {
      page: "settings",
      settingsCategory: mapLegacySettingsCategory(h.slice("settings=".length)),
    };
  }
  return { page: "hosts", settingsCategory: "general" };
}

export function hasAnyOverride(ov?: HostOverrideSettings): boolean {
  if (!ov) return false;
  return Object.values(ov).some((v) => v !== null && v !== undefined);
}

/** IPv6-safe parser for `host:port`, `[ipv6]:port`, bare IPv6, or bare IPv4/hostname. */
export function parseHostAndPort(
  raw: string,
  defaultPort = 48989,
): { host: string; port: number; formatted: string } | null {
  const s = raw.trim();
  if (!s) return null;
  if (s.startsWith("[")) {
    const closeIdx = s.indexOf("]");
    if (closeIdx <= 1) return null;
    const host = s.slice(1, closeIdx);
    const rest = s.slice(closeIdx + 1);
    if (rest.startsWith(":")) {
      const p = Number(rest.slice(1));
      const port = Number.isInteger(p) && p >= 1 && p <= 65535 ? p : defaultPort;
      return { host, port, formatted: `[${host}]:${port}` };
    }
    return { host, port: defaultPort, formatted: `[${host}]:${defaultPort}` };
  }
  const firstColon = s.indexOf(":");
  const lastColon = s.lastIndexOf(":");
  if (firstColon !== -1 && firstColon !== lastColon) {
    return { host: s, port: defaultPort, formatted: `[${s}]:${defaultPort}` };
  }
  if (lastColon > 0) {
    const host = s.slice(0, lastColon);
    const p = Number(s.slice(lastColon + 1));
    const port = Number.isInteger(p) && p >= 1 && p <= 65535 ? p : defaultPort;
    return { host, port, formatted: `${host}:${port}` };
  }
  return { host: s, port: defaultPort, formatted: `${s}:${defaultPort}` };
}

export function readLocalPref(key: string, fallback: string): string {
  if (typeof window === "undefined") return fallback;
  try {
    return window.localStorage.getItem(key) ?? fallback;
  } catch {
    return fallback;
  }
}

export function isMacOs(): boolean {
  if (typeof navigator === "undefined") return false;
  const uaPlatform = (navigator as Navigator & { userAgentData?: { platform?: string } })
    .userAgentData?.platform;
  return /mac/i.test(uaPlatform ?? navigator.userAgent ?? "");
}

export function normalizePlatformOs(raw?: string | null): UnifiedHostCardDto["platformOs"] {
  const s = (raw ?? "").trim().toLowerCase();
  if (s.includes("linux")) return "linux";
  if (s.includes("win")) return "windows";
  if (s.includes("mac") || s.includes("darwin")) return "macos";
  if (s.includes("android")) return "android";
  return "unknown";
}

export function canonicalHostSessionKey(hostId: string | null | undefined, target: string): string {
  const hid = hostId?.trim();
  if (hid) return `id:${hid.toLowerCase()}`;
  return `target:${target.trim().toLowerCase()}`;
}
