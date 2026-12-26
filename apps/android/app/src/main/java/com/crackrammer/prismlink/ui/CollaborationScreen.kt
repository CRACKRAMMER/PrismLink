package com.crackrammer.prismlink.ui

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.os.Build
import android.os.PersistableBundle
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.NotificationManagerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkNotificationListener
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.syncEndpoint
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.PrismLinkPeerDaemon
import java.net.URLEncoder

internal fun Boolean.tr(zh: String, en: String): String = if (this) zh else en

internal fun AndroidPairedPeer.effectiveName(): String =
    customAlias?.takeIf { it.isNotBlank() } ?: displayName.ifBlank { deviceId.take(12) }

internal fun requiresNewSyncCode(failure: String?): Boolean {
    val reason = failure?.lowercase() ?: return false
    return "revoked" in reason || "pinrequired" in reason || "pin_required" in reason ||
        "device not paired" in reason
}

internal fun collaborationError(zh: Boolean, failure: String): String {
    val reason = failure.lowercase()
    return when {
        "[err_protocol_upgrade_required]" in reason || "plaintext pin" in reason || "upgrade both devices" in reason || "skipped pake" in reason ->
            zh.tr("配对协议已升级，请将两端更新至最新版本后重新配对。", "Pairing protocol updated. Update PrismLink on both devices and pair again.")
        "invalid tcp_addr" in reason || "invalid peer address" in reason ->
            zh.tr("请输入对方的 IP 地址，可附加协同端口，例如 192.168.1.5:48990", "Use the peer IP and optional sync port, e.g. 192.168.1.5:48990")
        "[err_rate_limited]" in reason || ("rate" in reason && "limit" in reason) -> zh.tr("尝试过于频繁，请稍后生成新协同码", "Too many attempts. Wait before generating a new code.")
        "[err_identity_mismatch]" in reason || "peer nodeid mismatch" in reason || "device_id mismatch" in reason || ("identity" in reason && ("not match" in reason || "expected" in reason)) ->
            zh.tr("设备身份与原配对不符，请核对地址。若已更换设备，请使用配对新设备。", "Device identity changed. Check the address or pair a new device.")
        requiresNewSyncCode(reason) ->
            zh.tr("需要重新配对。请在对方协同页生成新码。", "Pair again with a new code from the other device’s Sync page.")
        "[err_pake_pin_invalid]" in reason || "pake" in reason || "pin" in reason ->
            zh.tr("协同码不正确或已过期。请在对方协同页生成新码，60 秒内输入。", "Wrong or expired code. Generate a new Sync code and enter it within 60 seconds.")
        "not connected" in reason || "offline" in reason -> zh.tr("设备已离线，请在设备详情中重新连接", "Device offline. Reconnect in device details.")
        "paused" in reason || "daemon unavailable" in reason -> zh.tr("协同服务未就绪，请确认两端都已开启后台协同", "Enable background sync on both devices and try again.")
        "permission denied by" in reason || "permission_denied" in reason || "acl" in reason ->
            zh.tr("当前操作未获授权，请核对两端设备详情中的发送和接收权限", "Check send and receive permissions on both devices.")
        "player_unavailable" in reason -> zh.tr("播放器已退出或没有活动播放器", "No active player")
        "unsupported" in reason -> zh.tr("对方不支持此操作", "This operation is unsupported")
        "timeout" in reason || "timed out" in reason || "unreachable" in reason || "no route" in reason ->
            zh.tr("连接超时，请核对局域网地址、网络隔离和对方协同 TCP 端口", "Timed out. Check the LAN address, network isolation and peer sync TCP port.")
        "refused" in reason || "os error 111" in reason ->
            zh.tr("对方拒绝连接。请开启对方后台协同，确认协同端口（默认 TCP 48990）允许访问。", "Connection refused. Enable sync on the peer and check its TCP port (default 48990).")
        "tls" in reason || "alpn" in reason || "eof" in reason || "reset by peer" in reason ->
            zh.tr("协同握手失败。请核对两端版本和协同端口（默认 48990），并确认对方未暂停协同。", "Handshake failed. Check versions, the sync port (default 48990), and whether sync is paused.")
        "security policy" in reason -> zh.tr("安全策略阻止了此操作，请检查分享的内容或文件", "Security policy blocked this operation. Check the shared content.")
        else -> zh.tr("协同服务没有返回有效结果，请重启后台协同后重试", "No valid response. Restart background sync and try again.")
    }
}

@Composable
internal fun SyncCard(content: @Composable ColumnScope.() -> Unit) {
    val colors = LocalPrismColors.current
    Surface(shape = RoundedCornerShape(18.dp), color = colors.cardSurface, contentColor = colors.textPrimary) {
        Column(
            Modifier.fillMaxWidth().padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
            content = content,
        )
    }
}

@Composable
internal fun SyncTitle(text: String) {
    Text(text, color = LocalPrismColors.current.textPrimary, fontSize = 16.sp, fontWeight = FontWeight.SemiBold)
}

@Composable
internal fun SyncDetail(text: String) {
    Text(text, color = LocalPrismColors.current.textSecondary, fontSize = 13.sp, lineHeight = 19.sp)
}

@Composable
private fun rememberPeerSnapshot(): AndroidHostServiceSnapshot {
    var snap by remember { mutableStateOf(PrismLinkPeerService.currentSnapshot()) }
    DisposableEffect(Unit) {
        val listener: (AndroidHostServiceSnapshot) -> Unit = { snap = it }
        PrismLinkPeerService.addSnapshotListener(listener)
        onDispose { PrismLinkPeerService.removeSnapshotListener(listener) }
    }
    return snap
}

@Composable
internal fun RemovePairingDialog(id: String, zh: Boolean, dismiss: () -> Unit, notice: (String) -> Unit) {
    AlertDialog(
        onDismissRequest = dismiss,
        title = { Text(zh.tr("解除配对？", "Remove pairing?")) },
        text = { Text(zh.tr("该设备的远控和协同连接都将断开，恢复时需要重新配对。", "This stops remote control and collaboration. Pair again to reconnect.")) },
        confirmButton = {
            TextButton(onClick = {
                dismiss()
                PrismLinkPeerService.revokeAuthorizedClient(id) { ok ->
                    notice(if (ok) zh.tr("已解除配对", "Pairing removed") else zh.tr("未能全部撤销，请检查该设备", "Not fully revoked. Check the device."))
                }
            }) { Text(zh.tr("解除配对", "Remove"), color = LocalPrismColors.current.statusDanger) }
        },
        dismissButton = { TextButton(onClick = dismiss) { Text(zh.tr("取消", "Cancel")) } },
    )
}

internal suspend fun peerAction(
    zh: Boolean,
    notice: (String) -> Unit,
    action: (PrismLinkPeerDaemon) -> Unit,
): Boolean {
    val result = withContext(Dispatchers.IO) {
        runCatching { action(checkNotNull(PrismLinkPeerService.activeDaemon) { "daemon unavailable" }) }
    }
    PrismLinkPeerService.refreshSnapshot()
    result.exceptionOrNull()?.let { notice(collaborationError(zh, it.message.orEmpty())) }
    return result.isSuccess
}

@Composable
private fun DeviceRow(zh: Boolean, peer: AndroidPairedPeer, onRemote: ((AndroidPairedPeer) -> Unit)? = null, open: () -> Unit) {
    val colors = LocalPrismColors.current
    Row(
        modifier = Modifier.fillMaxWidth().clickable(onClick = open).padding(vertical = 10.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        Icon(PrismIcons.Monitor, contentDescription = null, tint = colors.accentPrimary)
        Column(Modifier.weight(1f)) {
            Text(peer.effectiveName(), maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
            val status = if (peer.connected) zh.tr("在线", "Online") else zh.tr("离线", "Offline")
            val battery = if (peer.connected && peer.batteryPercent.toInt() <= 100) " · ${peer.batteryPercent}%" else ""
            SyncDetail(listOf(status, peer.platformOs).filter { it.isNotBlank() }.joinToString(" · ") + battery)
        }
        if (peer.acl.migrationReview) Text(zh.tr("核对权限", "Review"), color = colors.statusDerp, fontSize = 12.sp)
        if (onRemote != null && peer.remoteHostReady && peer.connected && !peer.acl.migrationReview) {
            TextButton(onClick = { onRemote(peer) }) { Text(zh.tr("远控", "Control")) }
        }
        Icon(PrismIcons.ArrowRight, contentDescription = zh.tr("设备详情", "Device details"), tint = colors.textMuted)
    }
}

@Composable
internal fun PairedDeviceSection(
    zh: Boolean,
    excludeIds: Set<String> = emptySet(),
    onRemote: (AndroidPairedPeer) -> Unit,
    onSelect: (String) -> Unit,
    onOpen: () -> Unit,
) {
    val peers = rememberPeerSnapshot().pairedPeers.filter { !it.revoked && it.deviceId !in excludeIds }
    if (peers.isEmpty()) return
    SyncCard {
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween, verticalAlignment = Alignment.CenterVertically) {
            SyncTitle(zh.tr("已配对设备", "Paired devices"))
            TextButton(onClick = onOpen) { Text(zh.tr("协同", "Sync")) }
        }
        peers.forEach { DeviceRow(zh, it, onRemote) { onSelect(it.deviceId) } }
    }
}

@Composable
internal fun CollaborationScreen(
    zh: Boolean,
    selectedId: String?,
    onSelect: (String?) -> Unit,
    requestPair: Boolean,
    onPairVisible: (Boolean) -> Unit,
    discoveredHosts: List<AndroidDiscoveredHost> = emptyList(),
    onRemote: (AndroidPairedPeer) -> Unit,
    notice: (String) -> Unit,
    modifier: Modifier,
) {
    val context = LocalContext.current
    val sync = rememberPeerSnapshot()
    val peers = sync.pairedPeers.filterNot { it.revoked }
    val revoked = sync.pairedPeers.filter { it.revoked }
    var pairTarget by remember { mutableStateOf<AndroidPairedPeer?>(null) }
    var reconnecting by remember { mutableStateOf(false) }
    var showRenameLocalDialog by remember { mutableStateOf(false) }
    var localNameDraft by remember(sync.peerDeviceName) { mutableStateOf(sync.peerDeviceName) }
    var renamePeerTarget by remember { mutableStateOf<AndroidPairedPeer?>(null) }
    var peerAliasDraft by remember { mutableStateOf("") }
    val selected = peers.singleOrNull { it.deviceId == selectedId }
    val running = sync.collaborationRunning
    val scope = rememberCoroutineScope()
    val launcher = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { }
    val toggle: (Boolean) -> Unit = { enable ->
        if (enable && Build.VERSION.SDK_INT >= 33 && !NotificationManagerCompat.from(context).areNotificationsEnabled()) {
            launcher.launch(Manifest.permission.POST_NOTIFICATIONS)
        }
        runCatching { PrismLinkPeerService.setCollaboration(context, enable) }
            .onFailure { notice(zh.tr("无法切换后台服务", "Cannot toggle background service")) }
    }
    LaunchedEffect(running) {
        if (running && peers.isEmpty() && selectedId == null) onPairVisible(true)
    }
    BackHandler(enabled = selectedId != null || requestPair) {
        if (selectedId != null) onSelect(null) else onPairVisible(false)
    }
    val listState = key(selectedId) { androidx.compose.foundation.lazy.rememberLazyListState() }
    fun repair(peer: AndroidPairedPeer) {
        pairTarget = peer
        onSelect(null)
        onPairVisible(true)
    }
    LaunchedEffect(requestPair, pairTarget?.deviceId) {
        if (!requestPair) pairTarget = null else if (selectedId == null) listState.scrollToItem(0)
    }
    val offers = sync.pendingFiles.filter { selectedId == null || it.deviceId == selectedId }
    if (showRenameLocalDialog) {
        AlertDialog(
            onDismissRequest = { showRenameLocalDialog = false },
            title = { Text(zh.tr("修改本机显示名称", "Rename this device")) },
            text = {
                OutlinedTextField(
                    value = localNameDraft,
                    onValueChange = { localNameDraft = it.take(64) },
                    singleLine = true,
                    label = { Text(zh.tr("本机名称", "Device name")) },
                    modifier = Modifier.fillMaxWidth(),
                )
            },
            confirmButton = {
                TextButton(
                    enabled = localNameDraft.trim().isNotEmpty(),
                    onClick = {
                        val trimmed = localNameDraft.trim()
                        showRenameLocalDialog = false
                        PrismLinkPeerService.setLocalDeviceName(context, trimmed) { ok ->
                            notice(if (ok) zh.tr("已更新本机名称", "Device name updated") else zh.tr("名称更新失败", "Failed to update name"))
                        }
                    },
                ) { Text(zh.tr("保存", "Save")) }
            },
            dismissButton = {
                TextButton(onClick = { showRenameLocalDialog = false }) { Text(zh.tr("取消", "Cancel")) }
            },
        )
    }
    renamePeerTarget?.let { targetPeer ->
        AlertDialog(
            onDismissRequest = { renamePeerTarget = null },
            title = { Text(zh.tr("修改设备显示名称", "Rename peer")) },
            text = {
                Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = peerAliasDraft,
                        onValueChange = { peerAliasDraft = it.take(64) },
                        singleLine = true,
                        label = { Text(zh.tr("显示名称（留空恢复原名）", "Alias (blank resets)")) },
                        placeholder = { Text(targetPeer.displayName) },
                        modifier = Modifier.fillMaxWidth(),
                    )
                    if (!targetPeer.customAlias.isNullOrBlank()) {
                        SyncDetail(zh.tr("原始名称：${targetPeer.displayName}", "Original: ${targetPeer.displayName}"))
                    }
                }
            },
            confirmButton = {
                TextButton(onClick = {
                    val alias = peerAliasDraft.trim().takeIf { it.isNotEmpty() && it != targetPeer.displayName }
                    renamePeerTarget = null
                    PrismLinkPeerService.renamePeer(targetPeer.deviceId, alias) { ok ->
                        notice(
                            if (ok) {
                                if (alias != null) zh.tr("已更新设备名称", "Peer renamed")
                                else zh.tr("已恢复设备原名", "Restored original name")
                            } else zh.tr("更新失败", "Rename failed"),
                        )
                    }
                }) { Text(zh.tr("保存", "Save")) }
            },
            dismissButton = {
                TextButton(onClick = { renamePeerTarget = null }) { Text(zh.tr("取消", "Cancel")) }
            },
        )
    }
    LazyColumn(
        modifier.fillMaxSize(),
        state = listState,
        contentPadding = PaddingValues(16.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        if (selectedId != null) {
            item {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    IconButton(onClick = { onSelect(null) }) {
                        Icon(PrismIcons.ArrowLeft, zh.tr("返回", "Back"), tint = LocalPrismColors.current.textPrimary)
                    }
                    SyncTitle(zh.tr("设备详情", "Device details"))
                }
            }
            if (selected != null) {
                item {
                    SyncCard {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(Modifier.weight(1f)) {
                                SyncTitle(selected.effectiveName())
                                if (!selected.customAlias.isNullOrBlank() && selected.displayName != selected.effectiveName()) {
                                    SyncDetail(zh.tr("原名：${selected.displayName}", "Original: ${selected.displayName}"))
                                }
                            }
                            TextButton(onClick = {
                                peerAliasDraft = selected.customAlias?.takeIf { it.isNotBlank() } ?: selected.displayName
                                renamePeerTarget = selected
                            }) { Text(zh.tr("重命名", "Rename")) }
                        }
                        SyncDetail(selected.deviceId)
                        SyncDetail(if (selected.connected) zh.tr("在线", "Online") else zh.tr("离线 · 可管理本机授权", "Offline · Local permissions available"))
                        val isMigratedLegacy = selected.trustSource == "migrated_v02_known_host"
                        if (running && !selected.connected) {
                            if (isMigratedLegacy) {
                                SyncDetail(
                                    zh.tr(
                                        "此设备由旧版迁移，尚未建立双向协同证书，请点击下方重新配对。",
                                        "Migrated from a legacy remote entry; pair again with a sync PIN to enable collaboration.",
                                    ),
                                )
                            } else {
                                val address = selected.collaborationEndpoints.firstOrNull()
                                if (address != null) {
                                    SyncDetail(address)
                                    Button(enabled = !reconnecting && !requiresNewSyncCode(selected.lastDialError), onClick = {
                                        reconnecting = true
                                        scope.launch {
                                            try {
                                                val ok = peerAction(zh, notice) { it.connectPeer(address, selected.deviceId, null, false) }
                                                if (ok) notice(zh.tr("协同已重新连接", "Sync reconnected"))
                                            } finally { reconnecting = false }
                                        }
                                    }) { Text(zh.tr("重新连接协同", "Reconnect sync")) }
                                }
                            }
                            OutlinedButton(onClick = { repair(selected) }) { Text(zh.tr("使用新码重新配对", "Pair again with a new code")) }
                        }
                        if (running && selected.connected && selected.acl.allowTelemetry) {
                            OutlinedButton(
                                onClick = {
                                    scope.launch {
                                        if (peerAction(zh, notice) { it.ringPeer(selected.deviceId, 10u, false) }) {
                                            notice(zh.tr("已发送响铃找设备请求", "Ring request sent"))
                                        }
                                    }
                                },
                                modifier = Modifier.fillMaxWidth(),
                            ) {
                                Icon(PrismIcons.Bell, contentDescription = null, modifier = Modifier.size(16.dp))
                                Spacer(Modifier.width(6.dp))
                                Text(zh.tr("响铃找设备", "Ring / Find device"))
                            }
                        }
                        OutlinedButton(onClick = { onRemote(selected) }, modifier = Modifier.fillMaxWidth()) {
                            Text(zh.tr("发起远控", "Request remote control"))
                        }
                        if (!selected.remoteHostReady) SyncDetail(zh.tr("未检测到对方被控服务，请确认已开启。", "Host status unavailable. Check that hosting is enabled."))
                        // Background retry results must not move any of the actions under a tap.
                        if (running && !selected.connected && !isMigratedLegacy) {
                            selected.lastDialError?.takeIf { it.isNotBlank() }?.let { err ->
                                SyncDetail(zh.tr("协同连接 · ", "Sync · ") + collaborationError(zh, err))
                            }
                        }
                    }
                }
                item(key = "permissions-$selectedId") { DevicePermissions(zh, selected, notice) }
            } else {
                item {
                    SyncCard {
                        SyncDetail(zh.tr("设备已断开或已解除配对", "Disconnected or pairing removed"))
                        revoked.find { it.deviceId == selectedId }?.let { peer ->
                            OutlinedButton(onClick = { repair(peer) }) { Text(zh.tr("重新配对", "Pair again")) }
                        }
                    }
                }
            }
        } else {
            item {
                SyncCard {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Column(Modifier.weight(1f)) {
                            SyncTitle(zh.tr("后台协同", "Background sync"))
                            SyncDetail(if (running) zh.tr("${peers.count { it.connected }} 台设备在线", "${peers.count { it.connected }} online")
                            else zh.tr("无需开启本机被控或提权", "Works without hosting or elevated access"))
                        }
                        Switch(checked = running, onCheckedChange = toggle)
                    }
                    if (sync.collaborationError != null) {
                        Text(zh.tr("协同启动失败，请检查端口是否被占用", "Cannot start sync. Check the port."), color = LocalPrismColors.current.statusDanger)
                    }
                    if (running) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            SyncDetail(zh.tr("本机名称：${sync.peerDeviceName}", "This device: ${sync.peerDeviceName}"))
                            TextButton(onClick = {
                                localNameDraft = sync.peerDeviceName
                                showRenameLocalDialog = true
                            }) { Text(zh.tr("改名", "Rename")) }
                        }
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                        ) {
                            OutlinedButton(
                                onClick = { onPairVisible(!requestPair) },
                                modifier = Modifier.weight(1f),
                            ) {
                                Text(if (requestPair) zh.tr("收起配对", "Close pairing") else zh.tr("配对新设备", "Pair a device"))
                            }
                            if (peers.any { !it.connected }) {
                                OutlinedButton(onClick = {
                                    PrismLinkPeerService.reconnectAllPeers()
                                    notice(zh.tr("已触发离线设备重连", "Reconnecting offline peers"))
                                }) {
                                    Text(zh.tr("刷新重连", "Reconnect"))
                                }
                            }
                        }
                    } else if (requestPair) {
                        SyncDetail(zh.tr("打开上方的后台协同，即可用协同码配对。", "Turn on sync above to pair with a code."))
                    }
                }
            }
            if (running && requestPair) {
                item(key = "pair") {
                    key(pairTarget?.deviceId) {
                        CollaborationPair(zh, sync, pairTarget, discoveredHosts, notice) { onPairVisible(false) }
                    }
                }
            }
            if (running && revoked.isNotEmpty()) {
                item(key = "revoked") {
                    SyncCard {
                        SyncTitle(zh.tr("已解除配对", "Unpaired devices"))
                        revoked.forEach { peer ->
                            OutlinedButton(onClick = { repair(peer) }) {
                                Text(zh.tr("重新配对 · ", "Pair again · ") + peer.effectiveName())
                            }
                        }
                    }
                }
            }
        }
        if (running) {
            offers.forEach { file ->
                item(key = "file-${file.deviceId}-${file.transferId}") {
                    SyncCard {
                        val sender = peers.find { it.deviceId == file.deviceId }?.effectiveName() ?: file.deviceId.take(12)
                        SyncTitle(zh.tr("$sender 发来的文件", "File from $sender"))
                        Text(file.filename, maxLines = 2, overflow = TextOverflow.Ellipsis)
                        SyncDetail(android.text.format.Formatter.formatFileSize(context, file.totalBytes.toLong()))
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            listOf(true, false).forEach { accept ->
                                OutlinedButton(onClick = {
                                    scope.launch {
                                        peerAction(zh, notice) { it.resolveFile(file.deviceId, file.transferId, accept) }
                                    }
                                }) { Text(if (accept) zh.tr("接收", "Accept") else zh.tr("拒绝", "Reject")) }
                            }
                        }
                    }
                }
            }
            peers.filter { it.connected && it.acl.allowMediaControl && (selectedId == null || it.deviceId == selectedId) }.forEach { peer ->
                item(key = "media-${peer.deviceId}") {
                    PlayerCard(zh, peer, sync, notice, if (selected == null) ({ onSelect(peer.deviceId) }) else null)
                }
            }
        }
        if (selected == null && selectedId == null && peers.isNotEmpty()) {
            item(key = "peers") {
                SyncCard {
                    SyncTitle(zh.tr("设备与权限", "Devices and permissions"))
                    peers.forEach { peer -> DeviceRow(zh, peer) { onSelect(peer.deviceId) } }
                }
            }
        }
        if (running && selected?.connected == true) {
            item { SendContentCard(zh, selected, notice) }
        }
        if (running && selectedId == null) {
            item { NotificationAccessCard(zh) }
            item { SyncInbox(zh, sync, notice) }
        }
    }
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
private fun CollaborationPair(
    zh: Boolean,
    sync: AndroidHostServiceSnapshot,
    target: AndroidPairedPeer?,
    discoveredHosts: List<AndroidDiscoveredHost>,
    notice: (String) -> Unit,
    paired: () -> Unit,
) {
    val context = LocalContext.current
    val scope = rememberCoroutineScope()
    var addr by remember { mutableStateOf(target?.collaborationEndpoints?.firstOrNull().orEmpty()) }
    var scannedExpectedDeviceId by remember { mutableStateOf("") }
    var failure by remember { mutableStateOf<String?>(null) }
    var pin by remember { mutableStateOf("") }
    var connecting by remember { mutableStateOf(false) }
    var localPin by remember { mutableStateOf("") }
    var localPinRemaining by remember { mutableIntStateOf(0) }
    var localPinExpiresAt by remember { mutableLongStateOf(0L) }
    var showScanner by remember { mutableStateOf(false) }

    LaunchedEffect(localPin) {
        if (localPin.isBlank()) {
            localPinRemaining = 0
            return@LaunchedEffect
        }
        while (true) {
            val rem = ((localPinExpiresAt - System.currentTimeMillis()) / 1000L).toInt().coerceAtLeast(0)
            localPinRemaining = rem
            if (rem <= 0) {
                localPin = ""
                break
            }
            delay(1000)
            val active = withContext(Dispatchers.IO) {
                runCatching { PrismLinkPeerService.activeDaemon?.isPairingCodeActive(localPin) }.getOrNull()
            }
            if (active != true) {
                localPin = ""
                localPinRemaining = 0
                break
            }
        }
    }

    val collabQrPayload = remember(localPin, sync.lanIp, sync.peerTcpPort, sync.peerDeviceId, sync.peerDeviceName, localPinExpiresAt) {
        if (localPin.length == 6 && sync.lanIp.isNotBlank()) {
            val hid = URLEncoder.encode(sync.peerDeviceId.ifBlank { "android-peer" }, "UTF-8")
            val name = URLEncoder.encode(
                sync.peerDeviceName.ifBlank { Build.MODEL ?: "PrismLink Android" },
                "UTF-8",
            )
            val addrs = URLEncoder.encode(sync.lanIp, "UTF-8")
            val exp = (localPinExpiresAt / 1000L).coerceAtLeast(0L)
            "prismlink://pair?v=1&hid=$hid&name=$name&addrs=$addrs&tcp=${sync.peerTcpPort}&udp=${sync.peerTcpPort}&pin=$localPin&exp=$exp&scope=collab"
        } else {
            ""
        }
    }
    val collabQrBitmap = remember(collabQrPayload) {
        if (collabQrPayload.isNotEmpty()) QrBitmapUtil.encodeQr(collabQrPayload, 384) else null
    }

    if (showScanner) {
        androidx.compose.ui.window.Dialog(
            onDismissRequest = { showScanner = false },
            properties = androidx.compose.ui.window.DialogProperties(usePlatformDefaultWidth = false),
        ) {
            QrScannerSheet(
                zh = zh,
                onScanned = { parsed ->
                    showScanner = false
                    if (parsed.scope != "collab") {
                        pin = ""
                        scannedExpectedDeviceId = ""
                        failure = zh.tr(
                            "这是远程控制二维码，请到「设备」页扫码连接。",
                            "This is a Remote Control QR code. Scan it from the Devices tab instead.",
                        )
                    } else if (parsed.isExpired()) {
                        pin = ""
                        scannedExpectedDeviceId = ""
                        failure = zh.tr("扫描的配对二维码已过期", "Scanned pairing QR has expired")
                    } else {
                        val ip = parsed.addrs.firstOrNull { it.isNotBlank() }?.trim().orEmpty()
                        val port = parsed.tcpPort
                        if (ip.isBlank()) {
                            pin = ""
                            scannedExpectedDeviceId = ""
                            failure = zh.tr("二维码缺少有效地址", "QR code is missing a valid address")
                        } else {
                            addr = if (ip.contains(':')) "[$ip]:$port" else "$ip:$port"
                            pin = parsed.pin?.filter(Char::isDigit)?.take(6).orEmpty()
                            scannedExpectedDeviceId = parsed.hostId.trim()
                            failure = null
                            notice(zh.tr("已从二维码填入地址与协同码", "Filled address & code from QR"))
                        }
                    }
                },
                onDismiss = { showScanner = false },
            )
        }
    }

    SyncCard {
        SyncTitle(target?.let { zh.tr("重新配对 · ", "Pair again · ") + it.effectiveName() } ?: zh.tr("协同配对", "Pair for collaboration"))
        SyncDetail(zh.tr("两端都要开启后台协同。在一方生成 6 位协同码或二维码，另一方扫码或填入地址即可配对。", "Generate a code or QR on one device, then scan or enter it on the other."))
        Text(zh.tr("本机协同地址 ", "This device ") + "${sync.lanIp.ifBlank { "—" }}:${sync.peerTcpPort}")
        if (localPin.isNotEmpty()) {
            Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                Text(localPin.chunked(3).joinToString(" "), fontWeight = FontWeight.Bold, fontSize = 24.sp)
                SyncDetail("${localPinRemaining}s")
                TextButton(onClick = {
                    PrismLinkPeerService.suppressNextClipboardHash(localPin)
                    val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
                    val clip = ClipData.newPlainText("PrismLink Sync PIN", localPin).apply {
                        description.extras = PersistableBundle().apply {
                            putBoolean(PrismLinkPeerService.ANDROID_EXTRA_IS_SENSITIVE, true)
                        }
                    }
                    cm?.setPrimaryClip(clip)
                    notice(zh.tr("已复制协同码（已标记敏感）", "Sync PIN copied (sensitive)"))
                }) {
                    Text(zh.tr("复制", "Copy"))
                }
            }
            if (collabQrBitmap != null) {
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(12.dp))
                        .background(Color.White)
                        .padding(8.dp),
                ) {
                    Image(
                        bitmap = collabQrBitmap,
                        contentDescription = zh.tr("协同配对二维码", "Collaboration pairing QR code"),
                        modifier = Modifier.size(168.dp),
                    )
                }
            }
        }
        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(onClick = {
                scope.launch {
                    val issued = withContext(Dispatchers.IO) {
                        runCatching { checkNotNull(PrismLinkPeerService.activeDaemon).issuePairingPin() }
                    }
                    PrismLinkPeerService.refreshSnapshot()
                    issued.onSuccess {
                        localPin = it
                        localPinExpiresAt = System.currentTimeMillis() + 60_000L
                        localPinRemaining = 60
                        if (it.isBlank()) notice(zh.tr("未能生成协同码，请检查后台协同服务并重试", "Could not generate a code. Check background sync and retry."))
                    }.onFailure { notice(collaborationError(zh, it.message.orEmpty())) }
                }
            }) { Text(zh.tr("生成本机协同码 · 60 秒", "Generate code · 60s")) }
            if (target == null) {
                OutlinedButton(onClick = { showScanner = true }) {
                    Icon(PrismIcons.QrCode, contentDescription = null, modifier = Modifier.size(15.dp))
                    Spacer(Modifier.width(5.dp))
                    Text(zh.tr("扫码填入", "Scan QR"))
                }
            }
        }
        val lanChoices = remember(discoveredHosts, sync.peerDeviceId) {
            discoveredHosts.filter { it.hostId != sync.peerDeviceId && it.primaryTcpAddr.isNotBlank() }.take(6)
        }
        if (target == null && lanChoices.isNotEmpty()) {
            SyncDetail(zh.tr("局域网发现设备（点击填入地址）：", "Discovered on LAN (tap to fill):"))
            FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp), verticalArrangement = Arrangement.spacedBy(6.dp)) {
                lanChoices.forEach { host ->
                    val raw = host.primaryTcpAddr.trim()
                    val ip = if (raw.startsWith("[")) raw.substringAfter("[").substringBefore("]")
                    else raw.substringBeforeLast(":")
                    val endpoint = if (ip.contains(':')) "[$ip]:48990" else "$ip:48990"
                    FilterChip(
                        selected = addr == endpoint,
                        onClick = { addr = endpoint; pin = ""; scannedExpectedDeviceId = ""; failure = null },
                        label = { Text("${host.displayName} ($ip)", fontSize = 12.sp) },
                    )
                }
            }
        }
        HorizontalDivider()
        OutlinedTextField(addr, { addr = it; pin = ""; scannedExpectedDeviceId = ""; failure = null }, enabled = !connecting, modifier = Modifier.fillMaxWidth(), singleLine = true,
            label = { Text(zh.tr("对方 IP 地址", "Peer IP address")) }, placeholder = { Text("192.168.1.5:48990") })
        OutlinedTextField(pin, { pin = it.mapNotNull { c -> c.digitToIntOrNull() }.take(6).joinToString(""); failure = null }, enabled = !connecting, modifier = Modifier.fillMaxWidth(), singleLine = true,
            label = { Text(zh.tr("对方协同码", "Peer code")) })
        failure?.let { Text(it, color = LocalPrismColors.current.statusDanger, fontSize = 13.sp) }
        Button(
            enabled = !connecting && pin.length == 6 && addr.isNotBlank(),
            modifier = Modifier.fillMaxWidth(),
            onClick = {
                val dest = syncEndpoint(addr)
                val code = pin
                if (dest == "${sync.lanIp}:${sync.peerTcpPort}" || dest == "0.0.0.0:${sync.peerTcpPort}") {
                    failure = zh.tr("这是本机地址，请输入对方协同页显示的局域网 IP", "Use the other device’s LAN address, not this phone’s address.")
                    return@Button
                }
                failure = null
                connecting = true
                scope.launch {
                    val expectedId = target?.deviceId ?: scannedExpectedDeviceId.takeIf { it.isNotBlank() }
                    val ok = try {
                        peerAction(zh, { failure = it }) { it.connectPeer(dest, expectedId, code, false) }
                    } finally { connecting = false }
                    if (ok) {
                        pin = ""
                        paired()
                        notice(zh.tr("已连接协同设备", "Device connected"))
                    } else {
                        pin = ""
                    }
                }
            },
        ) { Text(if (connecting) zh.tr("正在连接…", "Connecting…") else zh.tr("配对并连接", "Pair and connect")) }
    }
}

@Composable
private fun NotificationAccessCard(zh: Boolean) {
    val context = LocalContext.current
    val lifecycleOwner = LocalLifecycleOwner.current
    val settings = remember { context.getSharedPreferences("sync_notifications", Context.MODE_PRIVATE) }
    var privateMode by remember { mutableStateOf(settings.getBoolean("private", true)) }
    var excludedSet by remember { mutableStateOf(settings.getStringSet("excluded", emptySet()).orEmpty().toSet()) }
    var excluded by remember(excludedSet) { mutableStateOf(excludedSet.sorted().joinToString(", ")) }
    var showAppPicker by remember { mutableStateOf(false) }
    fun checkListenerEnabled(): Boolean =
        PrismLinkNotificationListener.instance != null ||
            NotificationManagerCompat.getEnabledListenerPackages(context).contains(context.packageName)
    var accessGranted by remember { mutableStateOf(checkListenerEnabled()) }
    DisposableEffect(lifecycleOwner) {
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                accessGranted = checkListenerEnabled()
            }
        }
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose { lifecycleOwner.lifecycle.removeObserver(observer) }
    }
    SyncCard {
        SyncTitle(zh.tr("本机媒体与通知", "Local playback and notifications"))
        SyncDetail(zh.tr(
            "让对方控制本机播放器需要系统「通知使用权」。通知转发需在设备详情中另行授权。仅控制其他设备时无需授予。",
            "Controlling this phone requires notification access. Forwarding needs separate approval. Controlling other devices requires neither.",
        ))
        OutlinedButton(onClick = {
            runCatching { context.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)) }
        }) {
            Text(if (accessGranted) zh.tr("管理通知使用权", "Manage access")
            else zh.tr("授予通知使用权", "Grant access"))
        }
        Row(verticalAlignment = Alignment.CenterVertically) {
            Text(zh.tr("转发时隐藏标题与正文", "Hide title and body"), Modifier.weight(1f))
            Switch(privateMode, onCheckedChange = {
                settings.edit().putBoolean("private", it).apply()
                privateMode = it
            })
        }
        OutlinedButton(onClick = { showAppPicker = true }) {
            Text(
                zh.tr(
                    if (excludedSet.isEmpty()) "选择不转发的应用" else "管理不转发的应用 (${excludedSet.size})",
                    if (excludedSet.isEmpty()) "Choose blocked apps" else "Blocked apps (${excludedSet.size})",
                ),
            )
        }
        OutlinedTextField(excluded, { value ->
            excluded = value
            val next = value.split(',', '，').map(String::trim).filter(String::isNotEmpty).toSet()
            excludedSet = next
            settings.edit().putStringSet("excluded", next).apply()
        }, label = { Text(zh.tr("不转发的应用包名 · 逗号分隔", "Blocked package names, comma separated")) },
            modifier = Modifier.fillMaxWidth())
    }
    if (showAppPicker) {
        AppBlocklistPickerDialog(
            zh = zh,
            selectedPackages = excludedSet,
            onSave = { picked ->
                showAppPicker = false
                excludedSet = picked
                excluded = picked.sorted().joinToString(", ")
                settings.edit().putStringSet("excluded", picked).apply()
            },
            onDismiss = { showAppPicker = false },
        )
    }
}
