package com.crackrammer.prismlink.ui

import android.content.Context
import android.hardware.input.InputManager
import android.view.InputDevice
import androidx.compose.animation.core.Spring
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.spring
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.detectDragGestures
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.displayCutoutPadding
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.SideEffect
import androidx.activity.compose.BackHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.runtime.State
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableFloatStateOf
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.alpha
import androidx.compose.ui.draw.clip
import kotlinx.coroutines.delay
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.layout.onSizeChanged
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.IntSize
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.TouchControlMode
import kotlin.math.roundToInt

data class HardwarePeripheralState(
    val hasHardwareGamepad: Boolean,
    val hasExternalMouseOrKeyboard: Boolean,
)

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

private data class OrbTileDef(
    val icon: ImageVector,
    val label: String,
    val active: Boolean = false,
    val badgeCount: Int = 0,
    val onClick: () -> Unit,
)

/**
 * Spring edge-snapping floating control orb expanding into a clean 4-column frosted icon-tile deck.
 */
@Composable
fun FloatingControlOrb(
    zh: Boolean,
    onExpanded: (Boolean) -> Unit,
    showPointer: Boolean,
    onTogglePointer: () -> Unit,
    onOptions: () -> Unit,
    touchMode: TouchControlMode,
    onToggleTouchMode: () -> Unit,
    showGamepad: Boolean,
    onToggleGamepad: () -> Unit,
    editGamepadLayout: Boolean,
    onToggleEditGamepadLayout: () -> Unit,
    micEnabled: Boolean,
    onToggleMic: () -> Unit,
    showPcKeyboard: Boolean,
    onTogglePcKeyboard: () -> Unit,
    onPushClipboard: () -> Unit,
    showWhiteboard: Boolean,
    onToggleWhiteboard: () -> Unit,
    chatUnread: Int,
    onOpenChat: () -> Unit,
    onOpenFiles: () -> Unit,
    onOpenControls: () -> Unit,
    onSendEscape: () -> Unit,
    onDisconnect: () -> Unit,
    isAndroidHost: Boolean = false,
    onAndroidNavAction: ((String) -> Unit)? = null,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    val density = LocalDensity.current
    var expanded by remember { mutableStateOf(false) }
    BackHandler(enabled = expanded) { expanded = false }
    SideEffect { onExpanded(expanded) }
    var dragging by remember { mutableStateOf(false) }
    var interactionNonce by remember { mutableIntStateOf(0) }
    var idleDimmed by remember { mutableStateOf(false) }
    var targetX by remember { mutableFloatStateOf(-1f) }
    var targetY by remember { mutableFloatStateOf(-1f) }
    var panelSize by remember { mutableStateOf(IntSize.Zero) }

    LaunchedEffect(expanded, dragging, chatUnread, interactionNonce) {
        idleDimmed = false
        if (!expanded && !dragging && chatUnread == 0) {
            delay(4000L)
            idleDimmed = true
        }
    }
    val orbAlpha by animateFloatAsState(
        targetValue = if (idleDimmed) 0.45f else 1f,
        label = "orbAlpha",
    )

    BoxWithConstraints(
        modifier = modifier
            .fillMaxSize()
            .displayCutoutPadding(),
    ) {
        val marginPx = with(density) { 12.dp.toPx() }
        val orbPx = with(density) { 48.dp.toPx() }
        val maxW = constraints.maxWidth.coerceAtLeast(1).toFloat()
        val maxH = constraints.maxHeight.coerceAtLeast(1).toFloat()
        val orbMaxX = (maxW - orbPx - marginPx).coerceAtLeast(marginPx)
        val orbMaxY = (maxH - orbPx - marginPx).coerceAtLeast(marginPx)

        if (targetX < 0f) targetX = marginPx
        if (targetY < 0f) targetY = (maxH * 0.28f).coerceIn(marginPx, orbMaxY)

        val animX by animateFloatAsState(
            targetValue = targetX.coerceIn(marginPx, orbMaxX),
            animationSpec = if (dragging) {
                spring(stiffness = Spring.StiffnessHigh)
            } else {
                spring(dampingRatio = Spring.DampingRatioMediumBouncy, stiffness = Spring.StiffnessMediumLow)
            },
            label = "orbX",
        )
        val animY by animateFloatAsState(
            targetValue = targetY.coerceIn(marginPx, orbMaxY),
            animationSpec = spring(stiffness = Spring.StiffnessHigh),
            label = "orbY",
        )

        if (!expanded) {
            Box(
                modifier = Modifier
                    .offset { IntOffset(animX.roundToInt(), animY.roundToInt()) }
                    .alpha(orbAlpha)
                    .size(48.dp)
                    .clip(CircleShape)
                    .background(colors.hudGlass)
                    .border(
                        1.5.dp,
                        if (chatUnread > 0) colors.statusDerp else colors.accentPrimary.copy(alpha = 0.85f),
                        CircleShape,
                    )
                    .pointerInput(orbMaxX, orbMaxY, marginPx) {
                        detectDragGestures(
                            onDragStart = {
                                dragging = true
                                interactionNonce++
                            },
                            onDragCancel = {
                                dragging = false
                                interactionNonce++
                                val snapRight = targetX > (marginPx + orbMaxX) * 0.5f
                                targetX = if (snapRight) orbMaxX else marginPx
                            },
                            onDragEnd = {
                                dragging = false
                                interactionNonce++
                                val snapRight = targetX > (marginPx + orbMaxX) * 0.5f
                                targetX = if (snapRight) orbMaxX else marginPx
                            },
                            onDrag = { change, dragAmount ->
                                change.consume()
                                targetX = (targetX + dragAmount.x).coerceIn(marginPx, orbMaxX)
                                targetY = (targetY + dragAmount.y).coerceIn(marginPx, orbMaxY)
                            },
                        )
                    }
                    .semantics { contentDescription = zh.tr("快捷控制中心", "Quick controls") }
                    .clickable {
                        interactionNonce++
                        expanded = true
                    },
                contentAlignment = Alignment.Center,
            ) {
                PrismLinkMark(size = 26.dp)
                if (chatUnread > 0) {
                    Box(
                        modifier = Modifier
                            .align(Alignment.TopEnd)
                            .padding(3.dp)
                            .size(16.dp)
                            .clip(CircleShape)
                            .background(colors.statusDerp),
                        contentAlignment = Alignment.Center,
                    ) {
                        Text(
                            text = if (chatUnread > 9) "9+" else "$chatUnread",
                            color = Color.White,
                            fontSize = 9.sp,
                            fontWeight = FontWeight.Bold,
                        )
                    }
                }
            }
        } else {
            val estW = if (panelSize.width > 0) panelSize.width.toFloat() else with(density) { 368.dp.toPx() }
            val estH = if (panelSize.height > 0) panelSize.height.toFloat() else with(density) { 310.dp.toPx() }
            val panelX = animX.coerceIn(marginPx, (maxW - estW - marginPx).coerceAtLeast(marginPx))
            val panelY = animY.coerceIn(marginPx, (maxH - estH - marginPx).coerceAtLeast(marginPx))

            val quickTiles = listOf(
                OrbTileDef(PrismIcons.Monitor, zh.tr("画质方向", "Quality")) {
                    expanded = false
                    onOptions()
                },
                OrbTileDef(PrismIcons.Touchpad, touchMode.label(zh), active = true, onClick = onToggleTouchMode),
                OrbTileDef(
                    icon = PrismIcons.Keyboard,
                    label = if (zh) "键盘输入" else "Keyboard",
                    active = showPcKeyboard,
                    onClick = {
                        expanded = false
                        onTogglePcKeyboard()
                    },
                ),
                OrbTileDef(
                    icon = PrismIcons.Gamepad,
                    label = if (zh) "游戏按键" else "Game keys",
                    active = showGamepad,
                    onClick = { expanded = false; onToggleGamepad() },
                ),
                OrbTileDef(
                    icon = if (micEnabled) PrismIcons.Mic else PrismIcons.MicOff,
                    label = if (micEnabled) (if (zh) "麦:开" else "Mic On") else (if (zh) "麦:关" else "Mic Off"),
                    active = micEnabled,
                    onClick = onToggleMic,
                ),
                OrbTileDef(
                    icon = PrismIcons.Clipboard,
                    label = if (zh) "推剪贴板" else "Clipboard",
                    onClick = {
                        expanded = false
                        onPushClipboard()
                    },
                ),
                OrbTileDef(PrismIcons.ArrowForward, zh.tr("鼠标指针", "Pointer"), active = showPointer, onClick = onTogglePointer),
                OrbTileDef(
                    icon = PrismIcons.ArrowLeft,
                    label = if (isAndroidHost) (if (zh) "返回" else "Back") else "Esc",
                    onClick = {
                        if (isAndroidHost && onAndroidNavAction != null) onAndroidNavAction("android_back")
                        else onSendEscape()
                    },
                ),
            )
            val toolTiles = listOf(
                OrbTileDef(
                    icon = PrismIcons.Edit,
                    label = if (zh) "按键映射" else "Mapping",
                    active = editGamepadLayout,
                    onClick = {
                        expanded = false
                        onToggleEditGamepadLayout()
                    },
                ),
                OrbTileDef(
                    icon = PrismIcons.Draw,
                    label = if (zh) "屏幕标注" else "Annotate",
                    active = showWhiteboard,
                    onClick = {
                        expanded = false
                        onToggleWhiteboard()
                    },
                ),
                OrbTileDef(
                    icon = PrismIcons.Chat,
                    label = if (zh) "会话聊天" else "Chat",
                    badgeCount = chatUnread,
                    onClick = {
                        expanded = false
                        onOpenChat()
                    },
                ),
                OrbTileDef(
                    icon = PrismIcons.Folder,
                    label = if (zh) "远端文件" else "Files",
                    onClick = {
                        expanded = false
                        onOpenFiles()
                    },
                ),
                OrbTileDef(
                    icon = PrismIcons.Sliders,
                    label = if (zh) "显示电源" else "Display",
                    onClick = {
                        expanded = false
                        onOpenControls()
                    },
                ),
            )

            Column(
                modifier = Modifier
                    .offset { IntOffset(panelX.roundToInt(), panelY.roundToInt()) }
                    .onSizeChanged { panelSize = it }
                    .widthIn(min = 300.dp, max = 380.dp)
                    .clip(RoundedCornerShape(18.dp))
                    .background(colors.hudGlass)
                    .border(1.dp, colors.hairlineBorder, RoundedCornerShape(18.dp))
                    .verticalScroll(rememberScrollState())
                    .padding(14.dp),
                verticalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        PrismLinkMark(size = 20.dp)
                        Text(
                            text = if (zh) "快捷控制中心" else "Quick Controls",
                            color = colors.textPrimary,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Box(
                        modifier = Modifier
                            .size(30.dp)
                            .clip(CircleShape)
                            .background(colors.elevatedSurface)
                            .clickable { expanded = false },
                        contentAlignment = Alignment.Center,
                    ) {
                        Icon(
                            imageVector = PrismIcons.Close,
                            contentDescription = if (zh) "收起" else "Collapse",
                            tint = colors.textSecondary,
                            modifier = Modifier.size(15.dp),
                        )
                    }
                }

                if (isAndroidHost && onAndroidNavAction != null) {
                    Text(
                        text = if (zh) "手机导航键" else "Android Navigation",
                        color = colors.textMuted,
                        fontSize = 10.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        listOf(
                            "android_back" to (if (zh) "返回" else "Back"),
                            "android_home" to (if (zh) "主页" else "Home"),
                            "android_recents" to (if (zh) "多任务" else "Recents"),
                            "android_notifications" to (if (zh) "通知栏" else "Shade"),
                            "android_toggle_screen_off" to (if (zh) "息屏" else "Screen"),
                        ).forEach { (action, label) ->
                            Box(
                                contentAlignment = Alignment.Center,
                                modifier = Modifier
                                    .weight(1f)
                                    .clip(RoundedCornerShape(9.dp))
                                    .background(colors.accentSoft)
                                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.55f), RoundedCornerShape(9.dp))
                                    .clickable { onAndroidNavAction(action) }
                                    .padding(vertical = 7.dp, horizontal = 2.dp),
                            ) {
                                Text(
                                    text = label,
                                    color = colors.accentPrimary,
                                    fontSize = 10.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                        }
                    }
                }

                // Section 1: Quick Actions
                Text(
                    text = if (zh) "常用操作" else "Quick Actions",
                    color = colors.textMuted,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                quickTiles.chunked(4).forEach { rowTiles ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        rowTiles.forEach { tile ->
                            OrbActionTile(tile = tile, modifier = Modifier.weight(1f))
                        }
                        repeat(4 - rowTiles.size) {
                            Spacer(modifier = Modifier.weight(1f))
                        }
                    }
                }

                // Section 2: Tools & System
                Text(
                    text = if (zh) "工具与系统" else "Tools & System",
                    color = colors.textMuted,
                    fontSize = 10.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                toolTiles.chunked(4).forEach { rowTiles ->
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        rowTiles.forEach { tile ->
                            OrbActionTile(tile = tile, modifier = Modifier.weight(1f))
                        }
                        repeat(4 - rowTiles.size) {
                            Spacer(modifier = Modifier.weight(1f))
                        }
                    }
                }

                HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

                // Disconnect Footer Bar
                Row(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(11.dp))
                        .background(colors.statusDanger.copy(alpha = 0.16f))
                        .border(1.dp, colors.statusDanger.copy(alpha = 0.4f), RoundedCornerShape(11.dp))
                        .clickable {
                            expanded = false
                            onDisconnect()
                        }
                        .padding(vertical = 9.dp, horizontal = 12.dp),
                    horizontalArrangement = Arrangement.Center,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Icon(
                        imageVector = PrismIcons.Power,
                        contentDescription = null,
                        tint = colors.statusDanger,
                        modifier = Modifier.size(15.dp),
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = if (zh) "断开远控连接" else "Disconnect Session",
                        color = colors.statusDanger,
                        fontSize = 12.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
        }
    }
}

@Composable
private fun OrbActionTile(
    tile: OrbTileDef,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(if (tile.active) colors.accentSoft else colors.elevatedSurface.copy(alpha = 0.72f))
            .border(
                width = 1.dp,
                color = if (tile.active) colors.accentPrimary else colors.hairlineBorder,
                shape = RoundedCornerShape(12.dp),
            )
            .clickable(onClick = tile.onClick)
            .padding(vertical = 9.dp, horizontal = 4.dp),
        contentAlignment = Alignment.Center,
    ) {
        Column(
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(4.dp),
        ) {
            Icon(
                imageVector = tile.icon,
                contentDescription = tile.label,
                tint = if (tile.active) colors.accentPrimary else colors.textPrimary,
                modifier = Modifier.size(18.dp),
            )
            Text(
                text = tile.label,
                color = if (tile.active) colors.accentPrimary else colors.textSecondary,
                fontSize = 10.5.sp,
                fontWeight = if (tile.active) FontWeight.SemiBold else FontWeight.Medium,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center,
            )
        }
        if (tile.badgeCount > 0) {
            Box(
                modifier = Modifier
                    .align(Alignment.TopEnd)
                    .padding(4.dp)
                    .size(14.dp)
                    .clip(CircleShape)
                    .background(colors.statusDerp),
                contentAlignment = Alignment.Center,
            ) {
                Text(
                    text = if (tile.badgeCount > 9) "9+" else "${tile.badgeCount}",
                    color = Color.White,
                    fontSize = 8.sp,
                    fontWeight = FontWeight.Bold,
                )
            }
        }
    }
}
