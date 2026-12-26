import type { HumanErrorGuide, Locale, ParsedPairUri } from "./types";

/**
 * Parse compact `prismlink://pair?v=1&hid=...&addrs=...&pin=...` (or legacy `host=pl-...`) URIs.
 */
export function parsePairUri(raw: string): ParsedPairUri | null {
  const trimmed = raw.trim();
  const prefix = /^prismlink:\/\/pair\?/i.exec(trimmed);
  if (!prefix) {
    return null;
  }
  const query = trimmed.slice(prefix[0].length);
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
  const scopeRaw = (params.get("scope") ?? "").trim().toLowerCase();
  const scope: "remote" | "collab" | undefined =
    scopeRaw === "collab" || scopeRaw === "remote" ? scopeRaw : undefined;
  const relay = params.get("relay")?.trim() || undefined;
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
    scope,
    relay,
    expiresUnixSecs,
    expired: expiresUnixSecs !== undefined ? nowUnix > expiresUnixSecs : false,
  };
}

/**
 * Format an IP/host + port pair safely for IPv6 (preserving `[::1]:48989` brackets).
 */
export function formatHostPort(host: string, port: number): string {
  const clean = host.trim().replace(/^\[|\]$/g, "");
  if (clean.includes(":")) {
    return `[${clean}]:${port}`;
  }
  return `${clean}:${port}`;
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

  if (lower.includes("session_already_connecting")) {
    return {
      code: "SESSION_ALREADY_CONNECTING",
      severity: "warn",
      title: zh ? "正在连接该主机，请稍候" : "Already connecting to this host",
      summary: zh
        ? "当前已有针对同一台主机的连接请求正在建立中，已自动拦截重复会话。如需重试请先取消当前连接。"
        : "A connection attempt to this host is already in progress. Wait for it to finish or cancel it before retrying.",
      fixSteps: zh
        ? ["等待当前连接完成或超时", "如需立即中止，请在顶部「活动远控会话」栏点击该主机旁的 × 取消"]
        : ["Wait for the current connection attempt to finish", "Click × next to the host in the Active Sessions bar to cancel"],
    };
  }

  if (lower.includes("session_already_active")) {
    return {
      code: "SESSION_ALREADY_ACTIVE",
      severity: "warn",
      title: zh ? "该主机已存在活动远控会话" : "Session already active for this host",
      summary: zh
        ? "同一台主机同一时间仅允许保留一个远控会话。请切回已有远控窗口，或先在顶部会话栏断开后再重新连接。"
        : "Only one remote session per host is permitted at a time. Switch to the existing window or disconnect it first.",
      fixSteps: zh
        ? ["切换到当前已打开的远控串流窗口", "或在顶部「活动远控会话」栏点击 × 断开现有会话后重连"]
        : ["Switch to the existing remote desktop window", "Or click × in the Active Sessions bar to disconnect first"],
    };
  }

  if (/device revoked|peer revoked|revoked during authentication|pairing revoked/.test(lower)) {
    return {
      code: "DEVICE_REVOKED",
      severity: "warn",
      title: zh ? "设备已解除配对" : "Device unpaired",
      summary: zh
        ? "请核实双方身份，再用新配对码建立信任。"
        : "Verify both devices and pair again with a fresh PIN.",
      fixSteps: zh
        ? ["在协同中心选择设备并重新配对", "或在对方升级后重新请求远控，输入新的远控配对码并等待对方审批"]
        : ["Pair again in Collaboration", "Or update the host, reconnect with a fresh remote PIN and wait for approval"],
      primaryActionLabel: zh ? "打开协同中心" : "Open Collaboration",
      primaryActionKind: "open_collaboration",
    };
  }

  if (/\b429\b|too_many_attempts|rate[ _-]?limit/.test(lower)) {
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

  if (lower.includes("approval_denied") || lower.includes("approval") || lower.includes("rejected_by_host")) {
    return {
      code: "APPROVAL_DENIED",
      severity: "warn",
      title: zh ? "被控端已拒绝接入或审批超时" : "Host operator declined or timed out",
      summary: zh
        ? "被控端开启了有人值守手动审批，对方拒绝了本次连接请求或 30 秒内未确认。"
        : "The host requires manual session approval and either declined this request or did not respond within 30 seconds.",
      fixSteps: zh
        ? ["请确认被控端操作者点击「按已授权权限接入」或「仅观看」", "若对方未收到请求，请核实设备身份与远控权限后重试"]
        : ["Ask the host operator to accept within policy or choose View-Only", "If no request appears, verify the device and its remote access permissions before retrying"],
      primaryActionLabel: zh ? "重新请求连接" : "Retry Connection",
      primaryActionKind: "retry",
    };
  }

  if (lower.includes("unattended password") || lower.includes("invalid unattended")) {
    return {
      code: "PASSWORD_INVALID",
      severity: "warn",
      title: zh ? "无人值守密码错误或未启用" : "Invalid or unconfigured unattended password",
      summary: zh
        ? "输入的无人值守密码与被控端 Argon2id 校验不匹配，或该主机尚未设置固定访问密码。"
        : "The unattended access password did not match the host's Argon2id hash, or unattended password login is not enabled on this host.",
      fixSteps: zh
        ? ["核对密码大小写，或切换为 6 位一次性配对码进行配对", "在被控端管理台「配对与设备 → 无人值守密码」确认已保存密码"]
        : ["Check password spelling or switch to a 6-digit pairing PIN", "Verify unattended password is configured in Host Console → Pairing & Devices"],
      primaryActionLabel: zh ? "重新验证" : "Retry Auth",
      primaryActionKind: "open_pin",
    };
  }

  if (
    lower.includes("err_protocol_upgrade_required") ||
    lower.includes("plaintext pin") ||
    lower.includes("skipped pake")
  ) {
    return {
      code: "PROTOCOL_UPGRADE_REQUIRED",
      severity: "warn",
      title: zh ? "双方 PrismLink 版本不兼容，请先升级" : "PrismLink version upgrade required",
      summary: zh
        ? "当前版本已启用端到端 PAKE 加密配对，不再兼容旧版明文配对协议。请将两端更新至 PrismLink 0.3.0 或更高版本后重试。"
        : "This version requires encrypted PAKE pairing and no longer accepts legacy plaintext PIN handshakes. Update both devices to PrismLink 0.3.0+ and retry.",
      fixSteps: zh
        ? ["在两端打开「设置 → 检查更新」升级至 PrismLink 0.3.0 或更高版本", "升级完成后重新生成 6 位配对码并建立配对"]
        : ["Update both devices to PrismLink 0.3.0 or newer in Settings → Updates", "Generate a fresh 6-digit pairing code after updating"],
      primaryActionLabel: zh ? "重试连接" : "Retry",
      primaryActionKind: "retry",
    };
  }

  if (
    lower.includes("err_pake_pin_invalid") ||
    lower.includes("pin_invalid") ||
    lower.includes("invalid_pin") ||
    lower.includes("pininvalid") ||
    lower.includes("invalid or expired pairing pin") ||
    lower.includes("401")
  ) {
    return {
      code: "PIN_INVALID",
      severity: "warn",
      title: zh ? "6 位配对码无效或已过期" : "Invalid or expired 6-digit PIN",
      summary: zh
        ? "配对码有效期为 60 秒且仅限单次使用。请在被控端重新生成后再输入。"
        : "Pairing PINs expire after 60 seconds and are single-use. Generate a fresh code on the host.",
      fixSteps: zh
        ? ["在被控端托盘右键选择「生成 6 位配对码和二维码」", "直接整串粘贴 6 位数字或配对链接即可自动填充"]
        : ["Open the host tray menu and select 'Generate 6-Digit PIN & QR'", "Paste all 6 digits or the prismlink://pair link directly"],
      primaryActionLabel: zh ? "重新输入配对码" : "Enter PIN Again",
      primaryActionKind: "open_pin",
    };
  }

  if (/\bderp\b|tailscale.*relay|relay.*derp/.test(lower)) {
    return {
      code: "TAILSCALE_DERP",
      severity: "warn",
      title: zh ? "当前经过 Tailscale DERP 中继（延迟较高）" : "Relayed via Tailscale DERP",
      summary: zh
        ? "两端未能建立 UDP 直连，已自动切换至 DERP 应急档（≤1150B / 5–15 Mbps）优先保障操控响应。"
        : "Direct UDP hole-punching failed. PrismLink switched to DERP emergency mode (≤1150B, 5–15 Mbps) to keep input responsive.",
      fixSteps: zh
        ? ["检查路由器是否开启 UPnP / NAT-PMP 或允许 UDP 41641 端口", "如处于双层对称 NAT 环境，建议切至「720p · 60Hz」低带宽档位"]
        : ["Check router UPnP / NAT-PMP or UDP port 41641 reachability", "Switch to 720p · 60Hz (Low Bitrate) if behind symmetric NAT"],
      fixCommand: "tailscale netcheck",
      primaryActionLabel: zh ? "切换至低带宽档 (720p · 60Hz)" : "Switch to 720p · 60Hz (Low Bitrate)",
      primaryActionKind: "switch_saver",
    };
  }

  if (lower.includes("desktop") && lower.includes("kde")) {
    return {
      code: "KDE_PERMISSION",
      severity: "warn",
      title: zh ? "缺少 KDE Plasma 6 免弹窗授权声明" : "KDE Plasma 6 system desktop entry missing",
      summary: zh
        ? "未检测到系统级 `/usr/share/applications/com.crackrammer.prismlink.desktop`，被控端已回退至 Portal 弹窗模式。"
        : "System .desktop entry is missing; host fell back to XDG Portal prompts.",
      fixSteps: zh
        ? ["在被控端执行下方命令安装受限接口声明后重启 prismlink"]
        : ["Run the command below on the Linux host and restart prismlink"],
      fixCommand:
        "sudo install -Dm644 packaging/linux/com.crackrammer.prismlink.desktop /usr/share/applications/com.crackrammer.prismlink.desktop",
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
              "点击右上角「快速配对」，输入该主机 IP:端口 或粘贴配对链接，并使用新 6 位 PIN 重新配对",
            ]
          : [
              "Open the host card settings drawer and click 'Forget Host' to remove the stale entry",
              "Use 'Quick Pair' with the host IP:port or pair URI and pair again with a fresh 6-digit PIN",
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

  if (
    lower.includes("stream_bin_spawn_failed") ||
    lower.includes("client_bin") ||
    lower.includes("prismlink-client") ||
    lower.includes("prismlink stream")
  ) {
    return {
      code: "CLIENT_BINARY_MISSING",
      severity: "error",
      title: zh ? "无法启动原生串流进程 prismlink stream" : "Unable to launch native streaming engine (prismlink stream)",
      summary: zh
        ? "桌面启动器未能拉起原生串流引擎（检查 PRISMLINK_STREAM_BIN、当前 prismlink 程序路径与系统运行库）。"
        : "Launcher could not spawn the native streaming engine via PRISMLINK_STREAM_BIN, the unified prismlink binary, or PATH.",
      fixSteps: zh
        ? ["确认安装完整的统一二进制 prismlink 并具备可执行权限，且系统已安装 SDL3 / Vulkan 依赖"]
        : ["Verify the unified prismlink binary is installed, executable, and its SDL3/Vulkan libraries are present"],
      fixCommand: "cargo build --release --manifest-path apps/desktop-launcher/src-tauri/Cargo.toml --bin prismlink",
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
