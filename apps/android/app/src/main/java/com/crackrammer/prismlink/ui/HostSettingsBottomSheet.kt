package com.crackrammer.prismlink.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Switch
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
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.SavedHostItem
import com.crackrammer.prismlink.StreamOrientation
import com.crackrammer.prismlink.TouchControlMode

@OptIn(ExperimentalMaterial3Api::class, ExperimentalLayoutApi::class)
@Composable
fun HostSettingsBottomSheet(
    host: SavedHostItem,
    zh: Boolean,
    formatEndpoint: (String) -> String,
    onDismiss: () -> Unit,
    onSave: (SavedHostItem) -> Unit,
    globalSettings: AndroidClientSettings = AndroidClientSettings(),
) {
    val colors = LocalPrismColors.current
    val sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true)

    var nameDraft by remember(host.id) { mutableStateOf(host.displayName) }
    var addrDraft by remember(host.id) { mutableStateOf(host.tcpAddr) }
    var udpDraft by remember(host.id) { mutableStateOf(host.udpPort.toString()) }
    var wolDraft by remember(host.id) { mutableStateOf(host.wolMac.orEmpty()) }
    var relayDraft by remember(host.id) { mutableStateOf(host.relayServer.orEmpty()) }

    var autoUnlock by remember(host.id) { mutableStateOf(host.autoUnlockOnConnect) }
    var ovWidth by remember(host.id) { mutableStateOf(host.overrideWidth) }
    var ovHeight by remember(host.id) { mutableStateOf(host.overrideHeight) }
    var ovFps by remember(host.id) { mutableStateOf(host.overrideFps) }
    var ovCodec by remember(host.id) { mutableStateOf(host.overrideCodec) }
    var ovBitrate by remember(host.id) { mutableStateOf(host.overrideBitrateMbps) }
    var ovOrientation by remember(host.id) { mutableStateOf(host.overrideOrientation) }
    var ovTouchMode by remember(host.id) { mutableStateOf(host.overrideTouchMode) }
    var ovChroma444 by remember(host.id) { mutableStateOf(host.overrideChroma444) }

    ModalBottomSheet(
        onDismissRequest = onDismiss,
        sheetState = sheetState,
        containerColor = colors.cardSurface,
        contentColor = colors.textPrimary,
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .navigationBarsPadding()
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp, vertical = 4.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            // Sheet Title Header
            Row(
                modifier = Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                    Text(
                        text = host.displayName,
                        color = colors.textPrimary,
                        fontSize = 17.sp,
                        fontWeight = FontWeight.Bold,
                    )
                    Text(
                        text = buildString {
                            append(if (zh) "单台主机独立配置与覆写" else "Per-Host Settings & Overrides")
                            if (!host.hostId.isNullOrBlank()) {
                                append(" · ")
                                append(host.hostId.takeLast(8).uppercase())
                            }
                        },
                        color = colors.textMuted,
                        fontSize = 11.5.sp,
                        fontFamily = FontFamily.Monospace,
                    )
                }
                if (autoUnlock || ovWidth != null || ovFps != null || !ovCodec.isNullOrBlank() ||
                    ovBitrate != null || !ovOrientation.isNullOrBlank() || !ovTouchMode.isNullOrBlank() || ovChroma444 != null
                ) {
                    TextButton(
                        onClick = {
                            autoUnlock = false
                            ovWidth = null
                            ovHeight = null
                            ovFps = null
                            ovCodec = null
                            ovBitrate = null
                            ovOrientation = null
                            ovTouchMode = null
                            ovChroma444 = null
                        },
                    ) {
                        Text(if (zh) "重置覆写" else "Reset", color = colors.textSecondary, fontSize = 12.sp)
                    }
                }
            }

            // Highlighted Per-Device Auto-Unlock Card
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(14.dp))
                    .background(if (autoUnlock) colors.statusLan.copy(alpha = 0.12f) else colors.elevatedSurface)
                    .border(
                        1.dp,
                        if (autoUnlock) colors.statusLan.copy(alpha = 0.38f) else colors.hairlineBorder,
                        RoundedCornerShape(14.dp),
                    )
                    .clickable { autoUnlock = !autoUnlock }
                    .padding(horizontal = 14.dp, vertical = 12.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Column(
                    modifier = Modifier
                        .weight(1f)
                        .padding(end = 12.dp),
                    verticalArrangement = Arrangement.spacedBy(3.dp),
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            imageVector = PrismIcons.Key,
                            contentDescription = null,
                            tint = if (autoUnlock) colors.statusLan else colors.accentPrimary,
                            modifier = Modifier.size(15.dp),
                        )
                        Text(
                            text = if (zh) "连入此主机时自动解锁（SDDM / 锁屏）" else "Auto-Unlock on Connect",
                            color = colors.textPrimary,
                            fontSize = 13.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    Text(
                        text = if (zh) {
                            "严格按设备生效：需被控端在「本机接入 → 已信任设备」中同步为本手机开启自动解锁授权。"
                        } else {
                            "Per-device opt-in: remote Host must also grant Auto-Unlock to this phone under Trusted Devices."
                        },
                        color = colors.textSecondary,
                        fontSize = 11.5.sp,
                        lineHeight = 16.sp,
                    )
                }
                Switch(checked = autoUnlock, onCheckedChange = { autoUnlock = it })
            }

            // Per-Host Video Overrides
            Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(
                    text = if (zh) "单机画质覆写（未选则跟随全局设置）" else "Video Overrides (Unset Inherits Global)",
                    color = colors.textSecondary,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                )

                Text(
                    text = if (zh) "分辨率" else "Resolution",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.width}×${globalSettings.height})" else "Global (${globalSettings.width}×${globalSettings.height})",
                        selected = ovWidth == null || ovHeight == null,
                        onClick = {
                            ovWidth = null
                            ovHeight = null
                        },
                    )
                    streamResolutions.forEach { (lbl, w, h) ->
                        SheetChoicePill(
                            label = lbl,
                            selected = ovWidth == w && ovHeight == h,
                            onClick = {
                                ovWidth = w
                                ovHeight = h
                            },
                        )
                    }
                }

                Text(
                    text = if (zh) "帧率 (FPS)" else "Frame Rate",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.fps} FPS)" else "Global (${globalSettings.fps} FPS)",
                        selected = ovFps == null,
                        onClick = { ovFps = null },
                    )
                    streamFps.forEach { f ->
                        SheetChoicePill(
                            label = "$f FPS",
                            selected = ovFps == f,
                            onClick = { ovFps = f },
                        )
                    }
                }

                Text(
                    text = if (zh) "码率上限" else "Bitrate Cap",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.bitrateMbps} Mbps)" else "Global (${globalSettings.bitrateMbps} Mbps)",
                        selected = ovBitrate == null,
                        onClick = { ovBitrate = null },
                    )
                    listOf(10, 25, 45, 80, 120).forEach { mbps ->
                        SheetChoicePill(
                            label = "$mbps Mbps",
                            selected = ovBitrate == mbps,
                            onClick = { ovBitrate = mbps },
                        )
                    }
                }

                Text(
                    text = if (zh) "编码偏好" else "Codec",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.codec.uppercase()})" else "Global (${globalSettings.codec.uppercase()})",
                        selected = ovCodec.isNullOrBlank(),
                        onClick = { ovCodec = null },
                    )
                    listOf(
                        "auto" to (if (zh) "自动" else "Auto"),
                        "h264" to "H.264",
                        "hevc" to "HEVC",
                        "av1" to "AV1",
                    ).forEach { (code, lbl) ->
                        SheetChoicePill(
                            label = lbl,
                            selected = ovCodec == code,
                            onClick = { ovCodec = code },
                        )
                    }
                }

                Text(
                    text = if (zh) "YUV 4:4:4 锐利文字" else "YUV 4:4:4 Sharp Text",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) {
                            "跟随全局 (${if (globalSettings.chroma444) "开" else "关"})"
                        } else {
                            "Global (${if (globalSettings.chroma444) "On" else "Off"})"
                        },
                        selected = ovChroma444 == null,
                        onClick = { ovChroma444 = null },
                    )
                    SheetChoicePill(
                        label = if (zh) "开启 4:4:4" else "Force On",
                        selected = ovChroma444 == true,
                        onClick = { ovChroma444 = true },
                    )
                    SheetChoicePill(
                        label = if (zh) "关闭 4:4:4" else "Force Off",
                        selected = ovChroma444 == false,
                        onClick = { ovChroma444 = false },
                    )
                }

                Text(
                    text = if (zh) "屏幕方向" else "Stream Orientation",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.streamOrientation.label(true)})" else "Global (${globalSettings.streamOrientation.label(false)})",
                        selected = ovOrientation.isNullOrBlank(),
                        onClick = { ovOrientation = null },
                    )
                    StreamOrientation.entries.forEach { mode ->
                        SheetChoicePill(
                            label = mode.label(zh),
                            selected = ovOrientation == mode.name,
                            onClick = { ovOrientation = mode.name },
                        )
                    }
                }

                Text(
                    text = if (zh) "默认触控模式" else "Touch Mode",
                    color = colors.textMuted,
                    fontSize = 11.5.sp,
                )
                FlowRow(
                    horizontalArrangement = Arrangement.spacedBy(7.dp),
                    verticalArrangement = Arrangement.spacedBy(7.dp),
                ) {
                    SheetChoicePill(
                        label = if (zh) "跟随全局 (${globalSettings.defaultTouchMode.label(true)})" else "Global (${globalSettings.defaultTouchMode.label(false)})",
                        selected = ovTouchMode.isNullOrBlank(),
                        onClick = { ovTouchMode = null },
                    )
                    TouchControlMode.entries.forEach { mode ->
                        SheetChoicePill(
                            label = mode.label(zh),
                            selected = ovTouchMode == mode.name,
                            onClick = { ovTouchMode = mode.name },
                        )
                    }
                }
            }

            HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

            // Connection & Endpoint Info
            Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
                Text(
                    text = if (zh) "连接地址与备注信息" else "Endpoint & Host Info",
                    color = colors.textSecondary,
                    fontSize = 12.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                OutlinedTextField(
                    value = nameDraft,
                    onValueChange = { nameDraft = it },
                    label = { Text(if (zh) "主机别名" else "Display Name") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                OutlinedTextField(
                    value = addrDraft,
                    onValueChange = { addrDraft = it },
                    label = { Text(if (zh) "IP:端口" else "IP:Port") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
                Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = udpDraft,
                        onValueChange = { udpDraft = it.filter(Char::isDigit).take(5) },
                        label = { Text("UDP") },
                        singleLine = true,
                        keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                        modifier = Modifier.weight(0.75f),
                    )
                    OutlinedTextField(
                        value = wolDraft,
                        onValueChange = { wolDraft = it },
                        label = { Text("WoL MAC") },
                        singleLine = true,
                        modifier = Modifier.weight(1.25f),
                    )
                }
                OutlinedTextField(
                    value = relayDraft,
                    onValueChange = { relayDraft = it },
                    label = { Text(if (zh) "自建中继覆写（留空用默认）" else "Relay Override (optional)") },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                )
            }

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 4.dp, bottom = 12.dp),
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                OutlinedButton(
                    onClick = onDismiss,
                    shape = RoundedCornerShape(11.dp),
                    modifier = Modifier.weight(1f),
                ) {
                    Text(if (zh) "取消" else "Cancel", color = colors.textPrimary)
                }
                Button(
                    onClick = {
                        val cleanedAddr = formatEndpoint(addrDraft)
                        val updated = host.copy(
                            displayName = nameDraft.trim().ifEmpty { host.displayName },
                            tcpAddr = cleanedAddr,
                            udpPort = udpDraft.toIntOrNull()?.coerceIn(1, 65535) ?: host.udpPort,
                            wolMac = wolDraft.trim().ifEmpty { null },
                            relayServer = relayDraft.trim().ifEmpty { null },
                            autoUnlockOnConnect = autoUnlock,
                            overrideWidth = ovWidth,
                            overrideHeight = ovHeight,
                            overrideFps = ovFps,
                            overrideCodec = ovCodec,
                            overrideBitrateMbps = ovBitrate,
                            overrideOrientation = ovOrientation,
                            overrideTouchMode = ovTouchMode,
                            overrideChroma444 = ovChroma444,
                        )
                        onSave(updated)
                    },
                    shape = RoundedCornerShape(11.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = colors.accentPrimary,
                        contentColor = Color.White,
                    ),
                    contentPadding = PaddingValues(vertical = 11.dp),
                    modifier = Modifier.weight(1.3f),
                ) {
                    Text(if (zh) "保存设置" else "Save Changes", fontWeight = FontWeight.SemiBold)
                }
            }
            Spacer(modifier = Modifier.height(6.dp))
        }
    }
}

@Composable
private fun SheetChoicePill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalPrismColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(9.dp))
            .background(if (selected) colors.accentSoft else colors.elevatedSurface)
            .border(
                width = if (selected) 1.3.dp else 1.dp,
                color = if (selected) colors.accentPrimary else colors.hairlineBorder,
                shape = RoundedCornerShape(9.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 11.dp, vertical = 6.dp),
    ) {
        Text(
            text = label,
            color = if (selected) colors.accentPrimary else colors.textPrimary,
            fontSize = 12.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            softWrap = false,
            overflow = TextOverflow.Ellipsis,
        )
    }
}
