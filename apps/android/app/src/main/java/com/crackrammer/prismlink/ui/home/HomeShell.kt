package com.crackrammer.prismlink.ui.home

import android.content.Context
import android.os.Environment
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FloatingActionButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LinearProgressIndicator
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationRail
import androidx.compose.material3.NavigationRailItem
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarDuration
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.SnackbarResult
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.crackrammer.prismlink.AndroidSettingsStore
import com.crackrammer.prismlink.DeviceFilter
import com.crackrammer.prismlink.MainActivity
import com.crackrammer.prismlink.PairUriParser
import com.crackrammer.prismlink.ParsedPairUri
import com.crackrammer.prismlink.SavedHostItem
import com.crackrammer.prismlink.SavedHostStore
import com.crackrammer.prismlink.StreamOrientation
import com.crackrammer.prismlink.TouchControlMode
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.ui.AndroidHostScreen
import com.crackrammer.prismlink.ui.AndroidLang
import com.crackrammer.prismlink.ui.AndroidSettingsScreen
import com.crackrammer.prismlink.ui.AndroidThemeMode
import com.crackrammer.prismlink.ui.CollaborationScreen
import com.crackrammer.prismlink.ui.HostSettingsBottomSheet
import com.crackrammer.prismlink.ui.LocalPrismColors
import com.crackrammer.prismlink.ui.PinSixBoxMobile
import com.crackrammer.prismlink.ui.PrismIcons
import com.crackrammer.prismlink.ui.PrismLinkMark
import com.crackrammer.prismlink.ui.QrScannerSheet
import com.crackrammer.prismlink.ui.QuickPairSheet
import com.crackrammer.prismlink.ui.stream.StreamScreen
import com.crackrammer.prismlink.withLanMulticast
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.prismlink_client_ffi.AndroidDiscoveredHost
import uniffi.prismlink_client_ffi.AndroidPairedPeer
import uniffi.prismlink_client_ffi.AndroidPendingApproval
import uniffi.prismlink_client_ffi.PrismLinkAndroidClient
import uniffi.prismlink_client_ffi.PrismLinkFfiException
import java.io.File

internal enum class HomeTab { Devices, Collaboration, Host, Settings }

@Composable
private fun HostAccessAlertObserver(
    zh: Boolean,
    snackbarHostState: SnackbarHostState,
    onOpenHost: () -> Unit,
) {
    var accessAlert by remember { mutableStateOf(PrismLinkPeerService.currentSnapshot().accessAlert) }
    DisposableEffect(Unit) {
        val listener: (AndroidHostServiceSnapshot) -> Unit = { snap ->
            if (snap.accessAlert?.key != accessAlert?.key) {
                accessAlert = snap.accessAlert
            }
        }
        PrismLinkPeerService.addSnapshotListener(listener)
        onDispose { PrismLinkPeerService.removeSnapshotListener(listener) }
    }
    LaunchedEffect(accessAlert?.key) {
        val alert = accessAlert ?: return@LaunchedEffect
        snackbarHostState.currentSnackbarData?.dismiss()
        val result = snackbarHostState.showSnackbar(
            alert.title,
            if (zh) "查看" else "Review",
            duration = SnackbarDuration.Short,
        )
        if (result == SnackbarResult.ActionPerformed) onOpenHost()
    }
}

@Composable
internal fun ConnectingApprovalDialog(
    zh: Boolean,
    approval: AndroidPendingApproval,
    onCancel: () -> Unit,
) {
    val colors = LocalPrismColors.current
    AlertDialog(
        onDismissRequest = {},
        containerColor = colors.cardSurface,
        titleContentColor = colors.textPrimary,
        textContentColor = colors.textSecondary,
        title = { Text(if (zh) "等待被控端审批" else "Waiting for Host Approval") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Text(
                    if (zh) {
                        "正在等待 ${approval.hostName} 操作者点击「允许」或「仅观看」（剩余 ${approval.timeoutSecs} 秒）…"
                    } else {
                        "Waiting for ${approval.hostName} operator approval (up to ${approval.timeoutSecs}s)…"
                    },
                )
                if (approval.detail.isNotBlank()) {
                    Text(approval.detail, fontSize = 12.sp, fontFamily = FontFamily.Monospace)
                }
                LinearProgressIndicator(modifier = Modifier.fillMaxWidth())
            }
        },
        confirmButton = {
            OutlinedButton(onClick = onCancel) {
                Text(if (zh) "取消连接" else "Cancel")
            }
        },
    )
}

@Composable
internal fun DeepLinkConfirmDialog(
    zh: Boolean,
    parsed: ParsedPairUri,
    onConfirm: (ConnectTargetSnapshot) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    val safeHostName = sanitizeDeepLinkDisplayText(
        raw = parsed.hostName ?: "PrismLink Host",
        maxLen = 64,
        fallback = "PrismLink Host",
    )
    val rawEp = parsed.addrs.take(4).joinToString(", ").ifBlank { parsed.relayServer ?: "LAN" }
    val safeEp = sanitizeDeepLinkDisplayText(raw = rawEp, maxLen = 160)

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = colors.cardSurface,
        titleContentColor = colors.textPrimary,
        textContentColor = colors.textSecondary,
        title = { Text(if (zh) "信任并连接配对主机？" else "Trust & Connect Host?") },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    text = safeHostName,
                    color = colors.textPrimary,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold,
                    maxLines = 2,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = "ID: ${parsed.hostId.takeLast(16).uppercase()}",
                    fontSize = 12.sp,
                    fontFamily = FontFamily.Monospace,
                    maxLines = 1,
                    overflow = TextOverflow.Ellipsis,
                )
                Text(
                    text = safeEp,
                    fontSize = 12.sp,
                    fontFamily = FontFamily.Monospace,
                    maxLines = 3,
                    overflow = TextOverflow.Ellipsis,
                )
            }
        },
        confirmButton = {
            Button(
                onClick = { onConfirm(buildDeepLinkConnectTarget(parsed)) },
                colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
            ) {
                Text(if (zh) "信任并连接" else "Trust & Connect")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(if (zh) "取消" else "Cancel")
            }
        },
    )
}

@Composable
internal fun PinChallengeDialog(
    zh: Boolean,
    challenge: PinChallengeState,
    connecting: Boolean,
    onVerify: (ConnectTargetSnapshot) -> Unit,
    onDismiss: () -> Unit,
) {
    val colors = LocalPrismColors.current
    var pinInput by remember(challenge) { mutableStateOf("") }
    var pwInput by remember(challenge) { mutableStateOf("") }
    var usePw by remember(challenge) { mutableStateOf(false) }

    AlertDialog(
        onDismissRequest = onDismiss,
        containerColor = colors.cardSurface,
        titleContentColor = colors.textPrimary,
        textContentColor = colors.textSecondary,
        title = {
            Text(
                if (usePw) (if (zh) "输入无人值守密码" else "Unattended Password")
                else (if (zh) "输入 6 位配对码" else "Enter 6-Digit PIN"),
            )
        },
        text = {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                Text(
                    text = "${challenge.hostName} (${challenge.fingerprint})",
                    color = colors.textPrimary,
                    fontFamily = FontFamily.Monospace,
                    fontSize = 12.5.sp,
                )
                if (!usePw) {
                    Text(
                        if (zh) "首次配对或解除配对后，请在对方被控页生成新码。已配对设备重连通常只需对方批准。"
                        else "For first pairing or after removal, generate a new code on the Host. Reconnects normally only need approval.",
                        fontSize = 13.sp,
                    )
                }
                if (challenge.unattendedPasswordAccepted) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        OutlinedButton(
                            onClick = { usePw = false },
                            modifier = Modifier.weight(1f),
                            colors = if (!usePw) ButtonDefaults.outlinedButtonColors(containerColor = colors.accentSoft)
                            else ButtonDefaults.outlinedButtonColors(),
                        ) {
                            Text(if (zh) "配对码" else "6-Digit PIN", fontSize = 12.sp)
                        }
                        OutlinedButton(
                            onClick = { usePw = true },
                            modifier = Modifier.weight(1f),
                            colors = if (usePw) ButtonDefaults.outlinedButtonColors(containerColor = colors.accentSoft)
                            else ButtonDefaults.outlinedButtonColors(),
                        ) {
                            Text(if (zh) "无人值守密码" else "Password", fontSize = 12.sp)
                        }
                    }
                }
                if (!usePw) {
                    PinSixBoxMobile(value = pinInput, onValueChange = { pinInput = it })
                } else {
                    OutlinedTextField(
                        value = pwInput,
                        onValueChange = { pwInput = it },
                        label = { Text(if (zh) "访问密码" else "Password") },
                        singleLine = true,
                        visualTransformation = PasswordVisualTransformation(),
                        modifier = Modifier.fillMaxWidth(),
                    )
                }
            }
        },
        confirmButton = {
            Button(
                enabled = !connecting && (if (usePw) pwInput.isNotEmpty() else pinInput.length == 6),
                onClick = {
                    onVerify(
                        challenge.target.copy(
                            pin = if (usePw) "" else pinInput,
                            password = if (usePw) pwInput else "",
                        ),
                    )
                },
                colors = ButtonDefaults.buttonColors(containerColor = colors.accentPrimary, contentColor = Color.White),
            ) {
                Text(if (zh) "验证连接" else "Verify & Connect")
            }
        },
        dismissButton = {
            TextButton(onClick = onDismiss) {
                Text(if (zh) "取消" else "Cancel")
            }
        },
    )
}

@Composable
internal fun PrismLinkApp(
    client: PrismLinkAndroidClient,
    lang: AndroidLang,
    onSelectLang: (AndroidLang) -> Unit,
    themeMode: AndroidThemeMode,
    onSelectTheme: (AndroidThemeMode) -> Unit,
    openHostRequests: Boolean,
    onHostOpened: () -> Unit,
    openCollaboration: Boolean = false,
    onCollaborationOpened: () -> Unit = {},
    incomingDeepLink: String?,
    onDeepLinkConsumed: () -> Unit,
    onStreamingChanged: (Boolean) -> Unit,
    onModalOverlayChanged: (Boolean) -> Unit,
    onHardwarePadChanged: (Boolean) -> Unit,
    onKeepScreenOnChanged: (Boolean) -> Unit,
) {
    val zh = lang == AndroidLang.ZhCn
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val hostPrefs = remember { context.getSharedPreferences("prismlink_hosts", Context.MODE_PRIVATE) }
    val settingsPrefs = remember { context.getSharedPreferences("prismlink_settings", Context.MODE_PRIVATE) }

    var savedHosts by remember { mutableStateOf(SavedHostStore.load(hostPrefs)) }
    var settings by remember { mutableStateOf(AndroidSettingsStore.load(settingsPrefs)) }
    var discoveredHosts by remember { mutableStateOf<List<AndroidDiscoveredHost>>(emptyList()) }
    var scanningLan by remember { mutableStateOf(false) }

    var activeTab by remember { mutableStateOf(HomeTab.Devices) }
    var syncPeerId by remember { mutableStateOf<String?>(null) }
    var showSyncPair by remember { mutableStateOf(false) }
    LaunchedEffect(Unit) {
        val prefs = PrismLinkPeerService.loadPrefs(context)
        if (prefs.hostEnabled || prefs.collaborationEnabled) PrismLinkPeerService.syncService(context)
    }
    fun selectTab(tab: HomeTab) {
        activeTab = tab
        syncPeerId = null
        showSyncPair = false
    }
    fun openSyncPeer(id: String) {
        activeTab = HomeTab.Collaboration
        syncPeerId = id
        showSyncPair = false
    }

    var filterMode by remember { mutableStateOf(DeviceFilter.All) }
    var searchQuery by remember { mutableStateOf("") }

    var showQuickPairSheet by remember { mutableStateOf(false) }
    var quickPairInitialTab by remember { mutableIntStateOf(0) }
    var showQrScanner by remember { mutableStateOf(false) }
    var editingHost by remember { mutableStateOf<SavedHostItem?>(null) }
    var pendingDeepLinkConfirm by remember { mutableStateOf<ParsedPairUri?>(null) }
    var pinChallenge by remember { mutableStateOf<PinChallengeState?>(null) }

    var connectedCodec by remember { mutableStateOf<String?>(null) }
    var lastTarget by remember { mutableStateOf<ConnectTargetSnapshot?>(null) }
    var connecting by remember { mutableStateOf(false) }
    var pendingApproval by remember { mutableStateOf<AndroidPendingApproval?>(null) }

    val snackbarHostState = remember { SnackbarHostState() }
    val scope = rememberCoroutineScope()
    val clientNodeId = remember { runCatching { client.clientFingerprint() }.getOrDefault("local") }

    fun showNotice(msg: String) {
        scope.launch {
            snackbarHostState.currentSnackbarData?.dismiss()
            snackbarHostState.showSnackbar(msg)
        }
    }

    LaunchedEffect(openHostRequests, connectedCodec) {
        if (openHostRequests && connectedCodec == null) {
            selectTab(HomeTab.Host)
            showQuickPairSheet = false
            onHostOpened()
        }
    }
    LaunchedEffect(openCollaboration, connectedCodec) {
        if (openCollaboration && connectedCodec == null) {
            selectTab(HomeTab.Collaboration)
            showQuickPairSheet = false
            onCollaborationOpened()
        }
    }
    if (connectedCodec == null && activeTab != HomeTab.Host) {
        HostAccessAlertObserver(
            zh = zh,
            snackbarHostState = snackbarHostState,
            onOpenHost = { selectTab(HomeTab.Host) },
        )
    }

    LaunchedEffect(connectedCodec) {
        onStreamingChanged(connectedCodec != null)
    }
    LaunchedEffect(settings.keepScreenOn) {
        onKeepScreenOnChanged(settings.keepScreenOn)
    }

    // Configure private downloads dir inside app external files or cache so downloads always succeed
    LaunchedEffect(Unit) {
        val dlDir = context.getExternalFilesDir(Environment.DIRECTORY_DOWNLOADS)
            ?: File(context.cacheDir, "downloads")
        dlDir.mkdirs()
        client.setFileSaveDir(dlDir.absolutePath)
    }

    // Poll pending Host approval status while dialing
    LaunchedEffect(connecting) {
        if (!connecting) {
            pendingApproval = null
            return@LaunchedEffect
        }
        while (isActive && connecting) {
            pendingApproval = client.pendingApproval()
            delay(200)
        }
        pendingApproval = null
    }

    fun scanLanHosts() {
        if (scanningLan) return
        scanningLan = true
        scope.launch {
            try {
                val found = withContext(Dispatchers.IO) {
                    withLanMulticast(context) { client.discoverLanHosts(1200u) }
                }
                discoveredHosts = found
                if (found.isEmpty()) {
                    showNotice(if (zh) "未在局域网发现新主机" else "No new hosts discovered on LAN")
                }
            } catch (cancelled: CancellationException) {
                throw cancelled
            } catch (_: Exception) {
                showNotice(if (zh) "扫描局域网失败，请重试" else "LAN scan failed. Try again.")
            } finally {
                scanningLan = false
            }
        }
    }

    LaunchedEffect(Unit) {
        scanLanHosts()
    }

    fun reportConnectionFailure(target: ConnectTargetSnapshot, err: Throwable) {
        if (err.message.orEmpty().contains("Pair again in Collaboration", ignoreCase = true)) {
            selectTab(HomeTab.Collaboration)
            showSyncPair = true
            showNotice(if (zh) "授权已撤销或无法读取，请用新的协同码重新配对" else "Access revoked or unavailable. Pair again with a new sync code.")
            return
        }
        when (err) {
            is PrismLinkFfiException.PinRequired -> {
                pinChallenge = PinChallengeState(
                    target = target,
                    hostName = err.hostName,
                    fingerprint = err.fingerprint,
                    unattendedPasswordAccepted = err.unattendedPasswordAccepted,
                )
            }
            is PrismLinkFfiException.ApprovalDenied -> {
                showNotice(
                    if (zh) "被控端操作者拒绝了本次连接：${err.reason}"
                    else "Host operator denied connection: ${err.reason}",
                )
            }
            else -> {
                showNotice(
                    err.message ?: if (zh) "无法连接至目标主机，请检查网络或中继设置" else "Connection failed",
                )
            }
        }
    }

    fun triggerConnect(target: ConnectTargetSnapshot) {
        if (connecting) return
        connecting = true
        scope.launch {
            val result = withContext(Dispatchers.IO) {
                runCatching { client.connectWithConfig(buildConnectConfig(target, settings)) }
            }
            connecting = false
            pendingApproval = null
            result.onSuccess { negotiated ->
                pinChallenge = null
                val primaryAddr = target.candidates.firstOrNull()?.let { formatEndpointHostPort(it) } ?: ""
                val verifiedHostId = client.connectedHostId() ?: target.hostId
                lastTarget = target.copy(hostId = verifiedHostId, pin = "")
                val verifiedName = client.connectedHostName()?.takeIf { it.isNotBlank() } ?: target.nameHint
                savedHosts = SavedHostStore.upsert(
                    hostPrefs,
                    SavedHostItem(
                        displayName = verifiedName,
                        tcpAddr = primaryAddr,
                        udpPort = target.udpPort,
                        hostId = verifiedHostId,
                        linkBadge = SavedHostStore.inferLinkBadge(primaryAddr, target.relayServer),
                        candidateAddrs = target.candidates.map { formatEndpointHostPort(it) }
                            .filter { it.isNotBlank() }
                            .ifEmpty { if (primaryAddr.isNotBlank()) listOf(primaryAddr) else emptyList() },
                        wolMac = target.wolMac,
                        relayServer = target.relayServer?.trim()?.ifEmpty { null },
                    ),
                )
                client.setAecEnabled(settings.aec3Enabled)
                connectedCodec = negotiated
            }.onFailure { err ->
                reportConnectionFailure(target, err)
            }
        }
    }

    fun connectPaired(peer: AndroidPairedPeer) {
        if (peer.revoked || connecting) return
        val saved = savedHosts.firstOrNull { it.hostId == peer.deviceId }
        val lan = discoveredHosts.firstOrNull { it.hostId == peer.deviceId }
        val target = buildPairedPeerConnectTarget(peer, saved, lan, settings)
        if (target == null) {
            showNotice(if (zh) "未获取远控地址，请通过配对页添加远控地址" else "No remote address. Add the host from Pair.")
            return
        }
        selectTab(HomeTab.Devices)
        triggerConnect(target)
    }

    fun routeParsedPairUri(parsed: ParsedPairUri) {
        when (val route = resolvePairUriRoute(parsed)) {
            PairUriRoute.Expired -> {
                showNotice(if (zh) "配对二维码已过期，请在被控端重新生成" else "Pairing QR expired; regenerate on Host")
            }
            is PairUriRoute.Collaboration -> {
                selectTab(HomeTab.Collaboration)
                showSyncPair = true
                if (route.canAutoConnect) {
                    scope.launch {
                        val res = connectCollabFromPairUri(context, route)
                        if (res.isSuccess) {
                            showSyncPair = false
                            showNotice(if (zh) "已通过二维码配对协同设备" else "Paired collaboration device via QR")
                        } else {
                            showNotice(if (zh) "协同配对失败，请在协同页确认" else "Collaboration pairing failed; check Sync tab")
                        }
                    }
                }
            }
            is PairUriRoute.RemoteControlConfirm -> {
                pendingDeepLinkConfirm = route.parsed
            }
        }
    }

    LaunchedEffect(incomingDeepLink) {
        val raw = incomingDeepLink ?: return@LaunchedEffect
        onDeepLinkConsumed()
        val parsed = PairUriParser.parse(raw)
        if (parsed == null) {
            showNotice(if (zh) "配对链接格式无效" else "Invalid pairing link")
        } else {
            routeParsedPairUri(parsed)
        }
    }

    // Active Stream Screen
    if (connectedCodec != null) {
        StreamScreen(
            zh = zh,
            client = client,
            settings = settings.copy(
                width = lastTarget?.overrideWidth ?: settings.width,
                height = lastTarget?.overrideHeight ?: settings.height,
                fps = lastTarget?.overrideFps ?: settings.fps,
                bitrateMbps = lastTarget?.overrideBitrateMbps ?: settings.bitrateMbps,
                chroma444 = lastTarget?.overrideChroma444 ?: settings.chroma444,
                streamOrientation = lastTarget?.overrideOrientation
                    ?.let { n -> StreamOrientation.entries.firstOrNull { it.name == n } }
                    ?: settings.streamOrientation,
                defaultTouchMode = lastTarget?.overrideTouchMode
                    ?.let { n -> TouchControlMode.entries.firstOrNull { it.name == n } }
                    ?: settings.defaultTouchMode,
            ),
            negotiatedCodec = connectedCodec!!,
            onSaveGlobalSettings = { next ->
                settings = next
                AndroidSettingsStore.save(settingsPrefs, next)
            },
            onModalOverlayChanged = onModalOverlayChanged,
            onHardwarePadChanged = onHardwarePadChanged,
            onReconnect = {
                val target = lastTarget ?: throw CancellationException("Session closed")
                val config = buildConnectConfig(target, settings)
                withContext(Dispatchers.IO) {
                    runCatching {
                        if (config.candidateTcpAddrs.isEmpty()) client.reconnectWithConfig(config)
                        else withLanMulticast(context) { client.reconnectWithConfig(config) }
                    }
                }.onSuccess { codec ->
                    if (lastTarget !== target) throw CancellationException("Session closed")
                    connectedCodec = codec
                    client.setAecEnabled(settings.aec3Enabled)
                }
            },
            onReconnectFailed = { error ->
                if (error != null) {
                    lastTarget?.let { reportConnectionFailure(it, error) }
                } else {
                    showNotice(
                        if (zh) "重连失败，请检查网络后重新连接"
                        else "Couldn’t reconnect. Check your network and try again.",
                    )
                }
            },
            onDisconnect = {
                (context as? MainActivity)?.heldInput?.releaseAll()
                client.disconnect()
                lastTarget = null
                connectedCodec = null
            },
        )
        return
    }

    // Full-screen QR Scanner overlay
    if (showQrScanner) {
        BackHandler { showQrScanner = false }
        QrScannerSheet(
            zh = zh,
            onScanned = { parsed ->
                showQrScanner = false
                routeParsedPairUri(parsed)
            },
            onDismiss = { showQrScanner = false },
        )
        return
    }

    // Pending Host Operator Approval Dialog
    pendingApproval?.let { appr ->
        ConnectingApprovalDialog(
            zh = zh,
            approval = appr,
            onCancel = { client.cancelConnect() },
        )
    }

    // H-5 Secure Deep-Link / QR Pairing Confirmation Dialog (strictly isolated credentials!)
    pendingDeepLinkConfirm?.let { parsed ->
        DeepLinkConfirmDialog(
            zh = zh,
            parsed = parsed,
            onConfirm = { target ->
                pendingDeepLinkConfirm = null
                triggerConnect(target)
            },
            onDismiss = { pendingDeepLinkConfirm = null },
        )
    }

    // Interactive PIN / Unattended Password Challenge Dialog
    pinChallenge?.let { ch ->
        PinChallengeDialog(
            zh = zh,
            challenge = ch,
            connecting = connecting,
            onVerify = { nextTarget ->
                pinChallenge = null
                triggerConnect(nextTarget)
            },
            onDismiss = { pinChallenge = null },
        )
    }

    // Per-Host Settings & Auto-Unlock Bottom Sheet
    editingHost?.let { host ->
        HostSettingsBottomSheet(
            host = host,
            zh = zh,
            formatEndpoint = { raw -> formatEndpointHostPort(raw) },
            onDismiss = { editingHost = null },
            onSave = { updated ->
                savedHosts = SavedHostStore.update(hostPrefs, host.id, updated)
                editingHost = null
                showNotice(if (zh) "已保存 ${updated.displayName} 的单机配置" else "Saved settings for ${updated.displayName}")
            },
            globalSettings = settings,
        )
    }

    // Quick Pair Bottom Sheet
    if (showQuickPairSheet) {
        QuickPairSheet(
            zh = zh,
            initialTab = quickPairInitialTab,
            initialAddr = savedHosts.firstOrNull()?.tcpAddr ?: "192.168.1.100:48989",
            initialUdpPort = savedHosts.firstOrNull()?.udpPort ?: 48990,
            initialRelayServer = settings.defaultRelayServer,
            initialRelayKey = settings.defaultRelayKey,
            connecting = connecting,
            onOpenQrScanner = { showQrScanner = true },
            onCollaborationPair = {
                showQuickPairSheet = false
                selectTab(HomeTab.Collaboration)
                showSyncPair = true
            },
            onParsedUriConnect = { parsed ->
                showQuickPairSheet = false
                routeParsedPairUri(parsed)
            },
            onManualConnect = { addr, udp, pin, pw, relay, rKey ->
                val formatted = formatEndpointHostPort(addr)
                triggerConnect(
                    ConnectTargetSnapshot(
                        candidates = if (formatted.isNotBlank()) listOf(formatted) else emptyList(),
                        udpPort = udp,
                        pin = pin,
                        hostId = savedHosts.firstOrNull { it.tcpAddr == formatted }?.hostId,
                        password = pw,
                        relayServer = relay.ifBlank { null },
                        relayKey = rKey.ifBlank { null },
                        nameHint = addr.substringBefore(':').ifBlank { "PrismLink Host" },
                        wolMac = null,
                    ),
                )
            },
            onDismiss = { showQuickPairSheet = false },
        )
    }

    // Responsive Shell: Bottom NavigationBar on phone, NavigationRail on tablet/wide landscape
    BoxWithConstraints(modifier = Modifier.fillMaxSize().background(colors.canvasBg)) {
        val isWide = maxWidth >= 640.dp

        @Composable
        fun HomeContent(contentPadding: PaddingValues) {
            if (activeTab == HomeTab.Collaboration || syncPeerId != null) {
                CollaborationScreen(
                    zh = zh,
                    selectedId = syncPeerId,
                    onSelect = { id ->
                        if (id == null) syncPeerId = null else openSyncPeer(id)
                    },
                    requestPair = showSyncPair,
                    onPairVisible = { showSyncPair = it },
                    discoveredHosts = discoveredHosts,
                    onRemote = ::connectPaired,
                    notice = ::showNotice,
                    modifier = Modifier.padding(contentPadding),
                )
            } else if (activeTab == HomeTab.Settings) {
                AndroidSettingsScreen(
                    zh = zh,
                    settings = settings,
                    onChange = { next ->
                        settings = next
                        AndroidSettingsStore.save(settingsPrefs, next)
                    },
                    themeMode = themeMode,
                    onSelectTheme = onSelectTheme,
                    lang = lang,
                    onSelectLang = onSelectLang,
                    clientNodeId = clientNodeId,
                    onCheckAppUpdate = { ver, pre -> client.checkAppUpdate(ver, pre) },
                    modifier = Modifier.padding(contentPadding),
                )
            } else if (activeTab == HomeTab.Host) {
                AndroidHostScreen(
                    zh = zh,
                    onDevice = ::openSyncPeer,
                    onShowNotice = { msg -> showNotice(msg) },
                    modifier = Modifier.padding(contentPadding),
                )
            } else {
                DevicesScreen(
                    zh = zh,
                    savedHosts = savedHosts,
                    discoveredHosts = discoveredHosts,
                    settings = settings,
                    connecting = connecting,
                    scanningLan = scanningLan,
                    filterMode = filterMode,
                    onFilterModeChange = { filterMode = it },
                    searchQuery = searchQuery,
                    onSearchQueryChange = { searchQuery = it },
                    onConnectTarget = ::triggerConnect,
                    onConnectPaired = ::connectPaired,
                    onOpenSyncPeer = ::openSyncPeer,
                    onOpenCollaboration = { selectTab(HomeTab.Collaboration) },
                    onOpenQrScanner = { showQrScanner = true },
                    onScanLan = ::scanLanHosts,
                    onOpenManualAdd = {
                        quickPairInitialTab = 2
                        showQuickPairSheet = true
                    },
                    onToggleFavorite = { host ->
                        savedHosts = SavedHostStore.toggleFavorite(hostPrefs, host.id)
                    },
                    onEditHost = { host -> editingHost = host },
                    onWakeHost = { host, mac ->
                        scope.launch {
                            val ok = withContext(Dispatchers.IO) {
                                runCatching { client.wakeHostWol(mac) }.isSuccess
                            }
                            showNotice(
                                if (ok) (if (zh) "已向 ${host.displayName} 发送唤醒魔术包" else "Sent WoL magic packet to ${host.displayName}")
                                else (if (zh) "发送 WoL 失败" else "Failed to send WoL"),
                            )
                        }
                    },
                    onRemoveHost = { host ->
                        savedHosts = SavedHostStore.remove(hostPrefs, host.id)
                    },
                    onShowNotice = ::showNotice,
                    modifier = Modifier.padding(contentPadding),
                )
            }
        }

        val cycleTheme = {
            val next = when (themeMode) {
                AndroidThemeMode.System -> AndroidThemeMode.Dark
                AndroidThemeMode.Dark -> AndroidThemeMode.Light
                AndroidThemeMode.Light -> AndroidThemeMode.System
            }
            onSelectTheme(next)
        }

        if (isWide) {
            Row(modifier = Modifier.fillMaxSize()) {
                NavigationRail(
                    containerColor = colors.sidebarBg,
                    contentColor = colors.textPrimary,
                    header = {
                        Column(
                            horizontalAlignment = Alignment.CenterHorizontally,
                            verticalArrangement = Arrangement.spacedBy(10.dp),
                            modifier = Modifier.padding(top = 14.dp, bottom = 8.dp),
                        ) {
                            PrismLinkMark(size = 32.dp)
                            FloatingActionButton(
                                onClick = {
                                    quickPairInitialTab = 0
                                    showQuickPairSheet = true
                                },
                                containerColor = colors.accentPrimary,
                                contentColor = Color.White,
                                modifier = Modifier.size(44.dp),
                            ) {
                                Icon(PrismIcons.Plus, contentDescription = if (zh) "添加主机" else "Add Host", modifier = Modifier.size(20.dp))
                            }
                        }
                    },
                ) {
                    NavigationRailItem(
                        selected = activeTab == HomeTab.Devices,
                        onClick = { selectTab(HomeTab.Devices) },
                        icon = { Icon(PrismIcons.Monitor, contentDescription = null, modifier = Modifier.size(20.dp)) },
                        label = { Text(if (zh) "设备" else "Devices", fontSize = 11.sp) },
                    )
                    NavigationRailItem(
                        selected = activeTab == HomeTab.Collaboration,
                        onClick = { selectTab(HomeTab.Collaboration) },
                        icon = { Icon(PrismIcons.Share, contentDescription = null, modifier = Modifier.size(20.dp)) },
                        label = { Text(if (zh) "协同" else "Sync", fontSize = 11.sp) },
                    )
                    NavigationRailItem(
                        selected = activeTab == HomeTab.Host,
                        onClick = { selectTab(HomeTab.Host) },
                        icon = { Icon(PrismIcons.ShieldCheck, contentDescription = null, modifier = Modifier.size(20.dp)) },
                        label = { Text(if (zh) "被控" else "Host", fontSize = 11.sp) },
                    )
                    NavigationRailItem(
                        selected = activeTab == HomeTab.Settings,
                        onClick = { selectTab(HomeTab.Settings) },
                        icon = { Icon(PrismIcons.Settings, contentDescription = null, modifier = Modifier.size(20.dp)) },
                        label = { Text(if (zh) "设置" else "Settings", fontSize = 11.sp) },
                    )
                }

                Scaffold(
                    containerColor = colors.canvasBg,
                    snackbarHost = { SnackbarHost(snackbarHostState) },
                    topBar = {
                        CompactTopBar(
                            zh = zh,
                            title = when (activeTab) {
                                HomeTab.Devices -> if (zh) "我的设备" else "My Devices"
                                HomeTab.Collaboration -> if (zh) "跨端协同" else "Collaboration"
                                HomeTab.Host -> if (zh) "本机被控" else "Android Host"
                                HomeTab.Settings -> if (zh) "客户端设置" else "Settings"
                            },
                            showBrand = false,
                            scanningLan = scanningLan,
                            themeMode = themeMode,
                            onScanLan = if (activeTab == HomeTab.Devices && syncPeerId == null) ({ scanLanHosts() }) else null,
                            onCycleTheme = cycleTheme,
                        )
                    },
                ) { pad ->
                    HomeContent(pad)
                }
            }
        } else {
            Scaffold(
                containerColor = colors.canvasBg,
                snackbarHost = { SnackbarHost(snackbarHostState) },
                topBar = {
                    CompactTopBar(
                        zh = zh,
                        title = when (activeTab) {
                            HomeTab.Devices -> "PrismLink"
                            HomeTab.Collaboration -> if (zh) "跨端协同" else "Collaboration"
                            HomeTab.Host -> if (zh) "本机被控" else "Android Host"
                            HomeTab.Settings -> if (zh) "设置" else "Settings"
                        },
                        showBrand = activeTab == HomeTab.Devices,
                        scanningLan = scanningLan,
                        themeMode = themeMode,
                        onScanLan = if (activeTab == HomeTab.Devices && syncPeerId == null) ({ scanLanHosts() }) else null,
                        onCycleTheme = cycleTheme,
                    )
                },
                bottomBar = {
                    NavigationBar(
                        containerColor = colors.sidebarBg,
                        tonalElevation = 0.dp,
                    ) {
                        NavigationBarItem(
                            selected = activeTab == HomeTab.Devices,
                            onClick = { selectTab(HomeTab.Devices) },
                            icon = { Icon(PrismIcons.Monitor, contentDescription = null, modifier = Modifier.size(21.dp)) },
                            label = { Text(if (zh) "设备" else "Devices", fontSize = 11.5.sp) },
                        )
                        NavigationBarItem(
                            selected = activeTab == HomeTab.Collaboration,
                            onClick = { selectTab(HomeTab.Collaboration) },
                            icon = { Icon(PrismIcons.Share, contentDescription = null, modifier = Modifier.size(21.dp)) },
                            label = { Text(if (zh) "协同" else "Sync", fontSize = 11.5.sp) },
                        )
                        NavigationBarItem(
                            selected = false,
                            onClick = {
                                quickPairInitialTab = 0
                                showQuickPairSheet = true
                            },
                            icon = {
                                Box(
                                    modifier = Modifier
                                        .size(38.dp)
                                        .clip(CircleShape)
                                        .background(colors.accentPrimary),
                                    contentAlignment = Alignment.Center,
                                ) {
                                    Icon(
                                        imageVector = PrismIcons.Plus,
                                        contentDescription = if (zh) "添加主机" else "Add Host",
                                        tint = Color.White,
                                        modifier = Modifier.size(20.dp),
                                    )
                                }
                            },
                            label = { Text(if (zh) "配对" else "Pair", fontSize = 11.5.sp) },
                        )
                        NavigationBarItem(
                            selected = activeTab == HomeTab.Host,
                            onClick = { selectTab(HomeTab.Host) },
                            icon = { Icon(PrismIcons.ShieldCheck, contentDescription = null, modifier = Modifier.size(21.dp)) },
                            label = { Text(if (zh) "被控" else "Host", fontSize = 11.5.sp) },
                        )
                        NavigationBarItem(
                            selected = activeTab == HomeTab.Settings,
                            onClick = { selectTab(HomeTab.Settings) },
                            icon = { Icon(PrismIcons.Settings, contentDescription = null, modifier = Modifier.size(21.dp)) },
                            label = { Text(if (zh) "设置" else "Settings", fontSize = 11.5.sp) },
                        )
                    }
                },
            ) { pad ->
                HomeContent(pad)
            }
        }
    }
}

@Composable
private fun CompactTopBar(
    zh: Boolean,
    title: String,
    showBrand: Boolean,
    scanningLan: Boolean,
    themeMode: AndroidThemeMode,
    onScanLan: (() -> Unit)?,
    onCycleTheme: () -> Unit,
) {
    val colors = LocalPrismColors.current
    Surface(
        color = colors.sidebarBg,
        tonalElevation = 0.dp,
    ) {
        Column {
            Row(
                modifier = Modifier
                    .fillMaxWidth()
                    .statusBarsPadding()
                    .height(56.dp)
                    .padding(horizontal = 16.dp),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (showBrand) {
                        PrismLinkMark(size = 28.dp)
                    }
                    Text(
                        text = title,
                        color = colors.textPrimary,
                        fontSize = 18.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = (-0.3).sp,
                    )
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(2.dp),
                ) {
                    if (onScanLan != null) {
                        IconButton(onClick = onScanLan, enabled = !scanningLan) {
                            if (scanningLan) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(18.dp),
                                    strokeWidth = 2.dp,
                                    color = colors.accentPrimary,
                                )
                            } else {
                                Icon(
                                    imageVector = PrismIcons.Refresh,
                                    contentDescription = if (zh) "扫描局域网" else "Scan LAN",
                                    tint = colors.textSecondary,
                                    modifier = Modifier.size(20.dp),
                                )
                            }
                        }
                    }
                    IconButton(onClick = onCycleTheme) {
                        Icon(
                            imageVector = if (themeMode == AndroidThemeMode.Light) PrismIcons.Sun else PrismIcons.Moon,
                            contentDescription = if (zh) "切换主题" else "Toggle theme",
                            tint = colors.textSecondary,
                            modifier = Modifier.size(20.dp),
                        )
                    }
                }
            }
            HorizontalDivider(color = colors.hairlineBorder, thickness = 0.75.dp)
        }
    }
}
