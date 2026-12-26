package com.crackrammer.prismlink.host

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.prismlink_client_ffi.AndroidPerPeerAcl

class CollaborationPolicyTest {
    private val acl = AndroidPerPeerAcl(
        allowTelemetry = true, allowClipboard = false, clipboardInAppOnly = true,
        clipboardAutoFetchLanMb = 0u, allowFileShare = true, allowNotifications = false,
        allowMediaControl = true, allowTouchpad = false, allowRemoteFs = false,
        allowRemoteCommands = false, incomingRemoteControl = "deny", rules = emptyMap(), migrationReview = false,
    )

    @Test fun endpointUsesIndependentSyncPort() {
        assertEquals("10.0.2.2:48990", syncEndpoint(" 10.0.2.2 "))
        assertEquals("10.0.2.2:50555", syncEndpoint("10.0.2.2:50555"))
        assertEquals("[::1]:48990", syncEndpoint("::1"))
        assertEquals("[::1]:48990", syncEndpoint("[::1]"))
        assertEquals("[::1]:50000", syncEndpoint("[::1]:50000"))
    }

    @Test fun controlWorksWithoutRemoteAccessAndNotifications() {
        assertTrue(acl.canControl("pause"))
        assertTrue(acl.canControl("next"))
        assertFalse(acl.permits("notifications.send.post"))
        assertFalse(acl.permits("clipboard.send.text"))
        assertFalse(acl.canControl("unknown"))
    }

    @Test fun directionsDoNotImplicitlyAuthorizeEachOther() {
        val outboundOnly = acl.copy(rules = mapOf("media.receive.play" to false, "media.send.seek" to false))
        assertTrue(outboundOnly.canControl("play"))
        assertFalse(outboundOnly.canControl("seek"))
        assertFalse(outboundOnly.permits("media.receive.play"))
        assertTrue(outboundOnly.permits("media.receive.seek"))
    }

    @Test fun explicitBlockWinsOverAllowedOperations() {
        val limited = acl.copy(allowClipboard = true, rules = mapOf(
            "block.files" to true, "files.receive.file" to true, "block.clipboard" to true,
            "clipboard.send.text" to true, "media.send.mute" to false,
        ))
        assertFalse(limited.permits("files.receive.file"))
        assertFalse(limited.permits("clipboard.send.text"))
        assertFalse(limited.canControl("mute"))
        assertFalse(limited.canControl("unmute"))
        assertTrue(limited.canControl("set_volume"))
    }

    @Test fun replacingValueRemovesOnlyThatFamily() {
        val old = acl.copy(rules = mapOf("files.limit_mb.64" to true, "files.limit_mb.12" to false, "block.files" to true))
        val next = old.withValues("files.limit_mb.", listOf("256"))
        assertEquals(listOf("256"), next.valuesFor("files.limit_mb."))
        assertEquals(2, next.rules.size)
        assertFalse(next.permits("files.send.file"))
        assertEquals(mapOf("block.files" to true), next.withValues("files.limit_mb.", emptyList()).rules)
    }

    @Test fun receiveFolderAcceptsOneOrdinaryNameOrEmpty() {
        listOf("", "文档", "Received files").forEach { assertTrue(validSyncFolder(it)) }
        listOf("../x", ".", "..", "x/y", "x\\y", ".hidden", "a\nb", "C:", "x".repeat(65)).forEach {
            assertFalse(validSyncFolder(it))
        }
    }

    @Test fun migratedRemoteRestrictionsSurviveDailyPresetsAndRequireExplicitChanges() {
        val migrated = acl.copy(incomingRemoteControl = "ask", rules = mapOf(
            "remote.clipboard" to false, "remote.files" to false, "remote.gamepad" to false, "remote.power" to false,
        )).applyPreset(CollaborationPreset.MY_DEVICE)
        assertEquals(4, remoteActions.count { migrated.remoteRestriction(it) != null })
        assertEquals(RemoteRestriction.OFF, migrated.remoteRestriction("clipboard"))
        val enabled = migrated.copy(rules = migrated.rules + ("remote.clipboard" to true))
        assertEquals(null, enabled.remoteRestriction("clipboard"))
        assertEquals(RemoteRestriction.OFF, enabled.remoteRestriction("files"))
        val partial = enabled.copy(rules = enabled.rules + ("clipboard.receive.image" to false))
        assertEquals(RemoteRestriction.DAILY, partial.remoteRestriction("clipboard"))
        assertEquals(RemoteRestriction.VIEW_ONLY, enabled.copy(rules = mapOf("remote.input" to false)).remoteRestriction("clipboard"))
        val blocked = migrated.copy(rules = migrated.rules + ("block.remote" to true))
        assertEquals("deny", blocked.incomingPolicy)
        assertEquals(RemoteRestriction.DENIED, blocked.remoteRestriction("input"))
        assertEquals(migrated, blocked.withIncomingPolicy("ask"))
    }
}
