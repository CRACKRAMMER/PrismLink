# Linux KDE Plasma 6 免弹窗权限配置指南

PrismLink 在 Linux Wayland 桌面下按四级路由自动协商采集与相对鼠标注入后端：
- **P1 KDE Plasma 6 原生**：`zkde_screencast_unstable_v1` + `org.kde.KWin.EIS.RemoteDesktop` → `reis` (`libei`)
- **P4 XDG Desktop Portal 自动兜底**：单会话合并流程（`RemoteDesktop.CreateSession` → `SelectDevices` → `ScreenCast.SelectSources` → 单次 `RemoteDesktop.Start`），开启 `persist_mode = 2` 并将一次性 `restore_token` 以 `0600` 原子轮换保存至 `$XDG_STATE_HOME/prismlink/portal_restore_token`。

## 1. 启用 KDE Plasma 6 完全免弹窗（P1）

KWin 对受限 Wayland 协议与 EIS D-Bus 接口实施**二进制路径与系统 `.desktop` 文件精确校验**：

1. 将编译好的 `prismlink-host` 安装至稳定路径（如 `/usr/bin/prismlink-host`）：
   ```bash
   cargo build --release --bin prismlink-host
   sudo install -Dm755 target/release/prismlink-host /usr/bin/prismlink-host
   ```
2. 将随仓模板 [com.crackrammer.prismlink.desktop](../packaging/linux/com.crackrammer.prismlink.desktop) 安装到系统级目录 `/usr/share/applications/`（**注意：用户目录 `~/.local/share/applications/` 会被 KWin 安全策略忽略**）：
   ```bash
   sudo install -Dm644 packaging/linux/com.crackrammer.prismlink.desktop \
     /usr/share/applications/com.crackrammer.prismlink.desktop
   ```
3. **关键要求——`Exec=` 路径精确匹配**：
   - `.desktop` 中的 `Exec=` 必须指向当前实际运行的 `prismlink-host` 可执行文件真实路径（若开发期从 `target/release/prismlink-host` 直接启动，需同步修改 `Exec=` 为对应绝对路径）。
   - KWin 要求**原生系统二进制部署**（严禁 Flatpak 沙箱，否则无法获得受限接口授权）。

## 2. 开发期命令行后端切换

无需安装系统 `.desktop` 时，PrismLink 在默认的 `auto` 模式下会对 P1 执行整组原子检测，未获授权时自动回退至 P4 Portal 单会话流程（仅弹一次授权窗并自动持久化 `restore_token`）。也支持显式指定后端用于调试：

```bash
# 默认：P1 KDE 原生优先，失败整组回退 P4 Portal
prismlink-host --wayland-backend=auto

# 强制验证 KDE 原生受限接口（未装 .desktop 时会直接返回权限诊断）
prismlink-host --wayland-backend=kde

# 强制走 XDG Desktop Portal 单会话 + restore_token 轮换路径
prismlink-host --wayland-backend=portal
```

## 3. 推荐系统调优（4K 120fps IDR 突发防丢包）

为使 `SO_RCVBUF`/`SO_SNDBUF` 完整生效至 8 MiB，建议在 `/etc/sysctl.d/99-prismlink.conf` 配置：
```ini
net.core.rmem_max = 8388608
net.core.wmem_max = 8388608
```
