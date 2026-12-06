package com.crackrammer.prismlink

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import com.crackrammer.prismlink.ui.GamepadLayoutStore

class GamepadLayoutStoreTest {
    @Test
    fun serializesClampsAndPersistsCustomControlEdits() {
        val base = GamepadLayoutStore.defaultStandardProfile()
        assertTrue(base.controls.any { it.id == "dpad" })
        assertTrue(base.controls.any { it.id == "pc_esc" })

        val moved = GamepadLayoutStore.updateControlPosition(base, "btn_a", 1.5f, -0.2f)
        val btnA = moved.controls.first { it.id == "btn_a" }
        assertEquals(0.96f, btnA.normX, 0.001f)
        assertEquals(0.06f, btnA.normY, 0.001f)

        val scaled = GamepadLayoutStore.updateControlScale(moved, "btn_a", 2.4f)
        assertEquals(1.65f, scaled.controls.first { it.id == "btn_a" }.scale, 0.001f)

        val hidden = GamepadLayoutStore.toggleControlVisible(scaled, "btn_a")
        assertFalse(hidden.controls.first { it.id == "btn_a" }.visible)

        val json = GamepadLayoutStore.serializeProfiles(listOf(hidden, GamepadLayoutStore.defaultFpsPcProfile()))
        val restored = GamepadLayoutStore.parseProfiles(json)
        assertEquals(2, restored.size)
        val restoredA = restored[0].controls.first { it.id == "btn_a" }
        assertEquals(0.96f, restoredA.normX, 0.001f)
        assertEquals(1.65f, restoredA.scale, 0.001f)
        assertFalse(restoredA.visible)

        assertEquals("标准手柄", GamepadLayoutStore.displayName(base, zh = true))
        assertEquals("Standard Pad", GamepadLayoutStore.displayName(base, zh = false))
        val shooter = GamepadLayoutStore.defaultFpsPcProfile()
        assertEquals("PC 快捷键", GamepadLayoutStore.displayName(shooter, zh = true))
        assertEquals("PC Quick Keys", GamepadLayoutStore.displayName(shooter, zh = false))
        val custom = base.copy(id = "custom_1", name = "My Layout")
        assertEquals("My Layout", GamepadLayoutStore.displayName(custom, zh = false))
    }
}
