package com.crackrammer.prismlink.ui.stream

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PrismIcons
import uniffi.prismlink_client_ffi.AndroidDisplayInfo
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient

@Composable
internal fun WhiteboardToolstrip(
    zh: Boolean,
    laserMode: Boolean,
    onToggleLaserMode: () -> Unit,
    colorsList: List<UInt>,
    selectedColorIdx: Int,
    onSelectColor: (Int) -> Unit,
    onUndo: () -> Unit,
    onClear: () -> Unit,
    onClose: () -> Unit,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    Row(
        modifier = modifier
            .clip(RoundedCornerShape(12.dp))
            .background(colors.hudGlass)
            .border(1.dp, colors.accentPrimary, RoundedCornerShape(12.dp))
            .padding(horizontal = 10.dp, vertical = 6.dp),
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        TextButton(onClick = onToggleLaserMode) {
            Text(
                if (laserMode) (if (zh) "激光笔" else "Laser") else (if (zh) "画笔" else "Pen"),
                fontSize = 11.5.sp,
            )
        }
        colorsList.forEachIndexed { idx, argb ->
            Box(
                modifier = Modifier
                    .size(20.dp)
                    .clip(CircleShape)
                    .background(Color(argb.toInt()))
                    .border(if (selectedColorIdx == idx) 2.dp else 1.dp, Color.White, CircleShape)
                    .clickable { onSelectColor(idx) },
            )
        }
        IconButton(modifier = Modifier.size(32.dp), onClick = onUndo) {
            Icon(
                PrismIcons.Undo,
                contentDescription = if (zh) "撤销" else "Undo",
                tint = colors.textPrimary,
                modifier = Modifier.size(16.dp),
            )
        }
        IconButton(modifier = Modifier.size(32.dp), onClick = onClear) {
            Icon(
                PrismIcons.Trash,
                contentDescription = if (zh) "清屏" else "Clear",
                tint = colors.statusDanger,
                modifier = Modifier.size(16.dp),
            )
        }
        IconButton(modifier = Modifier.size(32.dp), onClick = onClose) {
            Icon(
                PrismIcons.Close,
                contentDescription = if (zh) "关闭" else "Close",
                tint = colors.textSecondary,
                modifier = Modifier.size(16.dp),
            )
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
internal fun StreamControlsSheet(
    zh: Boolean,
    client: PrismLinkAndroidClient,
    sessionSettings: AndroidClientSettings,
    displays: List<AndroidDisplayInfo>,
    activeDisplayId: Int,
    onSelectDisplay: (Int) -> Unit,
    activeVirtualDisplayId: UInt?,
    hostAudioMuted: Boolean,
    onToggleHostAudioMute: () -> Unit,
    privacyOn: Boolean,
    isAndroidHost: Boolean,
    effectiveViewOnly: Boolean,
    allowRemotePower: Boolean,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val ctrlSheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    var confirmPowerAction by remember { mutableStateOf<String?>(null) }

    ModalBottomSheet(
        onDismissRequest = {
            confirmPowerAction = null
            onDismiss()
        },
        sheetState = ctrlSheetState,
        containerColor = colors.cardSurface,
        contentColor = colors.textPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 18.dp, vertical = 6.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = if (zh) "显示、隐私、音频与电源" else "Display, Privacy, Audio & Power",
                fontSize = 16.sp,
                fontWeight = FontWeight.Bold,
            )

            if (displays.isNotEmpty()) {
                Text(if (zh) "切换显示器" else "Switch Display", fontSize = 12.sp, color = colors.textSecondary)
                LazyRow(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    items(displays, key = { it.displayId.toInt() }) { d ->
                        val selected = d.displayId.toInt() == activeDisplayId
                        OutlinedButton(
                            enabled = !effectiveViewOnly,
                            onClick = {
                                onSelectDisplay(d.displayId.toInt())
                                client.switchDisplay(d.displayId)
                            },
                            colors = if (selected) ButtonDefaults.outlinedButtonColors(containerColor = colors.accentSoft)
                            else ButtonDefaults.outlinedButtonColors(),
                        ) {
                            Text("${d.name} (${d.width}×${d.height})", fontSize = 12.sp)
                        }
                    }
                }
            }

            // Virtual Display & Host Audio Mute (M2 FFI parity)
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                OutlinedButton(
                    enabled = !effectiveViewOnly,
                    onClick = {
                        if (activeVirtualDisplayId != null) {
                            client.destroyVirtualDisplay(activeVirtualDisplayId)
                        } else {
                            client.createVirtualDisplay(
                                sessionSettings.width.toUInt(),
                                sessionSettings.height.toUInt(),
                                sessionSettings.fps.toUInt(),
                            )
                        }
                    },
                ) {
                    Text(
                        if (activeVirtualDisplayId != null) (if (zh) "销毁虚拟屏" else "Destroy Virtual Display")
                        else (if (zh) "创建虚拟显示器" else "Create Virtual Display"),
                        fontSize = 12.sp,
                    )
                }
                OutlinedButton(
                    enabled = !effectiveViewOnly,
                    onClick = onToggleHostAudioMute,
                ) {
                    Text(
                        if (hostAudioMuted) (if (zh) "取消静音主机" else "Unmute Host")
                        else (if (zh) "静音主机扬声器" else "Mute Host"),
                        fontSize = 12.sp,
                    )
                }
                OutlinedButton(
                    enabled = !effectiveViewOnly,
                    onClick = { client.setPrivacyMode(!privacyOn, false) },
                ) {
                    Icon(PrismIcons.EyeOff, contentDescription = null, modifier = Modifier.size(14.dp))
                    Spacer(modifier = Modifier.width(5.dp))
                    Text(
                        if (privacyOn) (if (zh) "关闭隐私黑屏" else "Disable Privacy")
                        else (if (zh) "开启隐私黑屏" else "Privacy Screen"),
                        fontSize = 12.sp,
                    )
                }
            }

            if (isAndroidHost) {
                Text(if (zh) "Android 导航与设备控制" else "Android Navigation & Device", fontSize = 12.sp, color = colors.textSecondary)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    listOf(
                        "android_back" to (if (zh) "返回" else "Back"),
                        "android_home" to (if (zh) "主页" else "Home"),
                        "android_recents" to (if (zh) "多任务" else "Recents"),
                        "android_notifications" to (if (zh) "通知栏" else "Shade"),
                        "android_volume_down" to (if (zh) "音量 -" else "Vol -"),
                        "android_volume_up" to (if (zh) "音量 +" else "Vol +"),
                        "android_power" to (if (zh) "电源 / 锁屏" else "Power"),
                        "android_toggle_screen_off" to (if (zh) "息屏投屏开关" else "Toggle Screen Off"),
                    ).forEach { (action, label) ->
                        OutlinedButton(
                            enabled = !effectiveViewOnly,
                            onClick = { client.sendSpecialKey(action) },
                        ) {
                            Text(label, fontSize = 12.sp)
                        }
                    }
                }
            } else {
                Text(if (zh) "快捷系统组合键" else "System Shortcuts", fontSize = 12.sp, color = colors.textSecondary)
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                    verticalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(enabled = !effectiveViewOnly, onClick = { client.sendSpecialKey("ctrl_alt_del") }) {
                        Text("Ctrl+Alt+Del", fontSize = 12.sp)
                    }
                    OutlinedButton(enabled = !effectiveViewOnly, onClick = { client.sendSpecialKey("alt_f4") }) {
                        Text("Alt+F4", fontSize = 12.sp)
                    }
                    OutlinedButton(enabled = !effectiveViewOnly, onClick = { client.sendSpecialKey("win_key") }) {
                        Text("Win", fontSize = 12.sp)
                    }
                }
            }

            Text(
                if (zh) "远端电源控制（双击确认）" else "Remote Power (tap twice to confirm)",
                fontSize = 12.sp,
                color = colors.textSecondary,
            )
            FlowRow(
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp),
            ) {
                listOf(
                    "lock" to (if (zh) "锁屏" else "Lock"),
                    "sleep" to (if (zh) "睡眠" else "Sleep"),
                    "restart" to (if (zh) "重启" else "Restart"),
                    "shutdown" to (if (zh) "关机" else "Shutdown"),
                ).forEach { (act, lbl) ->
                    val armed = confirmPowerAction == act
                    OutlinedButton(
                        enabled = !effectiveViewOnly && allowRemotePower,
                        onClick = {
                            if (!armed) {
                                confirmPowerAction = act
                            } else {
                                confirmPowerAction = null
                                client.sendRemotePower(act, false)
                            }
                        },
                    ) {
                        Text(
                            if (armed) (if (zh) "确认$lbl?" else "Confirm?") else lbl,
                            color = if (armed) colors.statusDanger else colors.textPrimary,
                            fontSize = 12.sp,
                        )
                    }
                }
            }

            Spacer(modifier = Modifier.height(10.dp))
        }
    }
}
