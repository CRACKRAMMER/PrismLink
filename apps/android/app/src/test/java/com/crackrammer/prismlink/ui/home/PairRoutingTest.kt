package com.crackrammer.prismlink.ui.home

import com.crackrammer.prismlink.PairUriParser
import com.crackrammer.prismlink.ui.collaborationError
import com.crackrammer.prismlink.ui.requiresNewSyncCode
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PairRoutingTest {
    @Test
    fun revokedPeersNeedANewCodeButTransientDisconnectsCanReconnect() {
        for (failure in listOf(
            "peer rejected control plane handshake (PinRequired): device not paired",
            "authentication rejected: Device revoked",
            "[ERR_PIN_REQUIRED]",
        )) {
            assertTrue(requiresNewSyncCode(failure))
            assertTrue(collaborationError(true, failure).contains("重新配对"))
            assertTrue(collaborationError(false, failure).contains("Pair again"))
        }
        for (failure in listOf(null, "", "connection refused", "timed out", "daemon paused", "wrong PIN")) {
            assertTrue(!requiresNewSyncCode(failure))
        }
    }

    @Test
    fun routesCollabScopeWithExpectedDeviceIdAndMultiCandidates() {
        val uri = "prismlink://pair?v=1&hid=pl-11223344-55667788-99aabbcc-ddeeff00" +
            "&name=Desktop%20Linux&addrs=192.168.1.50,100.64.0.9&tcp=48990&udp=48990" +
            "&pin=654321&scope=collab&exp=9999999999"
        val parsed = PairUriParser.parse(uri)!!
        val route = resolvePairUriRoute(parsed, nowUnixSecs = 1_700_000_000L)
        assertTrue(route is PairUriRoute.Collaboration)
        val collab = route as PairUriRoute.Collaboration
        assertTrue(collab.canAutoConnect)
        assertEquals("pl-11223344-55667788-99aabbcc-ddeeff00", collab.expectedDeviceId)
        assertEquals("654321", collab.pin)
        assertEquals(listOf("192.168.1.50:48990", "100.64.0.9:48990"), collab.candidates)
    }

    @Test
    fun routesExpiredAndRemoteUrisDistinctly() {
        val expiredUri = "prismlink://pair?v=1&hid=pl-11223344-55667788&addrs=192.168.1.50&tcp=48990&pin=123456&scope=collab&exp=100"
        val expiredParsed = PairUriParser.parse(expiredUri)!!
        assertEquals(PairUriRoute.Expired, resolvePairUriRoute(expiredParsed, nowUnixSecs = 200L))

        val remoteUri = "prismlink://pair?v=1&hid=pl-11223344-55667788&addrs=192.168.1.50&tcp=48989&udp=48990&pin=123456&exp=9999999999"
        val remoteParsed = PairUriParser.parse(remoteUri)!!
        val remoteRoute = resolvePairUriRoute(remoteParsed, nowUnixSecs = 1_700_000_000L)
        assertTrue(remoteRoute is PairUriRoute.RemoteControlConfirm)
    }

    @Test
    fun connectCollabAcrossCandidatesFallsBackAndPreservesExpectedId() {
        val attempts = mutableListOf<Triple<String, String?, String>>()
        val res = connectCollabAcrossCandidates(
            candidates = listOf("10.0.0.1:48990", "192.168.1.50:48990"),
            expectedDeviceId = "pl-expected-id",
            pin = "654321",
        ) { ep, expectedId, pin ->
            attempts.add(Triple(ep, expectedId, pin))
            if (ep == "10.0.0.1:48990") throw IllegalStateException("timeout")
            "pl-expected-id"
        }
        assertTrue(res.isSuccess)
        assertEquals("pl-expected-id", res.getOrNull())
        assertEquals(2, attempts.size)
        assertEquals("pl-expected-id", attempts[0].second)
        assertEquals("pl-expected-id", attempts[1].second)
    }

    @Test
    fun formatsIpv6EndpointsAndStripsBidiControls() {
        assertEquals("[fd7a::1]:48989", formatEndpointHostPort("fd7a::1", 48989))
        assertEquals("[fd7a::1]:48990", formatEndpointHostPort("[fd7a::1]:48990", 48989))
        assertEquals("192.168.1.10:48989", formatEndpointHostPort("192.168.1.10", 48989))
        assertEquals("HelloWorld", sanitizeDeepLinkDisplayText("Hello\u202E\u0007World", 32))
    }

    @Test
    fun mapsStructuredPakeUpgradeAndIdentityErrorsAccurately() {
        assertEquals(
            "Wrong or expired code. Generate a new Sync code and enter it within 60 seconds.",
            collaborationError(
                false,
                "[ERR_PAKE_PIN_INVALID] Pairing code verification failed (wrong or expired PIN)",
            ),
        )
        assertTrue(
            collaborationError(
                true,
                "[ERR_PAKE_PIN_INVALID] Pairing code verification failed (wrong or expired PIN)",
            ).contains("协同码不正确或已过期"),
        )
        assertTrue(
            collaborationError(
                false,
                "[ERR_PROTOCOL_UPGRADE_REQUIRED] plaintext PIN pairing is disabled; please upgrade both devices to PAKE pairing",
            ).contains("Update PrismLink"),
        )
        assertTrue(
            collaborationError(
                false,
                "[ERR_IDENTITY_MISMATCH] peer NodeId mismatch: expected pl-a, got pl-b",
            ).contains("Device identity changed"),
        )
    }
}
