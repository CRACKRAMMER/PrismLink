import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { PrismUiProvider } from "../i18n";
import { HostCard } from "../components/HostCard";
import {
  ToastProvider,
  normalizeToastDurationSecs,
  normalizeToastPosition,
  upsertToastList,
  type ToastItem,
} from "../components/ToastViewport";
import { defaultClientSettings, type UnifiedHostCardDto } from "../types";

describe("ToastViewport preferences and queue logic", () => {
  it("defaults client notification toast settings to top_right and 5s", () => {
    const defaults = defaultClientSettings();
    expect(defaults.notifications?.toast_position).toBe("top_right");
    expect(defaults.notifications?.toast_duration_secs).toBe(5);
  });

  it("normalizes toast position and clamps duration to 0..=30s", () => {
    expect(normalizeToastPosition("bottom_right")).toBe("bottom_right");
    expect(normalizeToastPosition("top_right")).toBe("top_right");
    expect(normalizeToastPosition("center")).toBe("top_right");

    expect(normalizeToastDurationSecs(5)).toBe(5);
    expect(normalizeToastDurationSecs(0)).toBe(0);
    expect(normalizeToastDurationSecs(-3)).toBe(0);
    expect(normalizeToastDurationSecs(99)).toBe(30);
    expect(normalizeToastDurationSecs("NaN")).toBe(5);
  });

  it("deduplicates by id and evicts oldest non-sticky toast when exceeding cap", () => {
    const mk = (id: string, sticky = false): ToastItem => ({
      id,
      tone: "info",
      message: id,
      sticky,
      createdAt: 1,
    });
    let list: ToastItem[] = [];
    list = upsertToastList(list, mk("sticky-1", true), 3);
    list = upsertToastList(list, mk("t1"), 3);
    list = upsertToastList(list, mk("t2"), 3);
    // Replacing an existing id updates in place without growing length.
    list = upsertToastList(list, { ...mk("t2"), message: "t2-updated" }, 3);
    expect(list.map((i) => i.id)).toEqual(["sticky-1", "t1", "t2"]);
    expect(list[2].message).toBe("t2-updated");

    // Adding a 4th item evicts oldest non-sticky ("t1"), preserving "sticky-1"!
    list = upsertToastList(list, mk("t3"), 3);
    expect(list.map((i) => i.id)).toEqual(["sticky-1", "t2", "t3"]);
  });

  it("mounts both empty live regions before any notifications arrive", () => {
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <ToastProvider initialPosition="bottom_right" initialDurationSecs={5}>
          <div>main-content</div>
        </ToastProvider>
      </PrismUiProvider>,
    );
    expect(html).toContain("main-content");
    expect(html).toContain('role="status" aria-live="polite" aria-atomic="true"></div>');
    expect(html).toContain('role="alert" aria-live="assertive" aria-atomic="true"></div>');
    expect(html).not.toContain('data-slot="toast-viewport"');
  });
});

describe("HostCard", () => {
  const host: UnifiedHostCardDto = {
    hostId: "pl-11223344-55667788",
    shortFingerprint: "1122-3344",
    displayName: "Office-Workstation",
    platformOs: "linux",
    linkKind: "udp_restricted",
    rttMs: 2.1,
    primaryTcpAddr: "192.168.1.25:48989",
    udpPort: 48990,
    candidateAddrs: ["192.168.1.25"],
    online: true,
    paired: true,
  };

  it("renders amber UDP-restricted badge when host is verified online over TLS TCP only", () => {
    const htmlZh = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <HostCard host={host} onConnect={() => {}} />
      </PrismUiProvider>,
    );
    expect(htmlZh).toContain("UDP 受限");

    const htmlEn = renderToStaticMarkup(
      <PrismUiProvider initialLocale="en">
        <HostCard host={host} onConnect={() => {}} />
      </PrismUiProvider>,
    );
    expect(htmlEn).toContain("UDP Blocked");
  });

  it.each(["grid", "list"] as const)("keeps a single native connect button while handshaking in %s", (layout) => {
    for (const connecting of [false, true]) {
      const html = renderToStaticMarkup(
        <PrismUiProvider initialLocale="en">
          <HostCard host={host} layout={layout} connecting={connecting} onConnect={() => {}} />
        </PrismUiProvider>,
      );
      const buttons = html.match(/<button\b[^>]*pl-btn-primary[^>]*>.*?<\/button>/g);
      expect(buttons).toHaveLength(1);
      const [button] = buttons ?? [];
      expect(button).toContain('type="button"');
      expect(button).toContain('data-slot="button"');
      expect(button).toContain(connecting ? "Handshaking…" : "Connect");
      expect(button?.includes('disabled=""')).toBe(connecting);
    }
  });

  it("keeps the offline wake action instead of the online connect action", () => {
    const offline = { ...host, online: false, linkKind: "offline" as const, wolMac: "02:00:00:00:00:01" };
    const html = renderToStaticMarkup(
      <PrismUiProvider initialLocale="zh-CN">
        <HostCard host={offline} onConnect={() => {}} onWake={() => {}} />
      </PrismUiProvider>,
    );
    expect(html).toContain("一键唤醒");
    expect(html).not.toContain("pl-btn-primary");
  });
});
