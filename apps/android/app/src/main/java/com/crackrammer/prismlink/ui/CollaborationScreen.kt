package com.crackrammer.prismlink.ui

import android.Manifest
import android.content.Context
import android.content.Intent
import android.os.Build
import android.provider.Settings
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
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
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.PrismLinkPeerDaemon

internal fun Boolean.tr(zh: String, en: String): String = if (this) zh else en

internal fun collaborationError(zh: Boolean, failure: String): String = when {
    "permission_denied" in failure -> zh.tr("对方未授权，请检查设备权限", "Check access on the other device")
    "player_unavailable" in failure -> zh.tr("播放器已退出或没有活动播放器", "No active player")
    "unsupported" in failure -> zh.tr("该播放器不支持此操作", "Unsupported by this player")
    "timeout" in failure -> zh.tr("对方未确认，请检查实际状态", "No confirmation. Check the device.")
    "pin" in failure.lowercase() -> zh.tr("检查配对码和有效期", "Check pairing code and expiration")
    else -> zh.tr("操作未完成，请检查连接和权限", "Check the connection and permissions")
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
        runCatching { action(checkNotNull(PrismLinkPeerService.activeDaemon)) }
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
            Text(peer.displayName.ifBlank { peer.deviceId.take(12) }, maxLines = 1, overflow = TextOverflow.Ellipsis, fontWeight = FontWeight.Medium)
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
internal fun PairedDeviceSection(zh: Boolean, onRemote: (AndroidPairedPeer) -> Unit, onSelect: (String) -> Unit, onOpen: () -> Unit) {
    val peers = rememberPeerSnapshot().pairedPeers.filterNot { it.revoked }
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
    onRemote: (AndroidPairedPeer) -> Unit,
    notice: (String) -> Unit,
    modifier: Modifier,
) {
    val context = LocalContext.current
    val sync = rememberPeerSnapshot()
    val peers = sync.pairedPeers.filterNot { it.revoked }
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
    val offers = sync.pendingFiles.filter { selectedId == null || it.deviceId == selectedId }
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
                        SyncTitle(selected.displayName)
                        SyncDetail(selected.deviceId)
                        SyncDetail(if (selected.connected) zh.tr("在线", "Online") else zh.tr("离线 · 可管理本机授权", "Offline · Local permissions available"))
                        OutlinedButton(onClick = { onRemote(selected) }, modifier = Modifier.fillMaxWidth()) {
                            Text(zh.tr("发起远控", "Request remote control"))
                        }
                        if (!selected.remoteHostReady) SyncDetail(zh.tr("未检测到对方被控服务，请确认已开启。", "Host status unavailable. Check that hosting is enabled."))
                    }
                }
                item(key = "permissions-$selectedId") { DevicePermissions(zh, selected, notice) }
            } else {
                item { SyncDetail(zh.tr("设备已断开或已解除配对", "Disconnected or pairing removed")) }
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
                        OutlinedButton(onClick = { onPairVisible(!requestPair) }, modifier = Modifier.fillMaxWidth()) {
                            Text(if (requestPair) zh.tr("收起配对", "Close pairing") else zh.tr("配对新设备", "Pair a device"))
                        }
                    } else if (requestPair) {
                        SyncDetail(zh.tr("打开上方的后台协同，即可用协同码配对。", "Turn on sync above to pair with a code."))
                    }
                }
            }
            if (running && requestPair) {
                item(key = "pair") { CollaborationPair(zh, sync, notice) { onPairVisible(false) } }
            }
        }
        if (running) {
            offers.forEach { file ->
                item(key = "file-${file.deviceId}-${file.transferId}") {
                    SyncCard {
                        val sender = peers.find { it.deviceId == file.deviceId }?.displayName ?: file.deviceId.take(12)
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

@Composable
private fun CollaborationPair(
    zh: Boolean,
    sync: AndroidHostServiceSnapshot,
    notice: (String) -> Unit,
    paired: () -> Unit,
) {
    val scope = rememberCoroutineScope()
    var addr by remember { mutableStateOf("") }
    var pin by remember { mutableStateOf("") }
    var connecting by remember { mutableStateOf(false) }
    var localPin by remember { mutableStateOf("") }
    val connected = sync.pairedPeers.filter { it.connected }.map { it.deviceId }.toSet()
    var previousConnected by remember { mutableStateOf(connected) }
    LaunchedEffect(localPin) {
        if (localPin.isNotBlank()) {
            delay(60_000)
            localPin = ""
        }
    }
    LaunchedEffect(connected) {
        val newlyConnected = connected - previousConnected
        previousConnected = connected
        if (newlyConnected.isNotEmpty() && localPin.isNotEmpty()) {
            localPin = ""
            paired()
        }
    }
    SyncCard {
        SyncTitle(zh.tr("协同配对", "Pair for collaboration"))
        SyncDetail(zh.tr("在一台设备生成协同码，另一台输入地址与 6 位码。请勿使用无线 ADB 码。", "Generate a code on one device and enter its address and code on the other."))
        Text("${sync.lanIp.ifBlank { "—" }}:${sync.peerTcpPort}")
        if (localPin.isNotEmpty()) Text(localPin.chunked(3).joinToString(" "), fontWeight = FontWeight.Bold, fontSize = 24.sp)
        OutlinedButton(onClick = {
            scope.launch {
                val issued = withContext(Dispatchers.IO) {
                    runCatching { checkNotNull(PrismLinkPeerService.activeDaemon).issuePairingPin() }
                }
                PrismLinkPeerService.refreshSnapshot()
                issued.onSuccess { localPin = it }
                    .onFailure { notice(collaborationError(zh, it.message.orEmpty())) }
            }
        }) { Text(zh.tr("生成本机协同码 · 60 秒", "Generate code · 60s")) }
        HorizontalDivider()
        OutlinedTextField(addr, { addr = it }, modifier = Modifier.fillMaxWidth(), singleLine = true,
            label = { Text(zh.tr("对方 IP 地址", "Peer IP address")) }, placeholder = { Text("192.168.1.5:48990") })
        OutlinedTextField(pin, { pin = it.filter { c -> c in '0'..'9' }.take(6) }, modifier = Modifier.fillMaxWidth(), singleLine = true,
            label = { Text(zh.tr("对方协同码", "Peer code")) })
        Button(
            enabled = !connecting && pin.length == 6 && addr.isNotBlank(),
            modifier = Modifier.fillMaxWidth(),
            onClick = {
                val dest = syncEndpoint(addr)
                val code = pin
                scope.launch {
                    connecting = true
                    val ok = peerAction(zh, notice) { it.connectPeer(dest, null, code, false) }
                    connecting = false
                    if (ok) {
                        pin = ""
                        paired()
                        notice(zh.tr("已连接协同设备", "Device connected"))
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
    var excluded by remember { mutableStateOf(settings.getStringSet("excluded", emptySet()).orEmpty().joinToString(", ")) }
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
        OutlinedTextField(excluded, { value ->
            excluded = value
            settings.edit().putStringSet("excluded", value.split(',', '，').map(String::trim).filter(String::isNotEmpty).toSet()).apply()
        }, label = { Text(zh.tr("不转发的应用包名 · 逗号分隔", "Blocked package names, comma separated")) },
            modifier = Modifier.fillMaxWidth())
    }
}
