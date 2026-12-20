# Linux KDE Plasma 6 免弹窗权限配置指南

PrismLink 在 Linux Wayland 桌面下按四级路由自动协商采集与相对鼠标注入后端：
- **P1 KDE Plasma 6 原生**：`zkde_screencast_unstable_v1` + `org.kde.KWin.EIS.RemoteDesktop` → `reis` (`libei`)
- **P4 XDG Desktop Portal 自动兜底**：单会话合并流程（`RemoteDesktop.CreateSession` → `SelectDevices` → `ScreenCast.SelectSources` → 单次 `RemoteDesktop.Start`），开启 `persist_mode = 2` 并将一次性 `restore_token` 以 `0600` 原子轮换保存至 `$XDG_STATE_HOME/prismlink/portal_restore_token`。

## 1. 启用 KDE Plasma 6 完全免弹窗（P1）

KWin 对受限 Wayland 协议与 EIS D-Bus 接口实施**二进制路径与系统 `.desktop` 文件精确校验**：

DEB、RPM 和 Arch 原生包已安装统一程序和[桌面入口](../packaging/linux/com.crackrammer.prismlink.desktop)。先检查系统级入口是否指向正在使用的程序。

```bash
command -v prismlink
grep '^Exec=' /usr/share/applications/com.crackrammer.prismlink.desktop
```

默认应分别显示 `/usr/bin/prismlink` 和 `Exec=/usr/bin/prismlink`。被控端通过 `prismlink host` 运行，桌面入口只填写可执行文件路径。

从源码手动安装时，先按 [README](../README.md) 编译统一程序，再在仓库根目录执行以下命令。若已通过包管理器安装，请保留软件包提供的入口，避免覆盖。

```bash
sudo install -Dm755 apps/desktop-launcher/src-tauri/target/release/prismlink /usr/bin/prismlink
sudo ./packaging/linux/install-kde-host-desktop.sh /usr/bin/prismlink
```

## 2. 开发期命令行后端切换

无需安装系统 `.desktop` 时，PrismLink 在默认的 `auto` 模式下会对 P1 执行整组原子检测，未获授权时自动回退至 P4 Portal 单会话流程（仅弹一次授权窗并自动持久化 `restore_token`）。也支持显式指定后端用于调试：

```bash
# 默认：P1 KDE 原生优先，失败整组回退 P4 Portal
prismlink host --wayland-backend=auto

# 强制验证 KDE 原生受限接口（未装 .desktop 时会直接返回权限诊断）
prismlink host --wayland-backend=kde

# 强制走 XDG Desktop Portal 单会话 + restore_token 轮换路径
prismlink host --wayland-backend=portal
```

## 3. 推荐系统调优（4K 120fps IDR 突发防丢包）

为使 `SO_RCVBUF`/`SO_SNDBUF` 完整生效至 8 MiB，建议在 `/etc/sysctl.d/99-prismlink.conf` 配置：
```ini
net.core.rmem_max = 8388608
net.core.wmem_max = 8388608
```
