package com.crackrammer.prismlink.ui

internal enum class AndroidSettingsCategory { General, Display, Audio, Input, Network }

internal enum class SettingsSection(val category: AndroidSettingsCategory, val keywords: String) {
    Appearance(
        AndroidSettingsCategory.General,
        "常规 外观 主题 深色 浅色 跟随系统 语言 中文 english 屏幕常亮 本机指纹 身份 general appearance theme dark light language screen awake identity ed25519",
    ),
    Notifications(
        AndroidSettingsCategory.General,
        "常规 通知 提醒 聊天 文件 断线 管理系统通知 系统通知权限 启用通知提醒 general manage system notifications permission enable alerts toast chat file transfer disconnect",
    ),
    Updates(
        AndroidSettingsCategory.General,
        "常规 软件版本与更新 检查更新 新版本 包含预览版 关于 general software updates apk github releases check for updates pre-release prerelease beta version about",
    ),
    Display(
        AndroidSettingsCategory.Display,
        "横屏 自动横屏 竖屏 方向 屏幕 画面 画质 自定义 orientation rotation landscape portrait quality 画面 解码 分辨率 720p 1080p 1440p 4k 帧率 fps 编码 codec h264 hevc av1 码率 bitrate 444 4:4:4 hdr hdr10 display video decoding resolution",
    ),
    Audio(
        AndroidSettingsCategory.Audio,
        "音频 声道 2.0 5.1 7.1 语音 麦克风 aec3 回声消除 静音扬声器 audio mic voice mute echo cancellation speakers",
    ),
    Input(
        AndroidSettingsCategory.Input,
        "指针 鼠标 拖动 拖拽 游戏 手柄 按键映射 键位 键盘 触摸模拟 映射 布局 touch mouse pointer drag gamepad mapping layout keyboard 触控 触控板 直点 灵敏度 操控 touch trackpad direct sensitivity controls",
    ),
    AutoUnlock(
        AndroidSettingsCategory.Network,
        "网络 安全 自动解锁 自动登录 sddm 锁屏 设备 network auto-unlock lock screen security",
    ),
    Relay(
        AndroidSettingsCategory.Network,
        "网络 中继 打洞 密钥 network default self-hosted relay key",
    ),
}

internal fun visibleSettingsSections(category: AndroidSettingsCategory, query: String): List<SettingsSection> {
    if (query.isBlank()) return SettingsSection.entries.filter { it.category == category }
    val tokens = query.trim().lowercase().split(Regex("\\s+"))
    return SettingsSection.entries.filter { section ->
        tokens.all { token -> section.keywords.contains(token) }
    }
}
