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
        assertTrue(ok!!.contains("--package 'com.crackrammer.prismlink'"))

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
}
