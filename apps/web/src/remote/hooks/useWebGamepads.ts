import type React from "react";
import { useCallback, useEffect, useRef, useState } from "react";
import { mapBrowserGamepadToWire, type PrismLinkWebRtcSession } from "../../webrtc";

export interface UseWebGamepadsOptions {
  sessionRef: React.RefObject<PrismLinkWebRtcSession | null>;
  padsEnabled: boolean;
}

/**
 * Keep stable local slots when a lower-index browser gamepad disappears.
 * Polls at 60 Hz ONLY while at least one browser gamepad is connected (0 Hz idle).
 */
export function useWebGamepads({ sessionRef, padsEnabled }: UseWebGamepadsOptions) {
  const [gamepadCount, setGamepadCount] = useState(0);
  const padSlots = useRef(new Map<number, { slot: number; key: string; buttons: number; sentAt: number }>());

  const releasePads = useCallback(() => {
    for (const { slot } of padSlots.current.values()) {
      sessionRef.current?.detachGamepad(slot);
    }
    padSlots.current.clear();
  }, [sessionRef]);

  useEffect(() => {
    const slots = padSlots.current;
    let timer: number | undefined;
    const stopLoop = () => {
      if (timer !== undefined) {
        window.clearInterval(timer);
        timer = undefined;
      }
    };
    const poll = () => {
      const pads = typeof navigator.getGamepads === "function" ? navigator.getGamepads() : [];
      let count = 0;
      for (const pad of pads) if (pad?.connected) count++;
      setGamepadCount(count);
      if (count === 0) {
        stopLoop();
      } else if (padsEnabled && !document.hidden && timer === undefined) {
        timer = window.setInterval(poll, 16);
      }
      if (!padsEnabled || document.hidden) return;
      for (const [index, { slot }] of slots) {
        if (!pads[index]?.connected) {
          sessionRef.current?.detachGamepad(slot);
          slots.delete(index);
        }
      }
      const now = performance.now();
      for (let i = 0; i < pads.length; i++) {
        const p = pads[i];
        if (!p?.connected) continue;
        const prev = slots.get(i);
        if (!prev && slots.size >= 4) continue;
        const slot = prev?.slot ?? [0, 1, 2, 3].find((s) => !Array.from(slots.values()).some((v) => v.slot === s));
        if (slot === undefined) continue;
        const wire = mapBrowserGamepadToWire(p, slot);
        const key = `${wire.buttons}:${wire.lx}:${wire.ly}:${wire.rx}:${wire.ry}:${wire.lt}:${wire.rt}`;
        // Reassert unchanged state after packet loss or a late channel open.
        if (!prev || prev.key !== key || now - prev.sentAt >= 250) {
          slots.set(i, { slot, key, buttons: wire.buttons, sentAt: now });
          sessionRef.current?.sendGamepadState(wire, prev?.buttons !== wire.buttons);
        }
      }
    };
    const visibility = () => {
      if (document.hidden) {
        stopLoop();
        releasePads();
      } else {
        poll();
      }
    };
    window.addEventListener("gamepadconnected", poll);
    window.addEventListener("gamepaddisconnected", poll);
    document.addEventListener("visibilitychange", visibility);
    poll();
    return () => {
      window.removeEventListener("gamepadconnected", poll);
      window.removeEventListener("gamepaddisconnected", poll);
      document.removeEventListener("visibilitychange", visibility);
      stopLoop();
      releasePads();
    };
  }, [padsEnabled, releasePads, sessionRef]);

  return { gamepadCount, releasePads };
}
