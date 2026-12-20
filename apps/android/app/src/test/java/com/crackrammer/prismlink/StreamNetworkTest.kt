package com.crackrammer.prismlink

import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class StreamNetworkTest {
    private val network = StreamNetwork()

    @Test
    fun initialAndDuplicateRoutesDoNotProbeAndLateLossDoesNotReplaceNewNetwork() = runBlocking {
        assertFalse(network.available(10))
        assertFalse(network.available(10))
        assertTrue(network.available(11))
        network.lost(10)
        network.awaitRetry(2, 1) { error("a late loss hid a usable network") }
        assertFalse(network.available(11))
    }

    @Test
    fun sameNetworkReturningWakesRetryImmediately() = runBlocking {
        network.available(10)
        network.lost(10)
        val stages = mutableListOf<Boolean>()
        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            network.awaitRetry(3, 5000) { stages.add(it) }
        }
        assertEquals(listOf(true), stages)
        assertTrue(network.available(10))
        withTimeout(1000) { job.join() }
        assertEquals(listOf(true, false), stages)
    }

    @Test
    fun routeReplacementInterruptsNormalBackoff() = runBlocking {
        network.available(10)
        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            network.awaitRetry(3, 5000) { error("unexpected offline wait") }
        }
        assertFalse(network.available(10))
        assertFalse(job.isCompleted)
        assertTrue(network.available(11))
        withTimeout(1000) { job.join() }
    }

    @Test
    fun lossDuringBackoffWaitsForAReplacement() = runBlocking {
        network.available(10)
        val stages = mutableListOf<Boolean>()
        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            network.awaitRetry(2, 5000) { stages.add(it) }
        }
        network.lost(10)
        withTimeout(1000) {
            while (stages.isEmpty()) kotlinx.coroutines.yield()
        }
        assertEquals(listOf(true), stages)
        network.available(11)
        withTimeout(1000) { job.join() }
        assertEquals(listOf(true, false), stages)
    }

    @Test
    fun cancellationWhileOfflineStopsThePendingDial() = runBlocking {
        network.available(10)
        network.lost(10)
        val stages = mutableListOf<Boolean>()
        val job = launch(start = CoroutineStart.UNDISPATCHED) {
            network.awaitRetry(3, 5000) { stages.add(it) }
            error("cancelled wait must not dial")
        }
        job.cancelAndJoin()
        network.available(11)
        assertEquals(listOf(true, false), stages)
    }

    @Test
    fun allowLanRetryAndStopSchedulingAtDeadline() = runBlocking {
        network.awaitRetry(2, 1) { error("unknown route should allow local access") }
        network.available(10)
        network.lost(10)
        assertTrue(network.awaitRetry(1, 50) { error("always allow a normal LAN attempt") })
        val stages = mutableListOf<Boolean>()
        assertTrue(network.awaitRetry(2, 50) { stages.add(it) })
        assertEquals(listOf(true, false), stages)
        assertFalse(network.awaitRetry(3, 0) { error("no more retries at the deadline") })
        network.available(11)
        assertFalse(network.awaitRetry(4, -1) { error("late wake after expiry") })
    }
}
