import { useState } from "react";
import { Button, Input, Select, Switch } from "../controls";
import {
  presetPatch,
  replaceRule,
  selectedRule,
  validFolder,
  type Preset,
  type Rules,
} from "./collaborationPolicy";
import type { PerPeerAclDto } from "./collaborationTypes";

interface Options {
  zh: boolean;
  busy: boolean;
  acl: PerPeerAclDto;
  send: (patch: Partial<PerPeerAclDto>) => void;
}

function FolderOption({
  zh,
  busy,
  rules,
  change,
}: {
  zh: boolean;
  busy: boolean;
  rules: Rules;
  change: (rules: Rules) => void;
}) {
  const current = selectedRule(rules, "files.folder.");
  const [folder, setFolder] = useState(current);
  const valid = validFolder(folder);
  return (
    <div>
      <label>
        <small>{zh ? "接收目录下的子文件夹" : "Subfolder for received files"}</small>
        <Input
          className="pl-input"
          value={folder}
          maxLength={64}
          aria-invalid={!valid}
          disabled={busy}
          placeholder={zh ? "留空使用默认目录" : "Default folder if empty"}
          onChange={(e) => setFolder(e.currentTarget.value)}
        />
      </label>
      {!valid && (
        <small role="alert">
          {zh ? "请输入单层文件夹名称。" : "Enter one folder name without path separators."}
        </small>
      )}
      {current !== folder && (
        <Button
          type="button"
          className="pl-btn"
          disabled={!valid || busy}
          onClick={() => change(replaceRule(rules, "files.folder.", folder))}
        >
          {zh ? "保存目录" : "Save folder"}
        </Button>
      )}
    </div>
  );
}

export function FileOptions({ zh, busy, acl, send }: Options) {
  const rules = acl.rules ?? {};
  const limit = selectedRule(rules, "files.limit_mb.") || "16384";
  const folder = selectedRule(rules, "files.folder.");
  return (
    <>
      <label className="pl-co-toggle">
        <span>{zh ? "单文件上限" : "File size limit"}</span>
        <Select
          className="pl-select"
          value={limit}
          disabled={busy}
          onChange={(e) => {
            const value = e.currentTarget.value;
            send({ rules: replaceRule(rules, "files.limit_mb.", value === "16384" ? "" : value) });
          }}
        >
          {Array.from(new Set(["1", "10", "50", "100", "500", "1024", "4096", "8192", "16384", limit]))
            .sort((a, b) => Number(a) - Number(b))
            .map((n) => (
              <option key={n} value={n}>
                {Number(n) % 1024 === 0 ? Number(n) / 1024 + " GiB" : n + " MiB"}
              </option>
            ))}
        </Select>
      </label>
      <label className="pl-co-toggle">
        <span>{zh ? "同名文件" : "Name conflicts"}</span>
        <Select
          className="pl-select"
          value={rules["files.reject_duplicate"] ? "reject" : "rename"}
          disabled={busy}
          onChange={(e) =>
            send({ rules: { ...rules, "files.reject_duplicate": e.currentTarget.value === "reject" } })
          }
        >
          <option value="rename">{zh ? "自动改名" : "Rename"}</option>
          <option value="reject">{zh ? "拒绝接收" : "Reject"}</option>
        </Select>
      </label>
      <FolderOption key={folder} zh={zh} busy={busy} rules={rules} change={(next) => send({ rules: next })} />
    </>
  );
}

const prefix = "notifications.block.";

export function NotificationOptions({ zh, busy, acl, send }: Options) {
  const [draft, setDraft] = useState("");
  const rules = acl.rules ?? {};
  const blocked = Object.keys(rules).filter((key) => key.startsWith(prefix) && rules[key]);
  const key = prefix + draft.trim();
  const valid = /^[\w.-]{1,255}$/.test(draft.trim()) && !rules[key];
  return (
    <>
      <small>
        {zh
          ? "桌面端可接收对方的通知，回复和清除操作取决于对方的系统授权。"
          : "Desktop receives notifications. Replies and dismissals require support and permission on the other device."}
      </small>
      <label className="pl-co-toggle">
        <span>{zh ? "隐藏通知正文" : "Hide notification body"}</span>
        <Switch
          className="pl-switch"
          checked={!!rules["notifications.hide_body"]}
          disabled={busy}
          onChange={(e) => send({ rules: { ...rules, "notifications.hide_body": e.currentTarget.checked } })}
        />
      </label>
      <label>
        <small>{zh ? "屏蔽应用（按包名）" : "Block apps by package name"}</small>
        <Input
          className="pl-input"
          disabled={busy}
          value={draft}
          maxLength={255}
          placeholder="com.example.app"
          onChange={(e) => setDraft(e.currentTarget.value)}
        />
      </label>
      {draft && (
        <Button
          className="pl-btn"
          type="button"
          disabled={!valid || busy}
          onClick={() => {
            send({ rules: { ...rules, [key]: true } });
            setDraft("");
          }}
        >
          {zh ? "屏蔽此应用" : "Block app"}
        </Button>
      )}
      {blocked.map((id) => (
        <div className="pl-co-row" key={id}>
          <bdi className="pl-co-grow">{id.slice(prefix.length)}</bdi>
          <Button
            className="pl-btn"
            disabled={busy}
            onClick={() => {
              const next = { ...rules };
              delete next[id];
              send({ rules: next });
            }}
          >
            {zh ? "解除屏蔽" : "Unblock"}
          </Button>
        </div>
      ))}
    </>
  );
}

export function CollaborationPresets({ zh, busy, send }: Options) {
  const [preset, setPreset] = useState<Preset>("basic");
  return (
    <details className="pl-co-group">
      <summary>{zh ? "套用协同模板" : "Collaboration presets"}</summary>
      <div className="pl-co-group-body">
        <Select
          aria-label={zh ? "协同模板" : "Preset"}
          className="pl-select"
          disabled={busy}
          value={preset}
          onChange={(e) => setPreset(e.currentTarget.value as Preset)}
        >
          <option value="basic">{zh ? "状态、媒体和文件" : "Presence, media and files"}</option>
          <option value="media">{zh ? "仅状态和媒体" : "Presence and media only"}</option>
          <option value="private">{zh ? "关闭基础协同功能" : "Disable core collaboration features"}</option>
        </Select>
        <small>
          {zh
            ? "仅作用于此设备。模板关闭剪贴板和通知，保留逐项限制、统一禁止和远控设置。"
            : "Applies only to this device. Turns off clipboard and notifications. Keeps individual restrictions, blocks and remote settings."}
        </small>
        <Button className="pl-btn" type="button" disabled={busy} onClick={() => send(presetPatch(preset))}>
          {zh ? "应用到此设备" : "Apply to this device"}
        </Button>
      </div>
    </details>
  );
}
