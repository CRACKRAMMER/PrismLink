import React from "react";
import { Button, Input, Select } from "../../../controls";
import type {
  AdminOverviewResponse,
  ForcedEncoder,
  SwEncoderPreset,
  SwRateControl,
} from "../../../types";
import { TimingBadge } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface HostSwEncoderFormProps {
  zh: boolean;
  overview: AdminOverviewResponse;
  form: HostSettingsFormState;
  showForcedEncoder?: boolean;
  showWaylandBackend?: boolean;
  localHostBusy?: boolean;
  onRestartLocalHost?: () => Promise<void> | void;
  onlyShowCrfWhenCrfMode?: boolean;
}

export const HostSwEncoderForm: React.FC<HostSwEncoderFormProps> = ({
  zh,
  overview,
  form,
  showForcedEncoder = false,
  showWaylandBackend = false,
  localHostBusy = false,
  onRestartLocalHost,
  onlyShowCrfWhenCrfMode = false,
}) => {
  const hs = overview.settings;
  return (
    <div className="pl-grid-2">
      {showWaylandBackend && overview.platform_os === "linux" && (
        <label style={{ display: "grid", gap: "5px" }}>
          <span
            style={{
              display: "flex",
              alignItems: "center",
              gap: "6px",
              flexWrap: "wrap",
              fontSize: "12.5px",
              fontWeight: 530,
            }}
          >
            <span>{zh ? "Linux Wayland 捕获路由" : "Wayland Backend"}</span>
            <TimingBadge timing="restart_required" zh={zh} />
          </span>
          <div style={{ display: "flex", gap: "6px", alignItems: "center" }}>
            <Select
              className="pl-select"
              style={{ flex: 1 }}
              value={hs.wayland_backend}
              disabled={form.busy}
              onChange={(ev) => void form.patchHost({ wayland_backend: ev.target.value })}
            >
              <option value="auto">
                {zh ? "自动（KDE → GNOME → wlroots → Portal）" : "Auto (KDE → GNOME → wlroots → Portal)"}
              </option>
              <option value="kde">KDE Plasma 6</option>
              <option value="gnome">GNOME Mutter</option>
              <option value="wlroots">wlroots (Hyprland / Sway / Niri)</option>
              <option value="portal">XDG Portal</option>
            </Select>
            {onRestartLocalHost && (
              <Button
                type="button"
                className="pl-btn"
                disabled={localHostBusy || form.busy}
                onClick={() => void onRestartLocalHost()}
                style={{ flexShrink: 0, fontSize: "12px" }}
              >
                {zh ? "重启本机 Host" : "Restart Host"}
              </Button>
            )}
          </div>
        </label>
      )}

      {showForcedEncoder && (
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
            {zh ? "编码后端选择" : "Encoder Backend"}
          </span>
          <Select
            className="pl-select"
            value={hs.forced_encoder}
            disabled={form.busy}
            onChange={(ev) => void form.patchHost({ forced_encoder: ev.target.value as ForcedEncoder })}
          >
            <option value="auto">{zh ? "自动优选硬件编码器" : "Auto (Hardware Preferred)"}</option>
            <option value="vaapi">VA-API (Linux AMD/Intel)</option>
            <option value="nvenc">NVENC (NVIDIA)</option>
            <option value="amf">AMF (AMD Windows)</option>
            <option value="qsv">Intel QSV</option>
            <option value="video_toolbox">Apple VideoToolbox</option>
            <option value="sw_x264">Software x264</option>
            <option value="sw_x265">Software x265</option>
          </Select>
        </label>
      )}

      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
          {zh ? "软编预设 (SW Preset)" : "SW Encoder Preset"}
        </span>
        <Select
          className="pl-select"
          value={hs.sw_preset}
          disabled={form.busy}
          onChange={(ev) => void form.patchHost({ sw_preset: ev.target.value as SwEncoderPreset })}
        >
          <option value="ultrafast">Ultrafast</option>
          <option value="superfast">Superfast</option>
          <option value="veryfast">Veryfast</option>
        </Select>
      </label>

      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
          {zh ? "软编码率控制" : "SW Rate Control"}
        </span>
        <Select
          className="pl-select"
          value={hs.sw_rate_control}
          disabled={form.busy}
          onChange={(ev) => void form.patchHost({ sw_rate_control: ev.target.value as SwRateControl })}
        >
          <option value="cbr">CBR</option>
          <option value="vbr">VBR</option>
          <option value="crf">CRF</option>
        </Select>
      </label>

      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>
          {zh ? "软编线程数（0=自动，上限 32）" : "SW Threads (0=Auto, max 32)"}
        </span>
        <Input
          type="number"
          className="pl-input font-mono"
          min={0}
          max={32}
          value={form.swThreadsDraft}
          onChange={(ev) => form.setSwThreadsDraft(ev.target.value)}
          onBlur={() => {
            const clamped = Math.max(0, Math.min(32, Math.round(Number(form.swThreadsDraft) || 0)));
            form.setSwThreadsDraft(String(clamped));
            if (clamped !== hs.sw_threads) void form.patchHost({ sw_threads: clamped });
          }}
        />
      </label>

      {(!onlyShowCrfWhenCrfMode || hs.sw_rate_control === "crf") && (
        <label style={{ display: "grid", gap: "5px" }}>
          <span style={{ fontSize: "12.5px", fontWeight: 530 }}>CRF (18–35)</span>
          <Input
            type="number"
            className="pl-input font-mono"
            min={18}
            max={35}
            value={form.swCrfDraft}
            onChange={(ev) => form.setSwCrfDraft(ev.target.value)}
            onBlur={() => {
              const clamped = Math.max(18, Math.min(35, Math.round(Number(form.swCrfDraft) || 23)));
              form.setSwCrfDraft(String(clamped));
              if (clamped !== hs.sw_crf) void form.patchHost({ sw_crf: clamped });
            }}
          />
        </label>
      )}

      <label style={{ display: "grid", gap: "5px" }}>
        <span style={{ fontSize: "12.5px", fontWeight: 530 }}>VBV Buffer (16–500 ms)</span>
        <Input
          type="number"
          className="pl-input font-mono"
          min={16}
          max={500}
          value={form.swVbvMsDraft}
          onChange={(ev) => form.setSwVbvMsDraft(ev.target.value)}
          onBlur={() => {
            const clamped = Math.max(16, Math.min(500, Math.round(Number(form.swVbvMsDraft) || 40)));
            form.setSwVbvMsDraft(String(clamped));
            if (clamped !== hs.sw_vbv_ms) void form.patchHost({ sw_vbv_ms: clamped });
          }}
        />
      </label>
    </div>
  );
};
