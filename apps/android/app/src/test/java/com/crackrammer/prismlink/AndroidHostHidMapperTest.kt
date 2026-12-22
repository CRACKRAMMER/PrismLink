package com.crackrammer.prismlink

import android.view.KeyEvent
import com.crackrammer.prismlink.host.AndroidHidToKeycode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Test

class AndroidHostHidMapperTest {
    @Test
    fun mapsCommonHidUsagesToAndroidKeyCodes() {
        assertEquals(KeyEvent.KEYCODE_A, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x04))
        assertEquals(KeyEvent.KEYCODE_Z, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x1D))
        assertEquals(KeyEvent.KEYCODE_1, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x1E))
        assertEquals(KeyEvent.KEYCODE_0, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x27))
        assertEquals(KeyEvent.KEYCODE_ENTER, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x28))
        assertEquals(KeyEvent.KEYCODE_ESCAPE, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x29))
        assertEquals(KeyEvent.KEYCODE_DEL, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x2A))
        assertEquals(KeyEvent.KEYCODE_SPACE, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0x2C))
        assertEquals(KeyEvent.KEYCODE_CTRL_LEFT, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0xE0))
        assertEquals(KeyEvent.KEYCODE_UNKNOWN, AndroidHidToKeycode.hidUsageToAndroidKeyCode(0xFFFF))
    }

    @Test
    fun mapsModifierMasksCorrectly() {
        assertNotEquals(0, AndroidHidToKeycode.modifierMaskForHid(0xE0) and KeyEvent.META_CTRL_ON)
        assertNotEquals(0, AndroidHidToKeycode.modifierMaskForHid(0xE1) and KeyEvent.META_SHIFT_ON)
        assertNotEquals(0, AndroidHidToKeycode.modifierMaskForHid(0xE2) and KeyEvent.META_ALT_ON)
        assertNotEquals(0, AndroidHidToKeycode.modifierMaskForHid(0xE3) and KeyEvent.META_META_ON)
        assertEquals(0, AndroidHidToKeycode.modifierMaskForHid(0x04))
    }
}
