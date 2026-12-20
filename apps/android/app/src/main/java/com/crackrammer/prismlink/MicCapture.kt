package com.crackrammer.prismlink

import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue

internal enum class MicResult { NONE, REQUEST_PERMISSION, RESTRICTED, DENIED, UNAVAILABLE }

// Main-thread controls and the audio worker share one boundary. After stop returns,
// even a buffer read just before mute can no longer be submitted to another session.
internal class MicCapture(
    private val setInput: (Boolean) -> Boolean,
    private val setVoiceTx: (Boolean) -> Unit,
) {
    var enabled by mutableStateOf(false)
        private set
    private var pending = false
    private var recovering = false

    @Synchronized
    fun toggle(allowed: Boolean, granted: Boolean): MicResult {
        if (enabled || pending) {
            stop()
            return MicResult.NONE
        }
        if (!allowed) return MicResult.RESTRICTED
        pending = true
        return if (granted) permissionResult(allowed, true) else MicResult.REQUEST_PERMISSION
    }

    @Synchronized
    fun permissionResult(allowed: Boolean, granted: Boolean): MicResult {
        if (!pending) return MicResult.NONE
        pending = false
        if (!allowed) return MicResult.RESTRICTED
        if (!granted) return MicResult.DENIED
        enabled = setInput(true)
        if (enabled) setVoiceTx(true)
        return if (enabled) MicResult.NONE else MicResult.UNAVAILABLE
    }

    @Synchronized
    fun stop() {
        pending = false
        recovering = false
        if (enabled) {
            enabled = false
            setVoiceTx(false)
            setInput(false)
        }
    }

    // A route change gets one attempt to recover until the first new samples arrive.
    @Synchronized
    fun pump(scratch: ByteArray, read: (ByteArray) -> Int, send: (ByteArray) -> Unit): MicResult {
        if (!enabled) return MicResult.NONE
        val size = read(scratch)
        if (size < 0) {
            setVoiceTx(false)
            if (recovering || !setInput(true)) {
                stop()
                return MicResult.UNAVAILABLE
            }
            setVoiceTx(true)
            recovering = true
        } else if (size >= 4) {
            recovering = false
            send(scratch.copyOf(size))
        }
        return MicResult.NONE
    }
}
