import React from "react";
import { Plus, Trash2 } from "lucide-react";
import { Button, Input } from "../../../controls";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export const HostHooksForm: React.FC<{
  zh: boolean;
  form: HostSettingsFormState;
  primaryButton?: boolean;
}> = ({ zh, form, primaryButton = false }) => (
  <>
    <div className="pl-grid-2">
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
          {zh ? "连入前 Prep 命令" : "Global Prep Command"}
        </span>
        <Input
          type="text"
          className="pl-input font-mono"
          value={form.prepCmdDraft}
          onChange={(ev) => form.setPrepCmdDraft(ev.target.value)}
          placeholder="optional command"
        />
      </label>
      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12px", color: "var(--text-secondary)" }}>
          {zh ? "断开后 Undo 命令" : "Global Undo Command"}
        </span>
        <Input
          type="text"
          className="pl-input font-mono"
          value={form.undoCmdDraft}
          onChange={(ev) => form.setUndoCmdDraft(ev.target.value)}
          placeholder="optional command"
        />
      </label>
    </div>
    <div style={{ display: "flex", justifyContent: "flex-end" }}>
      <Button
        type="button"
        className={primaryButton ? "pl-btn pl-btn-primary" : "pl-btn"}
        disabled={form.busy}
        onClick={() =>
          void form.patchHost(
            {
              global_prep_cmd: form.prepCmdDraft.trim() || null,
              global_undo_cmd: form.undoCmdDraft.trim() || null,
            },
            zh ? "已保存会话钩子" : "Saved lifecycle hooks",
          )
        }
      >
        {zh ? "保存钩子" : "Save Hooks"}
      </Button>
    </div>
  </>
);

export const HostAppsEditor: React.FC<{
  zh: boolean;
  form: HostSettingsFormState;
}> = ({ zh, form }) => (
  <div style={{ display: "grid", gap: "8px" }}>
    <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
      <span style={{ fontSize: "12.5px", fontWeight: 600 }}>
        {zh ? "托管应用列表" : "Applications"}
      </span>
      <Button
        type="button"
        className="pl-btn"
        onClick={() =>
          form.setAppsDraft((prev) => [
            ...prev,
            {
              id: `app-${Date.now().toString(36)}`,
              name: zh ? "新应用" : "New App",
              launch_cmd: null,
              prep_cmd: null,
              undo_cmd: null,
              working_dir: null,
            },
          ])
        }
      >
        <Plus size={12} aria-hidden="true" />
        <span>{zh ? "添加应用" : "Add App"}</span>
      </Button>
    </div>
    {form.appsDraft.map((app, idx) => (
      <div key={app.id} style={{ display: "flex", gap: "8px", alignItems: "center" }}>
        <Input
          type="text"
          className="pl-input"
          style={{ flex: "0 1 180px" }}
          value={app.name}
          onChange={(ev) =>
            form.setAppsDraft((prev) =>
              prev.map((it, i) => (i === idx ? { ...it, name: ev.target.value } : it)),
            )
          }
        />
        <Input
          type="text"
          className="pl-input font-mono"
          style={{ flex: 1 }}
          placeholder={zh ? "启动命令（Desktop 可留空）" : "Launch command"}
          value={app.launch_cmd ?? ""}
          onChange={(ev) =>
            form.setAppsDraft((prev) =>
              prev.map((it, i) => (i === idx ? { ...it, launch_cmd: ev.target.value || null } : it)),
            )
          }
        />
        {form.appsDraft.length > 1 && (
          <Button
            type="button"
            className="pl-btn pl-btn-danger"
            aria-label={zh ? "删除应用" : "Remove app"}
            onClick={() => form.setAppsDraft((prev) => prev.filter((_, i) => i !== idx))}
          >
            <Trash2 size={13} aria-hidden="true" />
          </Button>
        )}
      </div>
    ))}
    <div style={{ display: "flex", justifyContent: "flex-end" }}>
      <Button
        type="button"
        className="pl-btn pl-btn-primary"
        disabled={form.busy}
        onClick={() => void form.patchHost({ apps: form.appsDraft }, zh ? "已保存应用列表" : "Saved apps")}
      >
        {zh ? "保存应用列表" : "Save Apps"}
      </Button>
    </div>
  </div>
);
