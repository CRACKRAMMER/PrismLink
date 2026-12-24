package com.crackrammer.prismlink

import android.content.pm.ActivityInfo
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntSize
import com.crackrammer.prismlink.ui.GamepadLayoutStore
import com.crackrammer.prismlink.ui.KeyChoice
import com.crackrammer.prismlink.ui.VirtualControlKind
import com.crackrammer.prismlink.ui.computeDpadMask
import com.crackrammer.prismlink.ui.keyboardChoices
import com.crackrammer.prismlink.ui.mouseChoices
import com.crackrammer.prismlink.ui.padChoices
import com.crackrammer.prismlink.ui.remap
import com.crackrammer.prismlink.ui.streamResolutions
import com.crackrammer.prismlink.ui.validStreamSize
import org.junit.Assert.*
import org.junit.Test

class StreamInputTest {
    @Test fun defaultsAndOldExplicitChoicesStayDistinct() {
        val defaults = AndroidSettingsStore.parseFromJson(null)
        assertEquals(1920, defaults.width)
        assertEquals(1080, defaults.height)
        assertEquals(60, defaults.fps)
        assertTrue(defaults.showPointer && defaults.dragEnabled)
        assertEquals(StreamOrientation.Auto, defaults.streamOrientation)
        assertEquals(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE, defaults.streamOrientation.requestedOrientation())
        assertEquals(ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE, StreamOrientation.Auto.requestedOrientation(1920, 1080))
        assertEquals(ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT, StreamOrientation.Auto.requestedOrientation(1080, 2400))
        val old = AndroidSettingsStore.parseFromJson("""{"width":1280,"height":720,"fps":90,"defaultTouchMode":"DirectTouch"}""")
        assertEquals(1280, old.width)
        assertEquals(720, old.height)
        assertEquals(90, old.fps)
        assertEquals(TouchControlMode.DirectTouch, old.defaultTouchMode)
        assertEquals(StreamOrientation.Auto, old.streamOrientation)
        val explicitLandscape = AndroidSettingsStore.parseFromJson("""{"streamOrientation":"Landscape"}""")
        assertEquals(StreamOrientation.Landscape, explicitLandscape.streamOrientation)
        val custom = old.copy(streamOrientation = StreamOrientation.Portrait, dragEnabled = false,
            showPointer = false, defaultTouchMode = TouchControlMode.Relative)
        assertEquals(custom, AndroidSettingsStore.parseFromJson(AndroidSettingsStore.serializeToJson(custom)))
        assertEquals(ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED, StreamOrientation.System.requestedOrientation())
    }

    @Test fun draggingNeverClicksAndSwipesCannotBecomeDrags() {
        val direct = TouchMouseGesture(TouchControlMode.DirectTouch, true)
        assertTrue(direct.startMoving(10))
        assertFalse(direct.startMoving(300))
        assertNull(direct.clickButton(302, false))
        val swipe = TouchMouseGesture(TouchControlMode.Trackpad, true)
        assertFalse(swipe.startMoving(50))
        assertFalse(swipe.startMoving(600))
        assertFalse(swipe.dragging)
        assertTrue(TouchMouseGesture(TouchControlMode.Trackpad, true).startMoving(300))
        assertFalse(TouchMouseGesture(TouchControlMode.DirectTouch, false).startMoving(700))
        val tap = TouchMouseGesture(TouchControlMode.Relative, true)
        assertEquals(1, tap.clickButton(120, false))
        assertEquals(3, tap.clickButton(420, false))
        assertNull(tap.clickButton(450, true))
    }

    @Test fun localPointerMapsPanZoomAndClampsToVideo() {
        val pointer = StreamPointer()
        assertEquals(Offset(0.5f, 0.5f), pointer.normalized)
        pointer.place(Offset(800f, 100f), IntSize(1000, 500), Offset(-200f, 100f), 2f)
        assertEquals(Offset(0.75f, 0.25f), pointer.normalized)
        pointer.move(Offset(500f, -400f), 1000, 500)
        assertEquals(Offset(1f, 0f), pointer.normalized)
    }

    @Test fun sharedKeysAndMouseReleaseExactlyOnceOnCancelOrFocusLoss() {
        val states = mutableListOf<String>()
        val input = HeldStreamInput({ code, on -> states.add("K$code $on") }, { code, on -> states.add("M$code $on") })
        input.key("physical", 26u, true)
        input.key("physical", 26u, true)
        input.key("screen", 26u, true)
        input.key("physical", 26u, false)
        input.button("overlay", 1, true)
        input.button("drag", 1, true)
        input.release("drag")
        assertEquals(listOf("K26 true", "M1 true"), states)
        input.releaseAll()
        input.releaseAll()
        input.release("overlay")
        assertEquals(listOf("K26 true", "M1 true", "M1 false", "K26 false"), states)
    }

    @Test fun keyboardMouseAndPadRemapPersistsAndInvalidBindingsAreRejected() {
        val layout = GamepadLayoutStore.defaultStandardProfile()
        val updated = layout.remap("btn_a", keyboardChoices.first { it.label == "W" })
            .remap("btn_b", mouseChoices.last()).remap("pc_esc", padChoices.first())
        assertEquals(26, updated.controls.first { it.id == "btn_a" }.code)
        assertEquals(3, updated.controls.first { it.id == "btn_b" }.code)
        assertEquals(0, updated.controls.first { it.id == "pc_esc" }.code)
        assertEquals(updated, updated.remap("btn_y", KeyChoice(VirtualControlKind.PC_KEY, 65536, "X")))
        assertEquals(updated, updated.remap("ls", keyboardChoices.first()))
        val json = GamepadLayoutStore.serializeProfiles(listOf(updated))
        assertEquals(updated, GamepadLayoutStore.parseProfiles(json).single())
    }

    @Test fun resolutionChoicesRespectNativeBoundsAndAlignment() {
        assertTrue(streamResolutions.all { validStreamSize(it.second, it.third) })
        assertTrue(validStreamSize(2400, 1080))
        assertTrue(validStreamSize(1080, 2400))
        assertFalse(validStreamSize(1931, 1080))
        assertFalse(validStreamSize(5120, 2880))
    }

    @Test fun twoFingerRightClickAndEightWayDpadWorkAccurately() {
        assertTrue(isTwoFingerRightClick(maxFingers = 2, durationMs = 120, movedPx = 4f, touchSlopPx = 16f, didZoom = false, didScroll = false))
        assertFalse(isTwoFingerRightClick(maxFingers = 2, durationMs = 450, movedPx = 4f, touchSlopPx = 16f, didZoom = false, didScroll = false))
        assertFalse(isTwoFingerRightClick(maxFingers = 2, durationMs = 120, movedPx = 4f, touchSlopPx = 16f, didZoom = true, didScroll = false))
        assertFalse(isTwoFingerRightClick(maxFingers = 3, durationMs = 120, movedPx = 4f, touchSlopPx = 16f, didZoom = false, didScroll = false))

        assertEquals(0, computeDpadMask(2f, 2f, 12f))
        assertEquals(1 shl 11, computeDpadMask(0f, -40f, 10f)) // Up
        assertEquals(1 shl 12, computeDpadMask(0f, 40f, 10f))  // Down
        assertEquals(1 shl 13, computeDpadMask(-40f, 0f, 10f)) // Left
        assertEquals(1 shl 14, computeDpadMask(40f, 0f, 10f))  // Right
        assertEquals((1 shl 11) or (1 shl 14), computeDpadMask(30f, -30f, 10f)) // Up+Right
        assertEquals((1 shl 12) or (1 shl 13), computeDpadMask(-30f, 30f, 10f)) // Down+Left
    }
}
