import { useId, useState } from "react";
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
  const radioName = useId();
  const [preset, setPreset] = useState<Preset>("my_device");
  const scenarios: Array<{ id: Preset; label: string; desc: string }> = [
    {
      id: "my_device",
      label: zh ? "我的设备" : "My device",
      desc: zh
        ? "开启剪贴板、通知、文件与媒体双向协同（远控策略保留当前设置）"
        : "Enable clipboard, notifications, files, and media sync (keeps current remote policy)",
    },
    {
      id: "partner",
      label: zh ? "协作伙伴" : "Collaborator",
      desc: zh
        ? "仅开文件/链接、媒体与状态，关闭剪贴板和通知，远控每次询问"
        : "Files, media, and presence only; clipboard & notifications off; remote Ask",
    },
    {
      id: "guest",
      label: zh ? "访客 · 仅传文件" : "Guest · Files only",
      desc: zh
        ? "仅允许按次确认传文件，禁止远控、剪贴板、通知与状态同步"
        : "Ask-first file transfers only; remote control, clipboard, notifications, and presence off",
    },
  ];
  return (
    <details className="pl-co-group" open>
      <summary>{zh ? "场景权限模板（一键套用）" : "Quick permission presets"}</summary>
      <div className="pl-co-group-body">
        <div style={{ display: "grid", gap: "6px" }}>
          {scenarios.map((s) => (
            <label
              key={s.id}
              style={{
                display: "flex",
                alignItems: "flex-start",
                gap: "8px",
                padding: "8px 10px",
                borderRadius: "8px",
                border: preset === s.id ? "1px solid var(--accent-primary)" : "1px solid var(--border-subtle)",
                background: preset === s.id ? "var(--accent-soft)" : "var(--bg-input)",
                cursor: busy ? "not-allowed" : "pointer",
              }}
            >
              <input
                type="radio"
                name={radioName}
                checked={preset === s.id}
                disabled={busy}
                onChange={() => setPreset(s.id)}
                style={{ marginTop: "3px" }}
              />
              <div style={{ display: "grid", gap: "2px", minInlineSize: 0 }}>
                <span style={{ fontSize: "12.5px", fontWeight: 600 }}>{s.label}</span>
                <small style={{ color: "var(--text-secondary)", lineHeight: 1.4 }}>{s.desc}</small>
              </div>
            </label>
          ))}
        </div>
        <Button className="pl-btn pl-btn-primary" type="button" disabled={busy} onClick={() => send(presetPatch(preset))}>
          {zh ? "套用所选模板到此设备" : "Apply preset to this device"}
        </Button>
      </div>
    </details>
  );
}
