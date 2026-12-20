package com.crackrammer.prismlink

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.unit.IntSize
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ViewportGestureTest {
    @Test
    fun slowPinchAccumulatesAcrossFrames() {
        val gesture = ViewportGesture(1f)
        assertNull(gesture.nextZoom(1.01f))
        assertNull(gesture.nextZoom(1.01f))
        assertEquals(1.030301f, gesture.nextZoom(1.01f)!!, 0.00001f)
        assertEquals(1.040604f, gesture.nextZoom(1.01f)!!, 0.00001f)
    }

    @Test
    fun clampAndResetDoNotTurnTheSamePinchIntoScrolling() {
        val gesture = ViewportGesture(2f)
        assertEquals(3f, gesture.nextZoom(2f))
        assertEquals(1f, gesture.nextZoom(0.3f))
        assertEquals(1f, gesture.nextZoom(1f))
        assertNull(ViewportGesture(1f).nextZoom(1f))
    }

    @Test
    fun offCenterPinchKeepsFocusUnderFingersAndPanStaysWithinBounds() {
        val size = IntSize(1000, 500)
        val focus = Offset(750f, 200f)
        val pan = viewportPan(size, Offset.Zero, focus, Offset(10f, 20f), 1f, 2f)
        assertEquals(Offset(-240f, 70f), pan)
        val pushed = viewportPan(size, pan, focus, Offset(-800f, 600f), 2f, 2f)
        assertEquals(Offset(-500f, 250f), pushed)
        assertEquals(Offset.Zero, viewportPan(size, pushed, focus, Offset.Zero, 2f, 1f))
    }
}
