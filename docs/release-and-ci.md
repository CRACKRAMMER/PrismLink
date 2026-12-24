# PrismLink CI / Release & 本地打包指南

本文档说明 PrismLink 的 GitHub Actions 自动化验证与全平台发布流水线、Arch Linux Pacman / AUR 与 macOS Homebrew Tap 分发机制，以及统一输出至 `./releases/` 目录的本地打包工具链。

---

## 1. 本地打包（统一输出至 `./releases/`）

仓库根目录 `.gitignore` 已忽略 `/releases/` 与本地签名目录 `keystore/`、`keystore.properties`。本地打包由 [scripts/build_local_release.py](../scripts/build_local_release.py) 主导编排（[scripts/package-local.sh](../scripts/package-local.sh) 作为兼容包装入口），默认在 `./releases/.local_build_seq.json` 为每个基础版本记录本地构建序号 `N`（1–998）。Android 用该序号生成本地 versionCode，Arch 用它生成本地 pkgrel。同一基础版本的正式包排在本地包之后。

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

# 同步 15 份清单（含工作区与 Tauri 的 Cargo.lock、macOS 应用与 HAL 插件的 Info.plist）并重建 Arch 包
python3 scripts/build_local_release.py --bump-version 0.2.0 --targets arch
```

本地常见产物命名如下。传入 `--release-version` 时使用正式版本号和包修订号。

- Arch Linux 的本地包为 `prismlink-<ver>-0.<N>-x86_64.pkg.tar.zst`、`prismlink-relay-<ver>-0.<N>-x86_64.pkg.tar.zst`。正式包默认使用 `pkgrel=1`。
- Linux Tarball / RPM / DEB / AppImage：`prismlink-v<ver>-local.<N>-linux-x64.tar.gz`、`prismlink-<rpm_version>-0.local.<N>.x86_64.rpm`、`prismlink_<ver>~local.<N>_amd64.deb`、`prismlink-v<ver>-local.<N>-linux-x64.AppImage`（`linux-appimage` 会自动复用系统 `appimagetool` 或本地缓存的 `~/.cache/tauri/linuxdeploy-plugin-appimage.AppImage` + `runtime-x86_64`）
- 独立中继服务端：`prismlink-v<ver>-local.<N>-relay-linux-x64.tar.gz`
- Android APK：`prismlink-v<ver>-local.<N>-android-arm64.apk`（有本地 Keystore）或 `prismlink-v<ver>-local.<N>-android-arm64-debug.apk`（本地无 Keystore 自动回退 Debug）
- macOS：`prismlink-v<ver>-local.<N>-macos-arm64.dmg`

每次发布使用独立输出目录，避免旧安装包进入校验和清单。RPM 将预览版的连字符转为 `~`。例如 `1.4.0-rc.2` 的本地包、预览包、同基础版本本地包与正式包依次为 `1.4.0~rc.2-0.local.5`、`1.4.0~rc.2-1`、`1.4.0-0.local.5`、`1.4.0-1`。选包器只接受指定版本和架构，候选重复时会报错。

DEB 在具备 dpkg 包数据库的构建环境中用 [dpkg-shlibdeps](https://manpages.debian.org/trixie/dpkg-dev/dpkg-shlibdeps.1.en.html) 检查桌面程序和中继的动态依赖。其他发行版上使用 ELF 依赖名推断包名，目标发行版未必提供对应的库版本。正式分发前请在目标系统构建并验证安装。AppImage 工具退出成功且产物可执行后才替换目标文件。

Arch 使用 `vercmp` 比较版本。例如，预览标签 `v0.1.7-rc.2` 对应 `0.1.7rc.2-1`，升级顺序为 `0.1.7rc.2-1` → `0.1.7-0.1` → `0.1.7-0.998` → `0.1.7-1`。旧格式 `0.1.7.local.1-1` 和 `0.1.7.rc.2-1` 排在 `0.1.7-1` 之后，已安装旧格式的用户可随下一个更高的基础版本正常升级。

校验产物完整性：

```bash
(cd releases && sha256sum -c SHA256SUMS.txt)
```

### Windows（[scripts/package-local.ps1](../scripts/package-local.ps1)）

```powershell
# 构建并输出 prismlink-v<ver>-windows-x64.{msi,zip} 与 SHA256SUMS.txt 到 .\releases\
pwsh -File scripts/package-local.ps1
```

使用 x64 MSVC 工具链和 WiX 4。设置 `FFMPEG_DIR` 指向包含 `bin`、`include` 与 `lib` 的 FFmpeg 目录，`SDL3_DIR` 指向包含 `lib\x64\SDL3.dll` 的 SDL3 开发包。脚本使用 `llvm-readobj` 或 Visual Studio 的 `dumpbin` 核对实际导入表，缺少匹配版本的媒体 DLL 或混入其他架构时会停止打包。

独立中继使用静态 CRT，桌面程序沿用原编译配置。`-SkipBuild` 优先读取 `target\x86_64-pc-windows-msvc\release\prismlink-relay.exe`，找不到时检查旧目录 `target\release`。若复用的中继仍依赖动态 VC 运行库，去掉 `-SkipBuild` 重新构建。当前批次的校验文件只记录本次输出的 MSI 和 ZIP。

若配置了 `WINDOWS_CERTIFICATE` + `WINDOWS_CERTIFICATE_PASSWORD`（或 `WINDOWS_CERT_PFX_PATH` + `WINDOWS_CERT_PASSWORD`）且存在 `signtool.exe`，脚本会对 `.exe` 与 `.msi` 执行 SHA-256 Authenticode 签名；未配置时自动回退未签名安装包。

---

## 2. GitHub Actions 工作流说明

| 工作流 | 触发时机 | 职责摘要 |
| :--- | :--- | :--- |
| [ci.yml](../.github/workflows/ci.yml) | Push `main`/`master`、PR、`workflow_dispatch`、`workflow_call` | 前端 Typecheck/Vitest、Python 打包脚本单测、品牌清洁度门禁、Linux/Windows/macOS Rust + Clippy + Tauri + CoreAudio HAL 编译与单测、Android NDK 16 KB ELF 页对齐 `.so` + JUnit + Debug APK |
| [release.yml](../.github/workflows/release.yml) | Push `v*` 标签、`workflow_dispatch` | 先调用 `ci.yml` 与 [scripts/release.py](../scripts/release.py) 核对全仓库 15 份清单的版本；并行构建并归一化全平台产物；推送标签时创建 **Draft Prerelease** + `SHA256SUMS.txt` |
| [arch-repo.yml](../.github/workflows/arch-repo.yml) | `v*` 标签、Release Published、`workflow_dispatch` | 在 `archlinux:base-devel` 编译桌面端与中继。校验 Git 标签、附件目标与 15 份版本清单，按原始标签附加包。推送标签只构建和尝试附加，正式 Release 发布或手动选择 `publish_pages` 时才更新稳定源。 |
| [homebrew-tap.yml](../.github/workflows/homebrew-tap.yml) | Release Published、`workflow_dispatch` | 从正式 Release 的 `SHA256SUMS.txt` 获取 Apple Silicon DMG 校验和，更新 `CRACKRAMMER/homebrew-tap` 的 `Casks/prismlink.rb`。 |

两个稳定源仅接收已公开、未标记预发布且标签形如 `vX.Y.Z` 的版本。手动触发时也会核对目标 Release。预览版的 Arch 附件沿用原始 Git 标签，例如 `v1.4.0-rc.2`，包内版本使用 `1.4.0rc.2`。

### 正式 Release 标准化资产命名（CI）

| 平台 Job | 产出文件名 |
| :--- | :--- |
| `package-linux` (`ubuntu-latest`) | `prismlink-v<ver>-linux-x64.tar.gz`、`prismlink-v<ver>-linux-x64.deb`、`prismlink-v<ver>-linux-x64.rpm`、`prismlink-v<ver>-linux-x64.AppImage` |
| `package-windows` (`windows-latest`) | `prismlink-v<ver>-windows-x64.msi`、`prismlink-v<ver>-windows-x64.zip` |
| `package-macos` (`macos-latest`) | `prismlink-v<ver>-macos-arm64.dmg`（内含 `PrismLink.app` + `PrismLinkVirtualMic.driver`） |
| `package-relay` (`ubuntu-24.04`) | `prismlink-v<ver>-relay-linux-x64.tar.gz`、`prismlink-v<ver>-relay-linux-arm64.tar.gz` |
| `package-android` (`ubuntu-24.04`) | `prismlink-v<ver>-android-arm64.apk`（仅 `arm64-v8a` 瘦身正式签名包） |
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
- 独立中继压缩包（`prismlink-v<ver>-relay-linux-{x64,arm64}.tar.gz`）包含对应架构的二进制、systemd 服务、[部署说明](../packaging/relay/README.md)和直接使用二进制的 Dockerfile。在解压目录执行 `docker build -t prismlink-relay .`。从源码构建时，在仓库根目录使用 `docker build -f packaging/relay/Dockerfile -t prismlink-relay .`。Linux 本地单独打包只需执行 `python3 scripts/build_local_release.py --targets relay`，无需构建桌面端。
