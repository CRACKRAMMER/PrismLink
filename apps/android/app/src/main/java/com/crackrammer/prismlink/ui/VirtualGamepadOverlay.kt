package com.crackrammer.prismlink.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.awaitEachGesture
import androidx.compose.foundation.gestures.awaitFirstDown
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Icon
import androidx.compose.material3.Slider
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.key
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberUpdatedState
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlin.math.atan2
import kotlin.math.hypot
import kotlin.math.roundToInt

/**
 * Translucent Virtual Gamepad & PC Quick-Key overlay with drag-and-drop Layout Editor,
 * stable `key(ctrl.id)` state preservation, concentric thumbsticks, pressed highlights,
 * and vector D-pad arrows.
 */
@OptIn(ExperimentalLayoutApi::class)
@Composable
fun VirtualGamepadOverlay(
    profile: GamepadLayoutProfile,
    profiles: List<GamepadLayoutProfile>,
    editMode: Boolean,
    zh: Boolean,
    onProfileChange: (GamepadLayoutProfile) -> Unit,
    onSwitchProfile: (String) -> Unit,
    onResetProfile: () -> Unit,
    onExitEditMode: () -> Unit,
    onGamepadState: (buttons: UInt, lx: Short, ly: Short, rx: Short, ry: Short, lt: UShort, rt: UShort) -> Unit,
    allowKeys: Boolean,
    allowPad: Boolean,
    onKey: (VirtualControlPlacement, Boolean) -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    val density = LocalDensity.current
    val bits = remember(allowPad, profile.id) { mutableMapOf<String, Int>() }
    var leftStick by remember(allowPad, profile.id) { mutableStateOf(Offset.Zero) }
    var rightStick by remember(allowPad, profile.id) { mutableStateOf(Offset.Zero) }
    var leftTrigger by remember(allowPad, profile.id) { mutableStateOf(false) }
    var rightTrigger by remember(allowPad, profile.id) { mutableStateOf(false) }
    var selectedControlId by remember(profile.id, editMode) {
        mutableStateOf(profile.controls.firstOrNull()?.id)
    }

    fun emit() {
        val toAxis = { v: Float -> (v.coerceIn(-1f, 1f) * 32767f).roundToInt().toShort() }
        onGamepadState(
            bits.values.fold(0) { mask, bit -> mask or (1 shl bit) }.toUInt(),
            toAxis(leftStick.x),
            toAxis(leftStick.y),
            toAxis(rightStick.x),
            toAxis(rightStick.y),
            if (leftTrigger) 65535u else 0u,
            if (rightTrigger) 65535u else 0u,
        )
    }

    fun setBit(owner: String, bit: Int, pressed: Boolean) {
        if (bit !in 0..14) return
        if (pressed) bits[owner] = bit else bits.remove(owner)
        emit()
    }

    var mapping by remember(profile.id, editMode) { mutableStateOf(false) }
    if (mapping) {
        KeyMappingDialog(zh, profile, selectedControlId, { selectedControlId = it }, onProfileChange) { mapping = false }
    }

    BoxWithConstraints(modifier = modifier.fillMaxSize().displayCutoutPadding()) {
        val containerW = constraints.maxWidth.coerceAtLeast(1).toFloat()
        val containerH = constraints.maxHeight.coerceAtLeast(1).toFloat()

        for (ctrl in profile.controls) {
            if (!ctrl.visible && !editMode) continue
            val isKey = ctrl.kind == VirtualControlKind.PC_KEY || ctrl.kind == VirtualControlKind.MOUSE_BUTTON
            val interactive = !editMode && if (isKey) allowKeys else allowPad
            if (!editMode && !interactive) continue
            key(profile.id, ctrl.id, ctrl.code, ctrl.kind) {
                val baseDp: Dp = when (ctrl.kind) {
                    VirtualControlKind.STICK_LEFT, VirtualControlKind.STICK_RIGHT -> 112.dp
                    VirtualControlKind.DPAD -> 110.dp
                    VirtualControlKind.TRIGGER_LEFT, VirtualControlKind.TRIGGER_RIGHT -> 58.dp
                    VirtualControlKind.PC_KEY, VirtualControlKind.MOUSE_BUTTON -> 54.dp
                    VirtualControlKind.GAMEPAD_BUTTON -> if (ctrl.label.length > 2) 54.dp else 46.dp
                }
                val heightDp: Dp = when (ctrl.kind) {
                    VirtualControlKind.TRIGGER_LEFT, VirtualControlKind.TRIGGER_RIGHT, VirtualControlKind.PC_KEY, VirtualControlKind.MOUSE_BUTTON -> 36.dp
                    VirtualControlKind.GAMEPAD_BUTTON -> if (ctrl.label.length > 2) 34.dp else 46.dp
                    else -> baseDp
                }
                val scaledW = baseDp * ctrl.scale
                val scaledH = heightDp * ctrl.scale
                val wPx = with(density) { scaledW.toPx() }
                val hPx = with(density) { scaledH.toPx() }
                val xPx = (ctrl.normX * containerW - wPx / 2f).roundToInt()
                val yPx = (ctrl.normY * containerH - hPx / 2f).roundToInt()
                val isSelected = editMode && selectedControlId == ctrl.id
                val latestProfile by rememberUpdatedState(profile)
                val latestCtrl by rememberUpdatedState(ctrl)
                val latestOnProfile by rememberUpdatedState(onProfileChange)

                Box(
                    modifier = Modifier
                        .offset { IntOffset(xPx, yPx) }
                        .alpha(
                            if (editMode) {
                                if (ctrl.visible) 0.96f else 0.34f
                            } else {
                                profile.opacity.coerceIn(0.22f, 0.96f)
                            },
                        )
                        .then(
                            if (editMode) {
                                Modifier
                                    .border(
                                        width = if (isSelected) 2.dp else 1.dp,
                                        color = if (isSelected) colors.accentPrimary else colors.statusDerp.copy(alpha = 0.72f),
                                        shape = RoundedCornerShape(14.dp),
                                    )
                                    .pointerInput(ctrl.id) {
                                        detectTapGestures(onTap = { selectedControlId = ctrl.id })
                                    }
                                    .pointerInput(ctrl.id, containerW, containerH) {
                                        detectDragGestures(
                                            onDragStart = { selectedControlId = ctrl.id },
                                            onDrag = { change, drag ->
                                                change.consume()
                                                val nx = latestCtrl.normX + drag.x / containerW
                                                val ny = latestCtrl.normY + drag.y / containerH
                                                latestOnProfile(
                                                    GamepadLayoutStore.updateControlPosition(latestProfile, latestCtrl.id, nx, ny),
                                                )
                                            },
                                        )
                                    }
                            } else {
                                Modifier
                            },
                        ),
                ) {
                    when (ctrl.kind) {
                        VirtualControlKind.STICK_LEFT -> VirtualThumbstick(
                            label = ctrl.label,
                            sizeDp = scaledW,
                            interactive = interactive,
                            onMoved = { vec ->
                                leftStick = vec
                                emit()
                            },
                        )
                        VirtualControlKind.STICK_RIGHT -> VirtualThumbstick(
                            label = ctrl.label,
                            sizeDp = scaledW,
                            interactive = interactive,
                            onMoved = { vec ->
                                rightStick = vec
                                emit()
                            },
                        )
                        VirtualControlKind.DPAD -> VirtualDpad(
                            sizeDp = scaledW,
                            interactive = interactive,
                            onDirChange = { bit, pressed -> setBit("${ctrl.id}-$bit", bit, pressed) },
                        )
                        VirtualControlKind.TRIGGER_LEFT -> PadControlPill(
                            label = ctrl.label,
                            widthDp = scaledW,
                            heightDp = scaledH,
                            interactive = interactive,
                            onPressChange = { p ->
                                leftTrigger = p
                                emit()
                            },
                        )
                        VirtualControlKind.TRIGGER_RIGHT -> PadControlPill(
                            label = ctrl.label,
                            widthDp = scaledW,
                            heightDp = scaledH,
                            interactive = interactive,
                            onPressChange = { p ->
                                rightTrigger = p
                                emit()
                            },
                        )
                        VirtualControlKind.GAMEPAD_BUTTON -> {
                            if (ctrl.label.length <= 2) {
                                PadControlCircle(
                                    label = ctrl.label,
                                    sizeDp = scaledW,
                                    interactive = interactive,
                                    onPressChange = { p -> setBit(ctrl.id, ctrl.code, p) },
                                )
                            } else {
                                PadControlPill(
                                    label = ctrl.label,
                                    widthDp = scaledW,
                                    heightDp = scaledH,
                                    interactive = interactive,
                                    onPressChange = { p -> setBit(ctrl.id, ctrl.code, p) },
                                )
                            }
                        }
                        VirtualControlKind.PC_KEY, VirtualControlKind.MOUSE_BUTTON -> PadControlPill(
                            label = ctrl.label,
                            widthDp = scaledW,
                            heightDp = scaledH,
                            accent = true,
                            interactive = interactive,
                            onPressChange = { p -> onKey(ctrl, p) },
                        )
                    }
                }
            }
        }

        // Bottom-center Layout Editor Control Bar
        if (editMode) {
            val selected = profile.controls.firstOrNull { it.id == selectedControlId }
            Column(
                modifier = Modifier
                    .align(if ((selected?.normY ?: 0f) > 0.55f) Alignment.TopCenter else Alignment.BottomCenter)
                    .padding(horizontal = 12.dp, vertical = 12.dp)
                    .widthIn(max = 720.dp)
                    .clip(RoundedCornerShape(14.dp))
                    .background(colors.hudGlass)
                    .border(1.dp, colors.accentPrimary, RoundedCornerShape(14.dp))
                    .verticalScroll(rememberScrollState())
                    .padding(horizontal = 14.dp, vertical = 10.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
                horizontalAlignment = Alignment.CenterHorizontally,
            ) {
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(6.dp),
                    verticalArrangement = Arrangement.spacedBy(6.dp),
                ) {
                    Text(
                        text = if (zh) "键位编辑模式 · 拖拽调整" else "Layout Editor · Drag controls",
                        color = colors.accentPrimary,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.align(Alignment.CenterVertically),
                    )
                    profiles.forEach { p ->
                        val active = p.id == profile.id
                        EditorChip(
                            label = GamepadLayoutStore.displayName(p, zh),
                            active = active,
                            onClick = { onSwitchProfile(p.id) },
                        )
                    }
                    EditorChip(
                        label = zh.tr("按键映射", "Map buttons"),
                        active = false,
                        onClick = { mapping = true },
                    )
                    EditorChip(
                        label = if (zh) "重置" else "Reset",
                        active = false,
                        onClick = onResetProfile,
                    )
                    EditorChip(
                        label = if (zh) "完成" else "Done",
                        active = true,
                        onClick = onExitEditMode,
                    )
                }

                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                    verticalArrangement = Arrangement.spacedBy(4.dp),
                ) {
                    if (selected != null) {
                        Text(
                            text = "${selected.label} ${"%.0f".format(selected.scale * 100)}%",
                            color = colors.textPrimary,
                            fontSize = 11.sp,
                            fontFamily = FontFamily.Monospace,
                            modifier = Modifier.align(Alignment.CenterVertically),
                        )
                        Slider(
                            value = selected.scale,
                            onValueChange = { s ->
                                onProfileChange(GamepadLayoutStore.updateControlScale(profile, selected.id, s))
                            },
                            valueRange = 0.65f..1.65f,
                            modifier = Modifier.width(110.dp),
                        )
                        EditorChip(
                            label = if (selected.visible) (if (zh) "隐藏该键" else "Hide") else (if (zh) "显示该键" else "Show"),
                            active = selected.visible,
                            onClick = {
                                onProfileChange(GamepadLayoutStore.toggleControlVisible(profile, selected.id))
                            },
                        )
                    }
                    Text(
                        text = if (zh) "透明 ${"%.0f".format(profile.opacity * 100)}%" else "Alpha ${"%.0f".format(profile.opacity * 100)}%",
                        color = colors.textSecondary,
                        fontSize = 11.sp,
                        fontFamily = FontFamily.Monospace,
                        modifier = Modifier.align(Alignment.CenterVertically),
                    )
                    Slider(
                        value = profile.opacity,
                        onValueChange = { a -> onProfileChange(profile.copy(opacity = a)) },
                        valueRange = 0.25f..0.95f,
                        modifier = Modifier.width(96.dp),
                    )
                }
            }
        }
    }
}

@Composable
private fun EditorChip(label: String, active: Boolean, onClick: () -> Unit) {
    val colors = LocalPrismColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (active) colors.accentSoft else colors.elevatedSurface)
            .border(1.dp, if (active) colors.accentPrimary else colors.hairlineBorder, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 9.dp, vertical = 5.dp),
    ) {
        Text(
            text = label,
            color = if (active) colors.accentPrimary else colors.textPrimary,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}

@Composable
private fun VirtualThumbstick(
    label: String,
    sizeDp: Dp,
    interactive: Boolean,
    onMoved: (Offset) -> Unit,
) {
    val colors = LocalPrismColors.current
    var knob by remember { mutableStateOf(Offset.Zero) }
    var active by remember { mutableStateOf(false) }

    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(sizeDp)
            .then(
                if (interactive) {
                    val latestOnMoved by rememberUpdatedState(onMoved)
                    Modifier.pointerInput(sizeDp) {
                        val radius = (size.width * 0.38f).coerceAtLeast(1f)
                        val center = Offset(size.width / 2f, size.height / 2f)
                        fun updateFor(pos: Offset) {
                            val raw = pos - center
                            val dist = hypot(raw.x, raw.y)
                            val clamped = if (dist > radius && dist > 0.001f) {
                                Offset(raw.x / dist * radius, raw.y / dist * radius)
                            } else {
                                raw
                            }
                            knob = clamped
                            latestOnMoved(Offset(clamped.x / radius, clamped.y / radius))
                        }
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = true)
                            down.consume()
                            active = true
                            updateFor(down.position)
                            try {
                                while (true) {
                                    val event = awaitPointerEvent()
                                    val change = event.changes.firstOrNull { it.id == down.id } ?: break
                                    if (!change.pressed) {
                                        change.consume()
                                        break
                                    }
                                    change.consume()
                                    updateFor(change.position)
                                }
                            } finally {
                                active = false
                                knob = Offset.Zero
                                latestOnMoved(Offset.Zero)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        Canvas(modifier = Modifier.fillMaxSize()) {
            val center = Offset(size.width / 2f, size.height / 2f)
            val outerR = size.minDimension * 0.47f
            val innerR = size.minDimension * 0.24f
            val knobCenter = center + knob

            // Outer translucent well + ring
            drawCircle(
                color = colors.hudGlass.copy(alpha = if (active) 0.62f else 0.44f),
                radius = outerR,
                center = center,
            )
            drawCircle(
                color = if (active) colors.accentPrimary.copy(alpha = 0.85f) else Color.White.copy(alpha = 0.22f),
                radius = outerR,
                center = center,
                style = Stroke(width = if (active) 2.5f else 1.5f),
            )

            // Subtle alignment crosshair
            val chLen = outerR * 0.35f
            drawLine(
                color = Color.White.copy(alpha = 0.14f),
                start = Offset(center.x - chLen, center.y),
                end = Offset(center.x + chLen, center.y),
                strokeWidth = 1.2f,
            )
            drawLine(
                color = Color.White.copy(alpha = 0.14f),
                start = Offset(center.x, center.y - chLen),
                end = Offset(center.x, center.y + chLen),
                strokeWidth = 1.2f,
            )

            // Tactile thumbstick cap with radial sheen
            drawCircle(
                brush = Brush.radialGradient(
                    colors = listOf(
                        colors.accentPrimary.copy(alpha = if (active) 0.96f else 0.78f),
                        colors.accentPrimary.copy(alpha = if (active) 0.68f else 0.48f),
                    ),
                    center = knobCenter,
                    radius = innerR,
                ),
                radius = innerR,
                center = knobCenter,
            )
            drawCircle(
                color = Color.White.copy(alpha = if (active) 0.55f else 0.28f),
                radius = innerR,
                center = knobCenter,
                style = Stroke(width = 1.6f),
            )
        }
        Text(
            text = label,
            fontSize = 10.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
            color = Color.White.copy(alpha = 0.86f),
        )
    }
}

/**
 * Compute an 8-way D-pad bitmask (bits 11=Up, 12=Down, 13=Left, 14=Right) from pointer
 * offset `(dx, dy)` relative to the D-pad center. Returns `0` inside `deadzonePx`.
 */
internal fun computeDpadMask(dx: Float, dy: Float, deadzonePx: Float): Int {
    val dist = hypot(dx, dy)
    if (dist < deadzonePx) return 0
    val deg = Math.toDegrees(atan2(dy.toDouble(), dx.toDouble()))
    var mask = 0
    if (deg in -157.5..-22.5) mask = mask or (1 shl 11) // Up
    if (deg in 22.5..157.5) mask = mask or (1 shl 12) // Down
    if (deg > 112.5 || deg < -112.5) mask = mask or (1 shl 13) // Left
    if (deg in -67.5..67.5) mask = mask or (1 shl 14) // Right
    return mask
}

@Composable
private fun VirtualDpad(
    sizeDp: Dp,
    interactive: Boolean,
    onDirChange: (bit: Int, pressed: Boolean) -> Unit,
) {
    val btnSize = sizeDp * 0.35f
    var activeMask by remember { mutableIntStateOf(0) }
    val latestOnDirChange by rememberUpdatedState(onDirChange)
    val dpadBits = remember { intArrayOf(11, 12, 13, 14) }

    Box(
        modifier = Modifier
            .size(sizeDp)
            .then(
                if (interactive) {
                    Modifier.pointerInput(sizeDp) {
                        val center = Offset(size.width / 2f, size.height / 2f)
                        val deadzone = size.width * 0.14f
                        fun applyMask(nextMask: Int) {
                            val prev = activeMask
                            if (prev == nextMask) return
                            activeMask = nextMask
                            for (bit in dpadBits) {
                                val wasOn = (prev and (1 shl bit)) != 0
                                val isOn = (nextMask and (1 shl bit)) != 0
                                if (wasOn != isOn) latestOnDirChange(bit, isOn)
                            }
                        }
                        awaitEachGesture {
                            val down = awaitFirstDown(requireUnconsumed = true)
                            down.consume()
                            applyMask(computeDpadMask(down.position.x - center.x, down.position.y - center.y, deadzone))
                            try {
                                while (true) {
                                    val event = awaitPointerEvent()
                                    val change = event.changes.firstOrNull { it.id == down.id } ?: break
                                    if (!change.pressed) {
                                        change.consume()
                                        break
                                    }
                                    change.consume()
                                    applyMask(computeDpadMask(change.position.x - center.x, change.position.y - center.y, deadzone))
                                }
                            } finally {
                                applyMask(0)
                            }
                        }
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        Box(modifier = Modifier.align(Alignment.TopCenter)) {
            PadIconKey(PrismIcons.ArrowUp, "Up", btnSize, pressed = (activeMask and (1 shl 11)) != 0)
        }
        Box(modifier = Modifier.align(Alignment.BottomCenter)) {
            PadIconKey(PrismIcons.ArrowDown, "Down", btnSize, pressed = (activeMask and (1 shl 12)) != 0)
        }
        Box(modifier = Modifier.align(Alignment.CenterStart)) {
            PadIconKey(PrismIcons.ArrowLeft, "Left", btnSize, pressed = (activeMask and (1 shl 13)) != 0)
        }
        Box(modifier = Modifier.align(Alignment.CenterEnd)) {
            PadIconKey(PrismIcons.ArrowRight, "Right", btnSize, pressed = (activeMask and (1 shl 14)) != 0)
        }
    }
}

@Composable
private fun PadIconKey(
    icon: ImageVector,
    contentDesc: String,
    sizeDp: Dp,
    pressed: Boolean,
) {
    val colors = LocalPrismColors.current
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(sizeDp)
            .clip(RoundedCornerShape(9.dp))
            .background(if (pressed) colors.accentPrimary.copy(alpha = 0.85f) else colors.hudGlass.copy(alpha = 0.62f))
            .border(
                width = 1.dp,
                color = if (pressed) Color.White.copy(alpha = 0.7f) else colors.hairlineBorder,
                shape = RoundedCornerShape(9.dp),
            ),
    ) {
        Icon(
            imageVector = icon,
            contentDescription = contentDesc,
            tint = if (pressed) Color.White else colors.textPrimary,
            modifier = Modifier.size(16.dp),
        )
    }
}

@Composable
private fun PadControlCircle(
    label: String,
    sizeDp: Dp,
    interactive: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val colors = LocalPrismColors.current
    var pressed by remember { mutableStateOf(false) }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(sizeDp)
            .clip(CircleShape)
            .background(if (pressed) colors.accentPrimary.copy(alpha = 0.88f) else colors.hudGlass.copy(alpha = 0.64f))
            .border(
                width = if (pressed) 1.8.dp else 1.2.dp,
                color = if (pressed) Color.White.copy(alpha = 0.85f) else colors.accentPrimary.copy(alpha = 0.78f),
                shape = CircleShape,
            )
            .then(
                if (interactive) {
                    val latestPress by rememberUpdatedState(onPressChange)
                    Modifier.pointerInput(label) {
                        detectTapGestures(
                            onPress = {
                                pressed = true
                                try {
                                    latestPress(true)
                                    tryAwaitRelease()
                                } finally {
                                    pressed = false
                                    latestPress(false)
                                }
                            },
                        )
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        Text(
            text = label,
            fontSize = 13.5.sp,
            fontWeight = FontWeight.Bold,
            fontFamily = FontFamily.Monospace,
            color = if (pressed) Color.White else colors.textPrimary,
        )
    }
}

@Composable
private fun PadControlPill(
    label: String,
    widthDp: Dp,
    heightDp: Dp,
    accent: Boolean = false,
    interactive: Boolean,
    onPressChange: (Boolean) -> Unit,
) {
    val colors = LocalPrismColors.current
    var pressed by remember { mutableStateOf(false) }
    Box(
        contentAlignment = Alignment.Center,
        modifier = Modifier
            .size(width = widthDp, height = heightDp)
            .clip(RoundedCornerShape(10.dp))
            .background(
                when {
                    pressed -> colors.accentPrimary.copy(alpha = 0.88f)
                    accent -> colors.accentSoft
                    else -> colors.hudGlass.copy(alpha = 0.64f)
                },
            )
            .border(
                width = 1.dp,
                color = when {
                    pressed -> Color.White.copy(alpha = 0.8f)
                    accent -> colors.accentPrimary.copy(alpha = 0.85f)
                    else -> colors.hairlineBorder
                },
                shape = RoundedCornerShape(10.dp),
            )
            .then(
                if (interactive) {
                    val latestPress by rememberUpdatedState(onPressChange)
                    Modifier.pointerInput(label) {
                        detectTapGestures(
                            onPress = {
                                pressed = true
                                try {
                                    latestPress(true)
                                    tryAwaitRelease()
                                } finally {
                                    pressed = false
                                    latestPress(false)
                                }
                            },
                        )
                    }
                } else {
                    Modifier
                },
            ),
    ) {
        Text(
            text = label,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.SemiBold,
            fontFamily = FontFamily.Monospace,
            color = if (pressed) Color.White else colors.textPrimary,
        )
    }
}
