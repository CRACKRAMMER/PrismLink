package org.prismlink.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.hypot
import kotlin.math.roundToInt

/**
 * Translucent customizable virtual Xbox/DualSense gamepad overlay for Android touch play.
 */
@Composable
fun VirtualGamepadOverlay(
    overlayAlpha: Float,
    onGamepadState: (buttons: UInt, lx: Short, ly: Short, rx: Short, ry: Short, lt: UShort, rt: UShort) -> Unit,
    modifier: Modifier = Modifier,
) {
    var buttonMask by remember { mutableIntStateOf(0) }
    var leftStick by remember { mutableStateOf(Offset.Zero) }
    var rightStick by remember { mutableStateOf(Offset.Zero) }
    var leftTrigger by remember { mutableStateOf(false) }
    var rightTrigger by remember { mutableStateOf(false) }

    fun emit() {
        val toAxis = { v: Float -> (v.coerceIn(-1f, 1f) * 32767f).roundToInt().toShort() }
        onGamepadState(
            buttonMask.toUInt(),
            toAxis(leftStick.x),
            toAxis(leftStick.y),
            toAxis(rightStick.x),
            toAxis(rightStick.y),
            if (leftTrigger) 65535u else 0u,
            if (rightTrigger) 65535u else 0u,
        )
    }

    Box(
        modifier = modifier
            .fillMaxSize()
            .alpha(overlayAlpha.coerceIn(0.2f, 0.95f))
            .padding(horizontal = 24.dp, vertical = 20.dp),
    ) {
        // Left shoulder + Left virtual thumbstick
        Column(
            modifier = Modifier.align(Alignment.BottomStart),
            verticalArrangement = Arrangement.spacedBy(12.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                PadPillButton("L2") { pressed ->
                    leftTrigger = pressed
                    emit()
                }
                PadPillButton("L1") { pressed ->
                    buttonMask = if (pressed) buttonMask or (1 shl 9) else buttonMask and (1 shl 9).inv()
                    emit()
                }
            }
            VirtualThumbstick(
                label = "LS",
                onMoved = { vec ->
                    leftStick = vec
                    emit()
                },
            )
        }

        // Right shoulder + ABXY diamond + Right virtual thumbstick
        Column(
            modifier = Modifier.align(Alignment.BottomEnd),
            verticalArrangement = Arrangement.spacedBy(10.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                PadPillButton("R1") { pressed ->
                    buttonMask = if (pressed) buttonMask or (1 shl 10) else buttonMask and (1 shl 10).inv()
                    emit()
                }
                PadPillButton("R2") { pressed ->
                    rightTrigger = pressed
                    emit()
                }
            }
            Row(
                horizontalArrangement = Arrangement.spacedBy(14.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                VirtualThumbstick(
                    label = "RS",
                    onMoved = { vec ->
                        rightStick = vec
                        emit()
                    },
                )
                Column(
                    horizontalAlignment = Alignment.CenterHorizontally,
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    PadCircleButton("Y") { p ->
                        buttonMask = if (p) buttonMask or (1 shl 3) else buttonMask and (1 shl 3).inv()
                        emit()
                    }
                    Row(horizontalArrangement = Arrangement.spacedBy(24.dp)) {
                        PadCircleButton("X") { p ->
                            buttonMask = if (p) buttonMask or (1 shl 2) else buttonMask and (1 shl 2).inv()
                            emit()
                        }
                        PadCircleButton("B") { p ->
                            buttonMask = if (p) buttonMask or (1 shl 1) else buttonMask and (1 shl 1).inv()
                            emit()
                        }
                    }
                    PadCircleButton("A") { p ->
                        buttonMask = if (p) buttonMask or (1 shl 0) else buttonMask and (1 shl 0).inv()
                        emit()
                    }
                }
            }
        }
    }
}

@Composable
private fun VirtualThumbstick(
    label: String,
    onMoved: (Offset) -> Unit,
) {
    var knob by remember { mutableStateOf(Offset.Zero) }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(112.dp)
            .pointerInput(Unit) {
                val radius = size.width * 0.42f
                detectDragGestures(
                    onDragEnd = {
                        knob = Offset.Zero
                        onMoved(Offset.Zero)
                    },
                    onDragCancel = {
                        knob = Offset.Zero
                        onMoved(Offset.Zero)
                    },
                    onDrag = { change, dragAmount ->
                        change.consume()
                        val next = knob + dragAmount
                        val dist = hypot(next.x, next.y)
                        val clamped = if (dist > radius && dist > 0.001f) {
                            Offset(next.x / dist * radius, next.y / dist * radius)
                        } else {
                            next
                        }
                        knob = clamped
                        onMoved(Offset(clamped.x / radius, clamped.y / radius))
                    },
                )
            },
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val center = Offset(size.width / 2f, size.height / 2f)
            drawCircle(
                color = Color(0x66121722),
                radius = size.minDimension * 0.48f,
                center = center,
            )
            drawCircle(
                color = PrismPalette.PrismCyan.copy(alpha = 0.7f),
                radius = size.minDimension * 0.22f,
                center = center + knob,
            )
        }
        Text(
            text = label,
            fontSize = 10.sp,
            fontFamily = FontFamily.Monospace,
            color = PrismPalette.TextPrimary,
        )
    }
}

@Composable
private fun PadCircleButton(label: String, onPressChange: (Boolean) -> Unit) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(42.dp)
            .background(Color(0x99121722), CircleShape)
            .border(1.dp, PrismPalette.PrismCyan.copy(alpha = 0.75f), CircleShape)
            .pointerInput(Unit) {
                detectTapGestures(
                    onPress = {
                        onPressChange(true)
                        tryAwaitRelease()
                        onPressChange(false)
                    },
                )
            },
    ) {
        Text(label, fontSize = 13.sp, fontFamily = FontFamily.Monospace, color = PrismPalette.TextPrimary)
    }
}

@Composable
private fun PadPillButton(label: String, onPressChange: (Boolean) -> Unit) {
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(width = 56.dp, height = 30.dp)
            .background(Color(0x99121722), RoundedCornerShape(8.dp))
            .border(1.dp, PrismPalette.HairlineBorder, RoundedCornerShape(8.dp))
            .pointerInput(Unit) {
                detectTapGestures(
                    onPress = {
                        onPressChange(true)
                        tryAwaitRelease()
                        onPressChange(false)
                    },
                )
            },
    ) {
        Text(label, fontSize = 11.sp, fontFamily = FontFamily.Monospace, color = PrismPalette.TextPrimary)
    }
}
