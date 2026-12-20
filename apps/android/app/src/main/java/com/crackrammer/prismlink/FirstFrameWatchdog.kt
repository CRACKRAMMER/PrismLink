package com.crackrammer.prismlink

import com.crackrammer.prismlink.LowLatencyVideoDecoder.Output
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest

/** Observe every decoder restart, including resolution changes on the same surface. */
internal suspend fun monitorDecoderOutput(
    output: StateFlow<Output>,
    connected: () -> Boolean,
    requestIdr: (String) -> Unit,
    showNotice: (Output?) -> Unit,
    waitFor: suspend (Long) -> Unit = { delay(it) },
) {
    // A new state cancels the previous timer before displaying its own notice.
    output.collectLatest { state ->
        showNotice(null)
        if (state == Output.RENDERED || !connected()) return@collectLatest
        if (state == Output.UNAVAILABLE) {
            showNotice(state)
            waitFor(5_000)
            showNotice(null)
            return@collectLatest
        }

        // Stop requesting after three retries, but keep observing for late output or failure.
        waitFor(1_000)
        if (!connected()) return@collectLatest
        requestIdr("android-first-frame-retry")
        waitFor(3_000)
        if (!connected()) return@collectLatest
        requestIdr("android-first-frame-timeout")
        showNotice(state)
        waitFor(5_000)
        showNotice(null)
        waitFor(3_000)
        if (connected()) requestIdr("android-first-frame-retry")
    }
}
