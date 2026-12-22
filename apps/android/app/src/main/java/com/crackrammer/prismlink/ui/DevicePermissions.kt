package com.crackrammer.prismlink.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.launch
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.AndroidPerPeerAcl
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.valuesFor
import com.crackrammer.prismlink.host.withValues
import com.crackrammer.prismlink.host.validSyncFolder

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
                selected = direction == send, onClick = { send = direction }, modifier = Modifier.weight(1f),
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
        SyncDetail(if (send) zh.tr("发送本机通知，或操作对方通知", "Send local posts or act on remote notifications")
        else zh.tr("接收对方通知，或允许对方操作本机通知", "Receive posts or allow actions on this phone"))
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
    OutlinedTextField(limit, { limit = it.take(5) }, modifier = Modifier.fillMaxWidth(), singleLine = true,
        label = { Text(zh.tr("单文件上限 · MiB", "File size limit · MiB")) }, isError = !limitValid,
        keyboardOptions = androidx.compose.foundation.text.KeyboardOptions(keyboardType = androidx.compose.ui.text.input.KeyboardType.Number))
    if (!limitValid) SyncDetail(zh.tr("请输入 1–16384 的整数", "Enter 1–16384"))
    OutlinedTextField(dir, { dir = it }, modifier = Modifier.fillMaxWidth(), singleLine = true,
        label = { Text(zh.tr("接收子目录", "Receive in subfolder")) }, isError = !dirValid)
    if (!dirValid) SyncDetail(zh.tr("仅填一级目录名，最多 64 字符", "One folder name only, up to 64 characters"))
    OutlinedButton(
        enabled = (limit != savedLimit || dir != savedDir) && limitValid && dirValid,
        onClick = { save(acl.withValues(limitKey, listOfNotNull(limit.toIntOrNull()?.toString())).withValues(dirKey, listOf(dir))) },
    ) { Text(zh.tr("保存文件设置", "Save file settings")) }
}

@Composable
private fun NotificationRules(zh: Boolean, acl: AndroidPerPeerAcl, save: (AndroidPerPeerAcl) -> Unit) {
    val prefix = "notifications.block."
    val saved = acl.valuesFor(prefix).joinToString(", ")
    var editor by remember(saved) { mutableStateOf(saved) }
    val packages = editor.split(',', '，').map(String::trim).filter(String::isNotBlank).distinct()
    val valid = packages.size <= 32 && packages.all { it.length <= 160 && it.none(Char::isWhitespace) }
    Toggle(zh.tr("收发时隐藏通知正文", "Hide message bodies both ways"), acl.rules["notifications.hide_body"] == true) {
        save(acl.copy(rules = acl.rules + ("notifications.hide_body" to it)))
    }
    OutlinedTextField(editor, { editor = it }, modifier = Modifier.fillMaxWidth(), isError = !valid,
        label = { Text(zh.tr("屏蔽应用包名 · 逗号分隔", "Blocked packages, comma separated")) })
    if (!valid) SyncDetail(zh.tr("最多 32 个包名，包名中不能有空格", "Up to 32 package names, without spaces"))
    OutlinedButton(onClick = { save(acl.withValues(prefix, packages)) }, enabled = valid && saved != editor) {
        Text(zh.tr("保存屏蔽列表", "Save blocklist"))
    }
}

@Composable
internal fun DevicePermissions(zh: Boolean, peer: AndroidPairedPeer, notice: (String) -> Unit) {
    val scope = rememberCoroutineScope()
    var saving by remember { mutableStateOf(false) }
    var revoke by remember { mutableStateOf(false) }
    var pendingUnattended by remember { mutableStateOf(false) }
    val acl = peer.acl
    fun save(next: AndroidPerPeerAcl) {
        if (saving) return
        saving = true
        scope.launch {
            try {
                val ok = peerAction(zh, notice) { daemon ->
                    daemon.updatePeerAcl(peer.deviceId, next)
                }
                if (!ok) return@launch
                // Keep the in-flight guard until the shared service snapshot catches up.
                kotlinx.coroutines.withTimeoutOrNull(2400) {
                    while (PrismLinkPeerService.currentSnapshot().pairedPeers.none { it.deviceId == peer.deviceId && it.acl == next }) {
                        kotlinx.coroutines.delay(60)
                    }
                }
            } finally { saving = false }
        }
    }
    fun rule(key: String, enabled: Boolean) = save(acl.copy(rules = acl.rules + (key to enabled)))
    val blocked = zh.tr("始终禁止", "Always blocked")
    val blockedClipboard = acl.rules["block.clipboard"] == true
    val blockedFiles = acl.rules["block.files"] == true
    val inputAllowed = acl.rules["remote.input"] != false
    val remoteAllowed = acl.incomingRemoteControl != "deny" && inputAllowed
    val viewHint = zh.tr("仅查看时暂停剪贴板、文件、手柄和电源操作，保留原有偏好。", "View-only pauses clipboard, files, gamepad and power controls. Your preferences are kept.")
    fun state(enabled: Boolean) = if (enabled) zh.tr("开启", "On") else zh.tr("关闭", "Off")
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
                    save(acl.copy(incomingRemoteControl = "unattended"))
                }) { Text(zh.tr("允许", "Allow")) }
            },
            dismissButton = { TextButton(onClick = { pendingUnattended = false }) { Text(zh.tr("取消", "Cancel")) } },
        )
    }
    SyncCard {
        SyncTitle(zh.tr("设备权限", "Device permissions"))
        if (saving) LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
        if (acl.migrationReview) {
            SyncDetail(zh.tr("已保留配对。无法确认来源的免确认访问已收紧，敏感功能请逐项核对。", "Pairing retained. Check approvals and sensitive permissions after migration."))
            TextButton(onClick = { save(acl.copy(migrationReview = false)) }) {
                Text(zh.tr("我已核对", "Reviewed"))
            }
        }
        SyncDetail(zh.tr("修改立即生效，收紧权限会停止对应任务。", "Changes take effect immediately and stop affected tasks."))
        Toggle(zh.tr("设备状态与电量", "Device status and battery"), acl.allowTelemetry) { save(acl.copy(allowTelemetry = it)) }
        RuleGroup(zh.tr("媒体控制", "Media controls"), state(acl.allowMediaControl)) {
            Toggle(zh.tr("媒体协同", "Enable media"), acl.allowMediaControl) { save(acl.copy(allowMediaControl = it)) }
            if (acl.allowMediaControl) {
                DirectionRules(zh, acl, "media", listOf(
                    "state" to zh.tr("查看播放器与曲目", "View players and tracks"),
                    "play" to zh.tr("播放与暂停", "Play and pause"),
                    "previous" to zh.tr("上一曲", "Previous track"),
                    "next" to zh.tr("下一曲", "Next track"),
                    "seek" to zh.tr("调整进度", "Seek"),
                    "volume" to zh.tr("调整音量", "Change volume"),
                    "mute" to zh.tr("静音", "Mute"),
                ), ::save)
            }
        }
        RuleGroup(zh.tr("剪贴板", "Clipboard"), if (blockedClipboard) blocked else state(acl.allowClipboard)) {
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
                        Row(horizontalArrangement = Arrangement.spacedBy(4.dp)) {
                            listOf(0u, 1u, 5u, 16u, 64u).forEach { mb ->
                                FilterChip(selected = acl.clipboardAutoFetchLanMb == mb,
                                    onClick = { save(acl.copy(clipboardAutoFetchLanMb = mb)) },
                                    label = { Text(if (mb == 0u) zh.tr("关", "Off") else mb.toString()) })
                            }
                        }
                    }
                    SyncDetail(zh.tr("自动跳过系统标记的敏感内容。", "Sensitive clipboard content is skipped."))
                }
                Toggle(zh.tr("远控期间允许", "Allow during remote control"), acl.rules["remote.clipboard"] == true,
                    remoteAllowed) { rule("remote.clipboard", it) }
                if (!inputAllowed) SyncDetail(viewHint)
            }
        }
        RuleGroup(zh.tr("文件与链接", "Files and links"), if (blockedFiles) blocked else state(acl.allowFileShare)) {
            Toggle(zh.tr("对该设备始终禁止", "Always block for this device"), blockedFiles) { rule("block.files", it) }
            if (blockedFiles) SyncDetail(zh.tr("日常协同和远控期间都禁止。", "Blocked during sync and remote sessions."))
            else {
                Toggle(zh.tr("日常协同", "Daily sync"), acl.allowFileShare) { save(acl.copy(allowFileShare = it)) }
                if (acl.allowFileShare) {
                    DirectionRules(zh, acl, "files", listOf(
                        "file" to zh.tr("文件 · 接收前询问", "Files · Ask first"),
                        "url" to zh.tr("链接", "Links"),
                        "text" to zh.tr("文本", "Text"),
                    ), ::save)
                    FileRules(zh, acl, ::save)
                }
                Toggle(zh.tr("远控期间允许传文件", "Transfers during remote control"), acl.rules["remote.files"] == true,
                    remoteAllowed) { rule("remote.files", it) }
                if (!inputAllowed) SyncDetail(viewHint)
            }
        }
        RuleGroup(zh.tr("通知同步", "Notifications"), state(acl.allowNotifications)) {
            Toggle(zh.tr("允许通知同步", "Enable notifications"), acl.allowNotifications) { save(acl.copy(allowNotifications = it)) }
            if (acl.allowNotifications) DirectionRules(zh, acl, "notifications", listOf(
                "post" to zh.tr("转发通知", "Forward posts"), "reply" to zh.tr("回复", "Reply"), "dismiss" to zh.tr("清除", "Dismiss"),
            ), ::save)
            if (acl.allowNotifications) NotificationRules(zh, acl, ::save)
        }
        RuleGroup(zh.tr("允许对方远控本机", "Incoming remote control"), policies[acl.incomingRemoteControl].orEmpty()) {
            policies.forEach { (key, label) ->
                Row(
                    Modifier.fillMaxWidth().clickable {
                        if (key == "unattended") pendingUnattended = true else save(acl.copy(incomingRemoteControl = key))
                    },
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    RadioButton(selected = acl.incomingRemoteControl == key, onClick = {
                        if (key == "unattended") pendingUnattended = true else save(acl.copy(incomingRemoteControl = key))
                    })
                    Text(label)
                }
            }
            if (acl.incomingRemoteControl != "deny") {
                Toggle(zh.tr("键鼠与触控输入", "Keyboard, mouse and touch"), inputAllowed) { rule("remote.input", it) }
                if (!inputAllowed) SyncDetail(viewHint)
                Toggle(zh.tr("手柄", "Gamepad"), acl.rules["remote.gamepad"] == true, remoteAllowed) { rule("remote.gamepad", it) }
                Toggle(zh.tr("电源操作", "Power controls"), acl.rules["remote.power"] == true, remoteAllowed) { rule("remote.power", it) }
                SyncDetail(zh.tr("剪贴板与传文件可在上方对应功能中设置。", "Set clipboard and file access above."))
            }
        }
        TextButton(onClick = { revoke = true }) { Text(zh.tr("解除配对", "Remove pairing"), color = LocalPrismColors.current.statusDanger) }
    }
}
