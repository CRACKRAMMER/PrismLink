package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Test

class GamepadSourceTest {
    @Test
    fun onlyAttachForAnActiveInputSource() {
        assertEquals(GamepadSource.NONE, gamepadSource(true, true, false, false))
        assertEquals(GamepadSource.TOUCH, gamepadSource(true, true, false, true))
        assertEquals(GamepadSource.HARDWARE, gamepadSource(true, true, true, true))
        assertEquals(GamepadSource.HARDWARE, gamepadSource(true, true, true, false))
    }

    @Test
    fun observersAndRevokedSessionsDoNotOwnSlots() {
        assertEquals(GamepadSource.NONE, gamepadSource(false, true, true, true))
        assertEquals(GamepadSource.NONE, gamepadSource(true, false, true, true))
    }
}
