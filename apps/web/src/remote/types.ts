import type { ScenePresetId } from "@prismlink/ui";
import type { WebHandoffRequest, WebSessionPermissions } from "../webrtc";

export type WebToolTab = "controls" | "files" | "text" | "chat";
export type WhiteboardTool = "pen" | "line" | "rect" | "laser";
export type WebAuthMode = "pin" | "password";
export type WebInputMode = "direct" | "lock";

export interface RenderedStroke {
  strokeId: number;
  isLaser: boolean;
  colorCss: string;
  strokeWidth: number;
  points: Array<[number, number]>;
  createdMs: number;
}

export interface WebTelemetrySample {
  text: string;
  rttMs?: number;
  fps?: number;
}

export type PendingHandoff = WebHandoffRequest & { expiresAt: number };

export const DEFAULT_HOST_PERMS: WebSessionPermissions = {
  view_only: false,
  allow_keyboard_mouse: true,
  allow_clipboard: true,
  allow_file_transfer: true,
  allow_gamepad: true,
  allow_remote_power: false,
};

export const WHITEBOARD_COLORS: Array<{ label: string; argb: number; css: string }> = [
  { label: "Red", argb: 0xffff3b30, css: "#ff3b30" },
  { label: "Amber", argb: 0xfff59e0b, css: "#f59e0b" },
  { label: "Emerald", argb: 0xff10b981, css: "#10b981" },
  { label: "Sky", argb: 0xff38bdf8, css: "#38bdf8" },
  { label: "White", argb: 0xffffffff, css: "#ffffff" },
];

const transferMessages: Record<string, string> = {
  "Computing SHA-256…": "正在计算 SHA-256…",
  "Waiting for Host…": "等待被控端响应…",
  "Verifying…": "校验中…",
  "Sent to browser": "已交给浏览器下载",
  "No server digest": "被控端未提供校验值",
  "Disconnected": "连接已断开",
  "directory listing too large for browser": "文件列表过大，请使用原生客户端",
  "source file size changed": "源文件大小已改变，请重试",
  "file transfer disabled by host policy": "被控端已停用文件传输",
  "file upload blocked in view-only mode": "仅观看模式无法上传文件",
  "File request failed": "文件请求失败",
  "Host confirmation timed out": "等待被控端确认超时",
  "Host did not accept in time": "等待被控端接收超时",
  "Download timed out": "下载超时",
  "Download failed": "下载失败",
  "Upload failed": "上传失败",
  "Upload stalled": "上传超时",
  "Upload interrupted": "上传中断",
  "Cannot prepare upload": "无法读取或发送文件",
  "Cannot request download": "无法请求下载",
  "Invalid resume offset": "续传位置无效",
  "Invalid download chunk": "下载分块异常",
  "Download size mismatch": "下载文件大小不符",
  "Invalid download size (max 128 MiB)": "下载大小无效，单个文件上限为 128 MiB",
  "SHA-256 mismatch on download": "下载文件校验失败",
  "File transfer disabled": "文件传输已停用",
  "Rejected by Host": "被控端已拒绝",
  "file transfer permission revoked by host during upload": "被控端已撤销上传权限",
  "file transfer permission revoked by host during download": "被控端已撤销下载权限",
  "remote file browser disabled by host policy": "被控端已关闭文件浏览",
  "Timed out waiting for remote file browser response": "远端文件浏览超时",
  "Not connected to Host": "未连接到被控端",
};

export function fileMessage(message: string, zh: boolean): string {
  if (!zh) return message;
  if (message.startsWith("Saved: ")) return `已保存至 ${message.slice(7)}`;
  if (message.includes("exceeds WebRTC browser download cap")) {
    return "浏览器单个文件下载上限为 128 MiB，请使用原生客户端";
  }
  return transferMessages[message] ?? message;
}

export function argbToCss(argb: number): string {
  const r = (argb >>> 16) & 0xff;
  const g = (argb >>> 8) & 0xff;
  const b = argb & 0xff;
  const a = ((argb >>> 24) & 0xff) / 255;
  return `rgba(${r}, ${g}, ${b}, ${a > 0 ? a : 1})`;
}

export function getVideoBoxMetrics(
  video: HTMLVideoElement,
  rect: DOMRect,
): { vx: number; vy: number; vw: number; vh: number } {
  if (rect.width <= 0 || rect.height <= 0) {
    return { vx: rect.left, vy: rect.top, vw: 1, vh: 1 };
  }
  let vx = rect.left;
  let vy = rect.top;
  let vw = rect.width;
  let vh = rect.height;
  if (video.videoWidth > 0 && video.videoHeight > 0) {
    const vidAspect = video.videoWidth / video.videoHeight;
    const boxAspect = rect.width / rect.height;
    if (vidAspect > boxAspect) {
      vh = rect.width / vidAspect;
      vy = rect.top + (rect.height - vh) / 2;
    } else {
      vw = rect.height * vidAspect;
      vx = rect.left + (rect.width - vw) / 2;
    }
  }
  return { vx, vy, vw: Math.max(1, vw), vh: Math.max(1, vh) };
}

/** Map client viewport point to normalized [0,1] video coordinates respecting `object-fit: contain`. */
export function mapClientToVideoNorm(video: HTMLVideoElement, clientX: number, clientY: number): [number, number] {
  const rect = video.getBoundingClientRect();
  if (rect.width <= 0 || rect.height <= 0) return [0.5, 0.5];
  const { vx, vy, vw, vh } = getVideoBoxMetrics(video, rect);
  const nx = Math.max(0, Math.min(1, (clientX - vx) / vw));
  const ny = Math.max(0, Math.min(1, (clientY - vy) / vh));
  return [nx, ny];
}

export function formatByteSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  if (bytes < 1024 * 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  return `${(bytes / (1024 * 1024 * 1024)).toFixed(2)} GB`;
}

export function presetToWebParams(preset: ScenePresetId): { codec: "h264" | "av1"; bitrateKbps: number } {
  switch (preset) {
    case "fps_competitive":
      return { codec: "h264", bitrateKbps: 30000 };
    case "sharp_office":
      return { codec: "av1", bitrateKbps: 25000 };
    case "mobile_saver":
      return { codec: "h264", bitrateKbps: 8000 };
  }
}
