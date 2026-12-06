# Linux SDDM 远程控制与锁屏自动解锁指南

在 Linux Wayland 环境下，系统开机停留在 SDDM 登录界面时，用户级 Wayland 合成器（KWin / Mutter）与 PipeWire 尚未启动。PrismLink 提供 **双模方案** 以满足不同的安全模型与无人值守需求：

| 维度 | 方案 B：自动登录 + 瞬间锁屏 + 鉴权自动解锁（推荐日常） | 方案 A：系统级 `prismlink-greeter.service`（纯 SDDM 远程登录） |
| :--- | :--- | :--- |
| **开机停留在哪** | 自动进入桌面并在 1 秒内立即锁屏 | 停留在标准 SDDM 登录界面 |
| **视频与输入链路** | 用户级 Wayland PipeWire + KWin EIS（完整性能/音频/剪贴板） | `libdrm` KMS `DMA-BUF`（含 `MAP_DUMB` 虚拟机回退）+ `/dev/uinput` |
| **权限要求** | 仅安装最小权限 Polkit 规则 `50-prismlink-unlock.rules` | 系统级 systemd unit（仅 `CAP_SYS_ADMIN` + `video/render/input` 组） |
| **解锁/登录方式** | 已配对受信任设备连入时自动调用 `loginctl unlock-session` | 客户端直接看到 SDDM 画面并输入系统密码登录，登录后自动移交端口给用户级 `prismlink-host` |
| **适用场景** | 个人主力工作站、无人值守开发机、开箱即用 | 多用户主机、严禁自动登录的企业/公用终端 |

---

## 快速一键配置

PrismLink 随 Linux 发行包内置了辅助部署脚本 `setup-sddm-unattended.sh`：

```bash
# 仅预览变更（不写入系统文件）
bash /usr/share/prismlink/setup-sddm-unattended.sh --mode both --dry-run

# 方案 B（推荐）：SDDM 自动登录 + 启动瞬间锁屏 + Polkit 自动解锁规则
sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode autologin-lock --user "$USER" --session plasma

# 方案 A：启用系统级 SDDM Greeter 远控守护进程
sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode greeter-kms --user "$USER"

# 同时启用方案 A + 方案 B
sudo /usr/share/prismlink/setup-sddm-unattended.sh --mode both --user "$USER"
```

---

## 方案 B 安全边界与行为说明

1. **默认关闭**：`PersistedHostSettings.auto_unlock_on_connect` 默认为 `false`，需在 Host 管理台（`本机被控 -> 采集与编码`）或 `~/.config/prismlink/host.toml` 中显式开启。
2. **四重强制门禁**：仅当 **全部满足** 以下条件时才触发解锁：
   - Host 已显式开启 `auto_unlock_on_connect = true`；
   - 连接客户端已完成 TLS 1.3 双向 Ed25519 认证且属于 `authorized_clients.toml` 中**已配对受信任设备**（首次 PIN / 临时未配对设备**绝不解锁**）；
   - 当前会话不是「仅观看（`view_only`）」模式且拥有键鼠控制权；
   - `systemd-logind` 报告当前活跃图形会话处于锁定状态（`LockedHint == true`）。
3. **可审计**：每次自动解锁都会写入审计日志事件 `session_auto_unlocked`（可在管理台「审计日志」中随时核查）。
4. **最小权限 Polkit 规则**：`50-prismlink-unlock.rules` 仅放行 `org.freedesktop.login1.lock-sessions`，不授予任何 root 或其他系统管理权限。

---

## 方案 A（`--system-greeter`）架构与移交流程

```text
开机进入 SDDM (seat0 Class=greeter)
  └─ prismlink-greeter.service 启动 DRM/KMS DMA-BUF 采集 + /dev/uinput 虚拟键鼠
       └─ 使用 /var/lib/prismlink 共享 Ed25519 身份与信任库监听 TCP 48989 / UDP 48990
            └─ 远控端连接并输入系统密码登录 Plasma / GNOME
                 └─ logind seat0 切换为 Class=user -> greeter 立即释放 TCP/UDP 端口进入零占用待命
                      └─ 用户级 prismlink.service 无缝接管端口与完整桌面会话
                           └─ 用户注销退回 SDDM -> greeter 自动恢复监听
```

### 同步主机身份（避免 SDDM 与用户会话指纹不一致）
若手动配置方案 A，请将用户态 Host 的身份与已授权客户端复制到 `/var/lib/prismlink/`（`0600` 权限）：

```bash
sudo install -Dm600 ~/.local/share/prismlink/host/identity_ed25519.key /var/lib/prismlink/identity_ed25519.key
sudo install -Dm600 ~/.local/share/prismlink/host/authorized_clients.toml /var/lib/prismlink/authorized_clients.toml
sudo systemctl enable --now prismlink-greeter.service
```
