package com.crackrammer.prismlink.ui

import android.content.Context
import android.content.pm.ApplicationInfo
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.host.CollaborationPreset
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.RemoteRestriction
import com.crackrammer.prismlink.host.incomingPolicy
import com.crackrammer.prismlink.host.remoteActions
import com.crackrammer.prismlink.host.remoteRestriction
import com.crackrammer.prismlink.host.withIncomingPolicy
import com.crackrammer.prismlink.host.applyPreset
import com.crackrammer.prismlink.host.directionSummary
import com.crackrammer.prismlink.host.validSyncFolder
import com.crackrammer.prismlink.host.valuesFor
import com.crackrammer.prismlink.host.withValues
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.AndroidPerPeerAcl

private data class InstalledAppEntry(
    val packageName: String,
    val label: String,
    val isSystem: Boolean,
)

@Composable
internal fun AppBlocklistPickerDialog(
    zh: Boolean,
    selectedPackages: Set<String>,
    maxCount: Int = 32,
    onSave: (Set<String>) -> Unit,
    onDismiss: () -> Unit,
) {
    val context = LocalContext.current
    var query by remember { mutableStateOf("") }
    var showSystem by remember { mutableStateOf(false) }
    var chosen by remember(selectedPackages) { mutableStateOf(selectedPackages) }
    val apps by produceState<List<InstalledAppEntry>?>(initialValue = null, context) {
        value = withContext(Dispatchers.IO) {
            runCatching {
                val pm = context.packageManager
                pm.getInstalledApplications(0)
                    .filter { it.packageName != context.packageName }
                    .map { info ->
                        val label = runCatching { pm.getApplicationLabel(info).toString() }
                            .getOrDefault(info.packageName)
                        val isSys = (info.flags and ApplicationInfo.FLAG_SYSTEM) != 0 &&
                            (info.flags and ApplicationInfo.FLAG_UPDATED_SYSTEM_APP) == 0
                        InstalledAppEntry(info.packageName, label, isSys)
                    }
                    .sortedWith(compareBy<InstalledAppEntry> { it.isSystem }.thenBy { it.label.lowercase() })
            }.getOrDefault(emptyList())
        }
    }
    val filtered = remember(apps, query, showSystem, chosen) {
        val q = query.trim().lowercase()
        (apps ?: emptyList()).filter { app ->
            (showSystem || !app.isSystem || app.packageName in chosen) &&
                (q.isEmpty() || app.label.lowercase().contains(q) || app.packageName.lowercase().contains(q))
        }
    }

    AlertDialog(
        onDismissRequest = onDismiss,
        title = {
            Text(
                zh.tr("选择屏蔽的应用 (${chosen.size}/$maxCount)", "Blocked apps (${chosen.size}/$maxCount)"),
                fontSize = 16.sp,
                fontWeight = FontWeight.SemiBold,
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                OutlinedTextField(
                    value = query,
                    onValueChange = { query = it },
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth(),
                    placeholder = { Text(zh.tr("搜索应用名称或包名…", "Search app name or package…")) },
                )
                Row(verticalAlignment = Alignment.CenterVertically, modifier = Modifier.fillMaxWidth()) {
                    Text(zh.tr("显示系统应用", "Show system apps"), modifier = Modifier.weight(1f), fontSize = 13.sp)
                    Switch(checked = showSystem, onCheckedChange = { showSystem = it })
                }
                if (apps == null) {
                    Box(Modifier.fillMaxWidth().height(160.dp), contentAlignment = Alignment.Center) {
                        CircularProgressIndicator(modifier = Modifier.size(24.dp), strokeWidth = 2.dp)
                    }
                } else {
                    LazyColumn(modifier = Modifier.fillMaxWidth().heightIn(max = 300.dp)) {
                        items(filtered, key = { it.packageName }) { app ->
                            val isChecked = app.packageName in chosen
                            Row(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clickable {
                                        chosen = if (isChecked) {
                                            chosen - app.packageName
                                        } else if (chosen.size < maxCount) {
                                            chosen + app.packageName
                                        } else {
                                            chosen
                                        }
                                    }
                                    .padding(vertical = 6.dp),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Checkbox(checked = isChecked, onCheckedChange = null)
                                Column(Modifier.weight(1f)) {
                                    Text(app.label, fontSize = 14.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                    SyncDetail(app.packageName)
                                }
                            }
                        }
                    }
                }
            }
        },
        confirmButton = {
            Button(onClick = { onSave(chosen) }) {
                Text(zh.tr("保存", "Save"))
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(zh.tr("取消", "Cancel"))
            }
        },
    )
}

@Composable
private fun Toggle(
    label: String,
    value: Boolean,
    enabled: Boolean = true,
    update: (Boolean) -> Unit,
) {
    Row(
        modifier = Modifier.fillMaxWidth().heightIn(min = 48.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Text(label, modifier = Modifier.weight(1f), fontSize = 14.sp)
        Switch(checked = value, enabled = enabled, onCheckedChange = update)
    }
}

@Composable
private fun RuleGroup(name: String, summary: String, content: @Composable ColumnScope.() -> Unit) {
    var open by remember { mutableStateOf(false) }
    HorizontalDivider(color = LocalPrismColors.current.hairlineBorder)
    Row(
        modifier = Modifier.fillMaxWidth().clickable { open = !open }.padding(vertical = 6.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp),
    ) {
        Text(name, modifier = Modifier.weight(1f), fontWeight = FontWeight.Medium)
        SyncDetail(summary)
        Icon(if (open) PrismIcons.ArrowDown else PrismIcons.ArrowRight, name, modifier = Modifier.size(18.dp))
    }
    if (open) Column(Modifier.fillMaxWidth(), content = content)
}

@Composable
private fun DirectionRules(
    zh: Boolean,
    acl: AndroidPerPeerAcl,
    group: String,
    actions: List<Pair<String, String>>,
    save: (AndroidPerPeerAcl) -> Unit,
) {
    var send by remember { mutableStateOf(true) }
    Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        listOf(true, false).forEach { direction ->
            FilterChip(
                selected = direction == send,
                onClick = { send = direction },
                modifier = Modifier.weight(1f),
                label = {
                    val text = if (group == "media") {
                        if (direction) zh.tr("本机控制对方", "Control peer") else zh.tr("对方控制本机", "Peer controls phone")
                    } else {
                        if (direction) zh.tr("本机 → 对方", "Phone → Peer") else zh.tr("对方 → 本机", "Peer → Phone")
                    }
                    Text(text, fontSize = 12.sp)
                },
            )
        }
    }
    if (group == "notifications") {
        SyncDetail(
            if (send) zh.tr("发送本机通知，或操作对方通知", "Send local posts or act on remote notifications")
            else zh.tr("接收对方通知，或允许对方操作本机通知", "Receive posts or allow actions on this phone"),
        )
    }
    actions.forEach { (operation, label) ->
        // Metadata travels in the reverse direction of a playback command.
        val outbound = if (group == "media" && operation == "state") !send else send
        val key = "$group.${if (outbound) "send" else "receive"}.$operation"
        Toggle(label, acl.rules[key] != false) { save(acl.copy(rules = acl.rules + (key to it))) }
    }
    SyncDetail(zh.tr("只调整本机许可，仍需对方允许。", "The other device must also grant access."))
}

@Composable
private fun FileRules(zh: Boolean, acl: AndroidPerPeerAcl, save: (AndroidPerPeerAcl) -> Unit) {
    val limitKey = "files.limit_mb."
    val dirKey = "files.folder."
    val savedLimit = acl.valuesFor(limitKey).firstOrNull().orEmpty()
    val savedDir = acl.valuesFor(dirKey).firstOrNull().orEmpty()
    var limit by remember(savedLimit) { mutableStateOf(savedLimit) }
    var dir by remember(savedDir) { mutableStateOf(savedDir) }
    val limitValid = limit.isEmpty() || (limit.toIntOrNull() ?: -1) in 1..16384
    val dirValid = validSyncFolder(dir)
    Toggle(zh.tr("拒收同名文件", "Reject duplicate names"), acl.rules["files.reject_duplicate"] == true) {
        save(acl.copy(rules = acl.rules + ("files.reject_duplicate" to it)))
    }
    SyncDetail(zh.tr("关闭时自动重命名。留空使用 16 GiB 上限和默认接收目录。", "Otherwise, duplicates are renamed. Leave blank for 16 GiB and the default folder."))
    OutlinedTextField(
        limit,
        { limit = it.take(5) },
        modifier = Modifier.fillMaxWidth(),
        singleLine = true,
        label = { Text(zh.tr("单文件上限 · MiB", "File size limit · MiB")) },
        isError = !limitValid,
        keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Number),
    )
    if (!limitValid) SyncDetail(zh.tr("请输入 1–16384 的整数", "Enter 1–16384"))
    OutlinedTextField(
        dir,
        { dir = it },
        modifier = Modifier.fillMaxWidth(),
        singleLine = true,
        label = { Text(zh.tr("接收子目录", "Receive in subfolder")) },
        isError = !dirValid,
    )
    if (!dirValid) SyncDetail(zh.tr("仅填一级目录名，最多 64 字符", "One folder name only, up to 64 characters"))
    OutlinedButton(
        enabled = (limit != savedLimit || dir != savedDir) && limitValid && dirValid,
        onClick = { save(acl.withValues(limitKey, listOfNotNull(limit.toIntOrNull()?.toString())).withValues(dirKey, listOf(dir))) },
    ) { Text(zh.tr("保存文件设置", "Save file settings")) }
}

@Composable
private fun NotificationRules(zh: Boolean, acl: AndroidPerPeerAcl, save: (AndroidPerPeerAcl) -> Unit) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val globalPrefs = remember { context.getSharedPreferences("sync_notifications", Context.MODE_PRIVATE) }
    var globalPrivateMode by remember { mutableStateOf(globalPrefs.getBoolean("private", true)) }
    val prefix = "notifications.block."
    val savedList = acl.valuesFor(prefix)
    val saved = savedList.joinToString(", ")
    var editor by remember(saved) { mutableStateOf(saved) }
    var showAppPicker by remember { mutableStateOf(false) }
    val packages = editor.split(',', '，').map(String::trim).filter(String::isNotBlank).distinct()
    val valid = packages.size <= 32 && packages.all { it.length <= 160 && it.none(Char::isWhitespace) }

    if (globalPrivateMode) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(vertical = 4.dp)
                .clip(RoundedCornerShape(12.dp))
                .background(colors.accentSoft)
                .border(1.dp, colors.accentPrimary.copy(alpha = 0.35f), RoundedCornerShape(12.dp))
                .padding(10.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Column(Modifier.weight(1f)) {
                Text(
                    zh.tr("当前已开启全局通知隐私隐藏", "Global notification content hiding is ON"),
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.SemiBold,
                    color = colors.textPrimary,
                )
                SyncDetail(zh.tr("本机转发通知时仅发送应用名，隐藏标题与正文。", "Only app names are forwarded until you reveal titles & text."))
            }
            TextButton(onClick = {
                globalPrefs.edit().putBoolean("private", false).apply()
                globalPrivateMode = false
            }) {
                Text(zh.tr("显示内容", "Show content"))
            }
        }
    }

    Toggle(zh.tr("收发时隐藏通知正文", "Hide message bodies both ways"), acl.rules["notifications.hide_body"] == true) {
        save(acl.copy(rules = acl.rules + ("notifications.hide_body" to it)))
    }
    Row(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalAlignment = Alignment.CenterVertically) {
        OutlinedButton(onClick = { showAppPicker = true }) {
            Text(
                zh.tr(
                    if (savedList.isEmpty()) "从已装应用选择屏蔽项" else "管理屏蔽应用 (${savedList.size})",
                    if (savedList.isEmpty()) "Choose apps to block" else "Blocked apps (${savedList.size})",
                ),
            )
        }
    }
    OutlinedTextField(
        editor,
        { editor = it },
        modifier = Modifier.fillMaxWidth(),
        isError = !valid,
        label = { Text(zh.tr("屏蔽应用包名 · 逗号分隔", "Blocked packages, comma separated")) },
    )
    if (!valid) SyncDetail(zh.tr("最多 32 个包名，包名中不能有空格", "Up to 32 package names, without spaces"))
    OutlinedButton(onClick = { save(acl.withValues(prefix, packages)) }, enabled = valid && saved != editor) {
        Text(zh.tr("保存屏蔽列表", "Save blocklist"))
    }
    if (showAppPicker) {
        AppBlocklistPickerDialog(
            zh = zh,
            selectedPackages = savedList.toSet(),
            onSave = { picked ->
                showAppPicker = false
                val sorted = picked.sorted()
                editor = sorted.joinToString(", ")
                save(acl.withValues(prefix, sorted))
            },
            onDismiss = { showAppPicker = false },
        )
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
internal fun DevicePermissions(zh: Boolean, peer: AndroidPairedPeer, notice: (String) -> Unit) {
    // Optimistic local draft + serialized conflated writer coroutine (never blocks rapid toggles
    // with a 2.4s polling loop; rolls back cleanly if daemon update fails).
    var draftAcl by remember(peer.deviceId) { mutableStateOf(peer.acl) }
    var syncing by remember(peer.deviceId) { mutableStateOf(false) }
    val pendingQueue = remember(peer.deviceId) { Channel<AndroidPerPeerAcl>(Channel.CONFLATED) }
    val latestPersisted by rememberUpdatedState(peer.acl)
    LaunchedEffect(peer.acl) {
        if (!syncing) draftAcl = peer.acl
    }
    LaunchedEffect(peer.deviceId, pendingQueue) {
        for (targetAcl in pendingQueue) {
            syncing = true
            try {
                val ok = peerAction(zh, notice) { daemon ->
                    daemon.updatePeerAcl(peer.deviceId, targetAcl)
                }
                if (!ok) {
                    draftAcl = latestPersisted
                }
            } finally {
                syncing = false
            }
        }
    }

    var revoke by remember { mutableStateOf(false) }
    var pendingUnattended by remember { mutableStateOf(false) }
    val acl = draftAcl
    fun save(next: AndroidPerPeerAcl) {
        draftAcl = next
        pendingQueue.trySend(next)
    }
    fun rule(key: String, enabled: Boolean) = save(acl.copy(rules = acl.rules + (key to enabled)))
    val blockedClipboard = acl.rules["block.clipboard"] == true
    val blockedFiles = acl.rules["block.files"] == true
    val policies = mapOf(
        "deny" to zh.tr("禁止", "Deny"),
        "ask" to zh.tr("每次询问", "Ask each time"),
        "unattended" to zh.tr("无人值守", "Unattended"),
    )
    if (revoke) RemovePairingDialog(peer.deviceId, zh, { revoke = false }, notice)
    if (pendingUnattended) {
        AlertDialog(
            onDismissRequest = { pendingUnattended = false },
            title = { Text(zh.tr("允许无人值守？", "Allow unattended access?")) },
            text = { Text(zh.tr("本机开启被控时，${peer.displayName} 无需再次确认即可连接。", "When hosting is on, ${peer.displayName} can connect without confirmation.")) },
            confirmButton = {
                TextButton(onClick = {
                    pendingUnattended = false
                    save(acl.withIncomingPolicy("unattended"))
                }) { Text(zh.tr("允许", "Allow")) }
            },
            dismissButton = { TextButton(onClick = { pendingUnattended = false }) { Text(zh.tr("取消", "Cancel")) } },
        )
    }
    SyncCard {
        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            SyncTitle(zh.tr("设备权限", "Device permissions"))
            if (syncing) CircularProgressIndicator(modifier = Modifier.size(14.dp), strokeWidth = 2.dp)
        }
        if (acl.migrationReview) {
            SyncDetail(zh.tr("已保留配对。无法确认来源的免确认访问已收紧，敏感功能请逐项核对。", "Pairing retained. Check approvals and sensitive permissions after migration."))
            TextButton(onClick = { save(acl.copy(migrationReview = false)) }) {
                Text(zh.tr("我已核对", "Reviewed"))
            }
        }
        RuleGroup(zh.tr("连接审批（允许远控本机）", "Connection approval"), policies[acl.incomingPolicy].orEmpty()) {
            policies.forEach { (key, label) ->
                Row(
                    Modifier.fillMaxWidth().clickable {
                        if (key == "unattended") pendingUnattended = true else save(acl.withIncomingPolicy(key))
                    },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(
                        selected = acl.incomingPolicy == key,
                        onClick = {
                            if (key == "unattended") pendingUnattended = true else save(acl.withIncomingPolicy(key))
                        },
                    )
                    Text(label)
                }
            }
        }
        val overrides = remoteActions.filter { acl.rules.containsKey("remote.$it") }
        val restricted = overrides.count { acl.remoteRestriction(it) != null }
        val summary = when {
            acl.incomingPolicy == "deny" -> zh.tr("已禁止接入", "Access denied")
            acl.rules["remote.input"] == false -> zh.tr("仅观看", "View only")
            restricted > 0 -> zh.tr("$restricted 项受限", "$restricted restricted")
            else -> zh.tr("已允许所有保留项", "All retained permissions allowed")
        }
        if (overrides.isEmpty()) {
            SyncDetail(zh.tr(
                "远程控制时，剪贴板需允许双向收发文本和图片，文件传输需允许双向收发文件。",
                "Remote clipboard requires two-way text and image sync. Remote file transfer requires two-way file sharing.",
            ))
        } else {
            RuleGroup(zh.tr("远程控制权限", "Remote session permissions"), summary) {
                SyncDetail(zh.tr(
                    "升级保留了以下远控设置。日常协同模板不会修改这些开关。被控端和会话设置仍然生效。",
                    "These remote grants were preserved during upgrade. Daily presets leave them unchanged. Host and session limits still apply.",
                ))
                overrides.forEach { action ->
                    val label = when (action) {
                        "input" -> zh.tr("键鼠与触控", "Keyboard, mouse and touch")
                        "gamepad" -> zh.tr("手柄", "Gamepad")
                        "clipboard" -> zh.tr("远控剪贴板", "Remote clipboard")
                        "files" -> zh.tr("远控文件传输", "Remote file transfers")
                        else -> zh.tr("电源操作", "Power controls")
                    }
                    val key = "remote.$action"
                    Toggle(label, acl.rules[key] != false) { rule(key, it) }
                    when (acl.remoteRestriction(action)) {
                        RemoteRestriction.DENIED -> SyncDetail(zh.tr("已禁止接入", "Access denied"))
                        RemoteRestriction.OFF -> SyncDetail(zh.tr("此设备已关闭", "Off for this device"))
                        RemoteRestriction.VIEW_ONLY -> SyncDetail(zh.tr("仅观看", "View only"))
                        RemoteRestriction.DAILY -> SyncDetail(if (action == "clipboard") {
                            zh.tr("需允许日常双向收发文本和图片", "Allow text and images both ways in daily sync")
                        } else {
                            zh.tr("需允许日常双向收发文件", "Allow files both ways in daily sync")
                        })
                        null -> Unit
                    }
                }
            }
        }
        SyncDetail(zh.tr("日常协同：按需套用场景预设，或展开下方逐项微调（不会自动放开无人值守远控）。", "Everyday collaboration: apply an opt-in preset or fine-tune below (never auto-enables unattended remote access)."))
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
            FilterChip(
                selected = acl.allowClipboard && acl.allowNotifications && acl.allowFileShare && acl.allowMediaControl,
                onClick = { save(acl.applyPreset(CollaborationPreset.MY_DEVICE)) },
                label = { Text(zh.tr("我的设备", "My Device"), fontSize = 12.sp) },
            )
            FilterChip(
                selected = acl.allowFileShare && acl.allowMediaControl && !acl.allowClipboard && !acl.allowNotifications && acl.incomingRemoteControl == "ask",
                onClick = { save(acl.applyPreset(CollaborationPreset.PARTNER)) },
                label = { Text(zh.tr("协作伙伴", "Collaborator"), fontSize = 12.sp) },
            )
            FilterChip(
                selected = acl.allowFileShare && !acl.allowTelemetry && !acl.allowMediaControl && !acl.allowClipboard && !acl.allowNotifications && acl.incomingRemoteControl == "deny",
                onClick = { save(acl.applyPreset(CollaborationPreset.GUEST)) },
                label = { Text(zh.tr("访客 · 仅传文件", "Guest · Files"), fontSize = 12.sp) },
            )
        }
        Toggle(zh.tr("设备状态与电量", "Device status and battery"), acl.allowTelemetry) { save(acl.copy(allowTelemetry = it)) }
        RuleGroup(
            zh.tr("媒体控制", "Media controls"),
            acl.directionSummary(zh, "media", listOf("state", "play", "previous", "next", "seek", "volume", "mute")),
        ) {
            Toggle(zh.tr("媒体协同", "Enable media"), acl.allowMediaControl) { save(acl.copy(allowMediaControl = it)) }
            if (acl.allowMediaControl) {
                DirectionRules(
                    zh,
                    acl,
                    "media",
                    listOf(
                        "state" to zh.tr("查看播放器与曲目", "View players and tracks"),
                        "play" to zh.tr("播放与暂停", "Play and pause"),
                        "previous" to zh.tr("上一曲", "Previous track"),
                        "next" to zh.tr("下一曲", "Next track"),
                        "seek" to zh.tr("调整进度", "Seek"),
                        "volume" to zh.tr("调整音量", "Change volume"),
                        "mute" to zh.tr("静音", "Mute"),
                    ),
                    ::save,
                )
            }
        }
        RuleGroup(
            zh.tr("剪贴板", "Clipboard"),
            acl.directionSummary(zh, "clipboard", listOf("text", "image")),
        ) {
            Toggle(zh.tr("对该设备始终禁止", "Always block for this device"), blockedClipboard) { rule("block.clipboard", it) }
            if (blockedClipboard) SyncDetail(zh.tr("日常协同和远控期间都禁止。", "Blocked during sync and remote sessions."))
            else {
                Toggle(zh.tr("日常协同", "Daily sync"), acl.allowClipboard) { save(acl.copy(allowClipboard = it)) }
                if (acl.allowClipboard) {
                    DirectionRules(zh, acl, "clipboard", listOf("text" to zh.tr("文本", "Text"), "image" to zh.tr("图片", "Images")), ::save)
                    Toggle(zh.tr("仅限私网直连", "Direct private network only"), acl.rules["clipboard.lan_only"] == true) { rule("clipboard.lan_only", it) }
                    SyncDetail(zh.tr("包括使用私有网段的 VPN，不含中继。", "Includes private-address VPNs. Relays are excluded."))
                    Toggle(zh.tr("仅在应用内保留", "In-app only"), acl.clipboardInAppOnly) { save(acl.copy(clipboardInAppOnly = it)) }
                    if (!acl.clipboardInAppOnly) {
                        SyncDetail(zh.tr("局域网自动获取上限 · MB", "LAN auto-fetch limit · MB"))
                        FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            listOf(0u, 1u, 2u, 4u, 8u, 16u, 64u).forEach { mb ->
                                FilterChip(
                                    selected = acl.clipboardAutoFetchLanMb == mb,
                                    onClick = { save(acl.copy(clipboardAutoFetchLanMb = mb)) },
                                    label = { Text(if (mb == 0u) zh.tr("关", "Off") else "${mb}MB") },
                                )
                            }
                        }
                    }
                    SyncDetail(zh.tr("自动跳过系统标记的敏感内容。", "Sensitive clipboard content is skipped."))
                }
            }
        }
        RuleGroup(
            zh.tr("文件与链接", "Files and links"),
            acl.directionSummary(zh, "files", listOf("file", "url", "text")),
        ) {
            Toggle(zh.tr("对该设备始终禁止", "Always block for this device"), blockedFiles) { rule("block.files", it) }
            if (blockedFiles) SyncDetail(zh.tr("日常协同和远控期间都禁止。", "Blocked during sync and remote sessions."))
            else {
                Toggle(zh.tr("日常协同", "Daily sync"), acl.allowFileShare) { save(acl.copy(allowFileShare = it)) }
                if (acl.allowFileShare) {
                    DirectionRules(
                        zh,
                        acl,
                        "files",
                        listOf(
                            "file" to zh.tr("文件 · 接收前询问", "Files · Ask first"),
                            "url" to zh.tr("链接", "Links"),
                            "text" to zh.tr("文本", "Text"),
                        ),
                        ::save,
                    )
                    FileRules(zh, acl, ::save)
                }
            }
        }
        RuleGroup(
            zh.tr("通知同步", "Notifications"),
            acl.directionSummary(zh, "notifications", listOf("post", "reply", "dismiss")),
        ) {
            Toggle(zh.tr("允许通知同步", "Enable notifications"), acl.allowNotifications) { save(acl.copy(allowNotifications = it)) }
            if (acl.allowNotifications) {
                DirectionRules(
                    zh,
                    acl,
                    "notifications",
                    listOf(
                        "post" to zh.tr("转发通知", "Forward posts"),
                        "reply" to zh.tr("回复", "Reply"),
                        "dismiss" to zh.tr("清除", "Dismiss"),
                    ),
                    ::save,
                )
                NotificationRules(zh, acl, ::save)
            }
        }
        TextButton(onClick = { revoke = true }) { Text(zh.tr("解除配对", "Remove pairing"), color = LocalPrismColors.current.statusDanger) }
    }
}
