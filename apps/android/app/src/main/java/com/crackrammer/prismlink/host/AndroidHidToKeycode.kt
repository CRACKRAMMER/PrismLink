package com.crackrammer.prismlink.host

import android.view.KeyEvent

/**
 * Maps standard USB HID Keyboard/Keypad Page (0x07) usage IDs received over PrismLink's
 * discrete input channel to Android `KeyEvent.KEYCODE_*` values and modifier meta-state bits.
 */
object AndroidHidToKeycode {
    fun hidUsageToAndroidKeyCode(hidUsage: Int): Int = when (hidUsage) {
        // Letters A..Z (0x04..0x1D)
        in 0x04..0x1D -> KeyEvent.KEYCODE_A + (hidUsage - 0x04)
        // Digits 1..9 (0x1E..0x26), 0 (0x27)
        in 0x1E..0x26 -> KeyEvent.KEYCODE_1 + (hidUsage - 0x1E)
        0x27 -> KeyEvent.KEYCODE_0
        // Control keys
        0x28 -> KeyEvent.KEYCODE_ENTER
        0x29 -> KeyEvent.KEYCODE_ESCAPE
        0x2A -> KeyEvent.KEYCODE_DEL
        0x2B -> KeyEvent.KEYCODE_TAB
        0x2C -> KeyEvent.KEYCODE_SPACE
        0x2D -> KeyEvent.KEYCODE_MINUS
        0x2E -> KeyEvent.KEYCODE_EQUALS
        0x2F -> KeyEvent.KEYCODE_LEFT_BRACKET
        0x30 -> KeyEvent.KEYCODE_RIGHT_BRACKET
        0x31, 0x32 -> KeyEvent.KEYCODE_BACKSLASH
        0x33 -> KeyEvent.KEYCODE_SEMICOLON
        0x34 -> KeyEvent.KEYCODE_APOSTROPHE
        0x35 -> KeyEvent.KEYCODE_GRAVE
        0x36 -> KeyEvent.KEYCODE_COMMA
        0x37 -> KeyEvent.KEYCODE_PERIOD
        0x38 -> KeyEvent.KEYCODE_SLASH
        0x39 -> KeyEvent.KEYCODE_CAPS_LOCK
        // Function keys F1..F12 (0x3A..0x45)
        in 0x3A..0x45 -> KeyEvent.KEYCODE_F1 + (hidUsage - 0x3A)
        // Navigation
        0x46 -> KeyEvent.KEYCODE_SYSRQ
        0x47 -> KeyEvent.KEYCODE_SCROLL_LOCK
        0x48 -> KeyEvent.KEYCODE_BREAK
        0x49 -> KeyEvent.KEYCODE_INSERT
        0x4A -> KeyEvent.KEYCODE_MOVE_HOME
        0x4B -> KeyEvent.KEYCODE_PAGE_UP
        0x4C -> KeyEvent.KEYCODE_FORWARD_DEL
        0x4D -> KeyEvent.KEYCODE_MOVE_END
        0x4E -> KeyEvent.KEYCODE_PAGE_DOWN
        0x4F -> KeyEvent.KEYCODE_DPAD_RIGHT
        0x50 -> KeyEvent.KEYCODE_DPAD_LEFT
        0x51 -> KeyEvent.KEYCODE_DPAD_DOWN
        0x52 -> KeyEvent.KEYCODE_DPAD_UP
        // Numpad
        0x53 -> KeyEvent.KEYCODE_NUM_LOCK
        0x54 -> KeyEvent.KEYCODE_NUMPAD_DIVIDE
        0x55 -> KeyEvent.KEYCODE_NUMPAD_MULTIPLY
        0x56 -> KeyEvent.KEYCODE_NUMPAD_SUBTRACT
        0x57 -> KeyEvent.KEYCODE_NUMPAD_ADD
        0x58 -> KeyEvent.KEYCODE_NUMPAD_ENTER
        in 0x59..0x61 -> KeyEvent.KEYCODE_NUMPAD_1 + (hidUsage - 0x59)
        0x62 -> KeyEvent.KEYCODE_NUMPAD_0
        0x63 -> KeyEvent.KEYCODE_NUMPAD_DOT
        0x65 -> KeyEvent.KEYCODE_MENU
        // Media / volume
        0x7F -> KeyEvent.KEYCODE_VOLUME_MUTE
        0x80 -> KeyEvent.KEYCODE_VOLUME_UP
        0x81 -> KeyEvent.KEYCODE_VOLUME_DOWN
        // Modifiers
        0xE0 -> KeyEvent.KEYCODE_CTRL_LEFT
        0xE1 -> KeyEvent.KEYCODE_SHIFT_LEFT
        0xE2 -> KeyEvent.KEYCODE_ALT_LEFT
        0xE3 -> KeyEvent.KEYCODE_META_LEFT
        0xE4 -> KeyEvent.KEYCODE_CTRL_RIGHT
        0xE5 -> KeyEvent.KEYCODE_SHIFT_RIGHT
        0xE6 -> KeyEvent.KEYCODE_ALT_RIGHT
        0xE7 -> KeyEvent.KEYCODE_META_RIGHT
        else -> KeyEvent.KEYCODE_UNKNOWN
    }

    fun modifierMaskForHid(hidUsage: Int): Int = when (hidUsage) {
        0xE0 -> KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_LEFT_ON
        0xE4 -> KeyEvent.META_CTRL_ON or KeyEvent.META_CTRL_RIGHT_ON
        0xE1 -> KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_LEFT_ON
        0xE5 -> KeyEvent.META_SHIFT_ON or KeyEvent.META_SHIFT_RIGHT_ON
        0xE2 -> KeyEvent.META_ALT_ON or KeyEvent.META_ALT_LEFT_ON
        0xE6 -> KeyEvent.META_ALT_ON or KeyEvent.META_ALT_RIGHT_ON
        0xE3 -> KeyEvent.META_META_ON or KeyEvent.META_META_LEFT_ON
        0xE7 -> KeyEvent.META_META_ON or KeyEvent.META_META_RIGHT_ON
        else -> 0
    }
}
