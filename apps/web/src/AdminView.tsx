import React, { useMemo } from "react";
import { Globe, Moon, ShieldCheck, Sun, SunMoon } from "lucide-react";
import {
  HostAdminConsole,
  PrismLinkLogo,
  type AdminHealthItem,
  type AdminOverviewResponse,
  type AdminSettingsPatch,
  type AuditLogEntry,
  type AuthorizedClient,
  type HostAdminAdapter,
  type PinStatusSnapshot,
  type ThemeMode,
  usePrismUi,
} from "@prismlink/ui";

async function adminFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const res = await fetch(path, {
    ...init,
    credentials: "same-origin",
    headers: {
      "Content-Type": "application/json",
      ...(init?.headers ?? {}),
    },
  });
  if (!res.ok) {
    const text = await res.text().catch(() => "");
    if (res.status === 401) {
      throw new Error(
        "Admin session expired or unauthenticated (401). Open /admin from the PrismLink Host system tray.",
      );
    }
    try {
      const parsed = JSON.parse(text) as { error?: string };
      if (parsed.error) {
        throw new Error(`HTTP ${res.status}: ${parsed.error}`);
      }
    } catch (e) {
      if (e instanceof Error && e.message.startsWith("HTTP ")) throw e;
    }
    throw new Error(text || `HTTP ${res.status}`);
  }
  return (await res.json()) as T;
}

const AdminView: React.FC = () => {
  const { locale, setLocale, themeMode, setThemeMode, t } = usePrismUi();

  const adapter = useMemo<HostAdminAdapter>(
    () => ({
      getOverview: () => adminFetch<AdminOverviewResponse>("/admin/api/overview"),
      getPinStatus: () => adminFetch<PinStatusSnapshot>("/admin/api/pin"),
      issuePin: () => adminFetch<PinStatusSnapshot>("/admin/api/pin", { method: "POST" }),
      listDevices: () => adminFetch<AuthorizedClient[]>("/admin/api/devices"),
      revokeDevice: async (id) => {
        const res = await adminFetch<{ removed: boolean }>(
          `/admin/api/devices/${encodeURIComponent(id)}`,
          { method: "DELETE" },
        );
        return res.removed;
      },
      disconnectSession: async (id) => {
        const res = await adminFetch<{ disconnected: boolean }>(
          `/admin/api/sessions/${encodeURIComponent(id)}/disconnect`,
          { method: "POST" },
        );
        return res.disconnected;
      },
      getHealth: () => adminFetch<AdminHealthItem[]>("/admin/api/health"),
      updateSettings: (patch: AdminSettingsPatch) =>
        adminFetch<AdminOverviewResponse>("/admin/api/settings", {
          method: "PATCH",
          body: JSON.stringify(patch),
        }),
      getAuditLog: () => adminFetch<AuditLogEntry[]>("/admin/api/audit"),
      exportConfig: async () => {
        const obj = await adminFetch<unknown>("/admin/api/config/export");
        return JSON.stringify(obj, null, 2);
      },
      importConfig: (rawJson: string) =>
        adminFetch<AdminOverviewResponse>("/admin/api/config/import", {
          method: "POST",
          body: rawJson,
        }),
      resetConfig: () =>
        adminFetch<AdminOverviewResponse>("/admin/api/config/reset", {
          method: "POST",
          body: "{}",
        }),
      sendFileToSession: (path: string, sessionId?: string) =>
        adminFetch<{ transfer_started: boolean; session_id: string; sha256: string }>(
          "/admin/api/files/send",
          {
            method: "POST",
            body: JSON.stringify({ path, session_id: sessionId ?? null }),
          },
        ),
    }),
    [],
  );

  const cycleTheme = () => {
    const order: ThemeMode[] = ["dark", "light", "system"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  };

  return (
    <div style={{ minBlockSize: "100dvh", background: "var(--bg-canvas)" }}>
      <nav
        aria-label="Admin top bar"
        style={{
          position: "sticky",
          insetBlockStart: 0,
          zIndex: 20,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          padding: "12px 24px",
          borderBlockEnd: "1px solid var(--border-subtle)",
          background: "var(--bg-hud-glass)",
          backdropFilter: "blur(12px)",
        }}
      >
        <div style={{ display: "flex", alignItems: "center", gap: "10px" }}>
          <PrismLinkLogo size={26} />
          <span style={{ fontWeight: 650, fontSize: "14px", letterSpacing: "-0.01em" }}>
            PrismLink Host
          </span>
          <span
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "4px",
              padding: "2px 8px",
              borderRadius: "999px",
              background: "var(--status-lan-soft)",
              color: "var(--status-lan)",
              fontSize: "11px",
              fontWeight: 550,
            }}
          >
            <ShieldCheck size={12} aria-hidden="true" />
            <span>127.0.0.1</span>
          </span>
        </div>

        <div style={{ display: "flex", alignItems: "center", gap: "8px" }}>
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={() => setLocale(locale === "zh-CN" ? "en" : "zh-CN")}
          >
            <Globe size={14} aria-hidden="true" />
            <span>{locale === "zh-CN" ? "EN" : "中文"}</span>
          </button>
          <button
            type="button"
            className="pl-btn pl-btn-ghost"
            onClick={cycleTheme}
            title={t("theme.label")}
          >
            {themeMode === "dark" ? (
              <Moon size={14} aria-hidden="true" />
            ) : themeMode === "light" ? (
              <Sun size={14} aria-hidden="true" />
            ) : (
              <SunMoon size={14} aria-hidden="true" />
            )}
            <span>
              {themeMode === "dark"
                ? t("theme.dark")
                : themeMode === "light"
                  ? t("theme.light")
                  : t("theme.system")}
            </span>
          </button>
        </div>
      </nav>

      <main style={{ padding: "24px" }}>
        <HostAdminConsole
          adapter={adapter}
          onAdminPortRebound={(_port, bootstrapUrl) => {
            if (bootstrapUrl) {
              window.setTimeout(() => {
                window.location.href = bootstrapUrl;
              }, 350);
            }
          }}
        />
      </main>
    </div>
  );
};

export default AdminView;
