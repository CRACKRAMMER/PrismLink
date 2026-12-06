package com.crackrammer.prismlink

import android.view.KeyEvent
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class AndroidHidMapperTest {
    @Test
    fun mapsAlphanumericModifiersAndFunctionKeysToUsbHid() {
        assertEquals(0x04.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_A))
        assertEquals(0x1D.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_Z))
        assertEquals(0x1E.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_1))
        assertEquals(0x27.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_0))
        assertEquals(0x29.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_ESCAPE))
        assertEquals(0x3A.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_F1))
        assertEquals(0x45.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_F12))
        assertEquals(0xE0.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_CTRL_LEFT))
        assertEquals(0xE7.toUShort(), AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_META_RIGHT))
        assertNull(AndroidHidMapper.keyCodeToHidUsage(KeyEvent.KEYCODE_UNKNOWN))
    }

    @Test
    fun mapsGamepadButtonsAndDeadzoneAxes() {
        assertEquals(1 shl 0, AndroidHidMapper.gamepadButtonBit(KeyEvent.KEYCODE_BUTTON_A))
        assertEquals(1 shl 6, AndroidHidMapper.gamepadButtonBit(KeyEvent.KEYCODE_BUTTON_START))
        assertEquals(1 shl 11, AndroidHidMapper.gamepadButtonBit(KeyEvent.KEYCODE_DPAD_UP))
        assertEquals(0.toShort(), AndroidHidMapper.axisToShort(0.05f))
        assertEquals(32767.toShort(), AndroidHidMapper.axisToShort(1.5f))
        assertEquals((-32767).toShort(), AndroidHidMapper.axisToShort(-1.5f))
    }

    @Test
    fun mapsAsciiCharactersToHidUsageAndShiftState() {
        assertEquals(0x04.toUShort() to false, AndroidHidMapper.asciiCharToHidKey('a'))
        assertEquals(0x04.toUShort() to true, AndroidHidMapper.asciiCharToHidKey('A'))
        assertEquals(0x1D.toUShort() to false, AndroidHidMapper.asciiCharToHidKey('z'))
        assertEquals(0x1E.toUShort() to false, AndroidHidMapper.asciiCharToHidKey('1'))
        assertEquals(0x1E.toUShort() to true, AndroidHidMapper.asciiCharToHidKey('!'))
        assertEquals(0x27.toUShort() to false, AndroidHidMapper.asciiCharToHidKey('0'))
        assertEquals(0x27.toUShort() to true, AndroidHidMapper.asciiCharToHidKey(')'))
        assertEquals(0x2Cu.toUShort() to false, AndroidHidMapper.asciiCharToHidKey(' '))
        assertEquals(0x28u.toUShort() to false, AndroidHidMapper.asciiCharToHidKey('\n'))
        assertEquals(0x38u.toUShort() to true, AndroidHidMapper.asciiCharToHidKey('?'))
        assertNull(AndroidHidMapper.asciiCharToHidKey('中'))
    }
}
