import { PrismProvider } from "@crackrammer/prism-design-react";
import React, { createContext, useCallback, useContext, useEffect, useMemo, useState } from "react";
import type { Locale, LocaleMode, ResolvedTheme, ThemeMode } from "./types";
import { prismConfig } from "./prismDesign";

const THEME_KEY = "color-scheme";
const LOCALE_KEY = "prismlink-locale";

const ZH_DICT: Record<string, string> = {
  "app.name": "PrismLink",
  "nav.hosts": "工作台",
  "nav.this_device": "本机接入",
  "nav.audio_input": "音频与输入",
  "nav.settings": "设置中心",
  "hosts.title": "设备工作台",
  "hosts.online_count": "{online} 台在线 · {offline} 台离线",
  "hosts.search_placeholder": "搜索设备或直接粘贴 prismlink://pair 链接…",
  "hosts.refresh": "刷新",
  "hosts.add_pair": "快速配对",
  "hosts.empty_title": "暂未发现可连接的 PrismLink 设备",
  "hosts.empty_desc": "请在同一局域网或 Tailscale 节点上打开 PrismLink 并开启「允许被控」，或点击右上角「快速配对」粘贴配对链接 / 地址。",
  "hosts.connect": "连接",
  "hosts.wol": "一键唤醒",
  "hosts.connecting": "正在握手…",
  "badge.lan": "LAN 直连",
  "badge.wan": "公网直连",
  "badge.p2p": "Tailscale P2P",
  "badge.zerotier": "ZeroTier P2P",
  "badge.relay_p2p": "中继 P2P",
  "badge.derp": "DERP 中继告警",
  "badge.relay_tunnel": "自建中继隧道",
  "badge.udp_restricted": "UDP 受限 · 仅 TCP",
  "badge.offline": "离线",
  "badge.offline_wol": "离线 · 支持 WoL",
  "preset.fps": "1080p · 120Hz",
  "preset.fps_desc": "高帧率低延迟",
  "preset.sharp": "4:4:4 · 60Hz",
  "preset.sharp_desc": "原彩锐利文字 · 静帧省电",
  "preset.saver": "720p · 60Hz",
  "preset.saver_desc": "低带宽强 FEC · DERP 友好",
  "preset.custom": "自定义",
  "preset.custom_desc": "已手动调整预设受控参数",
  "pin.title": "输入 6 位配对码",
  "pin.subtitle": "请在对方的远控页面或系统托盘生成新的 6 位配对码，输入后等待对方审批。",
  "pin.paste_uri": "粘贴配对链接 / 手动地址",
  "pin.cancel": "取消",
  "pin.submit": "配对并连接",
  "pin.verifying": "正在验证…",
  "admin.title": "本机被控管理台",
  "admin.subtitle": "仅限 127.0.0.1 本机隔离访问 · 零外部暴露",
  "admin.tab.pair": "配对与设备",
  "admin.tab.health": "环境体检",
  "admin.tab.media": "显示与服务",
  "admin.pin.heading": "动态 6 位配对码与二维码",
  "admin.pin.generate": "生成配对码",
  "admin.pin.refresh": "刷新配对码",
  "admin.pin.copy_uri": "复制配对链接",
  "admin.pin.copied": "已复制",
  "admin.pin.consumed": "上一组配对码已被单次消费并作废",
  "admin.pin.expired": "当前无有效配对码。点击「生成配对码」后，60 秒内有效。",
  "admin.pin.qr_native": "原生 App / 手机扫码",
  "admin.pin.qr_web": "Web 浏览器直达",
  "admin.pin.ttl": "剩余 {sec} 秒",
  "admin.devices.heading": "已信任 Ed25519 设备",
  "admin.devices.empty": "暂无已配对设备",
  "admin.devices.revoke": "撤销信任",
  "admin.devices.confirm_revoke": "确认撤销",
  "admin.sessions.heading": "当前活跃连接",
  "admin.sessions.none": "当前空闲，无活跃连接",
  "admin.sessions.disconnect": "断开",
  "admin.whois.title": "Tailscale 同账号自动互信",
  "admin.whois.desc": "开启后，同一 Tailscale 个人账号下的非共享设备无需输入 6 位 PIN 即可零接触安全直连。",
  "admin.health.heading": "一键环境体检",
  "admin.health.recheck": "重新检测",
  "admin.health.copy_cmd": "复制修复命令",
  "admin.media.host_name": "本机显示名称",
  "admin.media.save_name": "保存名称",
  "admin.media.web_title": "内置精简 Web 远控门户",
  "admin.media.web_desc": "通过内置无 I/O str0m WebRTC 网关直接提供浏览器远控，严格与管理台隔离。",
  "admin.media.vd_title": "虚拟显示器",
  "admin.media.vd_desc": "启用后由被控端按目标分辨率创建独立虚拟输出，不干扰实体显示器布局。",
  "admin.media.audio_title": "音频与虚拟麦克风",
  "theme.label": "界面主题",
  "theme.system": "跟随系统",
  "theme.dark": "深色",
  "theme.light": "浅色",
  "lang.label": "界面语言",
  "lang.system": "跟随系统",
  "common.copy_failed": "复制失败",
  "common.close": "关闭",
  "common.save": "保存",
  "web.connect_title": "连接 PrismLink Web 远控",
  "web.connect_sub": "由被控端内置 str0m WebRTC 网关直连推流，零第三方中转。",
  "web.insecure_warn": "检测到非 HTTPS 环境：浏览器指针锁定、系统剪贴板读写与麦克风采集需要 HTTPS（如 tailscale cert）或 localhost，当前仍可观看画面与使用手动文本注入。",
  "web.lock_mouse": "锁定鼠标",
  "web.fullscreen": "全屏",
  "web.audio": "声音",
  "web.mic": "麦克风",
  "web.push_clip": "同步剪贴板",
  "web.text_drawer": "文本 / 注入",
  "web.disconnect": "断开",
  "web.inject_btn": "注入焦点",
  "web.sync_clip_btn": "写入主机剪贴板",
};

const EN_DICT: Record<string, string> = {
  "app.name": "PrismLink",
  "nav.hosts": "Workbench",
  "nav.this_device": "Local Access",
  "nav.audio_input": "Audio & Input",
  "nav.settings": "Settings",
  "hosts.title": "Workbench",
  "hosts.online_count": "{online} online · {offline} offline",
  "hosts.search_placeholder": "Search devices or paste prismlink://pair link…",
  "hosts.refresh": "Refresh",
  "hosts.add_pair": "Quick Pair",
  "hosts.empty_title": "No PrismLink devices discovered yet",
  "hosts.empty_desc": "Open PrismLink and enable Allow Remote Control on a LAN or Tailscale machine, or click Quick Pair to enter a link or address.",
  "hosts.connect": "Connect",
  "hosts.wol": "Wake",
  "hosts.connecting": "Handshaking…",
  "badge.lan": "LAN Direct",
  "badge.wan": "Direct WAN",
  "badge.p2p": "Tailscale P2P",
  "badge.zerotier": "ZeroTier P2P",
  "badge.relay_p2p": "Relay P2P",
  "badge.derp": "DERP Relay",
  "badge.relay_tunnel": "Relay Tunnel",
  "badge.udp_restricted": "UDP Blocked · TCP Only",
  "badge.offline": "Offline",
  "badge.offline_wol": "Offline · WoL Ready",
  "preset.fps": "1080p · 120Hz",
  "preset.fps_desc": "High refresh · Low latency",
  "preset.sharp": "4:4:4 · 60Hz",
  "preset.sharp_desc": "Chroma 4:4:4 crisp text · Static idle",
  "preset.saver": "720p · 60Hz",
  "preset.saver_desc": "Low bitrate · Strong RS-FEC",
  "preset.custom": "Custom",
  "preset.custom_desc": "Manually customized stream parameters",
  "pin.title": "Enter 6-Digit PIN",
  "pin.subtitle": "Generate a fresh 6-digit PIN in the host’s remote access page or tray, then wait for approval.",
  "pin.paste_uri": "Paste Pairing Link / Direct Address",
  "pin.cancel": "Cancel",
  "pin.submit": "Pair & Connect",
  "pin.verifying": "Verifying…",
  "admin.title": "Local Host Console",
  "admin.subtitle": "Loopback-isolated on 127.0.0.1 · Never exposed externally",
  "admin.tab.pair": "Pairing & Devices",
  "admin.tab.health": "Health Check",
  "admin.tab.media": "Display & Services",
  "admin.pin.heading": "Dynamic 6-Digit PIN & QR Code",
  "admin.pin.generate": "Generate PIN",
  "admin.pin.refresh": "Refresh PIN",
  "admin.pin.copy_uri": "Copy Pair Link",
  "admin.pin.copied": "Copied",
  "admin.pin.consumed": "Previous one-time PIN was consumed",
  "admin.pin.expired": "No active PIN. Select Generate PIN for a 60-second code.",
  "admin.pin.qr_native": "Native App / Mobile QR",
  "admin.pin.qr_web": "Web Quick-Open",
  "admin.pin.ttl": "{sec}s left",
  "admin.devices.heading": "Trusted Ed25519 Devices",
  "admin.devices.empty": "No paired devices yet",
  "admin.devices.revoke": "Revoke",
  "admin.devices.confirm_revoke": "Confirm Revoke",
  "admin.sessions.heading": "Active Sessions",
  "admin.sessions.none": "Idle — no active sessions",
  "admin.sessions.disconnect": "Disconnect",
  "admin.whois.title": "Tailscale Same-Account Auto-Trust",
  "admin.whois.desc": "Allow non-shared devices signed into the same Tailscale account to pair automatically without a 6-digit PIN.",
  "admin.health.heading": "Environment Health Check",
  "admin.health.recheck": "Re-run Check",
  "admin.health.copy_cmd": "Copy Fix Command",
  "admin.media.host_name": "Host Display Name",
  "admin.media.save_name": "Save Name",
  "admin.media.web_title": "Built-in Lite Web Portal",
  "admin.media.web_desc": "Serve browser WebRTC streaming via built-in sans-I/O str0m gateway, isolated from /admin.",
  "admin.media.vd_title": "Virtual Display",
  "admin.media.vd_desc": "Create a dedicated virtual output on the host without disturbing physical monitors.",
  "admin.media.audio_title": "Audio & Virtual Microphone",
  "theme.label": "Appearance",
  "theme.system": "System",
  "theme.dark": "Dark",
  "theme.light": "Light",
  "lang.label": "Language",
  "lang.system": "System",
  "common.copy_failed": "Copy failed",
  "common.close": "Close",
  "common.save": "Save",
  "web.connect_title": "Connect via PrismLink Web",
  "web.connect_sub": "Direct browser WebRTC powered by Host str0m engine.",
  "web.insecure_warn": "Non-HTTPS context detected: Pointer Lock, Clipboard API, and Microphone require HTTPS (e.g. tailscale cert) or localhost. Video and manual UTF-8 inject remain available.",
  "web.lock_mouse": "Lock Mouse",
  "web.fullscreen": "Fullscreen",
  "web.audio": "Audio",
  "web.mic": "Mic",
  "web.push_clip": "Push Clipboard",
  "web.text_drawer": "Text / Paste",
  "web.disconnect": "Disconnect",
  "web.inject_btn": "Inject UTF-8",
  "web.sync_clip_btn": "Sync Clipboard",
};

function detectOsLocale(): Locale {
  if (typeof navigator !== "undefined") {
    const langs = navigator.languages?.length ? navigator.languages : [navigator.language];
    for (const l of langs) {
      if (l && l.toLowerCase().startsWith("zh")) return "zh-CN";
      if (l && l.toLowerCase().startsWith("en")) return "en";
    }
  }
  return "en";
}

export function resolveLocaleMode(mode: LocaleMode): Locale {
  return mode === "system" ? detectOsLocale() : mode;
}

export function hasUrlLocaleOverride(): boolean {
  if (typeof window === "undefined") return false;
  const q = new URLSearchParams(window.location.search).get("lang");
  return q === "zh-CN" || q === "en" || q === "system";
}

export function hasUrlThemeOverride(): boolean {
  if (typeof window === "undefined") return false;
  const q = new URLSearchParams(window.location.search).get("theme");
  return q === "dark" || q === "light" || q === "system";
}

function readStoredLocaleMode(): LocaleMode {
  if (typeof window !== "undefined") {
    const q = new URLSearchParams(window.location.search).get("lang");
    if (q === "zh-CN" || q === "en" || q === "system") return q;
  }
  try {
    const saved = localStorage.getItem(LOCALE_KEY);
    if (saved === "zh-CN" || saved === "en" || saved === "system") return saved;
  } catch {
    // ignore
  }
  return "system";
}

function readStoredTheme(): ThemeMode {
  if (typeof window !== "undefined") {
    const q = new URLSearchParams(window.location.search).get("theme");
    if (q === "dark" || q === "light" || q === "system") return q;
  }
  try {
    const saved = localStorage.getItem(THEME_KEY);
    if (saved === "dark" || saved === "light") return saved;
  } catch {
    // ignore
  }
  return "system";
}

function applyThemeToDocument(mode: ThemeMode): ResolvedTheme {
  const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]');
  const root = document.documentElement;
  if (mode === "system") {
    if (meta) meta.content = "light dark";
    root.removeAttribute("data-theme");
    const sysDark = window.matchMedia?.("(prefers-color-scheme: dark)").matches ?? false;
    return sysDark ? "dark" : "light";
  }
  if (meta) meta.content = mode;
  root.setAttribute("data-theme", mode);
  return mode;
}

interface PrismUiContextValue {
  locale: Locale;
  localeMode: LocaleMode;
  setLocale: (loc: Locale) => void;
  setLocaleMode: (mode: LocaleMode) => void;
  t: (key: string, vars?: Record<string, string | number>) => string;
  themeMode: ThemeMode;
  resolvedTheme: ResolvedTheme;
  setThemeMode: (mode: ThemeMode) => void;
}

const PrismUiContext = createContext<PrismUiContextValue | null>(null);

export const PrismUiProvider: React.FC<{
  children: React.ReactNode;
  initialTheme?: ThemeMode;
  initialLocale?: LocaleMode;
}> = ({ children, initialTheme, initialLocale }) => {
  const [localeMode, setLocaleModeState] = useState<LocaleMode>(
    () => initialLocale ?? readStoredLocaleMode(),
  );
  const [locale, setResolvedLocale] = useState<Locale>(() =>
    resolveLocaleMode(initialLocale ?? readStoredLocaleMode()),
  );
  const [themeMode, setThemeModeState] = useState<ThemeMode>(() => initialTheme ?? readStoredTheme());
  const [resolvedTheme, setResolvedTheme] = useState<ResolvedTheme>(() => {
    if (typeof document !== "undefined") return applyThemeToDocument(themeMode);
    return themeMode === "system" ? "dark" : themeMode;
  });

  const setLocaleMode = useCallback((next: LocaleMode) => {
    setLocaleModeState(next);
    const resolved = resolveLocaleMode(next);
    setResolvedLocale(resolved);
    if (typeof document !== "undefined") {
      document.documentElement.lang = resolved;
    }
    try {
      if (next === "system") {
        localStorage.removeItem(LOCALE_KEY);
      } else {
        localStorage.setItem(LOCALE_KEY, next);
      }
    } catch {
      // ignore
    }
  }, []);

  const setLocale = useCallback(
    (next: Locale) => {
      setLocaleMode(next);
    },
    [setLocaleMode],
  );

  const setThemeMode = useCallback((next: ThemeMode) => {
    setThemeModeState(next);
    setResolvedTheme(applyThemeToDocument(next));
    try {
      if (next === "system") {
        localStorage.removeItem(THEME_KEY);
      } else {
        localStorage.setItem(THEME_KEY, next);
      }
    } catch {
      // ignore
    }
  }, []);

  useEffect(() => {
    setResolvedTheme(applyThemeToDocument(themeMode));
    const resolvedLoc = resolveLocaleMode(localeMode);
    setResolvedLocale(resolvedLoc);
    document.documentElement.lang = resolvedLoc;
  }, [themeMode, localeMode]);

  useEffect(() => {
    const mq = window.matchMedia?.("(prefers-color-scheme: dark)");
    const onMq = () => {
      if (themeMode === "system") {
        setResolvedTheme(mq.matches ? "dark" : "light");
      }
    };
    const onLang = () => {
      if (localeMode === "system") {
        const nextLoc = detectOsLocale();
        setResolvedLocale(nextLoc);
        document.documentElement.lang = nextLoc;
      }
    };
    const onStorage = (ev: StorageEvent) => {
      if (ev.key === THEME_KEY) {
        const next: ThemeMode = ev.newValue === "light" || ev.newValue === "dark" ? ev.newValue : "system";
        setThemeModeState(next);
        setResolvedTheme(applyThemeToDocument(next));
      } else if (ev.key === LOCALE_KEY) {
        const next: LocaleMode = ev.newValue === "zh-CN" || ev.newValue === "en" ? ev.newValue : "system";
        setLocaleModeState(next);
        const res = resolveLocaleMode(next);
        setResolvedLocale(res);
        document.documentElement.lang = res;
      }
    };
    mq?.addEventListener("change", onMq);
    window.addEventListener("languagechange", onLang);
    window.addEventListener("storage", onStorage);
    return () => {
      mq?.removeEventListener("change", onMq);
      window.removeEventListener("languagechange", onLang);
      window.removeEventListener("storage", onStorage);
    };
  }, [themeMode, localeMode]);

  const t = useCallback(
    (key: string, vars?: Record<string, string | number>) => {
      const dict = locale === "zh-CN" ? ZH_DICT : EN_DICT;
      let out = dict[key] ?? EN_DICT[key] ?? key;
      if (vars) {
        for (const [k, v] of Object.entries(vars)) {
          out = out.replaceAll(`{${k}}`, String(v));
        }
      }
      return out;
    },
    [locale],
  );

  const value = useMemo(
    () => ({
      locale,
      localeMode,
      setLocale,
      setLocaleMode,
      t,
      themeMode,
      resolvedTheme,
      setThemeMode,
    }),
    [locale, localeMode, setLocale, setLocaleMode, t, themeMode, resolvedTheme, setThemeMode],
  );

  return (
    <PrismUiContext.Provider value={value}>
      <PrismProvider
        className="pl-ui"
        mode={resolvedTheme}
        locale={locale === "en" ? "en-US" : "zh-CN"}
        config={prismConfig}
      >
        {children}
      </PrismProvider>
    </PrismUiContext.Provider>
  );
};

export function usePrismUi(): PrismUiContextValue {
  const ctx = useContext(PrismUiContext);
  if (!ctx) {
    throw new Error("usePrismUi must be used inside <PrismUiProvider>");
  }
  return ctx;
}
