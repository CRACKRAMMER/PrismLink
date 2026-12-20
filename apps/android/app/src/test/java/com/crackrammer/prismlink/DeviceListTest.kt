package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost

class DeviceListTest {
    private val lan = SavedHostItem("Home PC", "192.168.0.1:48989", 48990, "host-1", "LAN", favorite = true)
    private val remote = SavedHostItem("Office", "", 48990, "host-2", "Relay")
    private val peer = SavedHostItem("Work PC", "100.64.0.1:48989", 48990, "host-3", "Tailscale P2P")
    private val saved = listOf(lan, remote, peer)
    private val found = AndroidDiscoveredHost("host-4", "Media PC", "192.168.0.4:48989", 48990u, null, "LAN")

    @Test
    fun searchByNameAddressAndIdAppliesToBothLists() {
        val pc = deviceList(saved, listOf(found), DeviceFilter.All, " pc ")
        assertEquals(listOf(lan, peer), pc.saved)
        assertEquals(listOf(found), pc.discovered)
        for (query in listOf("mEdia", "0.4", "HOST-4")) {
            val result = deviceList(saved, listOf(found), DeviceFilter.All, query)
            assertTrue(result.saved.isEmpty())
            assertEquals(listOf(found), result.discovered)
        }
        val home = deviceList(saved, listOf(found), DeviceFilter.All, "host-1")
        assertEquals(listOf(lan), home.saved)
        assertTrue(home.discovered.isEmpty())
    }

    @Test
    fun filtersExcludeUnrelatedDiscoveredHosts() {
        val favorites = deviceList(saved, listOf(found), DeviceFilter.Favorites, "")
        assertEquals(listOf(lan), favorites.saved)
        assertTrue(favorites.discovered.isEmpty())
        val away = deviceList(saved, listOf(found), DeviceFilter.Remote, "")
        assertEquals(listOf(remote, peer), away.saved)
        assertTrue(away.discovered.isEmpty())
        val local = deviceList(saved, listOf(found), DeviceFilter.Lan, "")
        assertEquals(listOf(lan), local.saved)
        assertEquals(listOf(found), local.discovered)
    }

    @Test
    fun deduplicatesBeforeCountingAndSearching() {
        val discovered = listOf(found, found, found.copy(hostId = "host-1"), found.copy(primaryTcpAddr = lan.tcpAddr))
        val result = deviceList(saved, discovered, DeviceFilter.All, "media")
        assertEquals(4, result.total)
        assertEquals(listOf(found), result.discovered)
    }

    @Test
    fun searchRemainsClearableWhenDeviceCountFallsBelowThreshold() {
        assertTrue(deviceList(saved, listOf(found), DeviceFilter.All, "").showSearch)
        val after = deviceList(saved, emptyList(), DeviceFilter.All, "media")
        assertTrue(after.showSearch)
        assertTrue(after.noMatches)
        val reset = deviceList(saved, emptyList(), DeviceFilter.All, "")
        assertFalse(reset.showSearch)
        assertFalse(reset.noMatches)
        assertEquals(saved, reset.saved)
    }

    @Test
    fun distinguishesFirstLaunchFromEmptyFilterResults() {
        assertFalse(deviceList(emptyList(), emptyList(), DeviceFilter.All, "").noMatches)
        assertTrue(deviceList(emptyList(), emptyList(), DeviceFilter.Remote, "").noMatches)
        assertTrue(deviceList(listOf(remote), listOf(found), DeviceFilter.Favorites, "").noMatches)
    }
}
