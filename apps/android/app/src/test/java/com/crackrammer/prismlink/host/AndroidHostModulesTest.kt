package com.crackrammer.prismlink.host

import android.app.Notification
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class AndroidHostModulesTest {
    @Test
    fun passiveSuLookupOnlySearchesSystemPathsAndKnownRootLocations() {
        val path = ".:/data/local/tmp:/vendor/../data:/vendor/bin:/product/bin"
        val probes = mutableListOf<String>()
        assertEquals("/vendor/bin/su", PrivilegeManager.findSuBinary(path) {
            probes.add(it.path)
            it.path == "/vendor/bin/su"
        })
        assertFalse(probes.any { ".." in it || "tmp" in it || !it.startsWith("/") })
        assertEquals("/data/adb/ksu/bin/su", PrivilegeManager.findSuBinary(null) { it.path.endsWith("/ksu/bin/su") })
        assertNull(PrivilegeManager.findSuBinary(path) { false })
    }

    @Test
    fun suDetectionNeverGrantsAccessOrReplacesAnActiveBackend() {
        val inactive = PrivilegeStatus(false, PrivilegeTier.NONE, -1, "")
        assertTrue(inactive.preferRoot(true))
        assertFalse(inactive.preferRoot(false))
        assertFalse(inactive.rootActive)
        val wireless = PrivilegeStatus(true, PrivilegeTier.TIER1_WIRELESS_ADB, 2000, "")
        assertFalse(wireless.preferRoot(true))
        assertFalse(wireless.rootActive)
        val root = PrivilegeStatus(true, PrivilegeTier.TIER2_ROOT, 0, "")
        assertTrue(root.rootActive)
        assertFalse(root.preferRoot(true))
        assertFalse(root.copy(uid = 2000).rootActive)
        assertFalse(root.copy(active = false).rootActive)
    }

    @Test
    fun privilegeTierPrefersRootThenShizukuThenWirelessAdbWithNoUnprivilegedFallback() {
        assertEquals(
            PrivilegeTier.TIER2_ROOT,
            PrivilegeManager.selectPreferredTier(
                rootAvailable = true,
                shizukuRunning = true,
                wirelessAdbReady = true,
            ),
        )
        assertEquals(
            PrivilegeTier.TIER1_SHIZUKU,
            PrivilegeManager.selectPreferredTier(
                rootAvailable = false,
                shizukuRunning = true,
                wirelessAdbReady = true,
            ),
        )
        assertEquals(
            PrivilegeTier.TIER1_WIRELESS_ADB,
            PrivilegeManager.selectPreferredTier(
                rootAvailable = false,
                shizukuRunning = false,
                wirelessAdbReady = true,
            ),
        )
        assertEquals(
            PrivilegeTier.NONE,
            PrivilegeManager.selectPreferredTier(
                rootAvailable = false,
                shizukuRunning = false,
                wirelessAdbReady = false,
            ),
        )
    }

    @Test
    fun binderProviderStrictlyValidatesUidAndSingleUseToken() {
        assertTrue(
            PrismLinkBinderProvider.validateIncomingRegistration(
                callingUid = 2000,
                providedToken = "deadbeef0123",
                activeToken = "deadbeef0123",
            ),
        )
        assertTrue(
            PrismLinkBinderProvider.validateIncomingRegistration(
                callingUid = 0,
                providedToken = "deadbeef0123",
                activeToken = "deadbeef0123",
            ),
        )
        // Unprivileged app UID MUST be rejected even if token matched
        assertFalse(
            PrismLinkBinderProvider.validateIncomingRegistration(
                callingUid = 10123,
                providedToken = "deadbeef0123",
                activeToken = "deadbeef0123",
            ),
        )
        // Wrong token MUST be rejected even for UID 2000 / UID 0
        assertFalse(
            PrismLinkBinderProvider.validateIncomingRegistration(
                callingUid = 2000,
                providedToken = "wrong",
                activeToken = "deadbeef0123",
            ),
        )
    }

    @Test
    fun clipboardSensitiveFilterBlocksPasswordManagerClips() {
        assertTrue(PrismLinkPeerService.isSensitiveClipExtras(booleanFlag = true, intFlag = 0, stringFlag = null))
        assertTrue(PrismLinkPeerService.isSensitiveClipExtras(booleanFlag = false, intFlag = 1, stringFlag = null))
        assertTrue(PrismLinkPeerService.isSensitiveClipExtras(booleanFlag = false, intFlag = 0, stringFlag = "true"))
        assertFalse(PrismLinkPeerService.isSensitiveClipExtras(booleanFlag = false, intFlag = 0, stringFlag = null))
        assertFalse(PrismLinkPeerService.isSensitiveClipExtras(booleanFlag = false, intFlag = 0, stringFlag = "false"))
    }

    @Test
    fun notificationDeepLinkEnforcesLockScreenGuardAndVirtualDisplayLaunch() {
        assertEquals(
            NotificationLaunchResult.LOCKED_NEEDS_PHYSICAL_UNLOCK,
            PrismLinkNotificationListener.evaluateDeepLinkLaunch(
                isDeviceLocked = true,
                independentVirtualDisplay = true,
                hasContentIntent = true,
            ),
        )
        assertEquals(
            NotificationLaunchResult.LAUNCHED,
            PrismLinkNotificationListener.evaluateDeepLinkLaunch(
                isDeviceLocked = false,
                independentVirtualDisplay = true,
                hasContentIntent = true,
            ),
        )
        assertEquals(
            NotificationLaunchResult.NOT_FOUND_OR_NO_INTENT,
            PrismLinkNotificationListener.evaluateDeepLinkLaunch(
                isDeviceLocked = false,
                independentVirtualDisplay = true,
                hasContentIntent = false,
            ),
        )
    }

    @Test
    fun audioFailureDegradesGracefullyWithoutAbortingVideoSession() {
        val outcome = AndroidHostPipeline.resolveStartOutcome(
            displayId = 3,
            audioRequested = true,
            audioStarted = false,
        )
        assertTrue(outcome.started)
        assertEquals(3, outcome.displayId)
        assertFalse(outcome.audioActive)
        assertTrue(outcome.audioDegradedReason?.contains("video+input-only") == true)
    }

    @Test
    fun atomicBinderTokenEnforcesTtlAndSingleUseConsumption() {
        val tok = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
        PrismLinkBinderProvider.armExpectedToken(tok, nowMs = 1_000L, ttlMs = 15_000L)
        // First valid UID 2000 call succeeds and atomically consumes token
        assertTrue(PrismLinkBinderProvider.validateAndConsumeToken(2000, tok, nowMs = 2_000L))
        // Immediate replay MUST fail
        assertFalse(PrismLinkBinderProvider.validateAndConsumeToken(2000, tok, nowMs = 2_001L))

        // Expired token MUST fail
        PrismLinkBinderProvider.armExpectedToken(tok, nowMs = 1_000L, ttlMs = 5_000L)
        assertFalse(PrismLinkBinderProvider.validateAndConsumeToken(0, tok, nowMs = 7_000L))
        PrismLinkBinderProvider.clearExpectedToken()
    }

    @Test
    fun rootLaunchCommandQuotesArgsAndRejectsShellInjection() {
        val tok = "a".repeat(64)
        val ok = PrivilegeManager.buildSafeRootLaunchCmd(
            apkPath = "/data/app/~~xyz==/com.crackrammer.prismlink-1/base.apk",
            pkg = "com.crackrammer.prismlink",
            token = tok,
        )
        assertNotNull(ok)
        assertTrue(ok!!.startsWith("trap '' HUP; "))
        assertTrue(ok.endsWith("</dev/null >/dev/null 2>&1 &"))
        assertTrue(ok.contains("--package 'com.crackrammer.prismlink'"))

        assertNull(
            PrivilegeManager.buildSafeRootLaunchCmd(
                apkPath = "/data/app/foo;id/base.apk",
                pkg = "com.crackrammer.prismlink",
                token = tok,
            ),
        )
        assertNull(
            PrivilegeManager.buildSafeRootLaunchCmd(
                apkPath = "/data/app/../base.apk",
                pkg = "com.crackrammer.prismlink",
                token = tok,
            ),
        )
    }

    @Test
    fun autoReconnectFiltersOutRemoteLanPeers() {
        val localIps = setOf("127.0.0.1", "::1", "192.168.1.42")
        assertTrue(PrivilegeManager.isLocalDeviceHost("127.0.0.1", localIps))
        assertTrue(PrivilegeManager.isLocalDeviceHost("192.168.1.42", localIps))
        assertFalse(PrivilegeManager.isLocalDeviceHost("192.168.1.99", localIps))
    }

    @Test
    fun notificationPrivacyFilterSkipsLocalOnlyAndSecretNotifications() {
        assertTrue(
            PrismLinkNotificationListener.shouldSkipNotification(
                flags = Notification.FLAG_LOCAL_ONLY,
                visibility = Notification.VISIBILITY_PUBLIC,
            ),
        )
        assertTrue(
            PrismLinkNotificationListener.shouldSkipNotification(
                flags = 0,
                visibility = Notification.VISIBILITY_SECRET,
            ),
        )
        assertFalse(
            PrismLinkNotificationListener.shouldSkipNotification(
                flags = 0,
                visibility = Notification.VISIBILITY_PRIVATE,
            ),
        )
    }

    @Test
    fun extractsLeadingCodecConfigNalusFromCombinedIdrBuffers() {
        // H.264: SPS (0x67) + PPS (0x68) + IDR (0x65)
        val h264Combined = byteArrayOf(
            0x00, 0x00, 0x00, 0x01, 0x67, 0x42, 0x00, 0x1E,
            0x00, 0x00, 0x00, 0x01, 0x68, 0xCE.toByte(), 0x38, 0x80.toByte(),
            0x00, 0x00, 0x00, 0x01, 0x65, 0x88.toByte(), 0x84.toByte(),
        )
        val h264Csd = AndroidHostPipeline.extractLeadingConfigNalus(h264Combined, isHevc = false)
        assertNotNull(h264Csd)
        assertEquals(16, h264Csd!!.size)

        // HEVC: VPS (32 -> 0x40) + SPS (33 -> 0x42) + PPS (34 -> 0x44) + IDR (19 -> 0x26)
        val hevcCombined = byteArrayOf(
            0x00, 0x00, 0x00, 0x01, 0x40, 0x01, 0x0C,
            0x00, 0x00, 0x00, 0x01, 0x42, 0x01, 0x01,
            0x00, 0x00, 0x00, 0x01, 0x44, 0x01, 0xC0.toByte(),
            0x00, 0x00, 0x00, 0x01, 0x26, 0x01, 0xAF.toByte(),
        )
        val hevcCsd = AndroidHostPipeline.extractLeadingConfigNalus(hevcCombined, isHevc = true)
        assertNotNull(hevcCsd)
        assertEquals(21, hevcCsd!!.size)
    }
}
