import { describe, expect, it } from "vitest";
import type { UnifiedHostCardDto } from "@prismlink/ui";

function filterAddressBook(
  hosts: UnifiedHostCardDto[],
  tab: "all" | "favorites" | "recent",
  activeTag: string | null,
  query: string,
): UnifiedHostCardDto[] {
  const q = query.trim().toLowerCase();
  return hosts
    .filter((h) => {
      if (tab === "favorites" && !h.favorite) return false;
      if (tab === "recent" && !h.lastConnectedUnix) return false;
      if (activeTag && !(h.tags ?? []).includes(activeTag)) return false;
      if (!q) return true;
      const hay = `${h.displayName} ${h.customAlias ?? ""} ${h.hostId} ${(h.tags ?? []).join(" ")}`.toLowerCase();
      return hay.includes(q);
    })
    .sort((a, b) => Number(Boolean(b.favorite)) - Number(Boolean(a.favorite)));
}

describe("Address Book Pro filtering & sorting", () => {
  const sample: UnifiedHostCardDto[] = [
    {
      hostId: "pl-1",
      shortFingerprint: "11223344",
      displayName: "Office-PC",
      customAlias: "My Main Rig",
      tags: ["work", "linux"],
      favorite: false,
      lastConnectedUnix: 1_700_000_100,
      platformOs: "linux",
      online: true,
      linkKind: "lan",
      rttMs: 1.2,
      paired: true,
      primaryTcpAddr: "192.168.1.10:48989",
      udpPort: 48990,
      candidateAddrs: ["192.168.1.10:48989"],
      presetOverride: "fps_competitive",
    },
    {
      hostId: "pl-2",
      shortFingerprint: "55667788",
      displayName: "LivingRoom",
      tags: ["gaming"],
      favorite: true,
      platformOs: "windows",
      online: true,
      linkKind: "tailscale_p2p",
      rttMs: 8.4,
      paired: true,
      primaryTcpAddr: "100.64.0.9:48989",
      udpPort: 48990,
      candidateAddrs: ["100.64.0.9:48989"],
      presetOverride: "fps_competitive",
    },
  ];

  it("prioritizes favorites and filters by alias, tag, and recents", () => {
    const all = filterAddressBook(sample, "all", null, "");
    expect(all[0].hostId).toBe("pl-2");

    const byAlias = filterAddressBook(sample, "all", null, "main rig");
    expect(byAlias.map((h) => h.hostId)).toEqual(["pl-1"]);

    const byTag = filterAddressBook(sample, "all", "gaming", "");
    expect(byTag.map((h) => h.hostId)).toEqual(["pl-2"]);

    const recent = filterAddressBook(sample, "recent", null, "");
    expect(recent.map((h) => h.hostId)).toEqual(["pl-1"]);
  });
});
