package com.crackrammer.prismlink

import org.junit.Assert.*
import org.junit.Test

class MicCaptureTest {
    private val calls = mutableListOf<Boolean>()
    private var working = true
    private val voice = mutableListOf<Boolean>()
    private val mic = MicCapture({ calls.add(it); it && working }, { voice.add(it) })

    @Test fun permissionAloneNeverStartsCapture() {
        assertFalse(mic.enabled)
        assertEquals(MicResult.NONE, mic.permissionResult(true, true))
        assertEquals(MicResult.RESTRICTED, mic.toggle(false, true))
        assertEquals(MicResult.REQUEST_PERMISSION, mic.toggle(true, false))
        assertEquals(MicResult.DENIED, mic.permissionResult(true, false))
        assertTrue(calls.isEmpty())
    }

    @Test fun latePermissionAfterStopOrLossOfControlIsIgnored() {
        mic.toggle(true, false)
        mic.stop()
        mic.permissionResult(true, true)
        mic.toggle(true, false)
        assertEquals(MicResult.RESTRICTED, mic.permissionResult(false, true))
        assertTrue(calls.isEmpty())
    }

    @Test fun failedOpenStaysMutedAndCanRetry() {
        working = false
        assertEquals(MicResult.UNAVAILABLE, mic.toggle(true, true))
        assertFalse(mic.enabled)
        working = true
        mic.toggle(true, true)
        assertTrue(mic.enabled)
        mic.stop()
        mic.stop()
        assertEquals(listOf(true, true, false), calls)
    }

    @Test fun muteStopsInputAndSuppressesReadsUntilExplicitRestart() {
        mic.toggle(true, false)
        mic.permissionResult(true, true)
        val bytes = byteArrayOf(1, 2, 3, 4, 5)
        mic.pump(bytes, { 4 }) { assertArrayEquals(bytes.copyOf(4), it) }
        mic.toggle(true, true)
        mic.pump(bytes, { error("read after mute") }) { error("sent after mute") }
        mic.toggle(true, true)
        assertEquals(listOf(true, false, true), calls)
        assertEquals(calls, voice)
    }

    @Test fun routeRecoveryDoesNotLoopOrResumeAfterStop() {
        mic.toggle(true, true)
        fun disconnect() = mic.pump(ByteArray(4), { -1 }) { error("sent stale input") }
        assertEquals(MicResult.NONE, disconnect())
        mic.pump(ByteArray(4), { 4 }) {}
        assertEquals(MicResult.NONE, disconnect())
        assertEquals(MicResult.UNAVAILABLE, disconnect())
        assertFalse(mic.enabled)
        disconnect()
        assertEquals(listOf(true, true, true, false), calls)
        assertEquals(listOf(true, false, true, false, true, false), voice.filterIndexed { i, value -> i == 0 || value != voice[i - 1] })
    }
}
