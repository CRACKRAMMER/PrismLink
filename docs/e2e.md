# PrismLink 端到端回归

从仓库根目录执行。默认套件仅需本机 Rust 构建环境、protoc 和项目原生依赖。测试主机使用临时身份、回环地址和测试图案。模拟器通过虚拟局域网访问本机，测试数据只包含固定短文本。

| 入口 | 验证内容 | 测试边界 |
| --- | --- | --- |
| `python3 scripts/e2e.py` | 原生主控与被控握手、审批、撤销和恢复、视频及输入、剪贴板与文件、路径切换、协同权限与媒体执行确认、Relay、FFI 与无线 ADB 回归 | 包含进程内集成测试、协议测试及单元测试。媒体播放器和部分系统桥接使用模拟实现 |
| `python3 scripts/e2e.py --soak` | 追加多档网络下的持续丢包与画面恢复测试 | 离线注入，默认每档 60 秒，可用 `PRISMLINK_MEDIA_SOAK_SECS` 延长 |
| `python3 scripts/e2e.py --suite desktop` | Tauri 启动器与通知状态、桌面、共享 UI 和 Web 测试 | 依赖 pnpm 工作区及 Tauri 原生依赖。系统托盘和通知弹出效果需实机验收 |
| `python3 scripts/e2e.py --suite android --serial emulator-5584` | APK 冷启动、画质和输入设置入口、错误码、有效码配对、跨端文本送达、免码重连、撤销重配 | 真实 APK 与 Linux 协同服务，使用独立模拟器。默认安装 Debug APK |
| `python3 scripts/e2e.py --suite all --serial emulator-5584 --soak` | 串行运行上面所有阶段 | 需要提前完成下方 Android 构建和模拟器准备 |

每次运行写入 `artifacts/e2e/report.json`，也可传 `--report 路径` 分开保存。任一阶段失败立即以非零状态返回，尚未启动的阶段标为 pending。定位失败时保留阶段名称和终端输出。不要上传设备信任库、配对码或私人通知内容。

## Android 与桌面协同

1. 配置 JDK 21、Android SDK、NDK 和 adb，按仓库脚本构建两个 ABI。先运行 `./scripts/build-android.sh`，再运行 `(cd apps/android && ./gradlew testDebugUnitTest assembleDebug --no-daemon)`。
2. 启动独立全新、英文、默认字体和缩放的 Pixel 6 x86_64 模拟器，保持竖屏 1080×2400、解锁并关闭启动引导。以 `adb devices` 中的实际序列号替换示例。脚本拒绝真机序列号以及已安装 PrismLink 的模拟器，不会清空或卸载已有应用。复跑请新建测试实例。
3. 运行 Android 套件。验证签名包时追加 `--apk /path/to/PrismLink.apk`。测试进程启动 `crates/peer-daemon/examples/sync_e2e.rs`，只绑定回环随机端口，应用使用模拟器的主机别名 `10.0.2.2`。测试对照界面和服务端连接数，并检查文本出现在接收端。
4. CI 在 Android Debug APK 构建后启动临时 AVD 运行同一流程。CI 无需正式签名密钥。构建后的签名包应在本机再运行一次。桌面、Rust 和 Android JUnit 门禁仍由各自作业执行。

## 验收重点

- 已配对设备应能免码重连。远控的「每次询问」仍须本机同意。撤销后，旧码、旧会话与旧的自动解锁授权均不得恢复。新码重配从默认授权开始。跨服务回归见 `crates/client-ffi/src/tests/reconnect.rs` 和 `crates/client-core/tests/chat_whiteboard_e2e.rs`。
- 实机同一局域网验证时，在两端打开后台协同，在电脑协同页生成新码，手机填写电脑的局域网 IP 及协同端口，默认 TCP 48990。远控和无线调试的验证码不能用于协同。另测错误地址、过期码、暂停服务、通知权限关闭、前后台切换以及多个同时待审批请求。
- ARM64 手机另测横竖屏切换、实际协商分辨率、触控拖动、双指操作、蓝牙鼠标、按键映射、失焦松键、Root 与无线 ADB 激活。Linux、Windows、macOS 另测系统通知、实际播放器、硬件编解码和多屏。记录系统版本、设备方向、网络、期望及实测结果。模拟器和离线压测不能替代这些验收。
