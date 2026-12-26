import React from "react";
import { Play } from "lucide-react";
import { Button, Slider, Switch } from "../../controls";

export type SettingsTiming = "instant" | "next_connect" | "apply_button" | "restart_required";

export function SwitchRow({
  label,
  hint,
  checked,
  onChange,
  disabled,
}: {
  label: string;
  hint?: string;
  checked: boolean;
  onChange: (checked: boolean) => void;
  disabled?: boolean;
}) {
  return (
    <label
      className="pl-switch-row"
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        gap: "14px",
        padding: "7px 0",
        cursor: disabled ? "not-allowed" : "pointer",
        opacity: disabled ? 0.55 : 1,
      }}
    >
      <div style={{ minInlineSize: 0 }}>
        <div style={{ fontSize: "13px", fontWeight: 530, color: "var(--text-primary)" }}>{label}</div>
        {hint && (
          <div style={{ fontSize: "11.5px", color: "var(--text-muted)", marginTop: "2px", lineHeight: 1.45 }}>
            {hint}
          </div>
        )}
      </div>
      <Switch
        className="pl-switch"
        checked={checked}
        disabled={disabled}
        onChange={(ev) => onChange(ev.target.checked)}
      />
    </label>
  );
}

export function RangeSlider({
  label,
  valueLabel,
  value,
  min,
  max,
  step = 1,
  onChange,
  onCommit,
  hint,
  disabled,
}: {
  label: string;
  valueLabel: string;
  value: number;
  min: number;
  max: number;
  step?: number;
  onChange: (v: number) => void;
  onCommit?: (v: number) => void;
  hint?: string;
  disabled?: boolean;
}) {
  return (
    <label style={{ display: "grid", gap: "6px", opacity: disabled ? 0.55 : 1 }}>
      <div style={{ display: "flex", alignItems: "baseline", justifyContent: "space-between", gap: "10px" }}>
        <span style={{ fontSize: "13px", fontWeight: 530 }}>{label}</span>
        <span className="font-mono" style={{ fontSize: "12.5px", color: "var(--accent-primary)", fontWeight: 600 }}>
          {valueLabel}
        </span>
      </div>
      <Slider
        className="pl-range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-valuetext={valueLabel}
        style={
          {
            "--range-val": value,
            "--range-min": min,
            "--range-max": max,
          } as React.CSSProperties
        }
        onChange={(ev) => onChange(Number(ev.target.value))}
        onPointerUp={onCommit ? () => onCommit(value) : undefined}
        onKeyUp={onCommit ? () => onCommit(value) : undefined}
        onBlur={onCommit ? () => onCommit(value) : undefined}
      />
      {hint && <span style={{ fontSize: "11.5px", color: "var(--text-muted)" }}>{hint}</span>}
    </label>
  );
}

export function RoleBadge({ role, zh }: { role: "client" | "host" | "shared"; zh: boolean }) {
  const label =
    role === "client"
      ? zh
        ? "作为主控"
        : "Controller"
      : role === "host"
        ? zh
          ? "作为被控"
          : "This Host"
        : zh
          ? "通用"
          : "Shared";
  return (
    <span className="pl-role-badge" data-role={role}>
      {label}
    </span>
  );
}

export function TimingBadge({ timing, zh }: { timing: SettingsTiming; zh: boolean }) {
  const label =
    timing === "instant"
      ? zh
        ? "即时生效"
        : "Applies Instantly"
      : timing === "next_connect"
        ? zh
          ? "下次连接生效"
          : "Next Connection"
        : timing === "restart_required"
          ? zh
            ? "需重启生效"
            : "Restart Required"
          : zh
            ? "需点击保存"
            : "Click Save to Apply";
  const style: React.CSSProperties =
    timing === "instant"
      ? { background: "var(--status-lan-soft)", color: "var(--status-lan)" }
      : timing === "next_connect"
        ? { background: "var(--accent-soft)", color: "var(--accent-text)" }
        : timing === "restart_required"
          ? { background: "var(--status-derp-soft)", color: "var(--status-derp)" }
          : { background: "var(--bg-elevated)", color: "var(--text-secondary)", border: "1px solid var(--border-subtle)" };
  return (
    <span className="pl-role-badge" style={{ ...style, fontWeight: 550 }}>
      {label}
    </span>
  );
}

export function SectionHeader({
  title,
  subtitle,
  role,
  timing,
  zh,
  action,
}: {
  title: string;
  subtitle?: string;
  role?: "client" | "host" | "shared";
  timing?: SettingsTiming;
  zh: boolean;
  action?: React.ReactNode;
}) {
  return (
    <div style={{ display: "flex", alignItems: "flex-start", justifyContent: "space-between", gap: "12px", flexWrap: "wrap" }}>
      <div style={{ minInlineSize: 0 }}>
        <div style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
          <h2 className="pl-section-title">{title}</h2>
          {role && <RoleBadge role={role} zh={zh} />}
          {timing && <TimingBadge timing={timing} zh={zh} />}
        </div>
        {subtitle && (
          <p style={{ margin: "3px 0 0", fontSize: "12px", color: "var(--text-muted)" }}>{subtitle}</p>
        )}
      </div>
      {action}
    </div>
  );
}

export function HostStoppedNotice({
  zh,
  busy,
  onEnable,
  description,
}: {
  zh: boolean;
  busy?: boolean;
  onEnable?: () => void;
  description: string;
}) {
  return (
    <div
      style={{
        display: "flex",
        alignItems: "center",
        justifyContent: "space-between",
        flexWrap: "wrap",
        gap: "12px",
        padding: "13px 16px",
        borderRadius: "var(--radius-lg)",
        border: "1px dashed var(--border-strong)",
        background: "var(--bg-surface)",
      }}
    >
      <div style={{ display: "grid", gap: "3px", minInlineSize: 0 }}>
        <div style={{ display: "flex", alignItems: "center", gap: "7px", fontSize: "13px", fontWeight: 600 }}>
          <RoleBadge role="host" zh={zh} />
          <span>{zh ? "本机被控服务当前未开启" : "Local Host Service Is Off"}</span>
        </div>
        <div style={{ fontSize: "12px", color: "var(--text-muted)" }}>{description}</div>
      </div>
      {onEnable && (
        <Button type="button" className="pl-btn pl-btn-primary" disabled={busy} onClick={onEnable}>
          <Play size={12} fill="currentColor" aria-hidden="true" />
          <span>{busy ? (zh ? "启动中…" : "Starting…") : zh ? "开启本机被控" : "Enable Local Host"}</span>
        </Button>
      )}
    </div>
  );
}
