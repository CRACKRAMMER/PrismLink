package com.crackrammer.prismlink

import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.isSpecified
import androidx.compose.ui.unit.IntSize

/** One instance per gesture. At 1× a parallel two-finger slide is still a scroll. */
internal class ViewportGesture(initialZoom: Float) {
    private var accumulated = initialZoom
    private var transforming = initialZoom > 1f

    fun nextZoom(factor: Float): Float? {
        if (factor.isFinite() && factor > 0f) {
            accumulated = (accumulated * factor).coerceIn(1f, 3f)
        }
        // Apply the dead zone to cumulative motion, not each frame of a slow pinch.
        if (accumulated > 1.03f) {
            transforming = true
            return accumulated
        }
        // After pinching back to 1×, wait for a new gesture before scrolling.
        return if (transforming) 1f else null
    }
}

internal fun viewportPan(
    size: IntSize,
    previousPan: Offset,
    centroid: Offset,
    delta: Offset,
    previousZoom: Float,
    zoom: Float,
): Offset {
    if (zoom == 1f) return Offset.Zero
    val center = Offset(size.width / 2f, size.height / 2f)
    val focus = if (centroid.isSpecified) centroid - center else Offset.Zero
    // Keep the point under the fingers fixed as the scale changes.
    val pan = focus + delta - (focus - previousPan) * (zoom / previousZoom)
    val limit = center * (zoom - 1f)
    return Offset(pan.x.coerceIn(-limit.x, limit.x), pan.y.coerceIn(-limit.y, limit.y))
}
