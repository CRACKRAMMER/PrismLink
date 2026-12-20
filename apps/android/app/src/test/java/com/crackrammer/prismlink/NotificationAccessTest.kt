package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Test

class NotificationAccessTest {
    private val settings = AndroidClientSettings()

    @Test
    fun firstStreamAsksOnceAndRespectsDismissal() {
        assertEquals(NotificationPrompt.REQUEST_ONCE, notificationPrompt(settings, false, false, false))
        assertEquals(NotificationPrompt.SKIP, notificationPrompt(settings, true, false, false))
        assertEquals(NotificationPrompt.SKIP, notificationPrompt(settings, true, false, true))
    }

    @Test
    fun existingGrantOrDenialIsRecordedWithoutAsking() {
        assertEquals(NotificationPrompt.RECORD_CHOICE, notificationPrompt(settings, false, true, false))
        assertEquals(NotificationPrompt.RECORD_CHOICE, notificationPrompt(settings, false, false, true))
    }

    @Test
    fun disabledNotificationsDoNotConsumeTheFirstPrompt() {
        val disabled = settings.copy(notificationsEnabled = false)
        val silent = settings.copy(notifyOnChat = false, notifyOnDisconnect = false, notifyOnFileTransfer = false)
        assertEquals(NotificationPrompt.SKIP, notificationPrompt(disabled, false, false, false))
        assertEquals(NotificationPrompt.SKIP, notificationPrompt(silent, false, false, false))
        assertEquals(NotificationPrompt.REQUEST_ONCE, notificationPrompt(silent.copy(notifyOnChat = true), false, false, false))
    }
}
