package com.crackrammer.prismlink

import com.crackrammer.prismlink.host.ShizukuBridge
import moe.shizuku.api.BinderContainer
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

class Phase4CastingAndShizukuTest {
    @Test
    fun downmixSurround51ToStereoPreservesEnergyWithoutClipping() {
        // 1 frame of 6-channel float32 LE PCM: FL=0.5, FR=0.2, C=0.4, LFE=0.1, SL=0.3, SR=0.3
        val src = ByteBuffer.allocate(6 * 4).order(ByteOrder.LITTLE_ENDIAN)
        src.putFloat(0.5f)
        src.putFloat(0.2f)
        src.putFloat(0.4f)
        src.putFloat(0.1f)
        src.putFloat(0.3f)
        src.putFloat(0.3f)
        val out = LowLatencyAudioBridge.downmixInterleavedF32LeToStereo(src.array(), 6)
        assertEquals(2 * 4, out.size)
        val buf = ByteBuffer.wrap(out).order(ByteOrder.LITTLE_ENDIAN)
        val l = buf.getFloat()
        val r = buf.getFloat()
        assertTrue("Left channel in [-1, 1], got $l", l in -1f..1f && l > 0.5f)
        assertTrue("Right channel in [-1, 1], got $r", r in -1f..1f && r > 0.3f)
    }

    @Test
    fun pairUriParserRecognizesCollabScope() {
        val parsed = PairUriParser.parse(
            "prismlink://pair?hid=pl-12345678&addrs=192.168.1.10&tcp=48990&udp=48990&pin=654321&scope=collab",
        )
        assertNotNull(parsed)
        assertEquals("collab", parsed!!.scope)
        assertEquals("654321", parsed.pin)
        assertEquals("192.168.1.10:48990", parsed.primaryTcpEndpoint())
    }

    @Test
    fun shizukuBridgeProtocolContractMatchesOfficialAidlConstants() {
        assertEquals(3, ShizukuBridge.TX_GET_VERSION)
        assertEquals(4, ShizukuBridge.TX_GET_UID)
        assertEquals(8, ShizukuBridge.TX_NEW_PROCESS)
        assertEquals(14, ShizukuBridge.TX_ATTACH_APPLICATION_V11)
        assertEquals(15, ShizukuBridge.TX_REQUEST_PERMISSION)
        assertEquals(16, ShizukuBridge.TX_CHECK_SELF_PERMISSION)
        assertEquals(18, ShizukuBridge.TX_ATTACH_APPLICATION_V13)
        assertNotNull(BinderContainer.CREATOR)
    }
}
