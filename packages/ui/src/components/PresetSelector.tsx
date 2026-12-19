import { Button } from "../controls";
import React from "react";
import { Gauge, Sliders, Sparkles, Wifi } from "lucide-react";
import { usePrismUi } from "../i18n";
import type { ClientPresetMode, ScenePresetId } from "../types";

export interface PresetSelectorProps {
  value: ClientPresetMode;
  onChange: (next: ScenePresetId) => void;
  compact?: boolean;
}

const PRESETS: Array<{
  id: ScenePresetId;
  labelKey: string;
  descKey: string;
  Icon: React.FC<{ size?: number }>;
}> = [
  { id: "fps_competitive", labelKey: "preset.fps", descKey: "preset.fps_desc", Icon: Gauge },
  { id: "sharp_office", labelKey: "preset.sharp", descKey: "preset.sharp_desc", Icon: Sparkles },
  { id: "mobile_saver", labelKey: "preset.saver", descKey: "preset.saver_desc", Icon: Wifi },
];

export const PresetSelector: React.FC<PresetSelectorProps> = ({
  value,
  onChange,
  compact = false,
}) => {
  const { t } = usePrismUi();

  return (
    <div
      role="group"
      aria-label="Streaming scene preset"
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: "3px",
        padding: "3px",
        borderRadius: "var(--radius-lg)",
        border: "1px solid var(--border-subtle)",
        background: "var(--bg-sidebar)",
      }}
    >
      {PRESETS.map(({ id, labelKey, descKey, Icon }) => {
        const active = value === id;
        return (
          <Button
            key={id}
            type="button"
            aria-pressed={active}
            title={t(descKey)}
            onClick={() => onChange(id)}
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: "6px",
              padding: compact ? "5px 10px" : "6px 11px",
              borderRadius: "var(--radius-md)",
              border: active ? "1px solid var(--accent-primary)" : "1px solid transparent",
              background: active ? "var(--accent-soft)" : "transparent",
              color: active ? "var(--accent-text)" : "var(--text-secondary)",
              fontSize: "12.5px",
              fontWeight: active ? 600 : 500,
              cursor: "pointer",
            }}
          >
            <Icon size={14} />
            <span>{t(labelKey)}</span>
          </Button>
        );
      })}
      {value === "custom" && (
        <span
          title={t("preset.custom_desc")}
          style={{
            display: "inline-flex",
            alignItems: "center",
            gap: "5px",
            padding: compact ? "5px 9px" : "6px 10px",
            borderRadius: "var(--radius-md)",
            border: "1px solid var(--border-strong)",
            background: "var(--bg-elevated)",
            color: "var(--text-primary)",
            fontSize: "12px",
            fontWeight: 600,
          }}
        >
          <Sliders size={13} aria-hidden="true" />
          <span>{t("preset.custom")}</span>
        </span>
      )}
    </div>
  );
};

export function presetLabelKey(id: ClientPresetMode): string {
  switch (id) {
    case "fps_competitive":
      return "preset.fps";
    case "sharp_office":
      return "preset.sharp";
    case "mobile_saver":
      return "preset.saver";
    case "custom":
      return "preset.custom";
  }
}
