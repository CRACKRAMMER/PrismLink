package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SavedHostStoreTest {
    @Test
    fun roundTripsJsonAndPreservesFavoritesAndRelayMetadata() {
        val initial = listOf(
            SavedHostItem(
                displayName = "Workstation",
                tcpAddr = "192.168.1.20:48989",
                udpPort = 48990,
                hostId = "pl-11223344",
                linkBadge = "LAN",
                candidateAddrs = listOf("192.168.1.20:48989", "100.64.0.2:48989"),
                wolMac = "AA:BB:CC:DD:EE:FF",
                relayServer = "relay.prismlink.local:48995",
                favorite = true,
            ),
        )
        val json = SavedHostStore.serializeToJson(initial)
        val parsed = SavedHostStore.parseFromJson(json)
        assertEquals(1, parsed.size)
        assertEquals("Workstation", parsed[0].displayName)
        assertEquals("AA:BB:CC:DD:EE:FF", parsed[0].wolMac)
        assertEquals("relay.prismlink.local:48995", parsed[0].relayServer)
        assertEquals(2, parsed[0].candidateAddrs.size)
        assertTrue(parsed[0].favorite)

        // Upserting the same hostId preserves favorite & wolMac while ordering favorites first
        val updated = SavedHostStore.upsertList(
            parsed,
            SavedHostItem(
                displayName = "Workstation-Renamed",
                tcpAddr = "100.64.0.2:48989",
                udpPort = 48990,
                hostId = "pl-11223344",
                linkBadge = "Tailscale P2P",
            ),
        )
        assertEquals(1, updated.size)
        assertTrue(updated[0].favorite)
        assertEquals("AA:BB:CC:DD:EE:FF", updated[0].wolMac)
        assertEquals("Workstation-Renamed", updated[0].displayName)
    }

    @Test
    fun relayOnlyHostsDoNotCollideAndPinnedHostIdIsNeverWiped() {
        val relayA = SavedHostItem(
            displayName = "Office-Linux",
            tcpAddr = "",
            udpPort = 48990,
            hostId = "pl-aaaa1111",
            linkBadge = "Relay",
            relayServer = "relay.example.com:48995",
        )
        val relayB = SavedHostItem(
            displayName = "Home-Windows",
            tcpAddr = "",
            udpPort = 48990,
            hostId = "pl-bbbb2222",
            linkBadge = "Relay",
            relayServer = "relay.example.com:48995",
        )
        var list = SavedHostStore.upsertList(emptyList(), relayA)
        list = SavedHostStore.upsertList(list, relayB)
        assertEquals("Relay-only hosts with empty tcpAddr must remain distinct", 2, list.size)

        // Manual reconnect by tcpAddr with null hostId MUST preserve previously pinned Ed25519 hostId (H-3)
        val lanPinned = SavedHostItem(
            displayName = "Studio-PC",
            tcpAddr = "192.168.1.50:48989",
            udpPort = 48990,
            hostId = "pl-cccc3333",
            linkBadge = "LAN",
        )
        var lanList = SavedHostStore.upsertList(emptyList(), lanPinned)
        lanList = SavedHostStore.upsertList(
            lanList,
            SavedHostItem(
                displayName = "Studio-PC",
                tcpAddr = "192.168.1.50:48989",
                udpPort = 48990,
                hostId = null,
                linkBadge = "LAN",
            ),
        )
        assertEquals(1, lanList.size)
        assertEquals("pl-cccc3333", lanList[0].hostId)
    }

    @Test
    fun perHostAutoUnlockAndOverridesRoundTripAndPersistAcrossReconnect() {
        val hostA = SavedHostItem(
            displayName = "Gaming-Rig",
            tcpAddr = "192.168.10.20:48989",
            udpPort = 48990,
            hostId = "pl-game-1",
            linkBadge = "LAN",
            autoUnlockOnConnect = true,
            overrideWidth = 2560,
            overrideHeight = 1440,
            overrideFps = 120,
            overrideCodec = "av1",
        )
        val hostB = SavedHostItem(
            displayName = "Office-PC",
            tcpAddr = "192.168.10.30:48989",
            udpPort = 48990,
            hostId = "pl-office-2",
            linkBadge = "LAN",
        )

        val json = SavedHostStore.serializeToJson(listOf(hostA, hostB))
        val parsed = SavedHostStore.parseFromJson(json)
        assertEquals(2, parsed.size)
        assertTrue(parsed[0].autoUnlockOnConnect)
        assertEquals(2560, parsed[0].overrideWidth)
        assertEquals(1440, parsed[0].overrideHeight)
        assertEquals(120, parsed[0].overrideFps)
        assertEquals("av1", parsed[0].overrideCodec)
        assertTrue(parsed[0].hasOverrides())
        assertFalse(parsed[1].autoUnlockOnConnect)
        assertFalse(parsed[1].hasOverrides())

        // Reconnect upsert preserves existing per-host autoUnlock & video overrides
        val afterReconnect = SavedHostStore.upsertList(
            parsed,
            SavedHostItem(
                displayName = "Gaming-Rig",
                tcpAddr = "192.168.10.20:48989",
                udpPort = 48990,
                hostId = "pl-game-1",
                linkBadge = "LAN",
            ),
        )
        val reconnectedA = afterReconnect.first { it.hostId == "pl-game-1" }
        assertTrue(reconnectedA.autoUnlockOnConnect)
        assertEquals(120, reconnectedA.overrideFps)
        assertEquals("av1", reconnectedA.overrideCodec)

        // Explicit updateList allows disabling autoUnlock and clearing video overrides
        val afterEdit = SavedHostStore.updateList(
            afterReconnect,
            reconnectedA.id,
            reconnectedA.copy(
                autoUnlockOnConnect = false,
                overrideWidth = null,
                overrideHeight = null,
                overrideFps = null,
                overrideCodec = null,
            ),
        )
        val editedA = afterEdit.first { it.hostId == "pl-game-1" }
        assertFalse(editedA.autoUnlockOnConnect)
        assertNull(editedA.overrideWidth)
        assertNull(editedA.overrideFps)
        assertFalse(editedA.hasOverrides())
    }
}
