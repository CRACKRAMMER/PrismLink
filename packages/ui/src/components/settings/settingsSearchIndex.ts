import type { UnifiedSettingsCategory } from "../../types";

export interface SearchCardMeta {
  id: string;
  category: UnifiedSettingsCategory;
  keywords: string;
  advanced?: boolean;
}

export const CARD_INDEX: SearchCardMeta[] = [
  {
    id: "general-appearance",
    category: "general",
    keywords:
      "常规 外观 主题 深色 浅色 跟随系统 语言 中文 english theme dark light locale language 本机名称 host name 自启 autostart 托盘 tray 最小化 hud 悬浮 窗口 mode 本机调试 self",
  },
  {
    id: "general-notifications",
    category: "general",
    keywords:
      "通知 提醒 消息 弹窗 悬浮 右上角 右下角 自动消失 时长 聊天 文件 连接 断开 notification alert toast popup corner top right bottom duration auto dismiss chat file connect disconnect host client",
  },
  {
    id: "general-session",
    category: "general",
    keywords:
      "会话 熄屏 休眠 自动重连 仅观看 告警 质量 退出应用 keep awake reconnect view only warning quit app",
  },
  {
    id: "general-backup",
    category: "general",
    keywords: "备份 导入 导出 恢复默认 json backup export import reset defaults",
  },
  {
    id: "general-updates",
    category: "general",
    keywords: "更新 检查更新 版本 新版本 发布 update version release github homebrew pacman about 关于",
  },
  {
    id: "display-client",
    category: "display",
    keywords:
      "画面 画质 视频 分辨率 帧率 fps 码率 bitrate abr 编码 codec av1 hevc h264 hdr 444 4:4:4 窗口 缩放 光标 vsync 帧节奏 性能统计 profile 方案 preset",
  },
  {
    id: "display-host",
    category: "display",
    keywords:
      "被控 采集 显示器 虚拟显示器 虚拟屏 virtual display 刷新率 强制编码器 硬件低延迟 静帧降频 nvenc vaapi qsv amf videotoolbox",
  },
  {
    id: "display-advanced",
    category: "display",
    advanced: true,
    keywords:
      "高级 解码器 渲染后端 vulkan vaapi software compatibility 解锁码率 wayland kde gnome portal 软编 x264 x265 crf vbv threads preset",
  },
  {
    id: "audio-client",
    category: "audio",
    keywords:
      "音频 扬声器 声道 5.1 7.1 音量 静音 失焦 麦克风 mic 输入模式 按住说话 ptt vad 阈值 threshold aec3 回声消除 降噪 agc hpf 增益 高通",
  },
  {
    id: "audio-host",
    category: "audio",
    keywords: "被控 声卡 音频采集 静音本机 虚拟麦克风 virtual mic pipewire vb-cable coreaudio",
  },
  {
    id: "audio-camera",
    category: "audio",
    keywords: "摄像头 camera 透传 虚拟摄像头 virtual camera webcam",
  },
  {
    id: "input-client",
    category: "input",
    keywords:
      "操控 键鼠 鼠标 相对 绝对 系统快捷键 触控板 触屏 touchscreen 滚轮 交换按键 cmd ctrl alt opt option 手柄 gamepad 震动 rumble 陀螺仪 gyro 死区 deadzone slot1 start mouse ab xy 后台手柄",
  },
  {
    id: "input-hotkeys",
    category: "input",
    keywords: "快捷键 热键 hotkey kde 方案 录制 冲突 toggle hud mouse lock disconnect mute ptt voice fullscreen",
  },
  {
    id: "input-host",
    category: "input",
    keywords: "被控 权限 键鼠 手柄 dualsense xbox360 模拟 gamepad emulation",
  },
  {
    id: "collab-clipboard",
    category: "collab",
    keywords: "剪贴板 clipboard 同步 方向 图片 image 大小",
  },
  {
    id: "collab-files",
    category: "collab",
    keywords: "文件 传输 接收 保存 目录 浏览器 删除 限速 file transfer browser delete root mbps",
  },
  {
    id: "network-discovery-relay",
    category: "network",
    keywords: "网络 发现 mdns tailscale 中继 relay 打洞 密钥 webrtc web 精简 网关",
  },
  {
    id: "network-security",
    category: "network",
    keywords:
      "安全 隐私 无人值守 密码 审批 黑屏 锁屏 断开 仅观看 限频 多控 仲裁 独占 共享 抢占 自动解锁 sddm systemd logind polkit password approval privacy lock multi client control arbiter unlock",
  },
  {
    id: "network-advanced",
    category: "network",
    advanced: true,
    keywords: "高级 端口 tcp udp web admin bind ip tls cert key fec mtu 码率 日志 log level",
  },
  {
    id: "network-apps-hooks",
    category: "network",
    advanced: true,
    keywords: "高级 应用 托管应用 apps 启动命令 钩子 hooks prep undo 脚本",
  },
];
