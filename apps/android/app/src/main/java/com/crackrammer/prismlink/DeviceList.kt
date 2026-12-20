package com.crackrammer.prismlink

import uniffi.prismlink_client_ffi.AndroidDiscoveredHost

internal enum class DeviceFilter { All, Favorites, Lan, Remote }

internal data class DeviceList(
    val saved: List<SavedHostItem>,
    val discovered: List<AndroidDiscoveredHost>,
    val total: Int,
    val showSearch: Boolean,
    val hasCriteria: Boolean,
) {
    val noMatches: Boolean get() = hasCriteria && saved.isEmpty() && discovered.isEmpty()
}

internal fun deviceList(
    saved: List<SavedHostItem>,
    discovered: List<AndroidDiscoveredHost>,
    filter: DeviceFilter,
    query: String,
): DeviceList {
    // Deduplicate before filtering so hidden saved hosts never reappear as new LAN devices.
    val savedIds = saved.mapNotNull { it.hostId }.toSet()
    val savedAddrs = saved.map { it.tcpAddr }.toSet()
    val newLanHosts = discovered
        .filter { it.hostId !in savedIds && it.primaryTcpAddr !in savedAddrs }
        .distinctBy { it.hostId to it.primaryTcpAddr }
    val total = saved.size + newLanHosts.size
    val term = query.trim()
    fun matches(name: String, addr: String, id: String?) =
        term.isEmpty() || name.contains(term, ignoreCase = true) ||
            addr.contains(term, ignoreCase = true) || id?.contains(term, ignoreCase = true) == true

    return DeviceList(
        saved = saved.filter { host ->
            val included = when (filter) {
                DeviceFilter.All -> true
                DeviceFilter.Favorites -> host.favorite
                DeviceFilter.Lan -> host.linkBadge.contains("LAN", ignoreCase = true)
                DeviceFilter.Remote -> host.linkBadge.contains("Relay", ignoreCase = true) ||
                    host.linkBadge.contains("Tailscale", ignoreCase = true)
            }
            included && matches(host.displayName, host.tcpAddr, host.hostId)
        },
        discovered = if (filter == DeviceFilter.All || filter == DeviceFilter.Lan) {
            newLanHosts.filter { matches(it.displayName, it.primaryTcpAddr, it.hostId) }
        } else {
            emptyList()
        },
        total = total,
        // Keep the field available if the user removes a device or the next scan finds fewer.
        showSearch = total >= 4 || query.isNotEmpty(),
        hasCriteria = filter != DeviceFilter.All || query.isNotEmpty(),
    )
}
