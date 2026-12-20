package com.crackrammer.prismlink

internal enum class GamepadSource { NONE, HARDWARE, TOUCH }

internal fun gamepadSource(
    controller: Boolean,
    allowed: Boolean,
    hardware: Boolean,
    touch: Boolean,
): GamepadSource = when {
    !controller || !allowed -> GamepadSource.NONE
    hardware -> GamepadSource.HARDWARE
    touch -> GamepadSource.TOUCH
    else -> GamepadSource.NONE
}
