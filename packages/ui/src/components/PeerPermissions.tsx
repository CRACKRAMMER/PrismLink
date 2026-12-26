import { useState } from "react";
import { ChevronDown, ShieldCheck } from "lucide-react";
import { Button, Select, Switch } from "../controls";
import {
  effectivePeerName,
  type IncomingRemotePolicyDto,
  type PairedPeerDeviceDto,
  type PerPeerAclDto,
} from "./collaborationTypes";
import { collaborationFeatures, type Feature } from "./collaborationPolicy";

import { CollaborationPresets, FileOptions, NotificationOptions } from "./CollaborationOptions";

type Option = [string, string, string];
const features: [Feature, string, string, Option[]][] = [
  [
    "media",
    "媒体控制",
    "Media",
    [
      ["state", "曲目与播放状态", "Track & playback status"],
      ["play", "播放与暂停", "Play & pause"],
      ["previous", "上一曲", "Previous"],
      ["next", "下一曲", "Next"],
      ["seek", "调整进度", "Seek"],
      ["volume", "调节音量", "Volume"],
      ["mute", "静音", "Mute"],
    ],
  ],
  [
    "clipboard",
    "剪贴板",
    "Clipboard",
    [
      ["text", "文本", "Text"],
      ["image", "图片", "Images"],
    ],
  ],
  [
    "files",
    "文件与链接",
    "Files & links",
    [
      ["file", "文件", "Files"],
      ["url", "链接", "Links"],
      ["text", "文本", "Text"],
    ],
  ],
  [
    "notifications",
    "通知同步",
    "Notifications",
    [
      ["post", "通知内容", "Notification content"],
      ["reply", "回复请求", "Replies"],
      ["dismiss", "清除请求", "Dismissals"],
    ],
  ],
];

export function PeerPermissions({
  peer,
  zh,
  busy,
  update,
  revoke,
}: {
  peer: PairedPeerDeviceDto;
  zh: boolean;
  busy: boolean;
  update: (id: string, acl: PerPeerAclDto) => void;
  revoke?: (id: string) => Promise<void> | void;
}) {
  const { acl, device_id: id } = peer;
  const name = effectivePeerName(peer);
  const source = peer.trust_source;
  const origin =
    source === "pairing_pin"
      ? zh
        ? "协同配对码"
        : "Collaboration PIN"
      : source === "native_pairing"
        ? zh
          ? "原生远控配对"
          : "Native remote pairing"
        : source === "migrated_v02_known_host"
          ? zh
            ? "从已知主机迁移"
            : "Imported known host"
          : source === "migrated_v02_authorized_client"
            ? zh
              ? "从已授权客户端迁移"
              : "Imported authorized client"
            : zh
              ? "已配对设备"
              : "Paired device";
  const [confirm, setConfirm] = useState<"unattended" | "revoke" | null>(null);
  const send = (patch: Partial<PerPeerAclDto>) => {
    if (!busy) update(id, { ...acl, ...patch });
  };
  const setRule = (key: string, value: boolean) => send({ rules: { ...acl.rules, [key]: value } });
  const toggle = (label: string, checked: boolean, set: (value: boolean) => void, disabled = false) => (
    <label className="pl-co-toggle">
      <span>{label}</span>
      <Switch
        className="pl-switch"
        aria-label={label}
        checked={checked}
        disabled={busy || disabled}
        onChange={(e) => set(e.currentTarget.checked)}
      />
    </label>
  );

  return (
    <div className="pl-co-perms">
      <small>
        {zh ? "设备标识" : "Device ID"} · <bdi>{id}</bdi>
      </small>
      <small>
        {zh ? "信任来源" : "Trust source"} · {origin}
      </small>
      {acl.migration_review && (
        <div className="pl-co-note">
          <strong>{zh ? "请检查升级后的权限" : "Review permissions after upgrading"}</strong>
          <p>
            {zh
              ? "已保留配对。未能确认来源的敏感权限需要重新授权。请检查下方设置。"
              : "Pairing was preserved. Sensitive permissions without an explicit grant need your approval."}
          </p>
          <small>
            {zh ? "当前权限" : "Current access"} ·{" "}
            {features
              .map(
                ([f, cn, en]) =>
                  (zh ? cn : en) +
                  (acl[collaborationFeatures[f]] && !acl.rules?.["block." + f]
                    ? zh
                      ? "已开启"
                      : " on"
                    : zh
                      ? "已关闭"
                      : " off"),
              )
              .join(" · ")}
          </small>
          <small>
            {zh ? "远控" : "Remote access"} ·{" "}
            {acl.incoming_remote_control === "deny"
              ? zh
                ? "禁止"
                : "Denied"
              : acl.incoming_remote_control === "ask"
                ? zh
                  ? "每次询问"
                  : "Ask every time"
                : zh
                  ? "无人值守"
                  : "Unattended"}
          </small>
          <Button className="pl-btn" disabled={busy} onClick={() => send({ migration_review: false })}>
            {zh ? "已检查" : "Mark as reviewed"}
          </Button>
        </div>
      )}
      <div className="pl-co-section-label">
        <ShieldCheck size={15} />
        {zh ? "连接审批" : "Connection approval"}
      </div>
      <label className="pl-co-toggle">
        <span>{zh ? "允许此设备远控本机" : "Incoming remote access"}</span>
        <Select
          className="pl-select"
          aria-label={zh ? `${name} 远控接入审批策略` : `Incoming remote access policy for ${name}`}
          value={acl.incoming_remote_control}
          disabled={busy}
          onChange={(e) => {
            const v = e.currentTarget.value as IncomingRemotePolicyDto;
            if (v === "unattended") setConfirm(v);
            else {
              setConfirm(null);
              send({ incoming_remote_control: v });
            }
          }}
        >
          <option value="deny">{zh ? "禁止" : "Deny"}</option>
          <option value="ask">{zh ? "每次询问" : "Ask every time"}</option>
          <option value="unattended">{zh ? "无人值守" : "Unattended"}</option>
        </Select>
      </label>
      {confirm === "unattended" && (
        <div className="pl-co-note" role="alert">
          <p>
            {zh
              ? `允许 ${name} 无需本机确认即可远程访问？`
              : `Allow ${name} to connect without approval?`}
          </p>
          <div className="pl-co-row">
            <Button type="button" className="pl-btn" onClick={() => setConfirm(null)}>
              {zh ? "取消" : "Cancel"}
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-danger"
              disabled={busy}
              onClick={() => {
                send({ incoming_remote_control: "unattended" });
                setConfirm(null);
              }}
            >
              {zh ? "允许无人值守" : "Allow unattended access"}
            </Button>
          </div>
        </div>
      )}
      <small>
        {zh
          ? "远程控制时默认启用键鼠与手柄输入，剪贴板与文件传输自动遵循下方日常协同权限。"
          : "Keyboard, mouse and gamepad are enabled by default during remote control; clipboard and files follow daily collaboration below."}
      </small>
      <div className="pl-co-section-label">{zh ? "日常协同" : "Everyday collaboration"}</div>
      <small>
        {zh
          ? "这里设置本机授权。对方的设备权限和系统权限仍需在对方设备上开启。"
          : "These settings apply locally. The other device must also allow the action and grant OS access."}
      </small>
      <CollaborationPresets zh={zh} busy={busy} send={send} acl={acl} />
      {toggle(zh ? "在线状态和电量" : "Presence and battery", acl.allow_telemetry, (v) =>
        send({ allow_telemetry: v }),
      )}
      {features.map(([feature, cn, en, options]) => {
        const field = collaborationFeatures[feature];
        const blocked = !!acl.rules?.["block." + feature];
        const enabled = !blocked && acl[field];
        const dirSummary = (() => {
          if (blocked) return zh ? "始终禁止" : "Always blocked";
          if (!enabled) return zh ? "已关闭" : "Off";
          let localToPeer = false;
          let peerToLocal = false;
          for (const [action] of options) {
            const outDir = feature === "media" && action === "state" ? "receive" : "send";
            const inDir = feature === "media" && action === "state" ? "send" : "receive";
            if (acl.rules?.[`${feature}.${outDir}.${action}`] !== false) localToPeer = true;
            if (acl.rules?.[`${feature}.${inDir}.${action}`] !== false) peerToLocal = true;
          }
          if (localToPeer && peerToLocal) return zh ? "已开启 · 双向" : "On · Two-way";
          if (localToPeer) {
            return feature === "media"
              ? zh
                ? "已开启 · 仅控制对方"
                : "On · Control peer"
              : zh
                ? "已开启 · 仅本机→对方"
                : "On · This → Peer";
          }
          if (peerToLocal) {
            return feature === "media"
              ? zh
                ? "已开启 · 仅对方控制"
                : "On · Peer controls"
              : zh
                ? "已开启 · 仅对方→本机"
                : "On · Peer → This";
          }
          return zh ? "已开启 · 无启用项" : "On · None active";
        })();
        return (
          <details
            key={feature}
            className="pl-co-group"
          >
            <summary>
              <span>{zh ? cn : en}</span>
              <small>{dirSummary}</small>
              <ChevronDown size={15} />
            </summary>
            <div className="pl-co-group-body">
              {(feature === "clipboard" || feature === "files") && (
                <>
                  {toggle(zh ? "对该设备始终禁止" : "Always block for this device", blocked, (v) =>
                    setRule("block." + feature, v),
                  )}
                  <small>
                    {zh
                      ? "同时限制日常协同和远控会话，立即停止相关任务。"
                      : "Applies to sync and remote sessions. Affected tasks stop immediately."}
                  </small>
                </>
              )}
              {toggle(zh ? "允许日常协同" : "Allow collaboration", enabled, (v) => send({ [field]: v }), blocked)}
              {enabled && (
                <>
                  {feature === "media" && (
                    <small>
                      {zh
                        ? "分享本机曲目与允许对方控制播放可分别设置。"
                        : "Sharing your track and allowing playback control are separate permissions."}
                    </small>
                  )}
                  {feature === "files" && (
                    <small>{zh ? "接收文件前需要确认。" : "Incoming files require confirmation."}</small>
                  )}
                  <div className="pl-co-matrix">
                    <small>{zh ? "操作" : "Action"}</small>
                    <small>
                      {feature === "media"
                        ? zh
                          ? "本机控制对方"
                          : "Control peer"
                        : zh
                          ? "本机 → 对方"
                          : "This → Peer"}
                    </small>
                    <small>
                      {feature === "media"
                        ? zh
                          ? "对方控制本机"
                          : "Peer controls this"
                        : zh
                          ? "对方 → 本机"
                          : "Peer → This"}
                    </small>
                    {options.map(([action, label, text]) => {
                      const title = zh ? label : text;
                      return (
                        <div key={action} className="pl-co-matrix-row">
                          <span>{title}</span>
                          {(["send", "receive"] as const).map((column) => {
                            // Media track metadata travels in the reverse direction of playback commands.
                            const direction =
                              feature === "media" && action === "state"
                                ? column === "send"
                                  ? "receive"
                                  : "send"
                                : column;
                            const key = [feature, direction, action].join(".");
                            const arrow =
                              feature === "media"
                                ? column === "send"
                                  ? zh
                                    ? "本机控制对方"
                                    : "Control peer"
                                  : zh
                                    ? "对方控制本机"
                                    : "Peer controls this"
                                : column === "send"
                                  ? zh
                                    ? "本机发送"
                                    : "Outgoing"
                                  : zh
                                    ? "本机接收"
                                    : "Incoming";
                            return (
                              <Switch
                                className="pl-switch"
                                key={key}
                                checked={acl.rules?.[key] !== false}
                                disabled={busy}
                                aria-label={arrow + " · " + title}
                                onChange={(e) => setRule(key, e.currentTarget.checked)}
                              />
                            );
                          })}
                        </div>
                      );
                    })}
                  </div>
                  {feature === "files" && <FileOptions zh={zh} busy={busy} acl={acl} send={send} />}
                  {feature === "notifications" && (
                    <NotificationOptions zh={zh} busy={busy} acl={acl} send={send} />
                  )}
                  {feature === "clipboard" && (
                    <>
                      {toggle(
                        zh ? "仅限局域网直连" : "Private LAN only",
                        !!acl.rules?.["clipboard.lan_only"],
                        (v) => setRule("clipboard.lan_only", v),
                      )}
                      {toggle(zh ? "仅存入应用历史" : "Keep in app history only", acl.clipboard_in_app_only, (v) =>
                        send({ clipboard_in_app_only: v }),
                      )}
                      <label className="pl-co-toggle">
                        <span>{zh ? "局域网自动拉取上限" : "Auto-fetch limit on LAN"}</span>
                        <Select
                          className="pl-select"
                          disabled={busy}
                          value={acl.clipboard_auto_fetch_lan_mb}
                          onChange={(e) => send({ clipboard_auto_fetch_lan_mb: Number(e.currentTarget.value) })}
                        >
                          {Array.from(new Set([0, 1, 2, 4, 8, 16, 64, acl.clipboard_auto_fetch_lan_mb]))
                            .sort((a, b) => a - b)
                            .map((n) => (
                              <option key={n} value={n}>
                                {n ? n + " MB" : zh ? "手动拉取" : "Manual"}
                              </option>
                            ))}
                        </Select>
                      </label>
                    </>
                  )}
                </>
              )}
            </div>
          </details>
        );
      })}
      {revoke && (
        <Button type="button" className="pl-btn pl-btn-ghost" disabled={busy} onClick={() => setConfirm("revoke")}>
          {zh ? "解除配对" : "Unpair"}
        </Button>
      )}
      {confirm === "revoke" && (
        <div className="pl-co-note" role="alert">
          <p>
            {zh
              ? `解除与 ${name} 的配对将停止所有连接和任务。恢复连接时请在协同中心重新配对，或用新远控码申请审批。`
              : `Unpairing stops all connections and tasks with ${name}. Pair again in Collaboration or request approval with a fresh remote PIN.`}
          </p>
          <div className="pl-co-row">
            <Button type="button" className="pl-btn" onClick={() => setConfirm(null)}>
              {zh ? "取消" : "Cancel"}
            </Button>
            <Button
              type="button"
              className="pl-btn pl-btn-danger"
              disabled={busy}
              onClick={() => {
                void revoke?.(id);
                setConfirm(null);
              }}
            >
              {zh ? "确认解除" : "Unpair now"}
            </Button>
          </div>
        </div>
      )}
    </div>
  );
}
