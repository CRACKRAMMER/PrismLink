package com.crackrammer.prismlink

import android.app.Activity
import android.content.pm.ActivityInfo
import android.view.HapticFeedbackConstants
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.calculateZoom
import androidx.compose.foundation.gestures.calculateCentroid
import androidx.compose.foundation.gestures.calculatePan
import androidx.compose.ui.input.pointer.pointerInput
import kotlin.math.roundToInt
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp

/** One owner per pointer, virtual binding or physical key. Emit only the first down and last up. */
internal class HeldStreamInput(
    private val sendKey: (UShort, Boolean) -> Unit,
    private val sendMouse: (UByte, Boolean) -> Unit,
) {
    private data class Binding(val mouse: Boolean, val code: Int)
    private val held = mutableMapOf<String, Binding>()

    private fun emit(binding: Binding, down: Boolean) {
        if (binding.mouse) sendMouse(binding.code.toUByte(), down)
        else sendKey(binding.code.toUShort(), down)
    }

    fun key(owner: String, usage: UShort, down: Boolean) = change(owner, Binding(false, usage.toInt()), down)
    fun button(owner: String, button: Int, down: Boolean) = change(owner, Binding(true, button), down)

    private fun change(owner: String, binding: Binding, down: Boolean) {
        if (!down) {
            if (held[owner] == binding) release(owner)
            return
        }
        if (held[owner] == binding) return
        release(owner)
        val first = binding !in held.values
        held[owner] = binding
        if (first) emit(binding, true)
    }

    fun release(owner: String) {
        val binding = held.remove(owner) ?: return
        if (binding !in held.values) emit(binding, false)
    }

    fun releaseAll() = held.keys.toList().asReversed().forEach(::release)
}

/** Once a swipe starts, waiting longer must not turn it into a drag. */
internal class TouchMouseGesture(private val mode: TouchControlMode, private val dragEnabled: Boolean) {
    var moved = false
        private set
    var dragging = false
        private set

    fun startMoving(elapsedMs: Long): Boolean {
        if (moved) return false
        moved = true
        dragging = dragEnabled && (mode == TouchControlMode.DirectTouch || elapsedMs >= 280L)
        return dragging
    }

    fun clickButton(elapsedMs: Long, multiple: Boolean): Int? = when {
        multiple || moved -> null
        elapsedMs >= 420L -> 3
        else -> 1
    }
}

internal class StreamPointer {
    var normalized by mutableStateOf(Offset(0.5f, 0.5f))
        private set

    fun place(point: Offset, viewport: IntSize, pan: Offset, zoom: Float) {
        val center = Offset(viewport.width / 2f, viewport.height / 2f)
        val unzoomed = center + (point - center - pan) / zoom
        normalized = Offset(
            (unzoomed.x / viewport.width.coerceAtLeast(1)).coerceIn(0f, 1f),
            (unzoomed.y / viewport.height.coerceAtLeast(1)).coerceIn(0f, 1f),
        )
    }

    fun move(delta: Offset, width: Int, height: Int) {
        normalized = Offset(
            (normalized.x + delta.x / width.coerceAtLeast(1)).coerceIn(0f, 1f),
            (normalized.y + delta.y / height.coerceAtLeast(1)).coerceIn(0f, 1f),
        )
    }
}

@Composable
internal fun LocalStreamPointer(pointer: StreamPointer, zoom: Float, pan: Offset) {
    Canvas(Modifier.fillMaxSize()) {
        val x = size.width * (0.5f + (pointer.normalized.x - 0.5f) * zoom) + pan.x
        val y = size.height * (0.5f + (pointer.normalized.y - 0.5f) * zoom) + pan.y
        if (x !in 0f..size.width || y !in 0f..size.height) return@Canvas
        val dp = 1.dp.toPx()
        translate(x, y) {
            val arrow = Path().apply {
                moveTo(0f, 0f)
                lineTo(dp * 1.5f, dp * 18)
                lineTo(dp * 6, dp * 13.5f)
                lineTo(dp * 10, dp * 21)
                lineTo(dp * 13, dp * 19.5f)
                lineTo(dp * 9, dp * 12)
                lineTo(dp * 16, dp * 12)
                close()
            }
            drawPath(arrow, Color.Black, style = Stroke(2.5f * dp))
            drawPath(arrow, Color.White)
        }
    }
}

internal fun StreamOrientation.requestedOrientation(videoWidth: Int = 0, videoHeight: Int = 0): Int = when (this) {
    StreamOrientation.Auto -> if (videoHeight > videoWidth && videoWidth > 0) {
        ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
    } else {
        ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
    }
    StreamOrientation.Landscape -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_LANDSCAPE
    StreamOrientation.Portrait -> ActivityInfo.SCREEN_ORIENTATION_SENSOR_PORTRAIT
    StreamOrientation.System -> ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
}

@Composable
internal fun StreamRotation(
    activity: Activity?,
    mode: StreamOrientation,
    videoWidth: Int = 0,
    videoHeight: Int = 0,
) {
    DisposableEffect(activity) {
        val previous = activity?.requestedOrientation
        onDispose {
            if (activity != null && previous != null) activity.requestedOrientation = previous
        }
    }
    val portraitVideo = videoHeight > videoWidth && videoWidth > 0
    LaunchedEffect(activity, mode, portraitVideo) {
        if (activity != null) {
            activity.requestedOrientation = mode.requestedOrientation(videoWidth, videoHeight)
        }
    }
}

internal fun isTwoFingerRightClick(
    maxFingers: Int,
    durationMs: Long,
    movedPx: Float,
    touchSlopPx: Float,
    didZoom: Boolean,
    didScroll: Boolean,
): Boolean = maxFingers == 2 && !didZoom && !didScroll && durationMs in 0L..280L && movedPx < touchSlopPx * 1.5f

internal fun Modifier.remoteTouch(
    client: uniffi.prismlink_client_ffi.PrismLinkAndroidClient,
    input: HeldStreamInput,
    pointer: StreamPointer,
    allowViewport: Boolean,
    allowInput: Boolean,
    mode: TouchControlMode,
    dragEnabled: Boolean,
    sensitivity: Float,
    displayId: Int,
    viewport: IntSize,
    video: IntSize,
    pan: () -> Offset,
    zoom: () -> Float,
    onHaptic: (Int) -> Unit = {},
    transform: (Offset, Float) -> Unit,
): Modifier = pointerInput(allowViewport, allowInput, mode, dragEnabled, sensitivity, displayId, viewport, video, pointer) {
    if (!allowViewport && !allowInput) return@pointerInput
    fun moveAbsolute() {
        val point = pointer.normalized
        client.sendAbsoluteMouse(point.x, point.y, displayId.toUByte())
    }
    awaitEachGesture {
        val down = awaitFirstDown(requireUnconsumed = true)
        val gesture = TouchMouseGesture(mode, dragEnabled)
        val pinch = ViewportGesture(zoom())
        val direct = mode == TouchControlMode.DirectTouch
        val relative = mode == TouchControlMode.Relative
        var multiple = false
        var maxFingers = 1
        var twoFingerStartMs = -1L
        var twoFingerMoved = 0f
        var didZoom = false
        var didScroll = false
        var previous = down.position
        var scroll = 0f
        var dragCueFired = false
        var rightClickCueFired = false
        var lastObservedMs = down.uptimeMillis
        val owner = "touch-${down.id.value}"
        if (allowInput && direct) pointer.place(down.position, viewport, pan(), zoom())
        try {
            while (true) {
                val event = if (allowInput && !multiple && !gesture.moved && !rightClickCueFired) {
                    val elapsed = (lastObservedMs - down.uptimeMillis).coerceAtLeast(0L)
                    val nextTarget = if (!dragCueFired && dragEnabled && mode == TouchControlMode.Trackpad && elapsed < 280L) {
                        280L
                    } else if (elapsed < 420L) {
                        420L
                    } else {
                        null
                    }
                    if (nextTarget != null) {
                        val waitMs = (nextTarget - elapsed).coerceAtLeast(1L)
                        val ev = withTimeoutOrNull(waitMs) { awaitPointerEvent() }
                        if (ev == null) {
                            lastObservedMs = down.uptimeMillis + nextTarget
                            if (nextTarget == 280L && !dragCueFired) {
                                dragCueFired = true
                                onHaptic(HapticFeedbackConstants.CLOCK_TICK)
                            } else if (nextTarget == 420L && !rightClickCueFired) {
                                rightClickCueFired = true
                                onHaptic(HapticFeedbackConstants.LONG_PRESS)
                            }
                            continue
                        }
                        ev
                    } else {
                        awaitPointerEvent()
                    }
                } else {
                    awaitPointerEvent()
                }
                event.changes.firstOrNull()?.let { lastObservedMs = maxOf(lastObservedMs, it.uptimeMillis) }
                val pressed = event.changes.filter { it.pressed }
                if (pressed.isEmpty()) {
                    if (allowInput) {
                        val up = event.changes.firstOrNull { !it.isConsumed }
                        if (multiple) {
                            if (up != null && twoFingerStartMs >= 0L && isTwoFingerRightClick(
                                    maxFingers = maxFingers,
                                    durationMs = up.uptimeMillis - twoFingerStartMs,
                                    movedPx = twoFingerMoved,
                                    touchSlopPx = viewConfiguration.touchSlop,
                                    didZoom = didZoom,
                                    didScroll = didScroll,
                                )
                            ) {
                                if (!relative) moveAbsolute()
                                input.button(owner, 3, true)
                                onHaptic(HapticFeedbackConstants.CLOCK_TICK)
                            }
                        } else {
                            val downUp = event.changes.firstOrNull { it.id == down.id && !it.isConsumed }
                            if (downUp != null) {
                                val button = gesture.clickButton(downUp.uptimeMillis - down.uptimeMillis, false)
                                if (button != null) {
                                    if (!relative) moveAbsolute()
                                    input.button(owner, button, true)
                                }
                            }
                        }
                    }
                    break
                }
                if (pressed.size >= 2) {
                    input.release(owner)
                    if (!multiple) {
                        twoFingerStartMs = pressed.maxOf { it.uptimeMillis }
                    }
                    multiple = true
                    maxFingers = maxOf(maxFingers, pressed.size)
                    val delta = event.calculatePan()
                    twoFingerMoved += delta.getDistance()
                    val nextZoom = if (allowViewport) pinch.nextZoom(event.calculateZoom()) else null
                    if (nextZoom != null) {
                        didZoom = true
                        transform(
                            viewportPan(viewport, pan(), event.calculateCentroid(useCurrent = false), delta, zoom(), nextZoom),
                            nextZoom,
                        )
                    } else if (allowInput) {
                        scroll += delta.y
                        val steps = (scroll / 36f).toInt()
                        if (steps != 0) {
                            didScroll = true
                            scroll -= steps * 36f
                            client.sendScroll(0, steps.coerceIn(-12, 12).toShort())
                        }
                    } else if (allowViewport && zoom() > 1f) {
                        didZoom = true
                        transform(
                            viewportPan(viewport, pan(), event.calculateCentroid(useCurrent = false), delta, zoom(), zoom()),
                            zoom(),
                        )
                    }
                    event.changes.forEach { it.consume() }
                    continue
                }
                if (multiple) continue
                val cur = pressed.single()
                if (cur.id != down.id || cur.isConsumed) break
                val delta = cur.position - previous
                if (!gesture.moved && delta.getDistance() < viewConfiguration.touchSlop) continue
                if (!allowInput) {
                    // Observer / view-only mode: single-finger pan when zoomed in.
                    previous = cur.position
                    if (allowViewport && zoom() > 1f) {
                        cur.consume()
                        transform(viewportPan(viewport, pan(), cur.position, delta, zoom(), zoom()), zoom())
                    }
                    continue
                }
                if (gesture.startMoving(cur.uptimeMillis - down.uptimeMillis)) {
                    if (!relative) moveAbsolute()
                    input.button(owner, 1, true)
                    if (!dragCueFired) {
                        dragCueFired = true
                        onHaptic(HapticFeedbackConstants.CLOCK_TICK)
                    }
                }
                previous = cur.position
                cur.consume()
                if (direct) {
                    pointer.place(cur.position, viewport, pan(), zoom())
                    moveAbsolute()
                } else if (relative) {
                    val dx = (delta.x * sensitivity).roundToInt().coerceIn(-32767, 32767)
                    val dy = (delta.y * sensitivity).roundToInt().coerceIn(-32767, 32767)
                    pointer.move(Offset(dx.toFloat(), dy.toFloat()), video.width, video.height)
                    if (dx != 0 || dy != 0) client.sendRelativeMouse(dx.toShort(), dy.toShort())
                } else {
                    pointer.move(delta * (sensitivity / zoom()), viewport.width, viewport.height)
                    moveAbsolute()
                }
            }
        } finally {
            input.release(owner)
        }
    }
}
