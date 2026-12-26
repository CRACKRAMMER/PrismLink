import React from "react";
import { Select } from "../../../controls";
import type {
  AdminOverviewResponse,
  ClientSettings,
  LocalAudioDevicesDto,
  LocalCameraDto,
  MicInputMode,
  NoiseSuppressionLevel,
  UnifiedSettingsCategory,
} from "../../../types";
import { HostStoppedNotice, RangeSlider, SectionHeader, SwitchRow } from "../SettingsPrimitives";
import type { HostSettingsFormState } from "../useHostSettingsForm";

export interface AudioSectionProps {
  zh: boolean;
  settings: ClientSettings;
  audioDevices: LocalAudioDevicesDto;
  cameras: LocalCameraDto[];
  patchAudio: (p: Partial<ClientSettings["audio"]>) => void;
  patchCamera: (p: Partial<ClientSettings["camera"]>) => void;
  showCard: (id: string, cat: UnifiedSettingsCategory) => boolean;
  localHostRunning: boolean;
  localHostBusy: boolean;
  onEnableLocalHost?: () => void;
  hostOverview: AdminOverviewResponse | null;
  hostForm: HostSettingsFormState;
}

export const AudioSection: React.FC<AudioSectionProps> = ({
  zh,
  settings,
  audioDevices,
  cameras,
  patchAudio,
  patchCamera,
  showCard,
  localHostRunning,
  localHostBusy,
  onEnableLocalHost,
  hostOverview,
  hostForm,
}) => {
  const a = settings.audio;
  const cam = settings.camera;
  const hs = hostOverview?.settings;

  return (
    <>
      {showCard("audio-client", "audio") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "扬声器与麦克风语音" : "Speakers & Full-Duplex Mic"} role="client" timing="next_connect" zh={zh} />

          <div className="pl-grid-2">
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "播放输出设备" : "Output Device"}</span>
              <Select
                className="pl-select"
                value={a.output_device ?? ""}
                onChange={(ev) => patchAudio({ output_device: ev.target.value || null })}
              >
                <option value="">{zh ? "跟随系统默认输出" : "System Default"}</option>
                {audioDevices.outputs.map((devName) => (
                  <option key={devName} value={devName}>
                    {devName}
                  </option>
                ))}
              </Select>
            </label>

            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "声道布局" : "Channel Layout"}</span>
              <Select
                className="pl-select"
                value={a.channel_layout}
                onChange={(ev) => patchAudio({ channel_layout: ev.target.value })}
              >
                <option value="2.0">{zh ? "2.0 立体声" : "2.0 Stereo"}</option>
                <option value="5.1">5.1 Surround</option>
                <option value="7.1">7.1 Surround</option>
              </Select>
            </label>
          </div>

          <RangeSlider
            label={zh ? "远端声音音量" : "Output Volume"}
            valueLabel={`${a.output_volume_percent}%`}
            value={a.output_volume_percent}
            min={0}
            max={200}
            onChange={(val) => patchAudio({ output_volume_percent: val })}
          />

          <SwitchRow
            label={zh ? "串流时静音远端主机扬声器" : "Mute Remote Host Speakers"}
            checked={a.mute_host_speakers}
            onChange={(val) => patchAudio({ mute_host_speakers: val })}
          />
          <SwitchRow
            label={zh ? "窗口失去焦点时静音远端声音" : "Mute Audio When Unfocused"}
            checked={a.mute_when_unfocused}
            onChange={(val) => patchAudio({ mute_when_unfocused: val })}
          />

          <div className="pl-row-divider" style={{ display: "grid", gap: "12px" }}>
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "麦克风输入设备" : "Microphone Device"}</span>
                <Select
                  className="pl-select"
                  value={a.input_device ?? ""}
                  onChange={(ev) => patchAudio({ input_device: ev.target.value || null })}
                >
                  <option value="">{zh ? "跟随系统默认麦克风" : "System Default"}</option>
                  {audioDevices.inputs.map((devName) => (
                    <option key={devName} value={devName}>
                      {devName}
                    </option>
                  ))}
                </Select>
              </label>
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "麦克风触发模式" : "Mic Input Mode"}</span>
                <Select
                  className="pl-select"
                  value={a.input_mode}
                  onChange={(ev) => patchAudio({ input_mode: ev.target.value as MicInputMode })}
                >
                  <option value="push_to_talk">{zh ? "按住说话 (PTT)" : "Push-to-Talk"}</option>
                  <option value="vad">{zh ? "人声自动激活 (VAD)" : "Voice Activity (VAD)"}</option>
                  <option value="open">{zh ? "持续收音" : "Open Mic"}</option>
                  <option value="muted">{zh ? "默认静音" : "Muted"}</option>
                </Select>
              </label>
            </div>

            {a.input_mode === "vad" && (
              <RangeSlider
                label={zh ? "人声激活阈值 (VAD Threshold)" : "Voice Activation Threshold (VAD)"}
                valueLabel={`${Math.round(a.vad_threshold_db ?? -35)} dB`}
                value={Math.max(-60, Math.min(-10, Math.round(a.vad_threshold_db ?? -35)))}
                min={-60}
                max={-10}
                step={1}
                hint={zh ? "数值越低越容易触发收音（如 -45 dB），越高越抗键盘与风扇底噪（如 -25 dB）" : "Lower values trigger more easily (-45 dB); higher values suppress keyboard and fan noise (-25 dB)"}
                onChange={(val) => patchAudio({ vad_threshold_db: val })}
              />
            )}

            <div className="pl-grid-2">
              <RangeSlider
                label={zh ? "麦克风增益" : "Mic Input Gain"}
                valueLabel={`${a.input_gain_percent}%`}
                value={a.input_gain_percent}
                min={0}
                max={200}
                onChange={(val) => patchAudio({ input_gain_percent: val })}
              />
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "降噪等级" : "Noise Suppression"}</span>
                <Select
                  className="pl-select"
                  value={a.noise_suppression}
                  onChange={(ev) => patchAudio({ noise_suppression: ev.target.value as NoiseSuppressionLevel })}
                >
                  <option value="off">{zh ? "关闭" : "Off"}</option>
                  <option value="low">{zh ? "轻度" : "Low"}</option>
                  <option value="medium">{zh ? "标准（推荐）" : "Medium"}</option>
                  <option value="high">{zh ? "强力降噪" : "High"}</option>
                </Select>
              </label>
            </div>

            <div>
              <SwitchRow
                label={zh ? "WebRTC AEC3 回声消除" : "WebRTC AEC3 Echo Cancellation"}
                hint={zh ? "以下行系统音频作参考，避免公放或漏音回传到远端" : "Cancels host playback echo before uplink"}
                checked={a.aec3_enabled}
                onChange={(val) => patchAudio({ aec3_enabled: val })}
              />
              <SwitchRow
                label={zh ? "自动增益控制 (AGC)" : "Automatic Gain Control (AGC)"}
                hint={zh ? "自动均衡人声强弱，避免离麦远时声音过小" : "Automatically levels speech loudness"}
                checked={a.agc_enabled}
                onChange={(val) => patchAudio({ agc_enabled: val })}
              />
              <SwitchRow
                label={zh ? "高通滤波 (HPF)" : "High-Pass Filter (HPF)"}
                hint={zh ? "滤除机箱风扇、空调与喷麦低频底噪" : "Filters low-frequency fan, AC, and plosive rumble"}
                checked={a.hpf_enabled}
                onChange={(val) => patchAudio({ hpf_enabled: val })}
              />
            </div>
          </div>
        </section>
      )}

      {showCard("audio-host", "audio") &&
        (localHostRunning && hostOverview && hs ? (
          <section className="pl-section">
            <SectionHeader title={zh ? "本机音频采集与虚拟麦克风" : "Host Audio Capture & Virtual Mic"} role="host" timing="next_connect" zh={zh} />
            <label style={{ display: "grid", gap: "5px" }}>
              <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "系统音频捕获源" : "System Audio Capture Source"}</span>
              <Select
                className="pl-select"
                value={hs.preferred_audio_device ?? ""}
                disabled={hostForm.busy}
                onChange={(ev) => void hostForm.patchHost({ preferred_audio_device: ev.target.value || null })}
              >
                <option value="">{zh ? "跟随系统默认输出环回" : "System Default Loopback"}</option>
                {hostOverview.audio_outputs.map((dev) => (
                  <option key={dev} value={dev}>
                    {dev}
                  </option>
                ))}
              </Select>
            </label>
            <div>
              <SwitchRow
                label={zh ? "有设备连入时自动静音本机扬声器" : "Mute Local Speakers While Controlled"}
                checked={hs.mute_host_on_connect}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ mute_host_on_connect: val })}
              />
              <SwitchRow
                label={zh ? "启用全双工虚拟麦克风（接收主控语音）" : "Enable Full-Duplex Virtual Microphone"}
                hint={zh ? "Linux 通过 PipeWire 原生创建虚拟输入设备；Windows/macOS 复用虚拟声卡驱动" : "Creates PipeWire virtual source on Linux or uses virtual audio device on Win/macOS"}
                checked={hs.virtual_mic_enabled}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ virtual_mic_enabled: val })}
              />
            </div>
          </section>
        ) : (
          <HostStoppedNotice
            zh={zh}
            busy={localHostBusy}
            onEnable={onEnableLocalHost}
            description={zh ? "开启后可配置被控端采集声卡与虚拟麦克风。" : "Enable to configure Host audio capture and virtual microphone."}
          />
        ))}

      {showCard("audio-camera", "audio") && (
        <section className="pl-section">
          <SectionHeader title={zh ? "摄像头透传与虚拟摄像头" : "Camera Uplink & Virtual Camera"} role="shared" timing="next_connect" zh={zh} />
          <SwitchRow
            label={zh ? "作为主控时向远端共享本机摄像头" : "Share Local Camera to Remote Host"}
            checked={cam.enabled}
            onChange={(val) => patchCamera({ enabled: val })}
          />
          {cam.enabled && (
            <div className="pl-grid-2">
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "选择摄像头" : "Camera Device"}</span>
                <Select
                  className="pl-select"
                  value={cam.device}
                  onChange={(ev) => patchCamera({ device: ev.target.value })}
                >
                  <option value="auto">{zh ? "自动检测" : "Auto Detect"}</option>
                  {cameras.map((c) => (
                    <option key={c.id} value={c.id}>
                      {c.name}
                    </option>
                  ))}
                </Select>
              </label>
              <label style={{ display: "grid", gap: "5px" }}>
                <span style={{ fontSize: "12.5px", fontWeight: 530 }}>{zh ? "摄像头分辨率" : "Camera Resolution"}</span>
                <Select
                  className="pl-select"
                  value={`${cam.width}x${cam.height}`}
                  onChange={(ev) => {
                    const [w, h] = ev.target.value.split("x").map(Number);
                    patchCamera({ width: w, height: h });
                  }}
                >
                  <option value="640x480">640×480</option>
                  <option value="1280x720">1280×720 (720p)</option>
                  <option value="1920x1080">1920×1080 (1080p)</option>
                </Select>
              </label>
            </div>
          )}
          {localHostRunning && hs && (
            <div className="pl-row-divider">
              <SwitchRow
                label={zh ? "作为被控时启用虚拟摄像头接收端" : "Enable Host Virtual Camera Receiver"}
                checked={hs.virtual_camera_enabled}
                disabled={hostForm.busy}
                onChange={(val) => void hostForm.patchHost({ virtual_camera_enabled: val })}
              />
            </div>
          )}
        </section>
      )}
    </>
  );
};
