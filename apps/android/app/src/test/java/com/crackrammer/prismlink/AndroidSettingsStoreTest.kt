package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidSettingsStoreTest {
    @Test
    fun serializesAndClampsSettingsSafely() {
        val custom = AndroidClientSettings(
            codec = "av1",
            width = 2560,
            height = 1440,
            fps = 120,
            bitrateMbps = 65,
            chroma444 = true,
            hdr10 = true,
            audioLayout = "5.1",
            muteHostSpeakers = true,
            aec3Enabled = false,
            defaultTouchMode = TouchControlMode.DirectTouch,
            trackpadSensitivity = 2.15f,
            defaultRelayServer = "relay.prismlink.dev:48995",
            defaultRelayKey = "secret-hmac",
            keepScreenOn = false,
            autoUnlockOnConnect = true,
            notificationsEnabled = true,
            notifyOnChat = true,
            notifyOnFileTransfer = false,
            notifyOnDisconnect = false,
        )
        val raw = AndroidSettingsStore.serializeToJson(custom)
        val parsed = AndroidSettingsStore.parseFromJson(raw)
        assertEquals("av1", parsed.codec)
        assertEquals(2560, parsed.width)
        assertEquals(1440, parsed.height)
        assertEquals(120, parsed.fps)
        assertEquals(65, parsed.bitrateMbps)
        assertTrue(parsed.chroma444)
        assertTrue(parsed.hdr10)
        assertEquals("5.1", parsed.audioLayout)
        assertTrue(parsed.muteHostSpeakers)
        assertFalse(parsed.aec3Enabled)
        assertEquals(TouchControlMode.DirectTouch, parsed.defaultTouchMode)
        assertEquals(2.15f, parsed.trackpadSensitivity, 0.01f)
        assertEquals("relay.prismlink.dev:48995", parsed.defaultRelayServer)
        assertEquals("secret-hmac", parsed.defaultRelayKey)
        assertFalse(parsed.keepScreenOn)
        assertTrue(parsed.autoUnlockOnConnect)
        assertTrue(parsed.notificationsEnabled)
        assertTrue(parsed.notifyOnChat)
        assertFalse(parsed.notifyOnFileTransfer)
        assertFalse(parsed.notifyOnDisconnect)
        assertEquals("1440p 120fps · 4:4:4/HDR", parsed.shortSpecBadge())

        // Out-of-range / invalid values are safely clamped on parse
        val clamped = AndroidSettingsStore.parseFromJson(
            """{"codec":"vp9","width":100,"height":99999,"fps":500,"bitrateMbps":999,"audioLayout":"9.9","trackpadSensitivity":9.0}""",
        )
        assertEquals("auto", clamped.codec)
        assertEquals(360, clamped.width)
        assertEquals(3840, clamped.height)
        assertEquals(144, clamped.fps)
        assertEquals(150, clamped.bitrateMbps)
        assertEquals("2.0", clamped.audioLayout)
        assertEquals(3.0f, clamped.trackpadSensitivity, 0.001f)

        // Portrait casting resolution survives serialization round-trip
        val portrait = AndroidSettingsStore.parseFromJson("""{"width":1080,"height":2400,"streamOrientation":"Auto"}""")
        assertEquals(1080, portrait.width)
        assertEquals(2400, portrait.height)
        assertEquals(StreamOrientation.Auto, portrait.streamOrientation)
    }
}
