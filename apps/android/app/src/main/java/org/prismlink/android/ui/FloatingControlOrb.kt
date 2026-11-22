package org.prismlink.android.ui

import android.content.Context
import android.hardware.input.InputManager
import android.view.InputDevice
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import org.prismlink.android.TouchControlMode
import kotlin.math.roundToInt

data class HardwarePeripheralState(
    val hasHardwareGamepad: Boolean,
    val hasExternalMouseOrKeyboard: Boolean,
)

/**
 * Live Android `InputManager` listener detecting physical Bluetooth/USB gamepads and external
 * mouse/keyboard so virtual touch overlays automatically hide when hardware peripherals are used.
 */
@Composable
fun rememberHardwarePeripheralState(): State<HardwarePeripheralState> {
    val context = LocalContext.current
    val state = remember { mutableStateOf(scanPeripherals(context)) }

    DisposableEffect(context) {
        val im = context.getSystemService(Context.INPUT_SERVICE) as? InputManager
        val listener = object : InputManager.InputDeviceListener {
            override fun onInputDeviceAdded(deviceId: Int) {
                state.value = scanPeripherals(context)
            }

            override fun onInputDeviceRemoved(deviceId: Int) {
                state.value = scanPeripherals(context)
            }

            override fun onInputDeviceChanged(deviceId: Int) {
                state.value = scanPeripherals(context)
            }
        }
        im?.registerInputDeviceListener(listener, null)
        onDispose {
            im?.unregisterInputDeviceListener(listener)
        }
    }
    return state
}

private fun scanPeripherals(context: Context): HardwarePeripheralState {
    val im = context.getSystemService(Context.INPUT_SERVICE) as? InputManager
        ?: return HardwarePeripheralState(false, false)
    var hasGamepad = false
    var hasMouseKb = false
    for (id in im.inputDeviceIds) {
        val dev = im.getInputDevice(id) ?: continue
        if (dev.isVirtual) continue
        val src = dev.sources
        if ((src and InputDevice.SOURCE_GAMEPAD) == InputDevice.SOURCE_GAMEPAD ||
            (src and InputDevice.SOURCE_JOYSTICK) == InputDevice.SOURCE_JOYSTICK
        ) {
            hasGamepad = true
        }
        if ((src and InputDevice.SOURCE_MOUSE) == InputDevice.SOURCE_MOUSE ||
            ((src and InputDevice.SOURCE_KEYBOARD) == InputDevice.SOURCE_KEYBOARD &&
                dev.keyboardType == InputDevice.KEYBOARD_TYPE_ALPHABETIC &&
                dev.isExternal)
        ) {
            hasMouseKb = true
        }
    }
    return HardwarePeripheralState(hasGamepad, hasMouseKb)
}

/**
 * Draggable translucent floating control orb that stays out of the way of gameplay/office content
 * and expands on tap into a concise capsule menu.
 */
@Composable
fun FloatingControlOrb(
    touchMode: TouchControlMode,
    onToggleTouchMode: () -> Unit,
    showGamepad: Boolean,
    onToggleGamepad: () -> Unit,
    micEnabled: Boolean,
    onToggleMic: () -> Unit,
    onToggleKeyboardDictation: () -> Unit,
    onPushClipboard: () -> Unit,
    onSendEscape: () -> Unit,
    onDisconnect: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    var expanded by remember { mutableStateOf(false) }
    var offsetX by remember { mutableFloatStateOf(24f) }
    var offsetY by remember { mutableFloatStateOf(160f) }

    Box(
        modifier = modifier
            .offset { IntOffset(offsetX.roundToInt(), offsetY.roundToInt()) },
    ) {
        if (!expanded) {
            Box(
                modifier = Modifier
                    .size(46.dp)
                    .clip(CircleShape)
                    .background(colors.hudGlass.copy(alpha = 0.72f))
                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.65f), CircleShape)
                    .pointerInput(Unit) {
                        detectDragGestures { change, dragAmount ->
                            change.consume()
                            offsetX = (offsetX + dragAmount.x).coerceAtLeast(8f)
                            offsetY = (offsetY + dragAmount.y).coerceAtLeast(16f)
                        }
                    }
                    .clickable { expanded = true },
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = "◆",
                    color = colors.accentPrimary,
                    fontSize = 16.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        } else {
            Column(
                modifier = Modifier
                    .background(colors.hudGlass, RoundedCornerShape(14.dp))
                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(14.dp))
                    .padding(12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                Row(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        text = "◆ PrismLink",
                        color = colors.textPrimary,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    OrbChip(
                        label = "✕",
                        active = false,
                        onClick = { expanded = false },
                    )
                }

                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    OrbChip(
                        label = if (touchMode == TouchControlMode.Trackpad) "触控板" else "直点",
                        active = true,
                        onClick = onToggleTouchMode,
                    )
                    OrbChip(
                        label = if (showGamepad) "隐藏手柄" else "虚拟手柄",
                        active = showGamepad,
                        onClick = onToggleGamepad,
                    )
                    OrbChip(
                        label = if (micEnabled) "麦:开" else "麦:关",
                        active = micEnabled,
                        onClick = onToggleMic,
                    )
                }

                Row(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                    OrbChip(label = "键盘 / 语音", active = false, onClick = {
                        expanded = false
                        onToggleKeyboardDictation()
                    })
                    OrbChip(label = "剪贴板", active = false, onClick = {
                        expanded = false
                        onPushClipboard()
                    })
                    OrbChip(label = "Esc", active = false, onClick = onSendEscape)
                    OrbChip(
                        label = "断开",
                        active = false,
                        danger = true,
                        onClick = {
                            expanded = false
                            onDisconnect()
                        },
                    )
                }
            }
        }
    }
}

@Composable
private fun OrbChip(
    label: String,
    active: Boolean,
    danger: Boolean = false,
    onClick: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val bg = when {
        danger -> colors.statusDanger.copy(alpha = 0.2f)
        active -> colors.accentSoft
        else -> colors.elevatedSurface.copy(alpha = 0.85f)
    }
    val fg = when {
        danger -> colors.statusDanger
        active -> colors.accentPrimary
        else -> colors.textPrimary
    }
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(bg)
            .border(1.dp, if (active) colors.accentPrimary else colors.hairlineBorder, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 10.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center,
    ) {
        Text(
            text = label,
            color = fg,
            fontSize = 11.5.sp,
            fontWeight = FontWeight.Medium,
        )
    }
}
