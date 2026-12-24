package com.crackrammer.prismlink.host

import com.crackrammer.prismlink.ui.collaborationError
import org.junit.Assert.*
import org.junit.Test

class HostAccessAlertsTest {
    private val request = AccessAlert("approval", "Review", "", 30)
    private val attempt = AccessAlert("pair", "Pair", "", 30)
    private val session = AccessAlert("active", "Connected", "", 6)

    @Test fun approvalTakesPriorityAndExpiredAlertsCannotReappear() {
        val alerts = HostAccessAlerts()
        assertEquals(attempt, alerts.next(emptyList(), listOf(attempt), 0, session))
        assertEquals(request, alerts.next(listOf(request), listOf(attempt), 0, session))
        assertEquals(session, alerts.next(emptyList(), listOf(attempt), 1, session))
        assertNull(alerts.next(emptyList(), listOf(attempt), 0, session))
        assertNull(alerts.next(emptyList(), emptyList(), 0, session))
    }

    @Test fun simultaneousRequestsSurviveEachOtherAndDeferTheConnectionAlert() {
        val alerts = HostAccessAlerts()
        val other = request.copy(key = "another")
        assertEquals(other, alerts.next(listOf(request, other), emptyList(), 1, session))
        assertEquals(request, alerts.next(listOf(request), emptyList(), 1, session))
        assertEquals(session, alerts.next(emptyList(), emptyList(), 1, session))
    }

    @Test fun rejectedAccessNeverShowsAnActiveSession() {
        val alerts = HostAccessAlerts()
        assertEquals(request, alerts.next(listOf(request), listOf(attempt), 0, session))
        assertNull(alerts.next(emptyList(), listOf(attempt), 0, session))
    }

    @Test fun pairingErrorsTellTheUserWhatToCheckWithoutShowingRawData() {
        val cases = mapOf(
            "invalid tcp_addr" to "IP",
            "peer rejected control plane handshake (PinInvalid)" to "协同码",
            "control plane TLS dial failed" to "握手",
            "io error: Connection refused (os error 111)" to "48990",
            "control plane TCP connect timed out" to "超时",
            "permission denied by PerPeerAcl" to "发送和接收权限",
            "RateLimited: invalid or missing PIN" to "频繁",
            "device revoked" to "重新配对",
        )
        for ((error, clue) in cases) {
            val message = collaborationError(true, "reason=$error 123456")
            assertTrue(message, clue in message)
            assertFalse("123456" in message)
        }
        assertEquals("192.168.0.8:48990", syncEndpoint(" 192。168。0。8 ： 48990 "))
    }
}
