import React, { useMemo, useRef } from "react";
import { Globe, Moon, ShieldCheck, Sun, SunMoon } from "lucide-react";
import {
  Button,
  HostAdminConsole,
  PrismLinkLogo,
  type AdminHealthItem,
  type AdminOverviewResponse,
  type AdminSettingsPatch,
  type AppUpdateCheckResult,
  type AuditLogEntry,
  type AuthorizedClient,
  type HostAdminAdapter,
  type PendingApprovalInfo,
  type PinStatusSnapshot,
  type SessionPermissionsDto,
  type ThemeMode,
  usePrismUi,
} from "@prismlink/ui";
import { useBarHeight } from "./webControls";

async function adminFetch<T>(path: string, init?: RequestInit, zh = false): Promise<T> {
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
        zh
          ? "管理会话已过期或未认证 (401)，请从 PrismLink Host 系统托盘重新打开 /admin。"
          : "Admin session expired or unauthenticated (401). Open /admin from the PrismLink Host system tray.",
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
  const zh = locale === "zh-CN";
  const barRef = useRef<HTMLElement>(null);
  const contentRef = useRef<HTMLElement>(null);
  useBarHeight(barRef, contentRef);

  const adapter = useMemo<HostAdminAdapter>(
    () => ({
      getOverview: () => adminFetch<AdminOverviewResponse>("/admin/api/overview", undefined, zh),
      getPinStatus: () => adminFetch<PinStatusSnapshot>("/admin/api/pin", undefined, zh),
      issuePin: () => adminFetch<PinStatusSnapshot>("/admin/api/pin", { method: "POST" }, zh),
      listDevices: () => adminFetch<AuthorizedClient[]>("/admin/api/devices", undefined, zh),
      updateDevicePolicy: (id, patch) =>
        adminFetch<AuthorizedClient>(
          `/admin/api/devices/${encodeURIComponent(id)}`,
          {
            method: "PATCH",
            body: JSON.stringify(patch),
          },
          zh,
        ),
      revokeDevice: async (id) => {
        const res = await adminFetch<{ removed: boolean }>(
          `/admin/api/devices/${encodeURIComponent(id)}`,
          { method: "DELETE" },
          zh,
        );
        return res.removed;
      },
      disconnectSession: async (id) => {
        const res = await adminFetch<{ disconnected: boolean }>(
          `/admin/api/sessions/${encodeURIComponent(id)}/disconnect`,
          { method: "POST" },
          zh,
        );
        return res.disconnected;
      },
      getHealth: () => adminFetch<AdminHealthItem[]>("/admin/api/health", undefined, zh),
      updateSettings: (patch: AdminSettingsPatch) =>
        adminFetch<AdminOverviewResponse>(
          "/admin/api/settings",
          {
            method: "PATCH",
            body: JSON.stringify(patch),
          },
          zh,
        ),
      getAuditLog: () => adminFetch<AuditLogEntry[]>("/admin/api/audit", undefined, zh),
      exportConfig: async () => {
        const obj = await adminFetch<unknown>("/admin/api/config/export", undefined, zh);
        return JSON.stringify(obj, null, 2);
      },
      importConfig: (rawJson: string) =>
        adminFetch<AdminOverviewResponse>(
          "/admin/api/config/import",
          {
            method: "POST",
            body: rawJson,
          },
          zh,
        ),
      resetConfig: () =>
        adminFetch<AdminOverviewResponse>(
          "/admin/api/config/reset",
          {
            method: "POST",
            body: "{}",
          },
          zh,
        ),
      sendFileToSession: (path: string, sessionId?: string) =>
        adminFetch<{ transfer_started: boolean; session_id: string; sha256: string }>(
          "/admin/api/files/send",
          {
            method: "POST",
            body: JSON.stringify({ path, session_id: sessionId ?? null }),
          },
          zh,
        ),
      setUnattendedPassword: (password: string | null) =>
        adminFetch<{ unattended_password_configured: boolean }>(
          "/admin/api/password",
          {
            method: "POST",
            body: JSON.stringify({ password: password ?? "" }),
          },
          zh,
        ),
      listApprovals: () => adminFetch<PendingApprovalInfo[]>("/admin/api/approvals", undefined, zh),
      decideApproval: (approvalId, decision) =>
        adminFetch<{ decided: boolean }>(
          `/admin/api/approvals/${encodeURIComponent(approvalId)}/decide`,
          {
            method: "POST",
            body: JSON.stringify(decision),
          },
          zh,
        ),
      updateSessionPermissions: async (sessionId, permissions) => {
        const res = await adminFetch<{ updated: boolean; permissions: SessionPermissionsDto }>(
          `/admin/api/sessions/${encodeURIComponent(sessionId)}/permissions`,
          {
            method: "PATCH",
            body: JSON.stringify(permissions),
          },
          zh,
        );
        return res.permissions;
      },
      grantControl: async (sessionId) => {
        const res = await adminFetch<{ granted: boolean }>(
          `/admin/api/sessions/${encodeURIComponent(sessionId)}/grant-control`,
          { method: "POST", body: "{}" },
          zh,
        );
        return res.granted;
      },
      checkAppUpdate: (includePrerelease) =>
        adminFetch<AppUpdateCheckResult>(
          `/admin/api/update-check?mode=host&include_prerelease=${includePrerelease ? "1" : "0"}`,
          undefined,
          zh,
        ),
      listSessionChat: (sessionId) =>
        adminFetch<import("@prismlink/ui").ChatLogEntry[]>(
          `/admin/api/sessions/${encodeURIComponent(sessionId)}/chat`,
          undefined,
          zh,
        ),
      sendSessionChat: (sessionId, text) =>
        adminFetch<import("@prismlink/ui").ChatLogEntry>(
          `/admin/api/sessions/${encodeURIComponent(sessionId)}/chat`,
          {
            method: "POST",
            body: JSON.stringify({ text }),
          },
          zh,
        ),
      listRoomChat: () =>
        adminFetch<import("@prismlink/ui").RoomChatSnapshot>("/admin/api/chat", undefined, zh),
      sendRoomChat: (text) =>
        adminFetch<import("@prismlink/ui").ChatLogEntry>(
          "/admin/api/chat",
          {
            method: "POST",
            body: JSON.stringify({ text }),
          },
          zh,
        ),
      clearRoomChat: () =>
        adminFetch<{ cleared: number }>("/admin/api/chat", { method: "DELETE" }, zh),
      subscribeEvents: (onEvent) => {
        if (typeof EventSource === "undefined") return () => {};
        let closed = false;
        const es = new EventSource("/admin/api/events");
        const events = ["ready", "overview", "approvals", "pin_status", "room_chat"];
        const listeners: Array<[string, EventListener]> = events.map((name) => {
          const fn: EventListener = () => {
            if (!closed) onEvent(name);
          };
          es.addEventListener(name, fn);
          return [name, fn];
        });
        return () => {
          closed = true;
          for (const [name, fn] of listeners) {
            es.removeEventListener(name, fn);
          }
          es.close();
        };
      },
    }),
    [zh],
  );

  const cycleTheme = () => {
    const order: ThemeMode[] = ["dark", "light", "system"];
    const next = order[(order.indexOf(themeMode) + 1) % order.length];
    setThemeMode(next);
  };

  return (
    <div style={{ minBlockSize: "100dvh", background: "var(--bg-canvas)" }}>
      <nav
        ref={barRef}
        className="pl-web-admin-bar"
        aria-label={zh ? "管理台顶部导航" : "Admin top bar"}
        style={{
          position: "sticky",
          insetBlockStart: 0,
          zIndex: 20,
          display: "flex",
          alignItems: "center",
          justifyContent: "space-between",
          flexWrap: "wrap",
          gap: "8px",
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

        <div style={{ display: "flex", alignItems: "center", gap: "8px", marginInlineStart: "auto" }}>
          <Button
            type="button"
            className="pl-btn pl-btn-ghost"
            aria-label={t("lang.label")}
            onClick={() => setLocale(locale === "zh-CN" ? "en" : "zh-CN")}
          >
            <Globe size={14} aria-hidden="true" />
            <span>{locale === "zh-CN" ? "EN" : "中文"}</span>
          </Button>
          <Button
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
          </Button>
        </div>
      </nav>

      <main ref={contentRef} className="pl-web-admin-content" style={{ maxInlineSize: "1200px", marginInline: "auto" }}>
        <HostAdminConsole
          adapter={adapter}
          onAdminPortRebound={(_port, bootstrapUrl) => {
            if (bootstrapUrl && /^http:\/\/127\.0\.0\.1:\d+\/admin(\?.*)?$/.test(bootstrapUrl)) {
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
