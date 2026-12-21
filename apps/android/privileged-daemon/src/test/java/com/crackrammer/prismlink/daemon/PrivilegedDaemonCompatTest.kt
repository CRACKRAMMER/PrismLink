package com.crackrammer.prismlink.daemon

import com.crackrammer.prismlink.daemon.compat.AudioCaptureCompat
import com.crackrammer.prismlink.daemon.compat.DisplayCompat
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class PrivilegedDaemonCompatTest {
    @Test
    fun privilegeTierStrictlyAcceptsOnlyRootAndShell() {
        assertEquals(2, PrismLinkPrivilegedService.classifyPrivilegeTier(0))
        assertEquals(1, PrismLinkPrivilegedService.classifyPrivilegeTier(2000))
        // Regular app UIDs MUST be rejected (tier 0)
        assertEquals(0, PrismLinkPrivilegedService.classifyPrivilegeTier(10245))
        assertEquals(0, PrismLinkPrivilegedService.classifyPrivilegeTier(-1))
    }

    @Test
    fun displayStrategyIsolatesApi31To33VsApi34Plus() {
        assertEquals(
            DisplayCompat.DisplayApiStrategy.SURFACE_CONTROL_LEGACY_API_31_33,
            DisplayCompat.selectStrategy(31),
        )
        assertEquals(
            DisplayCompat.DisplayApiStrategy.SURFACE_CONTROL_LEGACY_API_31_33,
            DisplayCompat.selectStrategy(33),
        )
        assertEquals(
            DisplayCompat.DisplayApiStrategy.DISPLAY_MANAGER_VIRTUAL_API_34_PLUS,
            DisplayCompat.selectStrategy(34),
        )
        assertEquals(
            DisplayCompat.DisplayApiStrategy.DISPLAY_MANAGER_VIRTUAL_API_34_PLUS,
            DisplayCompat.selectStrategy(36),
        )
    }

    @Test
    fun virtualDisplayFlagsSeparateMirrorVsIndependentAndRootSecureBypass() {
        val mirrorShell = DisplayCompat.computeVirtualDisplayFlags(
            independentVirtual = false,
            isRootUid = false,
        )
        assertTrue((mirrorShell and DisplayCompat.VIRTUAL_DISPLAY_FLAG_AUTO_MIRROR) != 0)
        assertTrue((mirrorShell and DisplayCompat.VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY) == 0)
        assertTrue((mirrorShell and DisplayCompat.VIRTUAL_DISPLAY_FLAG_SECURE) == 0)

        val independentRoot = DisplayCompat.computeVirtualDisplayFlags(
            independentVirtual = true,
            isRootUid = true,
        )
        assertTrue((independentRoot and DisplayCompat.VIRTUAL_DISPLAY_FLAG_OWN_CONTENT_ONLY) != 0)
        assertTrue((independentRoot and DisplayCompat.VIRTUAL_DISPLAY_FLAG_TRUSTED) != 0)
        assertTrue((independentRoot and DisplayCompat.VIRTUAL_DISPLAY_FLAG_SECURE) != 0)
    }

    @Test
    fun audioFrameBytesMatch48kHzStereoFloatOpusCadence() {
        assertEquals(480 * 2 * 4, AudioCaptureCompat.frameBytesForDurationMs(10))
        assertEquals(960 * 2 * 4, AudioCaptureCompat.frameBytesForDurationMs(20))
    }

    @Test
    fun privilegedMainParsesCliArguments() {
        val parsed = PrivilegedMain.parseArgs(
            arrayOf("--package", "com.crackrammer.prismlink", "--token", "tok_abc123"),
        )
        assertEquals("com.crackrammer.prismlink", parsed["package"])
        assertEquals("tok_abc123", parsed["token"])

        val positional = PrivilegedMain.parseArgs(
            arrayOf("com.crackrammer.prismlink", "tok_pos456"),
        )
        assertEquals("com.crackrammer.prismlink", positional["package"])
        assertEquals("tok_pos456", positional["token"])
    }

    @Test
    fun privilegedServiceEnforcesAllowedCallerUidFailClosed() {
        var simulatedCallerUid = 10200
        val service = PrismLinkPrivilegedService(
            uidProvider = { 2000 },
            onShutdown = {},
            allowedCallerUid = 10200,
            callingUidProvider = { simulatedCallerUid },
        )
        // Authorized app UID succeeds
        assertEquals(2000, service.uid)
        assertEquals(1, service.privilegeTier)

        // Rogue third-party app UID MUST fail with SecurityException
        simulatedCallerUid = 10999
        var rejected = false
        try {
            service.privilegeTier
        } catch (_: SecurityException) {
            rejected = true
        }
        assertTrue("unauthorized Binder caller MUST be rejected", rejected)
    }
}
