import type { UnifiedHostCardDto } from "@prismlink/ui";

export type HostFilter = "all" | "favorites" | "recent" | `tag:${string}`;
export type HostSortMode = "smart" | "name" | "rtt" | "recent";

export function collectHostTags(hosts: readonly UnifiedHostCardDto[]): string[] {
  const labels = new Map<string, string>();
  for (const host of hosts) {
    for (const tag of host.tags ?? []) {
      const key = tag.toLowerCase();
      if (!labels.has(key)) labels.set(key, tag);
    }
  }
  return [...labels.values()].sort();
}

export function filterAddressBook(
  hosts: readonly UnifiedHostCardDto[],
  filter: HostFilter,
  query: string,
  sort: HostSortMode,
): UnifiedHostCardDto[] {
  const q = query.trim().toLowerCase();
  const tag = filter.startsWith("tag:") ? filter.slice(4).toLowerCase() : null;
  const matches = (value?: string | null) => value?.toLowerCase().includes(q);
  const result = hosts.filter((host) => {
    if (filter === "favorites" && !host.favorite) return false;
    if (filter === "recent" && (host.lastConnectedUnix ?? 0) <= 0) return false;
    if (tag !== null && !host.tags?.some((label) => label.toLowerCase() === tag)) return false;
    return !q ||
      matches(host.displayName) ||
      matches(host.customAlias) ||
      matches(host.notes) ||
      host.tags?.some(matches) ||
      matches(host.shortFingerprint) ||
      matches(host.hostId) ||
      matches(host.primaryTcpAddr) ||
      host.candidateAddrs.some(matches) ||
      host.endpoints?.some((endpoint) => matches(endpoint.ip));
  });

  if (sort === "name") {
    result.sort((a, b) =>
      (a.customAlias?.trim() || a.displayName).localeCompare(b.customAlias?.trim() || b.displayName),
    );
  } else if (sort === "rtt") {
    const rtt = (host: UnifiedHostCardDto) => (host.online ? host.rttMs ?? Infinity : Infinity);
    result.sort((a, b) => rtt(a) - rtt(b));
  } else if (sort === "recent" || filter === "recent") {
    result.sort((a, b) => (b.lastConnectedUnix ?? 0) - (a.lastConnectedUnix ?? 0));
  } else {
    // Preserve discovery order within each group.
    result.sort((a, b) => Number(Boolean(b.favorite)) - Number(Boolean(a.favorite)));
  }
  return result;
}
