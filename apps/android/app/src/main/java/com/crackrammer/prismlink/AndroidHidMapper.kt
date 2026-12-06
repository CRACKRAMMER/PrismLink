package com.crackrammer.prismlink

import android.view.KeyEvent
import android.view.MotionEvent
import kotlin.math.abs
import kotlin.math.roundToInt

/**
 * Pure-Kotlin USB HID Usage Page 0x07 keyboard mapper and hardware gamepad state translator
 * for physical USB/Bluetooth keyboards and controllers attached to Android devices.
 */
object AndroidHidMapper {
    fun keyCodeToHidUsage(keyCode: Int): UShort? = when (keyCode) {
        in KeyEvent.KEYCODE_A..KeyEvent.KEYCODE_Z -> (0x04 + (keyCode - KeyEvent.KEYCODE_A)).toUShort()
        in KeyEvent.KEYCODE_1..KeyEvent.KEYCODE_9 -> (0x1E + (keyCode - KeyEvent.KEYCODE_1)).toUShort()
        KeyEvent.KEYCODE_0 -> 0x27u
        KeyEvent.KEYCODE_ENTER, KeyEvent.KEYCODE_NUMPAD_ENTER -> 0x28u
        KeyEvent.KEYCODE_ESCAPE -> 0x29u
        KeyEvent.KEYCODE_DEL -> 0x2Au
        KeyEvent.KEYCODE_TAB -> 0x2Bu
        KeyEvent.KEYCODE_SPACE -> 0x2Cu
        KeyEvent.KEYCODE_MINUS -> 0x2Du
        KeyEvent.KEYCODE_EQUALS -> 0x2Eu
        KeyEvent.KEYCODE_LEFT_BRACKET -> 0x2Fu
        KeyEvent.KEYCODE_RIGHT_BRACKET -> 0x30u
        KeyEvent.KEYCODE_BACKSLASH -> 0x31u
        KeyEvent.KEYCODE_SEMICOLON -> 0x33u
        KeyEvent.KEYCODE_APOSTROPHE -> 0x34u
        KeyEvent.KEYCODE_GRAVE -> 0x35u
        KeyEvent.KEYCODE_COMMA -> 0x36u
        KeyEvent.KEYCODE_PERIOD -> 0x37u
        KeyEvent.KEYCODE_SLASH -> 0x38u
        KeyEvent.KEYCODE_CAPS_LOCK -> 0x39u
        in KeyEvent.KEYCODE_F1..KeyEvent.KEYCODE_F12 -> (0x3A + (keyCode - KeyEvent.KEYCODE_F1)).toUShort()
        KeyEvent.KEYCODE_SYSRQ -> 0x46u
        KeyEvent.KEYCODE_INSERT -> 0x49u
        KeyEvent.KEYCODE_MOVE_HOME -> 0x4Au
        KeyEvent.KEYCODE_PAGE_UP -> 0x4Bu
        KeyEvent.KEYCODE_FORWARD_DEL -> 0x4Cu
        KeyEvent.KEYCODE_MOVE_END -> 0x4Du
        KeyEvent.KEYCODE_PAGE_DOWN -> 0x4Eu
        KeyEvent.KEYCODE_DPAD_RIGHT -> 0x4Fu
        KeyEvent.KEYCODE_DPAD_LEFT -> 0x50u
        KeyEvent.KEYCODE_DPAD_DOWN -> 0x51u
        KeyEvent.KEYCODE_DPAD_UP -> 0x52u
        KeyEvent.KEYCODE_CTRL_LEFT -> 0xE0u
        KeyEvent.KEYCODE_SHIFT_LEFT -> 0xE1u
        KeyEvent.KEYCODE_ALT_LEFT -> 0xE2u
        KeyEvent.KEYCODE_META_LEFT -> 0xE3u
        KeyEvent.KEYCODE_CTRL_RIGHT -> 0xE4u
        KeyEvent.KEYCODE_SHIFT_RIGHT -> 0xE5u
        KeyEvent.KEYCODE_ALT_RIGHT -> 0xE6u
        KeyEvent.KEYCODE_META_RIGHT -> 0xE7u
        else -> null
    }

    /**
     * Map a printable US-ANSI ASCII character (plus newline/tab/space) to `(usbHidUsage, needsShift)`.
     * Returns `null` for non-ASCII / CJK / emoji characters so callers route them via UTF-8 text injection.
     */
    fun asciiCharToHidKey(ch: Char): Pair<UShort, Boolean>? = when (ch) {
        in 'a'..'z' -> (0x04 + (ch - 'a')).toUShort() to false
        in 'A'..'Z' -> (0x04 + (ch - 'A')).toUShort() to true
        in '1'..'9' -> (0x1E + (ch - '1')).toUShort() to false
        '0' -> 0x27u.toUShort() to false
        '\n', '\r' -> 0x28u.toUShort() to false
        '\t' -> 0x2Bu.toUShort() to false
        ' ' -> 0x2Cu.toUShort() to false
        '!' -> 0x1Eu.toUShort() to true
        '@' -> 0x1Fu.toUShort() to true
        '#' -> 0x20u.toUShort() to true
        '$' -> 0x21u.toUShort() to true
        '%' -> 0x22u.toUShort() to true
        '^' -> 0x23u.toUShort() to true
        '&' -> 0x24u.toUShort() to true
        '*' -> 0x25u.toUShort() to true
        '(' -> 0x26u.toUShort() to true
        ')' -> 0x27u.toUShort() to true
        '-' -> 0x2Du.toUShort() to false
        '_' -> 0x2Du.toUShort() to true
        '=' -> 0x2Eu.toUShort() to false
        '+' -> 0x2Eu.toUShort() to true
        '[' -> 0x2Fu.toUShort() to false
        '{' -> 0x2Fu.toUShort() to true
        ']' -> 0x30u.toUShort() to false
        '}' -> 0x30u.toUShort() to true
        '\\' -> 0x31u.toUShort() to false
        '|' -> 0x31u.toUShort() to true
        ';' -> 0x33u.toUShort() to false
        ':' -> 0x33u.toUShort() to true
        '\'' -> 0x34u.toUShort() to false
        '"' -> 0x34u.toUShort() to true
        '`' -> 0x35u.toUShort() to false
        '~' -> 0x35u.toUShort() to true
        ',' -> 0x36u.toUShort() to false
        '<' -> 0x36u.toUShort() to true
        '.' -> 0x37u.toUShort() to false
        '>' -> 0x37u.toUShort() to true
        '/' -> 0x38u.toUShort() to false
        '?' -> 0x38u.toUShort() to true
        else -> null
    }

    fun gamepadButtonBit(keyCode: Int): Int? = when (keyCode) {
        KeyEvent.KEYCODE_BUTTON_A -> 1 shl 0
        KeyEvent.KEYCODE_BUTTON_B -> 1 shl 1
        KeyEvent.KEYCODE_BUTTON_X -> 1 shl 2
        KeyEvent.KEYCODE_BUTTON_Y -> 1 shl 3
        KeyEvent.KEYCODE_BUTTON_SELECT -> 1 shl 4
        KeyEvent.KEYCODE_BUTTON_MODE -> 1 shl 5
        KeyEvent.KEYCODE_BUTTON_START -> 1 shl 6
        KeyEvent.KEYCODE_BUTTON_THUMBL -> 1 shl 7
        KeyEvent.KEYCODE_BUTTON_THUMBR -> 1 shl 8
        KeyEvent.KEYCODE_BUTTON_L1 -> 1 shl 9
        KeyEvent.KEYCODE_BUTTON_R1 -> 1 shl 10
        KeyEvent.KEYCODE_DPAD_UP -> 1 shl 11
        KeyEvent.KEYCODE_DPAD_DOWN -> 1 shl 12
        KeyEvent.KEYCODE_DPAD_LEFT -> 1 shl 13
        KeyEvent.KEYCODE_DPAD_RIGHT -> 1 shl 14
        else -> null
    }

    fun axisToShort(raw: Float, deadzone: Float = 0.08f): Short {
        val v = if (abs(raw) < deadzone) 0f else raw.coerceIn(-1f, 1f)
        return (v * 32767f).roundToInt().coerceIn(-32767, 32767).toShort()
    }

    fun triggerToUShort(ev: MotionEvent, primaryAxis: Int, fallbackAxis: Int): UShort {
        val v = maxOf(ev.getAxisValue(primaryAxis), ev.getAxisValue(fallbackAxis)).coerceIn(0f, 1f)
        return (v * 65535f).roundToInt().coerceIn(0, 65535).toUShort()
    }
}
