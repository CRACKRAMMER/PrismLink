package com.crackrammer.prismlink.ui

import android.app.NotificationManager
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.provider.Settings
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.ExperimentalLayoutApi
import androidx.compose.foundation.layout.FlowRow
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.selection.toggleable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Button
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Slider
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.LifecycleResumeEffect
import com.crackrammer.prismlink.BuildConfig
import com.crackrammer.prismlink.AndroidClientSettings
import com.crackrammer.prismlink.PRISMLINK_NOTIF_CHANNEL_ID
import com.crackrammer.prismlink.rememberNotificationChoice
import com.crackrammer.prismlink.TouchControlMode
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidAppUpdateResult
import kotlin.math.roundToInt

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AndroidSettingsScreen(
    zh: Boolean,
    settings: AndroidClientSettings,
    onChange: (AndroidClientSettings) -> Unit,
    themeMode: AndroidThemeMode,
    onSelectTheme: (AndroidThemeMode) -> Unit,
    lang: AndroidLang,
    onSelectLang: (AndroidLang) -> Unit,
    clientNodeId: String,
    onCheckAppUpdate: (currentVersion: String, includePrerelease: Boolean) -> AndroidAppUpdateResult,
    modifier: Modifier = Modifier,
) {
    val colors = LocalPrismColors.current
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    val installedVersion = remember(context) {
        runCatching {
            context.packageManager.getPackageInfo(context.packageName, 0).versionName
        }.getOrNull()?.takeIf { it.isNotBlank() } ?: BuildConfig.VERSION_NAME
    }
    var includePrerelease by remember { mutableStateOf(false) }
    var updateCheck by remember(includePrerelease) { mutableStateOf<UpdateCheck>(UpdateCheck.Idle) }
    val checkingUpdate = updateCheck == UpdateCheck.Checking
    val updateResult = (updateCheck as? UpdateCheck.Complete)?.result
    var copiedId by remember { mutableStateOf(false) }
    var selectedCategory by remember { mutableStateOf(AndroidSettingsCategory.General) }
    var query by remember { mutableStateOf("") }

    val searching = query.isNotBlank()
    val sections = remember(selectedCategory, query) { visibleSettingsSections(selectedCategory, query) }
    val listState = rememberLazyListState()
    LaunchedEffect(sections) { listState.scrollToItem(0) }

    val categories = remember(zh) {
        listOf(
            Triple(AndroidSettingsCategory.General, if (zh) "常规与通知" else "General", PrismIcons.Settings),
            Triple(AndroidSettingsCategory.Display, if (zh) "画面与解码" else "Display", PrismIcons.Monitor),
            Triple(AndroidSettingsCategory.Audio, if (zh) "音频与语音" else "Audio", PrismIcons.Mic),
            Triple(AndroidSettingsCategory.Input, if (zh) "触控与操控" else "Touch", PrismIcons.Touchpad),
            Triple(AndroidSettingsCategory.Network, if (zh) "网络与安全" else "Network", PrismIcons.Wifi),
        )
    }

    Column(modifier = modifier.fillMaxSize()) {
        // Compact Sticky Search + 5-Category Horizontal Pill Bar
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .background(colors.canvasBg)
                .padding(horizontal = 16.dp, vertical = 10.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            OutlinedTextField(
                value = query,
                onValueChange = { query = it },
                placeholder = {
                    Text(
                        if (zh) "搜索设置项（如：通知、HDR、中继、自动解锁）…" else "Search settings (HDR, alerts, relay…)",
                        color = colors.textMuted,
                        fontSize = 13.sp,
                    )
                },
                leadingIcon = {
                    Icon(
                        imageVector = PrismIcons.Search,
                        contentDescription = null,
                        tint = colors.textMuted,
                        modifier = Modifier.size(17.dp),
                    )
                },
                trailingIcon = {
                    if (query.isNotEmpty()) {
                        IconButton(onClick = { query = "" }) {
                            Icon(
                                imageVector = PrismIcons.Close,
                                contentDescription = if (zh) "清空搜索" else "Clear search",
                                tint = colors.textMuted,
                                modifier = Modifier.size(16.dp),
                            )
                        }
                    }
                },
                singleLine = true,
                shape = RoundedCornerShape(12.dp),
                modifier = Modifier.fillMaxWidth(),
            )

            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .selectableGroup()
                    .horizontalScroll(rememberScrollState()),
                horizontalArrangement = Arrangement.spacedBy(7.dp),
            ) {
                categories.forEach { (cat, label, icon) ->
                    val selected = !searching && selectedCategory == cat
                    Row(
                        modifier = Modifier
                            .clip(RoundedCornerShape(999.dp))
                            .background(if (selected) colors.accentPrimary else colors.cardSurface)
                            .border(
                                1.dp,
                                if (selected) colors.accentPrimary else colors.hairlineBorder,
                                RoundedCornerShape(999.dp),
                            )
                            .selectable(selected = selected, role = Role.Tab) {
                                query = ""
                                selectedCategory = cat
                            }
                            .padding(horizontal = 12.dp, vertical = 7.dp),
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(6.dp),
                    ) {
                        Icon(
                            imageVector = icon,
                            contentDescription = null,
                            tint = if (selected) colors.accentFg else colors.textSecondary,
                            modifier = Modifier.size(14.dp),
                        )
                        Text(
                            text = label,
                            color = if (selected) colors.accentFg else colors.textPrimary,
                            fontSize = 12.5.sp,
                            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
                        )
                    }
                }
            }
        }

        HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

        LazyColumn(
            state = listState,
            modifier = Modifier.fillMaxSize(),
            contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            if (sections.isEmpty()) {
                item {
                    Surface(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(14.dp))
                            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(14.dp)),
                        color = colors.cardSurface,
                    ) {
                        Text(
                            text = if (zh) "未找到与「${query.trim()}」匹配的设置项" else "No settings match “${query.trim()}”",
                            color = colors.textMuted,
                            fontSize = 13.sp,
                            modifier = Modifier.padding(18.dp),
                        )
                    }
                }
            }

            if (!searching && selectedCategory == AndroidSettingsCategory.General) {
                item {
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        listOf(
                            AndroidSettingsCategory.Display to (zh.tr("串流画质", "Quality") to "${settings.width}×${settings.height} · ${settings.fps.coerceAtMost(120)} FPS"),
                            AndroidSettingsCategory.Input to (zh.tr("触摸与按键映射", "Touch & mapping") to settings.defaultTouchMode.label(zh)),
                        ).forEach { (target, labels) ->
                            Surface(
                                onClick = { selectedCategory = target },
                                modifier = Modifier.weight(1f),
                                shape = RoundedCornerShape(14.dp),
                                color = colors.cardSurface,
                            ) {
                                Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                                    Text(labels.first, color = colors.accentPrimary, fontSize = 14.sp, fontWeight = FontWeight.SemiBold)
                                    Text(labels.second, color = colors.textSecondary, fontSize = 12.sp)
                                }
                            }
                        }
                    }
                }
            }

            // Group 1A: General — Appearance, Language & Device Identity
            if (SettingsSection.Appearance in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Globe,
                        title = if (zh) "外观、语言与本机身份" else "Appearance, Language & Identity",
                    ) {
                        SettingLabel(if (zh) "界面主题" else "Theme")
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            listOf(
                                AndroidThemeMode.System to (if (zh) "跟随系统" else "System"),
                                AndroidThemeMode.Dark to (if (zh) "深色" else "Dark"),
                                AndroidThemeMode.Light to (if (zh) "浅色" else "Light"),
                            ).forEach { (mode, lbl) ->
                                SelectablePill(
                                    label = lbl,
                                    selected = themeMode == mode,
                                    onClick = { onSelectTheme(mode) },
                                )
                            }
                        }

                        SettingLabel(if (zh) "界面语言" else "Language")
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            SelectablePill(
                                label = "简体中文",
                                selected = lang == AndroidLang.ZhCn,
                                onClick = { onSelectLang(AndroidLang.ZhCn) },
                            )
                            SelectablePill(
                                label = "English",
                                selected = lang == AndroidLang.En,
                                onClick = { onSelectLang(AndroidLang.En) },
                            )
                        }

                        HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

                        SettingsSwitchRow(
                            title = if (zh) "串流时保持屏幕常亮" else "Keep Screen Awake While Streaming",
                            subtitle = if (zh) "防止长时间观看或手柄游玩时自动息屏" else "Prevents display sleep during active sessions",
                            checked = settings.keepScreenOn,
                            onCheckedChange = { onChange(settings.copy(keepScreenOn = it)) },
                        )

                        HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                                Text(
                                    text = if (zh) "本机 Ed25519 客户端指纹" else "Client Ed25519 Identity",
                                    color = colors.textSecondary,
                                    fontSize = 12.sp,
                                )
                                Text(
                                    text = clientNodeId.takeLast(16).uppercase(),
                                    color = colors.textPrimary,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            OutlinedButton(
                                onClick = {
                                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                                    com.crackrammer.prismlink.host.PrismLinkPeerService.suppressNextClipboardHash(clientNodeId)
                                    cm?.setPrimaryClip(ClipData.newPlainText("PrismLink Client ID", clientNodeId))
                                    copiedId = true
                                },
                                shape = RoundedCornerShape(10.dp),
                                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                            ) {
                                Icon(
                                    imageVector = if (copiedId) PrismIcons.Check else PrismIcons.Copy,
                                    contentDescription = null,
                                    modifier = Modifier.size(14.dp),
                                )
                                Spacer(modifier = Modifier.width(5.dp))
                                Text(
                                    if (copiedId) (if (zh) "已复制" else "Copied") else (if (zh) "复制" else "Copy"),
                                    fontSize = 12.sp,
                                )
                            }
                        }
                    }
                }
            }

            // Group 1B: General — Notifications
            if (SettingsSection.Notifications in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Bell,
                        title = if (zh) "通知提醒" else "Notifications",
                    ) {
                        SettingsSwitchRow(
                            title = if (zh) "启用通知提醒" else "Enable Notifications",
                            subtitle = if (zh) "收到聊天消息、文件完成或意外断线时推送提醒" else "Shows in-stream toast and system notifications",
                            checked = settings.notificationsEnabled,
                            onCheckedChange = { onChange(settings.copy(notificationsEnabled = it)) },
                        )
                        if (settings.notificationsEnabled) {
                            SystemNotificationAccess(zh)
                            HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)
                            SettingsSwitchRow(
                                title = if (zh) "聊天消息通知" else "Chat Message Alerts",
                                subtitle = if (zh) "聊天面板未打开时提醒来自被控端的新消息" else "Alerts when host sends chat while closed",
                                checked = settings.notifyOnChat,
                                onCheckedChange = { onChange(settings.copy(notifyOnChat = it)) },
                            )
                            SettingsSwitchRow(
                                title = if (zh) "文件传输完成通知" else "File Transfer Complete",
                                subtitle = if (zh) "上传或下载校验完成后发出提醒" else "Alerts when transfers finish",
                                checked = settings.notifyOnFileTransfer,
                                onCheckedChange = { onChange(settings.copy(notifyOnFileTransfer = it)) },
                            )
                            SettingsSwitchRow(
                                title = if (zh) "意外断线通知" else "Unexpected Disconnect",
                                subtitle = if (zh) "串流非主动中断时提醒" else "Alerts when a session drops unexpectedly",
                                checked = settings.notifyOnDisconnect,
                                onCheckedChange = { onChange(settings.copy(notifyOnDisconnect = it)) },
                            )
                        }
                    }
                }
            }

            // Group 1C: General — Software Updates (GitHub Releases + SHA-256)
            if (SettingsSection.Updates in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Download,
                        title = if (zh) "软件版本与更新" else "Software Updates",
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(
                                modifier = Modifier.weight(1f).padding(end = 8.dp),
                                verticalArrangement = Arrangement.spacedBy(2.dp),
                            ) {
                                Text(
                                    text = "PrismLink v$installedVersion",
                                    color = colors.textPrimary,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    fontFamily = FontFamily.Monospace,
                                )
                                Text(
                                    text = updateCheck.statusText(zh, includePrerelease),
                                    modifier = Modifier.semantics { liveRegion = LiveRegionMode.Polite },
                                    color = if (updateResult?.hasUpdate == true) colors.accentPrimary else colors.textSecondary,
                                    fontSize = 12.sp,
                                )
                            }
                            OutlinedButton(
                                enabled = !checkingUpdate,
                                onClick = {
                                    val preview = includePrerelease
                                    updateCheck = UpdateCheck.Checking
                                    scope.launch {
                                        updateCheck = withContext(Dispatchers.IO) {
                                            checkForUpdates { onCheckAppUpdate(installedVersion, preview) }
                                        }
                                    }
                                },
                                shape = RoundedCornerShape(10.dp),
                                contentPadding = PaddingValues(horizontal = 12.dp, vertical = 6.dp),
                            ) {
                                Icon(
                                    imageVector = PrismIcons.Refresh,
                                    contentDescription = null,
                                    modifier = Modifier.size(14.dp),
                                )
                                Spacer(modifier = Modifier.width(5.dp))
                                Text(
                                    if (checkingUpdate) (if (zh) "检查中…" else "Checking…") else (if (zh) "检查更新" else "Check"),
                                    fontSize = 12.sp,
                                )
                            }
                        }

                        SettingsSwitchRow(
                            title = if (zh) "包含预览版 (Pre-release)" else "Include Pre-releases",
                            subtitle = if (zh) "接收测试版 APK 更新提醒" else "Check beta/pre-release APKs as well",
                            checked = includePrerelease,
                            enabled = !checkingUpdate,
                            onCheckedChange = { includePrerelease = it },
                        )

                        val res = updateResult
                        if (res != null && res.hasUpdate) {
                            HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)
                            if (res.releaseNotes.isNotBlank()) {
                                Text(
                                    text = res.releaseNotes.take(600),
                                    color = colors.textSecondary,
                                    fontSize = 11.5.sp,
                                    lineHeight = 16.sp,
                                )
                            }
                            if (res.assetSha256.isNotBlank()) {
                                Text(
                                    text = "SHA-256: ${res.assetSha256}",
                                    color = colors.textSecondary,
                                    fontSize = 10.sp,
                                    fontFamily = FontFamily.Monospace,
                                    maxLines = 2,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                val targetUrl = res.assetUrl.ifBlank { res.releaseUrl }
                                if (targetUrl.startsWith("https://")) {
                                    Button(
                                        onClick = {
                                            runCatching {
                                                context.startActivity(
                                                    Intent(Intent.ACTION_VIEW, Uri.parse(targetUrl)),
                                                )
                                            }
                                        },
                                        shape = RoundedCornerShape(10.dp),
                                    ) {
                                        Icon(
                                            imageVector = PrismIcons.Download,
                                            contentDescription = null,
                                            modifier = Modifier.size(14.dp),
                                        )
                                        Spacer(modifier = Modifier.width(6.dp))
                                        Text(
                                            if (res.assetUrl.isNotBlank()) {
                                                if (zh) "下载新版 APK" else "Download APK"
                                            } else {
                                                if (zh) "打开发布页" else "Open Release"
                                            },
                                            fontSize = 12.sp,
                                        )
                                    }
                                }
                            }
                        }
                    }
                }
            }

            // Group 2: Display & Video Decoding
            if (SettingsSection.Display in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Monitor,
                        title = if (zh) "默认串流画质与解码" else "Default Video & Decoding",
                    ) {
                        StreamOrientationOptions(zh, settings.streamOrientation) { onChange(settings.copy(streamOrientation = it)) }
                        StreamQualityOptions(zh, settings, onChange)
                        SyncDetail(zh.tr("默认请求 1080p · 60 FPS。主机单独设置优先，实际画面受主机能力和网络影响。",
                            "Defaults to 1080p at 60 FPS. Per-host settings take priority. Actual quality depends on the host and network."))

                        SettingLabel(if (zh) "视频编码偏好" else "Video Codec")
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            listOf(
                                "auto" to (if (zh) "自动" else "Auto"),
                                "h264" to "H.264",
                                "hevc" to "HEVC",
                                "av1" to "AV1",
                            ).forEach { (code, lbl) ->
                                SelectablePill(
                                    label = lbl,
                                    selected = settings.codec == code,
                                    onClick = { onChange(settings.copy(codec = code)) },
                                )
                            }
                        }

                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                SettingLabel(if (zh) "目标码率上限" else "Target Bitrate")
                                Text(
                                    text = "${settings.bitrateMbps} Mbps",
                                    color = colors.accentPrimary,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            Slider(
                                value = settings.bitrateMbps.toFloat(),
                                onValueChange = {
                                    onChange(settings.copy(bitrateMbps = it.roundToInt().coerceIn(5, 150)))
                                },
                                valueRange = 5f..150f,
                            )
                        }

                        HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)

                        SettingsSwitchRow(
                            title = if (zh) "YUV 4:4:4 锐利文字模式" else "YUV 4:4:4 Sharp Text",
                            subtitle = if (zh) "写代码与文档办公推荐，无色度模糊" else "Crisp subpixel text for coding and docs",
                            checked = settings.chroma444,
                            onCheckedChange = { onChange(settings.copy(chroma444 = it)) },
                        )
                        SettingsSwitchRow(
                            title = if (zh) "10-bit HDR10 串流" else "10-bit HDR10 Streaming",
                            subtitle = if (zh) "需被控端与手机屏幕同时支持 HDR" else "Requires HDR-capable Host and display",
                            checked = settings.hdr10,
                            onCheckedChange = { onChange(settings.copy(hdr10 = it)) },
                        )
                    }
                }
            }

            // Group 3: Audio & Voice
            if (SettingsSection.Audio in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Mic,
                        title = if (zh) "音频与全双工语音" else "Audio & Full-Duplex Voice",
                    ) {
                        SettingLabel(if (zh) "下行声道布局" else "Audio Channel Layout")
                        FlowRow(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            listOf("2.0", "5.1", "7.1").forEach { layout ->
                                SelectablePill(
                                    label = layout,
                                    selected = settings.audioLayout == layout,
                                    onClick = { onChange(settings.copy(audioLayout = layout)) },
                                )
                            }
                        }
                        HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)
                        SettingsSwitchRow(
                            title = if (zh) "WebRTC AEC3 回声消除" else "WebRTC AEC3 Echo Cancellation",
                            subtitle = if (zh) "开启麦克风上行时消除扬声器漏音回声" else "Suppresses host speaker echo during voice uplink",
                            checked = settings.aec3Enabled,
                            onCheckedChange = { onChange(settings.copy(aec3Enabled = it)) },
                        )
                        SettingsSwitchRow(
                            title = if (zh) "串流时静音被控端扬声器" else "Mute Host Speakers on Connect",
                            subtitle = if (zh) "连入时静音远端实体音箱，断开自动恢复" else "Silences remote speakers while streaming",
                            checked = settings.muteHostSpeakers,
                            onCheckedChange = { onChange(settings.copy(muteHostSpeakers = it)) },
                        )
                    }
                }
            }

            // Group 4: Touch & Controls
            if (SettingsSection.Input in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Touchpad,
                        title = if (zh) "触控与操控体验" else "Touch & Controls",
                    ) {
                        TouchOptions(zh, settings.defaultTouchMode) { onChange(settings.copy(defaultTouchMode = it)) }
                        SettingsSwitchRow(
                            title = zh.tr("显示本地鼠标指针", "Show local pointer"),
                            subtitle = zh.tr("触控板和直触按指针定位，相对模式显示估计位置。", "Trackpad and touch use absolute positioning. Relative mode shows an estimate."),
                            checked = settings.showPointer,
                            onCheckedChange = { onChange(settings.copy(showPointer = it)) },
                        )
                        SettingsSwitchRow(
                            title = zh.tr("触摸模拟拖动", "Simulate mouse drag"),
                            subtitle = zh.tr("直触滑动即拖动。触控板先按住再滑动。", "Drag directly in touch mode. Hold before moving in trackpad mode."),
                            checked = settings.dragEnabled,
                            onCheckedChange = { onChange(settings.copy(dragEnabled = it)) },
                        )
                        MappingSettings(zh)

                        Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                horizontalArrangement = Arrangement.SpaceBetween,
                            ) {
                                SettingLabel(if (zh) "触控板灵敏度" else "Trackpad Sensitivity")
                                Text(
                                    text = "${"%.2f".format(settings.trackpadSensitivity)}×",
                                    color = colors.accentPrimary,
                                    fontSize = 12.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            Slider(
                                value = settings.trackpadSensitivity,
                                onValueChange = {
                                    onChange(settings.copy(trackpadSensitivity = it.coerceIn(0.5f, 3.0f)))
                                },
                                valueRange = 0.5f..3.0f,
                            )
                        }
                    }
                }
            }

            // Group 5: Network & Security (Per-Device Auto-Unlock Notice + Default Relay)
            if (SettingsSection.AutoUnlock in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Key,
                        title = if (zh) "自动解锁安全策略" else "Auto-Unlock Security Policy",
                    ) {
                        Text(
                            text = if (zh) {
                                "「连入自动解锁（SDDM / 锁屏）」已严格改为按单台主机独立开关，不设全局开关。请前往「设备」页点击目标主机右上角的滑块图标开启，并确保对端在「本机被控 → 已授权控制本机的设备」中同步授权本手机。"
                            } else {
                                "Auto-Unlock (SDDM / lock screen) is configured strictly per host. Open the Devices tab, tap the sliders icon on any saved host card, and grant matching permission to this phone under the Host's Authorized Devices."
                            },
                            color = colors.textSecondary,
                            fontSize = 12.5.sp,
                            lineHeight = 18.sp,
                        )
                    }
                }
            }
            if (SettingsSection.Relay in sections) {
                item {
                    SettingsCard(
                        icon = PrismIcons.Wifi,
                        title = if (zh) "默认自建中继 / 打洞" else "Default Self-Hosted Relay",
                    ) {
                        OutlinedTextField(
                            value = settings.defaultRelayServer,
                            onValueChange = { onChange(settings.copy(defaultRelayServer = it.trim())) },
                            label = { Text(if (zh) "默认中继服务器 (可选)" else "Default Relay Server (optional)") },
                            placeholder = { Text("relay.example.com:48995") },
                            singleLine = true,
                            modifier = Modifier.fillMaxWidth(),
                        )
                        OutlinedTextField(
                            value = settings.defaultRelayKey,
                            onValueChange = { onChange(settings.copy(defaultRelayKey = it.trim())) },
                            label = { Text(if (zh) "默认中继密钥 (可选)" else "Default Relay Auth Key (optional)") },
                            singleLine = true,
                            visualTransformation = PasswordVisualTransformation(),
                            modifier = Modifier.fillMaxWidth(),
                        )
                    }
                }
            }

            item { Spacer(modifier = Modifier.height(12.dp)) }
        }
    }
}

@Composable
private fun SettingsCard(
    icon: ImageVector,
    title: String,
    content: @Composable () -> Unit,
) {
    val colors = LocalPrismColors.current
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(15.dp))
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(15.dp)),
        color = colors.cardSurface,
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(10.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(30.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(colors.accentSoft),
                    contentAlignment = Alignment.Center,
                ) {
                    Icon(
                        imageVector = icon,
                        contentDescription = null,
                        tint = colors.accentPrimary,
                        modifier = Modifier.size(16.dp),
                    )
                }
                Text(
                    text = title,
                    color = colors.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                )
            }
            content()
        }
    }
}

@Composable
internal fun SettingLabel(text: String) {
    val colors = LocalPrismColors.current
    Text(
        text = text,
        color = colors.textSecondary,
        fontSize = 12.sp,
        fontWeight = FontWeight.Medium,
    )
}

@Composable
internal fun SelectablePill(
    label: String,
    selected: Boolean,
    onClick: () -> Unit,
) {
    val colors = LocalPrismColors.current
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(10.dp))
            .background(if (selected) colors.accentSoft else colors.elevatedSurface)
            .border(
                width = if (selected) 1.4.dp else 1.dp,
                color = if (selected) colors.accentPrimary else colors.hairlineBorder,
                shape = RoundedCornerShape(10.dp),
            )
            .clickable(onClick = onClick)
            .padding(horizontal = 13.dp, vertical = 7.dp),
    ) {
        Text(
            text = label,
            color = if (selected) colors.accentPrimary else colors.textPrimary,
            fontSize = 12.5.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium,
            maxLines = 1,
            softWrap = false,
            overflow = TextOverflow.Ellipsis,
        )
    }
}

@Composable
private fun SettingsSwitchRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    enabled: Boolean = true,
    onCheckedChange: (Boolean) -> Unit,
) {
    val colors = LocalPrismColors.current
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .heightIn(min = 48.dp)
            .toggleable(value = checked, enabled = enabled, role = Role.Switch, onValueChange = onCheckedChange)
            .padding(vertical = 2.dp),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 12.dp),
            verticalArrangement = Arrangement.spacedBy(2.dp),
        ) {
            Text(text = title, color = colors.textPrimary, fontSize = 13.5.sp, fontWeight = FontWeight.Medium)
            Text(text = subtitle, color = colors.textMuted, fontSize = 11.5.sp)
        }
        Switch(checked = checked, enabled = enabled, onCheckedChange = null)
    }
}

@Composable
private fun SystemNotificationAccess(zh: Boolean) {
    val context = LocalContext.current
    val manager = remember(context) { context.getSystemService(NotificationManager::class.java) }
    fun blocked() = !manager.areNotificationsEnabled() ||
        manager.getNotificationChannel(PRISMLINK_NOTIF_CHANNEL_ID)?.importance == NotificationManager.IMPORTANCE_NONE

    var notificationsBlocked by remember(context) { mutableStateOf(blocked()) }
    LifecycleResumeEffect(context) {
        notificationsBlocked = blocked()
        onPauseOrDispose { }
    }
    if (!notificationsBlocked) return
    var openFailed by remember { mutableStateOf(false) }
    Text(
        text = when {
            openFailed && zh -> "请在系统设置中打开 PrismLink 的通知权限。"
            openFailed -> "Open Android settings and allow notifications for PrismLink."
            zh -> "系统通知已关闭。串流时仍可看到聊天和文件提醒。"
            else -> "System notifications are off. Chat and file alerts can still appear during streaming."
        },
        color = LocalPrismColors.current.textSecondary,
        fontSize = 12.sp,
    )
    OutlinedButton(
        onClick = {
            val intent = Intent(Settings.ACTION_APP_NOTIFICATION_SETTINGS)
                .putExtra(Settings.EXTRA_APP_PACKAGE, context.packageName)
            openFailed = runCatching { context.startActivity(intent) }
                .recoverCatching {
                    context.startActivity(Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS, Uri.parse("package:${context.packageName}")))
                }.isFailure
            if (!openFailed) context.rememberNotificationChoice()
        },
    ) {
        Text(if (zh) "管理系统通知" else "Manage system notifications")
    }
}
