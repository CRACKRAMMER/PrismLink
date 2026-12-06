# PrismLink CI / Release & 本地打包指南

本文档说明 PrismLink 的 GitHub Actions 自动化验证与全平台发布流水线、Arch Linux Pacman / AUR 与 macOS Homebrew Tap 分发机制，以及统一输出至 `./releases/` 目录的本地打包工具链。

---

## 1. 本地打包（统一输出至 `./releases/`）

仓库根目录 `.gitignore` 已忽略 `/releases/` 与本地签名目录 `keystore/`、`keystore.properties`。本地打包由 [scripts/build_local_release.py](../scripts/build_local_release.py) 主导编排（[scripts/package-local.sh](../scripts/package-local.sh) 作为兼容包装入口），默认维护 `./releases/.local_build_seq.json` 单调本地构建序号（`.local.<N>`），确保本地测试包与正式发布版在 Android 与 Arch 上始终平滑升级、永不降级冲突。

### Linux / macOS / Android（Python 主入口 & Shell 包装）

```bash
# 按宿主工具链自动探测打包目标（输出到 ./releases/ + SHA256SUMS.txt）
python3 scripts/build_local_release.py
# 或使用兼容入口：
./scripts/package-local.sh

# 复用已编译的 Release 二进制与 Android .so，仅重新打发行包（支持离线 Gradle）
python3 scripts/build_local_release.py --skip-build --offline

# 仅构建本机 Arch Linux 原生双包（prismlink + prismlink-relay，含文件无冲突校验）
python3 scripts/build_local_release.py --targets arch --skip-build

# 仅构建独立零知识中继包与 Linux 便携 tarball
python3 scripts/build_local_release.py --targets linux-tarball,relay --skip-build

# 仅构建 Android APK（默认 arm64-v8a；若存在 keystore/keystore.properties 或 ANDROID_KEYSTORE_* 自动签正式版）
python3 scripts/build_local_release.py --targets android --offline
# 如需包含 x86_64 模拟器 ABI：
python3 scripts/build_local_release.py --targets android --android-abis arm64-v8a,x86_64 --offline

# 同步全仓库 12 处版本号（Cargo / npm / Tauri / Gradle / Arch PKGBUILD / RPM spec / macOS Info.plist）
python3 scripts/build_local_release.py --bump-version 0.2.0 --targets arch --skip-build
```

本地常见产物命名（带单调 `.local.<N>` 序号；传入 `--release-version` 时去除 `-local.<N>`）：

- Arch Linux：`prismlink-<ver>.local.<N>-1-x86_64.pkg.tar.zst`、`prismlink-relay-<ver>.local.<N>-1-x86_64.pkg.tar.zst`
- Linux Tarball / RPM / DEB / AppImage：`prismlink-v<ver>-local.<N>-linux-x64.tar.gz`、`prismlink-<base>-0.local.<N>.x86_64.rpm`、`prismlink_<ver>~local.<N>_amd64.deb`、`prismlink-v<ver>-local.<N>-linux-x64.AppImage`（`linux-appimage` 会自动复用系统 `appimagetool` 或本地缓存的 `~/.cache/tauri/linuxdeploy-plugin-appimage.AppImage` + `runtime-x86_64`）
- 独立中继服务端：`prismlink-v<ver>-local.<N>-relay-linux-x64.tar.gz`
- Android APK：`prismlink-v<ver>-local.<N>-android-arm64.apk`（有本地 Keystore）或 `prismlink-v<ver>-local.<N>-android-arm64-debug.apk`（本地无 Keystore 自动回退 Debug）
- macOS：`prismlink-v<ver>-local.<N>-macos-arm64.dmg`

校验产物完整性：

```bash
(cd releases && sha256sum -c SHA256SUMS.txt)
```

### Windows（[scripts/package-local.ps1](../scripts/package-local.ps1)）

```powershell
# 构建并输出 prismlink-v<ver>-windows-x64.{msi,zip} 与 SHA256SUMS.txt 到 .\releases\
pwsh -File scripts/package-local.ps1
```

若配置了 `WINDOWS_CERTIFICATE` + `WINDOWS_CERTIFICATE_PASSWORD`（或 `WINDOWS_CERT_PFX_PATH` + `WINDOWS_CERT_PASSWORD`）且存在 `signtool.exe`，脚本会对 `.exe` 与 `.msi` 执行 SHA-256 Authenticode 签名；未配置时自动回退未签名安装包。

---

## 2. GitHub Actions 工作流说明

| 工作流 | 触发时机 | 职责摘要 |
| :--- | :--- | :--- |
| [ci.yml](../.github/workflows/ci.yml) | Push `main`/`master`、PR、`workflow_dispatch`、`workflow_call` | 前端 Typecheck/Vitest、Python 打包脚本单测、品牌清洁度门禁、Linux/Windows/macOS Rust + Clippy + Tauri + CoreAudio HAL 编译与单测、Android NDK 16 KB ELF 页对齐 `.so` + JUnit + Debug APK |
| [release.yml](../.github/workflows/release.yml) | Push `v*` 标签、`workflow_dispatch` | 先调用 `ci.yml` 与 [scripts/release.py](../scripts/release.py) 强校验全仓库 12 处清单版本；并行构建并归一化全平台产物；推送标签时创建 **Draft Prerelease** + `SHA256SUMS.txt` |
| [arch-repo.yml](../.github/workflows/arch-repo.yml) | `v*` 标签、Release Published、`workflow_dispatch` | 在 `archlinux:base-devel` 容器原生编译 `prismlink` 与 `prismlink-relay`，增量合并推送至 `CRACKRAMMER/arch-repo`（`[crackrammer]`，未设 Token 时回退本仓 `gh-pages` `[prismlink]`），并附加 `.pkg.tar.zst` 到对应 Release |
| [homebrew-tap.yml](../.github/workflows/homebrew-tap.yml) | Release Published、`workflow_dispatch` | 读取 `SHA256SUMS.txt` 中 `prismlink-macos-arm64.dmg` 的校验和，自动更新 `CRACKRAMMER/homebrew-tap` 的 `Casks/prismlink.rb` |

### 正式 Release 标准化资产命名（CI）

| 平台 Job | 产出文件名 |
| :--- | :--- |
| `package-linux` (`ubuntu-24.04`) | `prismlink-linux-x64.tar.gz`、`prismlink-linux-x64.deb`、`prismlink-linux-x64.rpm`、`prismlink-linux-x64.AppImage` |
| `package-windows` (`windows-latest`) | `prismlink-windows-x64.msi`、`prismlink-windows-x64.zip` |
| `package-macos` (`macos-latest`) | `prismlink-macos-arm64.dmg`（内含 `PrismLink.app` + `PrismLinkVirtualMic.driver`） |
| `package-relay` (`ubuntu-24.04`) | `prismlink-relay-linux-x64.tar.gz`、`prismlink-relay-linux-arm64.tar.gz` |
| `package-android` (`ubuntu-24.04`) | `prismlink-android-arm64.apk`（仅 `arm64-v8a` 瘦身正式签名包） |
| `arch-repo.yml` (`archlinux:base-devel`) | `prismlink-<ver>-1-x86_64.pkg.tar.zst`、`prismlink-relay-<ver>-1-x86_64.pkg.tar.zst` |

---

## 3. GitHub Secrets 与分发配置矩阵（对齐 `CRACKRAMMER` 生态）

| 平台 / 渠道 | 签名与发布策略 | 所需 GitHub Secrets |
| :--- | :--- | :--- |
| **Android（强制严格）** | 必须配置全部 4 个 Secrets，缺失时 `package-android` 立即失败中止；发布流仅保留 `arm64-v8a` | `ANDROID_KEYSTORE_BASE64`<br>`ANDROID_KEYSTORE_PASSWORD`<br>`ANDROID_KEY_ALIAS`<br>`ANDROID_KEY_PASSWORD` |
| **macOS（支持回退）** | 配齐证书时使用 Developer ID 签名（配齐 Apple ID 后自动公证并装订）；否则自动回退 `codesign --sign -` ad-hoc 签名 | 可选：`APPLE_CERTIFICATE`、`APPLE_CERTIFICATE_PASSWORD`、`APPLE_SIGNING_IDENTITY`<br>可选公证：`APPLE_ID`、`APPLE_PASSWORD`、`APPLE_TEAM_ID` |
| **Windows（支持回退）** | 配置证书后对 `.exe` 与 `.msi` 执行 SHA-256 Authenticode 签名；否则优雅回退未签名安装包 | 可选：`WINDOWS_CERTIFICATE`、`WINDOWS_CERTIFICATE_PASSWORD`（可选变量 `vars.WINDOWS_TIMESTAMP_URL`） |
| **Arch Pacman（支持回退）** | 有 `ARCH_REPO_TOKEN` 时增量合并进 `CRACKRAMMER/arch-repo`；否则回退本仓库 `gh-pages`；无 GPG Key 时建无签名 HTTPS 源 | 可选：`ARCH_REPO_TOKEN`、`ARCH_GPG_PRIVATE_KEY`、`ARCH_GPG_PASSPHRASE` |
| **Homebrew Tap（可选）** | 有 `HOMEBREW_TAP_TOKEN` 时更新 `CRACKRAMMER/homebrew-tap` 的 `Casks/prismlink.rb`；未配置则自动跳过 | 可选：`HOMEBREW_TAP_TOKEN` |

本地 Android 正式签名还支持将属性与 Keystore 放置在已 gitignore 的 `keystore/keystore.properties`（或 `apps/android/keystore.properties`）中，格式示例：

```properties
storeFile=prismlink-release.jks
storePassword=your-store-password
keyAlias=prismlink
keyPassword=your-key-password
```

---

## 4. AUR 源码构建模板与无头中继部署

- AUR 模板位于 [packaging/aur/prismlink-git/PKGBUILD](../packaging/aur/prismlink-git/PKGBUILD) 与 [packaging/aur/prismlink-relay-git/PKGBUILD](../packaging/aur/prismlink-relay-git/PKGBUILD)，桌面包与中继包文件完全隔离，可共存安装（`pacman -S prismlink prismlink-relay`）。
- 独立零知识中继 tarball（`prismlink-relay-linux-{x64,arm64}.tar.gz`）解压即含静态/轻依赖 `prismlink-relay` 二进制、`prismlink-relay.service` 及 `Dockerfile`，适用于无图形环境的 Linux x64 / ARM64 VPS 快速部署。
