package com.crackrammer.prismlink

import com.crackrammer.prismlink.LowLatencyVideoDecoder.Output
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class FirstFrameWatchdogTest {
    private class Session {
        val state = MutableStateFlow(Output.WAITING)
        val events = Channel<String>(Channel.UNLIMITED)
        val tick = Channel<Unit>()
        var connected = true

        suspend fun watch() = monitorDecoderOutput(
            output = state,
            connected = { connected },
            requestIdr = { events.trySend("request") },
            showNotice = { events.trySend(it?.name ?: "clear") },
            waitFor = { ms ->
                events.send("wait ${ms}")
                tick.receive()
            },
        )

        suspend fun expect(vararg values: String) {
            for (value in values) assertEquals(value, events.receive())
        }

        suspend fun advance(vararg values: String) {
            tick.send(Unit)
            expect(*values)
        }

        suspend fun reachWarning() {
            expect("clear", "wait 1000")
            advance("request", "wait 3000")
            advance("request", "WAITING", "wait 5000")
        }
    }

    private fun verify(check: suspend Session.() -> Unit) = runBlocking {
        withTimeout(5000) {
            val session = Session()
            val monitor = launch { session.watch() }
            try {
                session.check()
            } finally {
                monitor.cancelAndJoin()
            }
            assertTrue(session.events.tryReceive().isFailure)
        }
    }

    @Test
    fun retriesAreBoundedButLateFailureIsReported() = verify {
        reachWarning()
        advance("clear", "wait 3000")
        advance("request")
        state.value = Output.UNAVAILABLE
        expect("clear", "UNAVAILABLE", "wait 5000")
        advance("clear")
    }

    @Test
    fun resolutionChangeFailureAfterRenderingIsReported() = verify {
        expect("clear", "wait 1000")
        state.value = Output.RENDERED
        expect("clear")
        state.value = Output.WAITING
        expect("clear", "wait 1000")
        state.value = Output.UNAVAILABLE
        expect("clear", "UNAVAILABLE", "wait 5000")
    }

    @Test
    fun newFailureReplacesPendingNoticeAndGetsItsOwnTimer() = verify {
        reachWarning()
        state.value = Output.UNAVAILABLE
        expect("clear", "UNAVAILABLE", "wait 5000")
        advance("clear")
    }

    @Test
    fun lateOutputClearsWarningAndCancelsRetries() = verify {
        reachWarning()
        state.value = Output.RENDERED
        expect("clear")
    }

    @Test
    fun singleFrameStopsRetriesUntilDecoderRestarts() = verify {
        expect("clear", "wait 1000")
        state.value = Output.RENDERED
        expect("clear")
        state.value = Output.WAITING
        reachWarning()
    }

    @Test
    fun disconnectedClientDoesNotRequestFrames() = verify {
        expect("clear", "wait 1000")
        advance("request", "wait 3000")
        connected = false
        advance()
        state.value = Output.UNAVAILABLE
        expect("clear")
    }

    @Test
    fun codecStartupFailureIsImmediate() = verify {
        state.value = Output.UNAVAILABLE
        expect("clear", "UNAVAILABLE", "wait 5000")
        advance("clear")
    }
}
