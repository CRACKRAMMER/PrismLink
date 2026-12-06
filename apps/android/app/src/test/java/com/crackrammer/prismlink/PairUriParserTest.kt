package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class PairUriParserTest {
    @Test
    fun parsesCompactMultiCandidateUriWithRelayAndPin() {
        val uri = "prismlink://pair?v=1&hid=pl-11223344-55667788-99aabbcc-ddeeff00" +
            "&name=Gaming%20Rig&addrs=192.168.1.50,100.64.0.9&tcp=48989&udp=48990" +
            "&pin=123456&relay=relay.example.com:48995&exp=9999999999"
        val parsed = PairUriParser.parse(uri)
        assertNotNull(parsed)
        parsed!!
        assertEquals("pl-11223344-55667788-99aabbcc-ddeeff00", parsed.hostId)
        assertEquals("Gaming Rig", parsed.hostName)
        assertEquals(listOf("192.168.1.50:48989", "100.64.0.9:48989"), parsed.candidateTcpEndpoints())
        assertEquals("192.168.1.50:48989", parsed.primaryTcpEndpoint())
        assertEquals("123456", parsed.pin)
        assertEquals("relay.example.com:48995", parsed.relayServer)
        assertFalse(parsed.isExpired(1_700_000_000L))
        assertTrue(parsed.isExpired(10_000_000_000L))
    }

    @Test
    fun rejectsMalformedOrNonPrismLinkUris() {
        assertNull(PairUriParser.parse(null))
        assertNull(PairUriParser.parse("https://example.com"))
        assertNull(PairUriParser.parse("prismlink://pair?v=1&hid=short"))
    }
}
