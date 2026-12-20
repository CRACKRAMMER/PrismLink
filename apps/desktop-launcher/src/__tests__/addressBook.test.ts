import { describe, expect, it } from "vitest";
import type { UnifiedHostCardDto } from "@prismlink/ui";
import { collectHostTags, filterAddressBook } from "../addressBook";

describe("Address Book Pro filtering & sorting", () => {
  const sample: UnifiedHostCardDto[] = [
    {
      hostId: "pl-1",
      shortFingerprint: "11223344",
      displayName: "Office-PC",
      customAlias: "My Main Rig",
      tags: ["work", "linux"],
      notes: "Team A",
      favorite: false,
      lastConnectedUnix: 1_700_000_100,
      platformOs: "linux",
      online: true,
      linkKind: "lan",
      rttMs: 1.2,
      paired: true,
      primaryTcpAddr: "192.168.1.10:48989",
      udpPort: 48990,
      candidateAddrs: ["192.168.1.10:48989", "[2001:db8::10]:48989"],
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

  it("pins favorites in smart mode without changing discovery order or the source", () => {
    const hosts = [...sample, { ...sample[0], hostId: "pl-3" }, { ...sample[1], hostId: "pl-4" }];
    const result = filterAddressBook(hosts, "all", "", "smart");
    expect(result.map((h) => h.hostId)).toEqual(["pl-2", "pl-4", "pl-1", "pl-3"]);
    expect(hosts.map((h) => h.hostId)).toEqual(["pl-1", "pl-2", "pl-3", "pl-4"]);
  });

  it.each(["  PL-1  ", "Office-PC", "MAIN RIG", "team a", "Linux", "11223344", "192.168", "2001:db8"])(
    "finds a matching device for %s",
    (query) => {
      expect(filterAddressBook(sample, "all", query, "smart")).toEqual([sample[0]]);
    },
  );

  it("also searches IPs available only in the endpoint list", () => {
    const host = {
      ...sample[0],
      endpoints: [{ ip: "192.0.2.10", tcpPort: 48989, udpPort: 48990, source: "lan", reachable: true }],
    };
    expect(filterAddressBook([host], "all", "192.0.2.10", "smart")).toEqual([host]);
  });

  it("applies search within favorites and case-insensitive tag filters", () => {
    const hosts = [sample[0], { ...sample[1], tags: ["Gaming", "WORK"] }];
    expect(collectHostTags(hosts)).toEqual(["Gaming", "linux", "work"]);
    expect(filterAddressBook(hosts, "tag:gaming", "", "smart")).toEqual([hosts[1]]);
    expect(filterAddressBook(hosts, "tag:work", "my main", "smart")).toEqual([sample[0]]);
    expect(filterAddressBook(hosts, "favorites", "my main", "smart")).toEqual([]);
    expect(filterAddressBook(hosts, "favorites", "", "smart")).toEqual([hosts[1]]);
  });

  it("sorts recents by latest connection and excludes never-connected devices only on that tab", () => {
    const newer = { ...sample[0], hostId: "pl-3", lastConnectedUnix: 1_700_000_200 };
    const hosts = [...sample, newer];
    expect(filterAddressBook(hosts, "recent", "", "smart")).toEqual([newer, sample[0]]);
    expect(filterAddressBook(hosts, "all", "", "recent")).toEqual([newer, sample[0], sample[1]]);
  });

  it("respects explicit name and latency sorts even when devices are favorites", () => {
    const aliased = { ...sample[0], customAlias: "Alpha" };
    const offline = { ...sample[1], hostId: "pl-3", online: false, rttMs: 0.5 };
    const missingRtt = { ...sample[1], hostId: "pl-4", rttMs: null };
    expect(filterAddressBook([sample[1], aliased], "all", "", "name")).toEqual([aliased, sample[1]]);
    expect(filterAddressBook([offline, missingRtt, ...sample], "all", "", "rtt")).toEqual([
      ...sample, offline, missingRtt,
    ]);
  });
});
