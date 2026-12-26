import { useState } from "react";
import { AudioLines, Music2, Pause, Play, SkipBack, SkipForward, Volume2, VolumeX } from "lucide-react";
import { Button, Select, Slider } from "../controls";
import type { CollaborationHubProps, MediaCommand, PlayerTarget } from "./collaborationTypes";
import { mediaAllowed, mediaFailure, permits, selectPlayer } from "./collaborationPolicy";

function time(ms: number) {
  const seconds = Math.floor(Math.max(0, ms) / 1000);
  return Math.floor(seconds / 60) + ":" + String(seconds % 60).padStart(2, "0");
}

// Commit on release, not on every pointer movement. A delayed poll must not move the thumb mid-drag.
function Scrubber({
  label,
  value,
  max,
  disabled,
  volume,
  commit,
}: {
  label: string;
  value: number;
  max: number;
  disabled: boolean;
  volume?: boolean;
  commit: (n: number) => void;
}) {
  const [draft, setDraft] = useState<number>();
  const shown = Math.min(max, draft ?? value);
  const finish = () => {
    if (draft !== undefined && draft !== value && !disabled) commit(shown);
    setDraft(undefined);
  };
  return (
    <label className="pl-co-scrubber">
      <span>{label}</span>
      <Slider
        className="pl-range"
        style={{ "--range-val": shown, "--range-max": max } as React.CSSProperties}
        aria-label={label}
        min={0}
        max={Math.max(1, max)}
        step={volume ? 1 : 1000}
        disabled={disabled || max <= 0}
        value={shown}
        onChange={(e) => setDraft(Number(e.currentTarget.value))}
        onPointerDown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
        onPointerUp={finish}
        onPointerCancel={() => setDraft(undefined)}
        onKeyUp={finish}
        onBlur={() => setDraft(undefined)}
      />
      <span>{volume ? shown + "%" : time(shown) + " / " + time(max)}</span>
    </label>
  );
}

export function CollaborationMedia({
  peers,
  mediaStates,
  target,
  onTargetChange,
  onMediaControl,
  mediaBusy,
  zh = true,
}: Pick<
  CollaborationHubProps,
  "peers" | "mediaStates" | "target" | "onTargetChange" | "onMediaControl" | "mediaBusy" | "zh"
>) {
  const [localTarget, setLocalTarget] = useState<PlayerTarget | null>(null);
  const byId = new Map(
    peers
      .filter((p) => p.connected && !p.revoked && permits(p.acl, "media", "receive", "state"))
      .map((p) => [p.device_id, p]),
  );
  const visible = mediaStates.filter((m) => byId.has(m.device_id));
  const players = visible.filter((m) => m.player_id && !m.error_code);
  const selected = onTargetChange ? target : localTarget;
  const current = selectPlayer(visible, selected);
  const peer = current && byId.get(current.device_id);
  const cmd = (action: MediaCommand, n?: number) => {
    if (peer && current && mediaAllowed(peer.acl, current, action) && !mediaBusy) {
      onMediaControl(current.device_id, action, n, current.player_id);
    }
  };
  const unavailable = (action: MediaCommand) =>
    !current || !peer || mediaBusy || !mediaAllowed(peer.acl, current, action);
  const playing = current?.playback_state === "playing";
  const playAction = playing ? "pause" : "play";
  const muteAction = current?.muted ? "unmute" : "mute";
  const missing = !current && !!selected;
  return (
    <section className="pl-section pl-co-player">
      <div className="pl-co-row">
        <span className="pl-section-icon">
          <AudioLines size={16} />
        </span>
        <h3 className="pl-section-title">{zh ? "媒体控制" : "Media"}</h3>
        {players.length > 0 && (
          <Select
            className="pl-select"
            aria-label={zh ? "目标播放器" : "Player"}
            value={current ? players.indexOf(current) : ""}
            disabled={mediaBusy}
            onChange={(e) => {
              const next = players[Number(e.currentTarget.value)];
              if (!next?.player_id) return;
              (onTargetChange ?? setLocalTarget)({ device_id: next.device_id, player_id: next.player_id });
            }}
          >
            {!current && (
              <option value="" disabled>
                {zh ? "选择播放器" : "Choose player"}
              </option>
            )}
            {players.map((p, index) => (
              <option key={p.device_id + ":" + p.player_id} value={index}>
                {byId.get(p.device_id)?.display_name} · {p.player_name}
                {p.title ? " — " + p.title : ""}
              </option>
            ))}
          </Select>
        )}
      </div>
      {current && peer ? (
        <>
          <div className="pl-co-row">
            {current.cover_data_url ? (
              <img alt="" className="pl-co-art" src={current.cover_data_url} />
            ) : (
              <span className="pl-co-art">
                <Music2 size={23} />
              </span>
            )}
            <div className="pl-co-grow" aria-live="polite">
              <b>{current.title || current.player_name}</b>
              <small>{[current.artist, current.album].filter(Boolean).join(" · ")}</small>
              <small>
                {mediaBusy
                  ? zh
                    ? "等待播放器响应…"
                    : "Waiting for player…"
                  : playing
                    ? zh
                      ? "正在播放"
                      : "Playing"
                    : current.playback_state === "paused"
                      ? zh
                        ? "已暂停"
                        : "Paused"
                      : zh
                        ? "已停止"
                        : "Stopped"}
              </small>
            </div>
            <div className="pl-co-row">
              <Button
                aria-label={zh ? "上一曲" : "Previous"}
                className="pl-btn"
                disabled={unavailable("previous")}
                onClick={() => cmd("previous")}
              >
                <SkipBack size={16} />
              </Button>
              <Button
                className="pl-btn pl-btn-primary"
                disabled={unavailable(playAction)}
                onClick={() => cmd(playAction)}
              >
                {playing ? <Pause size={16} /> : <Play size={16} />}
                {playing ? (zh ? "暂停" : "Pause") : zh ? "播放" : "Play"}
              </Button>
              <Button
                aria-label={zh ? "下一曲" : "Next"}
                className="pl-btn"
                disabled={unavailable("next")}
                onClick={() => cmd("next")}
              >
                <SkipForward size={16} />
              </Button>
              <Button
                aria-label={current.muted ? (zh ? "取消静音" : "Unmute") : zh ? "静音" : "Mute"}
                className="pl-btn"
                disabled={unavailable(muteAction)}
                onClick={() => cmd(muteAction)}
              >
                {current.muted ? <VolumeX size={16} /> : <Volume2 size={16} />}
              </Button>
            </div>
          </div>
          <div className="pl-co-sliders" key={current.device_id + ":" + current.player_id}>
            <Scrubber
              label={zh ? "进度" : "Position"}
              value={current.position_ms}
              max={current.duration_ms}
              disabled={unavailable("seek")}
              commit={(n) => cmd("seek", n)}
            />
            <Scrubber
              label={zh ? "音量" : "Volume"}
              volume
              value={current.volume_pct}
              max={100}
              disabled={unavailable("set_volume")}
              commit={(n) => cmd("set_volume", n)}
            />
          </div>
          {!mediaBusy &&
            (["play", "next", "previous", "seek", "set_volume", "mute"] as const).some(unavailable) && (
              <small>
                {zh
                  ? "灰色操作未获授权或播放器不支持。请检查此设备的媒体权限。"
                  : "Disabled controls require permission or player support. Check this device’s media permissions."}
              </small>
            )}
        </>
      ) : (
        <small>
          {missing
            ? zh
              ? "所选播放器已离线，请重新选择。"
              : "Selected player unavailable. Select a player."
            : players.length
              ? zh
                ? "多个播放器可用，请选择要控制的播放器。"
                : "Choose which player to control."
              : zh
                ? "在已授权的设备上开始播放后，媒体控件会出现在这里。"
                : "Start playback on a permitted device to see controls here."}
        </small>
      )}
      {visible
        .filter((p) => p.error_code)
        .map((p) => (
          <small key={p.device_id + ":" + p.player_id}>
            {byId.get(p.device_id)?.display_name} · {mediaFailure(p.error_code!, zh)}
          </small>
        ))}
    </section>
  );
}
