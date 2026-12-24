package com.crackrammer.prismlink.ui

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class SettingsSectionsTest {
    @Test
    fun searchFindsSoftwareUpdatesFromAnyCategory() {
        for (query in listOf("更新", "软件版本", "预览版", "APK", "Check for updates", " Software   Updates  ")) {
            assertEquals(
                query,
                listOf(SettingsSection.Updates),
                visibleSettingsSections(AndroidSettingsCategory.Audio, query),
            )
        }
    }

    @Test
    fun findNotificationPermissionByLabelOrKeyword() {
        for (query in listOf("管理系统通知", "通知权限", "启用通知提醒", "Manage system notifications", "Notification permission")) {
            assertEquals(
                query,
                listOf(SettingsSection.Notifications),
                visibleSettingsSections(AndroidSettingsCategory.Network, query),
            )
        }
    }

    @Test
    fun blankSearchRestoresCategoryAndNoMatchReturnsEmpty() {
        assertEquals(
            listOf(SettingsSection.Appearance, SettingsSection.Notifications, SettingsSection.Updates),
            visibleSettingsSections(AndroidSettingsCategory.General, "   "),
        )
        assertTrue(visibleSettingsSections(AndroidSettingsCategory.Display, "hdr theme").isEmpty())
    }

    @Test
    fun streamPreferencesCanBeFoundFromOtherTabs() {
        listOf("触摸模拟", "按键映射", "鼠标", "游戏", "pointer", "gamepad").forEach { term ->
            assertEquals(listOf(SettingsSection.Input), visibleSettingsSections(AndroidSettingsCategory.Audio, term))
        }
        listOf("自动横屏", "自定义", "画质", "orientation").forEach { term ->
            assertEquals(listOf(SettingsSection.Display), visibleSettingsSections(AndroidSettingsCategory.General, term))
        }
    }

    @Test
    fun matchesAllTokensInTheSameCard() {
        assertEquals(
            listOf(SettingsSection.Relay),
            visibleSettingsSections(AndroidSettingsCategory.Input, "中继 NETWORK"),
        )
        assertEquals(
            listOf(SettingsSection.Notifications),
            visibleSettingsSections(AndroidSettingsCategory.Input, "ALERTS chat"),
        )
    }
}
