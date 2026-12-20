import { version as packageVersion } from "../../package.json";
import { Button, Checkbox } from "../controls";
import React, { useCallback, useEffect, useState } from "react";
import {
  AlertCircle,
  ArrowUpCircle,
  Check,
  CheckCircle2,
  Copy,
  Download,
  ExternalLink,
  RefreshCw,
} from "lucide-react";
import { usePrismUi } from "../i18n";
import type { AppUpdateCheckResult } from "../types";

export const AUTO_UPDATE_CHECK_STORAGE_KEY = "prismlink.autoUpdateCheck";
export const LAST_UPDATE_CHECK_TS_KEY = "prismlink.lastUpdateCheckTs";
export const LAST_UPDATE_RESULT_KEY = "prismlink.lastUpdateResult";
export const APP_UPDATE_BADGE_EVENT = "prismlink-app-update-badge";
export const TRIGGER_UPDATE_CHECK_EVENT = "prismlink-trigger-update-check";
export const UPDATE_CHECK_INTERVAL_MS = 24 * 60 * 60 * 1000;

export function isSafeHttpsUrl(raw?: string | null): boolean {
  if (!raw) return false;
  try {
    return new URL(raw).protocol === "https:";
  } catch {
    return false;
  }
}

export function isAutoUpdateCheckEnabled(): boolean {
  if (typeof window === "undefined") return true;
  try {
    return window.localStorage.getItem(AUTO_UPDATE_CHECK_STORAGE_KEY) !== "0";
  } catch {
    return true;
  }
}

export function shouldRunAutoUpdateCheck(): boolean {
  if (!isAutoUpdateCheckEnabled() || typeof window === "undefined") return false;
  try {
    const raw = window.localStorage.getItem(LAST_UPDATE_CHECK_TS_KEY);
    if (!raw) return true;
    const ts = Number(raw);
    if (!Number.isFinite(ts) || ts <= 0 || ts > Date.now()) return true;
    return Date.now() - ts >= UPDATE_CHECK_INTERVAL_MS;
  } catch {
    return true;
  }
}

function normalizeVersion(raw?: string | null): string {
  return (raw || "").trim().replace(/^v/i, "");
}

export function loadCachedUpdateResult(expectedVersion?: string): AppUpdateCheckResult | null {
  if (typeof window === "undefined") return null;
  try {
    const raw = window.localStorage.getItem(LAST_UPDATE_RESULT_KEY);
    if (!raw) return null;
    const parsed = JSON.parse(raw) as AppUpdateCheckResult;
    if (parsed.prerelease || parsed.status === "error") return null;
    const want = normalizeVersion(expectedVersion);
    if (want && normalizeVersion(parsed.current_version) !== want) {
      return null;
    }
    return parsed;
  } catch {
    return null;
  }
}

export function saveCachedUpdateResult(result: AppUpdateCheckResult): void {
  if (typeof window === "undefined" || result.prerelease || result.status === "error") return;
  try {
    window.localStorage.setItem(LAST_UPDATE_RESULT_KEY, JSON.stringify(result));
    window.localStorage.setItem(LAST_UPDATE_CHECK_TS_KEY, String(Date.now()));
  } catch {
    // Ignore storage quota errors.
  }
  window.dispatchEvent(
    new CustomEvent(APP_UPDATE_BADGE_EVENT, {
      detail: {
        hasUpdate: Boolean(result.has_update),
        latestVersion: result.latest_version || "",
      },
    }),
  );
}

function formatBytesShort(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "";
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

export interface AppUpdateCardProps {
  currentVersion?: string;
  onResultReady?: () => void;
  onCheckUpdate: (includePrerelease: boolean) => Promise<AppUpdateCheckResult>;
  onOpenExternalUrl?: (url: string) => Promise<void> | void;
  onNotify?: (message: string, severity?: "info" | "error") => void;
}

export const AppUpdateCard: React.FC<AppUpdateCardProps> = ({
  currentVersion,
  onResultReady,
  onCheckUpdate,
  onOpenExternalUrl,
  onNotify,
}) => {
  const { locale } = usePrismUi();
  const zh = locale === "zh-CN";
  const liveVersion = normalizeVersion(currentVersion) || packageVersion;

  const [checking, setChecking] = useState(false);
  const [includePrerelease, setIncludePrerelease] = useState(false);
  const [autoCheck, setAutoCheck] = useState<boolean>(() => isAutoUpdateCheckEnabled());
  const [result, setResult] = useState<AppUpdateCheckResult | null>(() => loadCachedUpdateResult(liveVersion));
  const [copiedCmd, setCopiedCmd] = useState(false);
  const inFlight = React.useRef<symbol | null>(null);

  React.useLayoutEffect(() => {
    if (result) onResultReady?.();
  }, [result, onResultReady]);

  useEffect(() => {
    if (!copiedCmd) return;
    const timer = window.setTimeout(() => setCopiedCmd(false), 1800);
    return () => window.clearTimeout(timer);
  }, [copiedCmd]);

  const openExternal = useCallback(
    async (url?: string | null) => {
      if (!url || !isSafeHttpsUrl(url)) return;
      if (onOpenExternalUrl) {
        try {
          await onOpenExternalUrl(url);
        } catch (error) {
          onNotify?.(error instanceof Error ? error.message : String(error), "error");
        }
        return;
      }
      window.open(url, "_blank", "noopener,noreferrer");
    },
    [onOpenExternalUrl, onNotify],
  );

  const runCheck = useCallback(
    async (preview = includePrerelease) => {
      if (inFlight.current) return;
      const request = Symbol();
      inFlight.current = request;
      setChecking(true);
      setCopiedCmd(false);
      setResult(null);
      const failure = zh
        ? "无法检查更新，请检查网络连接后重试。"
        : "Couldn’t check for updates. Check your connection and try again.";
      try {
        const data = await onCheckUpdate(preview);
        if (inFlight.current !== request) return;
        setResult(data);
        if (!preview) saveCachedUpdateResult(data);
        if (onNotify) {
          if (data.status === "update_available") {
            onNotify(
              zh
                ? `发现新版本 v${data.latest_version || ""}`
                : `New version v${data.latest_version || ""} available`,
            );
          } else if (data.status === "up_to_date") {
            onNotify(zh ? "当前已是最新版本" : "PrismLink is up to date");
          } else if (data.status === "no_published_release") {
            onNotify(zh ? "暂未发现已发布版本" : "No published release found");
          } else if (data.status === "error") {
            onNotify(failure, "error");
          }
        }
      } catch (err) {
        if (inFlight.current !== request) return;
        const msg = err instanceof Error ? err.message : String(err);
        setResult({
          status: "error", message: msg, current_version: liveVersion,
          mode: "", platform: "", has_update: false, checked_at: "",
        });
        onNotify?.(failure, "error");
      } finally {
        if (inFlight.current === request) {
          inFlight.current = null;
          setChecking(false);
        }
      }
    },
    [includePrerelease, liveVersion, onCheckUpdate, onNotify, zh],
  );

  useEffect(() => {
    setIncludePrerelease(false);
    setResult(loadCachedUpdateResult(liveVersion));
    setCopiedCmd(false);
    setChecking(false);
    return () => { inFlight.current = null; };
  }, [liveVersion]);

  useEffect(() => {
    const onTrigger = (event: Event) => {
      if (!(event as CustomEvent<{ showStable?: boolean }>).detail?.showStable) {
        void runCheck();
        return;
      }
      // The sidebar badge always refers to the stable channel. A delayed
      // preview reply must not replace the release the user just opened.
      inFlight.current = null;
      setChecking(false);
      setCopiedCmd(false);
      setIncludePrerelease(false);
      const cached = loadCachedUpdateResult(liveVersion);
      if (cached?.has_update) setResult(cached);
      else void runCheck(false);
    };
    const onBadge = () => {
      if (inFlight.current || includePrerelease) return;
      const fresh = loadCachedUpdateResult(liveVersion);
      if (fresh) setResult(fresh);
    };
    window.addEventListener(TRIGGER_UPDATE_CHECK_EVENT, onTrigger);
    window.addEventListener(APP_UPDATE_BADGE_EVENT, onBadge);
    return () => {
      window.removeEventListener(TRIGGER_UPDATE_CHECK_EVENT, onTrigger);
      window.removeEventListener(APP_UPDATE_BADGE_EVENT, onBadge);
    };
  }, [runCheck, liveVersion, includePrerelease]);

  const toggleAutoCheck = (next: boolean) => {
    setAutoCheck(next);
    try {
      window.localStorage.setItem(AUTO_UPDATE_CHECK_STORAGE_KEY, next ? "1" : "0");
    } catch {
      // Ignore storage errors.
    }
  };

  const hasUpdate = Boolean(result?.has_update);
  const latestVer = result?.latest_version || "";
  const recAsset = result?.recommended_asset ?? null;

  return (
    <div style={{ display: "grid", gap: "12px" }}>
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "10px",
        }}
      >
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px", minInlineSize: 0 }}>
          <ArrowUpCircle size={16} style={{ color: "var(--accent-primary)", flexShrink: 0 }} aria-hidden="true" />
          <span style={{ fontWeight: 620, fontSize: "13.5px" }}>{zh ? "软件版本与更新" : "Software Updates"}</span>
          <span
            className="font-mono"
            style={{
              padding: "2px 7px",
              borderRadius: "6px",
              border: "1px solid var(--border-subtle)",
              background: "var(--bg-input)",
              fontSize: "11.5px",
            }}
          >
            v{liveVersion}
          </span>
          {result?.platform && (
            <span
              className="font-mono"
              style={{
                padding: "2px 7px",
                borderRadius: "6px",
                background: "var(--bg-elevated)",
                color: "var(--text-muted)",
                fontSize: "11px",
              }}
            >
              {result.mode} · {result.platform}
            </span>
          )}
          {hasUpdate ? (
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "4px",
                padding: "2px 9px",
                borderRadius: "999px",
                border: "1px solid var(--accent-primary)",
                background: "var(--accent-soft)",
                color: "var(--accent-text)",
                fontSize: "11.5px",
                fontWeight: 600,
              }}
            >
              <ArrowUpCircle size={12} aria-hidden="true" />
              {zh ? `发现新版本 v${latestVer}` : `Update v${latestVer} Available`}
            </span>
          ) : result?.status === "up_to_date" ? (
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "4px",
                padding: "2px 9px",
                borderRadius: "999px",
                border: "1px solid var(--status-lan)",
                background: "var(--status-lan-soft)",
                color: "var(--status-lan)",
                fontSize: "11.5px",
                fontWeight: 600,
              }}
            >
              <CheckCircle2 size={12} aria-hidden="true" />
              {zh ? "已是最新版本" : "Up to Date"}
            </span>
          ) : result?.status === "error" ? (
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: "4px",
                padding: "2px 9px",
                borderRadius: "999px",
                border: "1px solid var(--status-danger)",
                background: "var(--status-danger-soft)",
                color: "var(--status-danger)",
                fontSize: "11.5px",
                fontWeight: 600,
              }}
            >
              <AlertCircle size={12} aria-hidden="true" />
              {zh ? "检查失败" : "Check Failed"}
            </span>
          ) : null}
        </div>

        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "8px" }}>
          {hasUpdate && recAsset && isSafeHttpsUrl(recAsset.download_url) && (
            <Button
              type="button"
              className="pl-btn pl-btn-primary"
              onClick={() => void openExternal(recAsset.download_url)}
            >
              <Download size={13} aria-hidden="true" />
              <span>
                {zh ? "下载适配安装包" : "Download Installer"}
                {recAsset.size > 0 ? ` (${formatBytesShort(recAsset.size)})` : ""}
              </span>
            </Button>
          )}
          {result?.release_url && isSafeHttpsUrl(result.release_url) && (
            <Button
              type="button"
              className={hasUpdate && !recAsset ? "pl-btn pl-btn-primary" : "pl-btn"}
              onClick={() => void openExternal(result.release_url)}
            >
              <ExternalLink size={13} aria-hidden="true" />
              <span>{zh ? "查看发布页" : "Release Page"}</span>
            </Button>
          )}
          <Button type="button" className="pl-btn" disabled={checking} onClick={() => void runCheck()}>
            <RefreshCw size={13} className={checking ? "pl-spin" : undefined} aria-hidden="true" />
            <span>{checking ? (zh ? "检查中…" : "Checking…") : zh ? "检查更新" : "Check for Updates"}</span>
          </Button>
        </div>
      </div>

      {/* Auto-check & Prerelease toggles */}
      <div
        style={{
          display: "flex",
          flexWrap: "wrap",
          alignItems: "center",
          justifyContent: "space-between",
          gap: "12px",
          fontSize: "12px",
          color: "var(--text-secondary)",
        }}
      >
        <div style={{ display: "flex", flexWrap: "wrap", alignItems: "center", gap: "16px" }}>
          <label style={{ display: "inline-flex", alignItems: "center", gap: "6px", cursor: "pointer" }}>
            <Checkbox
              checked={autoCheck}
              onChange={(ev) => toggleAutoCheck(ev.target.checked)}
            />
            <span>{zh ? "每 24 小时自动静默检查更新" : "Auto-check every 24 hours"}</span>
          </label>
          <label style={{ display: "inline-flex", alignItems: "center", gap: "6px", cursor: "pointer" }}>
            <Checkbox
              disabled={checking}
              checked={includePrerelease}
              onChange={(ev) => {
                const preview = ev.target.checked;
                setIncludePrerelease(preview);
                setResult(preview ? null : loadCachedUpdateResult(liveVersion));
                setCopiedCmd(false);
              }}
            />
            <span>{zh ? "包含预览版 (Pre-release)" : "Include Pre-releases"}</span>
          </label>
        </div>
        {result?.checked_at && (
          <span className="font-mono" style={{ fontSize: "11px", color: "var(--text-muted)" }}>
            {zh ? "上次检查：" : "Checked: "}
            {new Date(result.checked_at).toLocaleString()}
          </span>
        )}
      </div>

      {/* Platform package manager upgrade hint + SHA-256 checksum */}
      {hasUpdate && (result?.install_hint || recAsset?.sha256) && (
        <div
          style={{
            display: "grid",
            gap: "6px",
            padding: "9px 12px",
            borderRadius: "8px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-input)",
            fontSize: "11.5px",
          }}
        >
          {result?.install_hint && (
            <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: "8px", flexWrap: "wrap" }}>
              <code className="font-mono" style={{ color: "var(--text-primary)", wordBreak: "break-all" }}>
                {result.install_hint}
              </code>
              <Button
                type="button"
                className="pl-btn"
                style={{ padding: "2px 8px", fontSize: "11px", minBlockSize: "24px" }}
                onClick={async () => {
                  try {
                    await navigator.clipboard.writeText(result.install_hint ?? "");
                    setCopiedCmd(true);
                  } catch {
                    setCopiedCmd(false);
                    onNotify?.(zh ? "复制失败，请手动复制命令" : "Copy failed. Copy the command manually.", "error");
                  }
                }}
              >
                {copiedCmd ? <Check size={11} aria-hidden="true" /> : <Copy size={11} aria-hidden="true" />}
                <span>{copiedCmd ? (zh ? "已复制" : "Copied") : zh ? "复制命令" : "Copy"}</span>
              </Button>
            </div>
          )}
          {recAsset?.sha256 && (
            <div className="font-mono" style={{ fontSize: "10.5px", color: "var(--text-muted)", wordBreak: "break-all" }}>
              SHA-256 ({recAsset.name}): {recAsset.sha256}
            </div>
          )}
        </div>
      )}

      {result?.status === "error" && result.message && (
        <details
          style={{
            padding: "8px 10px",
            borderRadius: "8px",
            border: "1px solid var(--status-danger)",
            background: "var(--status-danger-soft)",
            color: "var(--status-danger)",
            fontSize: "11.5px",
          }}
        >
          <summary style={{ cursor: "pointer" }}>{zh ? "错误详情" : "Error details"}</summary>
          <div className="font-mono" style={{ overflowWrap: "anywhere", marginTop: "6px" }}>
            {result.message}
          </div>
        </details>
      )}

      {hasUpdate && result?.release_notes && (
        <details
          open
          style={{
            padding: "10px 12px",
            borderRadius: "8px",
            border: "1px solid var(--border-subtle)",
            background: "var(--bg-input)",
          }}
        >
          <summary style={{ cursor: "pointer", fontSize: "12px", fontWeight: 600 }}>
            {zh ? "更新日志" : "Release Notes"} ({result.release_name || `v${latestVer}`})
          </summary>
          <pre
            style={{
              margin: "8px 0 0",
              maxBlockSize: "180px",
              overflowY: "auto",
              whiteSpace: "pre-wrap",
              wordBreak: "break-word",
              fontFamily: "inherit",
              fontSize: "12px",
              lineHeight: 1.55,
              color: "var(--text-secondary)",
            }}
          >
            {result.release_notes}
          </pre>
        </details>
      )}
    </div>
  );
};
