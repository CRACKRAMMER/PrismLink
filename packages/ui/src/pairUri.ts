import type { HumanErrorGuide, Locale, ParsedPairUri } from "./types";

/**
 * Parse compact `prismlink://pair?v=1&hid=...&addrs=...&pin=...` (or legacy `host=pl-...`) URIs.
 */
export function parsePairUri(raw: string): ParsedPairUri | null {
  const trimmed = raw.trim();
  if (!trimmed.startsWith("prismlink://pair?")) {
    return null;
  }
  const query = trimmed.slice("prismlink://pair?".length);
  const params = new URLSearchParams(query);
  const hid = params.get("hid") ?? params.get("host");
  if (!hid || hid.trim().length < 8) {
    return null;
  }

  const addrsRaw = params.get("addrs") ?? "";
  const addrs = addrsRaw
    .split(",")
    .map((s) => s.trim().replace(/^\[|\]$/g, ""))
    .filter((s) => s.length > 0)
    .slice(0, 4);

  const tcpPort = Number(params.get("tcp") ?? "48989");
  const udpPort = Number(params.get("udp") ?? "48990");
  const pinRaw = (params.get("pin") ?? "").replace(/\D/g, "");
  const expRaw = params.get("exp");
  const expiresUnixSecs = expRaw && /^\d+$/.test(expRaw) ? Number(expRaw) : undefined;
  const nowUnix = Math.floor(Date.now() / 1000);

  return {
    hid: hid.trim(),
    hostName: params.get("name")?.trim() || undefined,
    addrs,
    tcpPort: Number.isFinite(tcpPort) && tcpPort > 0 && tcpPort <= 65535 ? tcpPort : 48989,
    udpPort: Number.isFinite(udpPort) && udpPort > 0 && udpPort <= 65535 ? udpPort : 48990,
    pin: pinRaw.length === 6 ? pinRaw : undefined,
    expiresUnixSecs,
    expired: expiresUnixSecs !== undefined ? nowUnix > expiresUnixSecs : false,
  };
}

/**
 * Translate raw engine/network error strings into clear, actionable user guidance cards.
 */
export function translateErrorToGuide(
  rawError: string,
  locale: Locale,
  ctx?: { hasWolMac?: boolean },
): HumanErrorGuide {
  const lower = rawError.toLowerCase();
  const zh = locale === "zh-CN";

  if (lower.includes("429") || lower.includes("too_many_attempts") || lower.includes("rate")) {
    return {
      code: "PIN_RATE_LIMITED",
      severity: "warn",
      title: zh ? "配对尝试过于频繁，请稍候" : "Too many PIN attempts",
      summary: zh
        ? "被控端已触发防爆破限流保护（60 秒内错误 5 次）。请在冷却结束后向被控端重新获取 6 位配对码。"
        : "The host temporarily rate-limited pairing after 5 invalid attempts. Wait 60 seconds and generate a fresh PIN on the host.",
      fixSteps: zh
        ? ["等待约 60 秒冷却时间", "在被控端系统托盘或 /admin 点击「重新生成 6 位配对码」"]
        : ["Wait ~60 seconds for the cooldown to clear", "Generate a new 6-digit PIN from the host tray or /admin"],
      primaryActionLabel: zh ? "重新输入配对码" : "Retry PIN",
      primaryActionKind: "open_pin",
    };
  }

  if (lower.includes("invalid_pin") || lower.includes("pininvalid") || lower.includes("401")) {
    return {
      code: "PIN_INVALID",
      severity: "warn",
      title: zh ? "6 位配对码无效或已过期" : "Invalid or expired 6-digit PIN",
      summary: zh
        ? "配对码有效期为 60 秒且仅限单次使用。请在被控端重新生成后再输入。"
        : "Pairing PINs expire after 60 seconds and are single-use. Generate a fresh code on the host.",
      fixSteps: zh
        ? ["在被控端托盘右键选择「生成 6 位配对码 & 二维码」", "直接整串粘贴 6 位数字或配对链接即可自动填充"]
        : ["Open the host tray menu and select 'Generate 6-Digit PIN & QR'", "Paste all 6 digits or the prismlink://pair link directly"],
      primaryActionLabel: zh ? "重新输入配对码" : "Enter PIN Again",
      primaryActionKind: "open_pin",
    };
  }

  if (lower.includes("derp") || lower.includes("relay")) {
    return {
      code: "TAILSCALE_DERP",
      severity: "warn",
      title: zh ? "当前经过 Tailscale DERP 中继（延迟较高）" : "Relayed via Tailscale DERP",
      summary: zh
        ? "两端未能建立 UDP 直连，已自动切换至 DERP 应急档（≤1150B / 5–15 Mbps）优先保障操控响应。"
        : "Direct UDP hole-punching failed. PrismLink switched to DERP emergency mode (≤1150B, 5–15 Mbps) to keep input responsive.",
      fixSteps: zh
        ? ["检查路由器是否开启 UPnP / NAT-PMP 或允许 UDP 41641 端口", "如处于双层对称 NAT 环境，建议切至「移动省流」预设"]
        : ["Check router UPnP / NAT-PMP or UDP port 41641 reachability", "Switch to the Mobile Saver preset if behind symmetric NAT"],
      fixCommand: "tailscale netcheck",
      primaryActionLabel: zh ? "切换至移动省流档" : "Switch to Mobile Saver",
      primaryActionKind: "switch_saver",
    };
  }

  if (lower.includes("desktop") && lower.includes("kde")) {
    return {
      code: "KDE_PERMISSION",
      severity: "warn",
      title: zh ? "缺少 KDE Plasma 6 免弹窗授权声明" : "KDE Plasma 6 system desktop entry missing",
      summary: zh
        ? "未检测到系统级 `/usr/share/applications/org.prismlink.Host.desktop`，被控端已回退至 Portal 弹窗模式。"
        : "System .desktop entry is missing; host fell back to XDG Portal prompts.",
      fixSteps: zh
        ? ["在被控端执行下方命令安装受限接口声明后重启 prismlink-host"]
        : ["Run the command below on the Linux host and restart prismlink-host"],
      fixCommand:
        "sudo install -Dm644 packaging/linux/org.prismlink.Host.desktop /usr/share/applications/org.prismlink.Host.desktop",
      primaryActionLabel: zh ? "打开本机环境体检" : "Open Health Check",
      primaryActionKind: "open_health",
    };
  }

  if (lower.includes("tcc") || lower.includes("screen recording") || lower.includes("accessibility")) {
    return {
      code: "MACOS_TCC",
      severity: "error",
      title: zh ? "被控端缺少 macOS 屏幕录制或辅助功能权限" : "macOS Screen Recording / Accessibility permission required",
      summary: zh
        ? "请在 macOS 被控端「系统设置 → 隐私与安全性」中勾选 PrismLink 的屏幕录制与辅助功能权限。"
        : "Enable Screen Recording and Accessibility for PrismLink in macOS System Settings → Privacy & Security.",
      fixSteps: zh
        ? ["打开 macOS 系统设置 → 隐私与安全性 → 屏幕录制 / 辅助功能", "允许 PrismLink Host 后重启服务"]
        : ["Open System Settings → Privacy & Security → Screen Recording & Accessibility", "Authorize PrismLink Host and relaunch"],
      primaryActionLabel: zh ? "重试连接" : "Retry",
      primaryActionKind: "retry",
    };
  }

  if (
    lower.includes("host id") ||
    lower.includes("peer identity") ||
    lower.includes("mismatch") ||
    lower.includes("certificate")
  ) {
    return {
      code: "HOST_IDENTITY_MISMATCH",
      severity: "error",
      title: zh ? "被控端 Ed25519 身份指纹已变更" : "Host Ed25519 identity fingerprint mismatch",
      summary: zh
        ? "该 IP:端口 上运行的 PrismLink Host 使用了新的 Ed25519 身份密钥（常见于被控端重装或更换 --data-dir 数据目录），出于端到端安全已阻止自动直连。"
        : "The host at this address presented a different Ed25519 identity key (common after reinstalling or changing --data-dir). Connection was blocked for end-to-end security.",
      fixSteps: zh
        ? [
            "点击此主机卡片右上角设置图标 → 底部「忘记主机」移除旧记录",
            "点击右上角「添加 / 配对主机」，输入该主机 IP:端口 或粘贴配对链接，并使用新 6 位 PIN 重新配对",
          ]
        : [
            "Open the host card settings drawer and click 'Forget Host' to remove the stale entry",
            "Use 'Add / Pair Host' with the host IP:port or pair URI and pair again with a fresh 6-digit PIN",
          ],
      primaryActionLabel: zh ? "重试连接" : "Retry",
      primaryActionKind: "retry",
    };
  }

  if (
    lower.includes("refused") ||
    lower.includes("timed out") ||
    lower.includes("unreachable") ||
    lower.includes("offline")
  ) {
    return {
      code: "HOST_UNREACHABLE",
      severity: "error",
      title: zh ? "无法连接到目标主机" : "Unable to reach target host",
      summary: zh
        ? "目标主机可能已休眠、未启动 PrismLink Host，或防火墙阻止了 TCP 48989 / UDP 48990。"
        : "The host may be asleep, prismlink-host is not running, or firewall rules block TCP 48989 / UDP 48990.",
      fixSteps: zh
        ? [
            ctx?.hasWolMac
              ? "若主机处于局域网休眠状态，可先点击下方「一键 WoL 唤醒」"
              : "确认目标主机已启动 prismlink-host（系统托盘图标在线）",
            "确认局域网或 Tailscale 网络互通，端口 48989/TCP 与 48990/UDP 未被拦截",
          ]
        : [
            ctx?.hasWolMac
              ? "If the machine is sleeping on LAN, wake it via Wake-on-LAN below"
              : "Verify prismlink-host is running in the system tray on the target machine",
            "Verify LAN / Tailscale reachability on TCP 48989 and UDP 48990",
          ],
      primaryActionLabel: ctx?.hasWolMac
        ? zh
          ? "一键 WoL 唤醒"
          : "Wake via WoL"
        : zh
          ? "重试连接"
          : "Retry Connection",
      primaryActionKind: ctx?.hasWolMac ? "wol" : "retry",
    };
  }

  if (lower.includes("client_bin") || lower.includes("not found") || lower.includes("spawn")) {
    return {
      code: "CLIENT_BINARY_MISSING",
      severity: "error",
      title: zh ? "未找到原生串流引擎 prismlink-client" : "Native streaming binary prismlink-client not found",
      summary: zh
        ? "桌面启动器按 PRISMLINK_CLIENT_BIN → 同目录兄弟程序 → PATH 顺序未找到原生串流客户端。"
        : "Launcher could not locate prismlink-client via PRISMLINK_CLIENT_BIN, sibling directory, or PATH.",
      fixSteps: zh
        ? ["构建或安装 prismlink-client 并放置于启动器同级目录或系统 PATH 中"]
        : ["Build or install prismlink-client alongside the launcher binary or in PATH"],
      fixCommand: "cargo build --release --bin prismlink-client",
      primaryActionLabel: zh ? "重试" : "Retry",
      primaryActionKind: "retry",
    };
  }

  return {
    code: "GENERIC_ERROR",
    severity: "error",
    title: zh ? "连接未能完成" : "Connection interrupted",
    summary: rawError,
    fixSteps: zh
      ? ["检查双方网络状态后点击重试", "若问题持续，可前往「本机被控 → 环境体检」排查权限与驱动"]
      : ["Check network connectivity and retry", "Open Health Check in Host Console if the issue persists"],
    primaryActionLabel: zh ? "重试连接" : "Retry",
    primaryActionKind: "retry",
  };
}
