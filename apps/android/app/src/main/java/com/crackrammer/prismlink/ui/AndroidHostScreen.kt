package com.crackrammer.prismlink.ui

import android.Manifest
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.PersistableBundle
import android.provider.Settings
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.Image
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
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.FilterChip
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import kotlinx.coroutines.Job
import kotlinx.coroutines.isActive
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.lifecycle.compose.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.ContextCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import com.crackrammer.prismlink.host.AndroidHostRuntimePrefs
import com.crackrammer.prismlink.host.AndroidHostServiceSnapshot
import com.crackrammer.prismlink.host.PrismLinkPeerService
import com.crackrammer.prismlink.host.PrivilegeManager
import com.crackrammer.prismlink.host.PrivilegeStatus
import com.crackrammer.prismlink.host.PrivilegeTier
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext

private fun activationHint(detail: String, zh: Boolean): String = when {
    detail.startsWith("Root/KernelSU") ->
        if (zh) "未获得 Root 权限。请在 Magisk 或 KernelSU 等管理器中允许 PrismLink，再重试。"
        else "Root access unavailable. Allow PrismLink in your root manager and try again."
    detail.startsWith("Wireless ADB activation failed") && "timeout" in detail ->
        if (zh) "无线 ADB 激活超时。请确认无线调试已开启，并检查当前连接端口。"
        else "Wireless ADB timed out. Check that wireless debugging is on and verify the current port."
    detail.startsWith("Wireless ADB activation failed") ->
        if (zh) "无线 ADB 连接失败。请使用无线调试主页「IP 地址和端口」中的端口。若配对已失效，请重新配对。"
        else "Check the port under IP address & Port on the Wireless debugging screen. Pair again if needed."
    zh && detail.startsWith("Privileged host inactive") -> "请先激活无线 ADB、Shizuku 或 Root。"
    else -> detail
}

@OptIn(ExperimentalLayoutApi::class)
@Composable
fun AndroidHostScreen(
    zh: Boolean,
    onDevice: (String) -> Unit,
    onShowNotice: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()

    var revokeId by remember { mutableStateOf<String?>(null) }
    revokeId?.let { id ->
        RemovePairingDialog(id, zh, { revokeId = null }, onShowNotice)
    }
    var snapshot by remember { mutableStateOf(PrismLinkPeerService.currentSnapshot()) }
    var prefs by remember { mutableStateOf(PrismLinkPeerService.loadPrefs(context)) }
    var rootAvailable by remember { mutableStateOf<Boolean?>(null) }
    var shizukuRunning by remember { mutableStateOf(false) }
    var nowUnixSecs by remember { mutableLongStateOf(System.currentTimeMillis() / 1000L) }

    var busyAction by remember { mutableStateOf<String?>(null) }
    var adbPairingPort by remember { mutableStateOf("") }
    var adbPairingCode by remember { mutableStateOf("") }
    var adbConnectPort by remember { mutableStateOf("") }
    var showManualAdb by remember { mutableStateOf(false) }
    var showQualityPrefs by remember { mutableStateOf(false) }
    var binderToken by remember { mutableStateOf<String?>(null) }
    var binderTokenExpiresUnixSecs by remember { mutableLongStateOf(0L) }
    var pairingWatchSecs by remember { mutableIntStateOf(0) }
    var pairingWatchJob by remember { mutableStateOf<Job?>(null) }
    var pendingEnableNotice by remember { mutableStateOf<String?>(null) }

    DisposableEffect(Unit) {
        onDispose { pairingWatchJob?.cancel() }
    }

    suspend fun refreshLocalEnvironment() {
        rootAvailable = withContext(Dispatchers.IO) { PrivilegeManager.isRootAvailable() }
        shizukuRunning = withContext(Dispatchers.IO) { PrivilegeManager.isShizukuRunning(context) }
    }

    val notifPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { granted ->
        PrismLinkPeerService.startAndSyncHost(context, enableHost = true)
        prefs = PrismLinkPeerService.loadPrefs(context)
        val deferred = pendingEnableNotice
        pendingEnableNotice = null
        if (!granted) {
            onShowNotice(
                if (zh) "已开启被控服务，但通知权限被拒绝：后台常驻与入站审批提醒将无法弹出，建议在系统设置中允许通知。"
                else "Host started, but notification permission was denied: background status and incoming approval alerts will not appear.",
            )
        } else if (deferred != null) {
            onShowNotice(deferred)
        } else if (!snapshot.privilegeStatus.active) {
            onShowNotice(
                if (zh) "已启动后台服务，请在下方完成 Root 或无线 ADB 提权激活"
                else "Service started. Activate Root or Wireless ADB below to accept streams.",
            )
        }
    }

    val lifecycleOwner = LocalLifecycleOwner.current

    DisposableEffect(lifecycleOwner) {
        val snapListener: (AndroidHostServiceSnapshot) -> Unit = { snap ->
            snapshot = snap
        }
        val privListener: (PrivilegeStatus) -> Unit = { priv ->
            snapshot = snapshot.copy(privilegeStatus = priv)
        }
        val observer = LifecycleEventObserver { _, event ->
            if (event == Lifecycle.Event.ON_RESUME) {
                scope.launch {
                    refreshLocalEnvironment()
                }
            }
        }
        PrismLinkPeerService.addSnapshotListener(snapListener)
        PrivilegeManager.addStatusListener(privListener)
        lifecycleOwner.lifecycle.addObserver(observer)
        onDispose {
            PrismLinkPeerService.removeSnapshotListener(snapListener)
            PrivilegeManager.removeStatusListener(privListener)
            lifecycleOwner.lifecycle.removeObserver(observer)
        }
    }

    val needsCountdownTick = (snapshot.pin.isNotBlank() && snapshot.pinExpiresUnixSecs > 0L) ||
        snapshot.pendingApprovals.isNotEmpty() ||
        (binderToken != null && binderTokenExpiresUnixSecs > nowUnixSecs)
    LaunchedEffect(needsCountdownTick) {
        if (!needsCountdownTick) return@LaunchedEffect
        while (true) {
            nowUnixSecs = System.currentTimeMillis() / 1000L
            delay(1_000L)
        }
    }

    fun copyToClipboard(
        label: String,
        value: String,
        toast: String,
        sensitive: Boolean = false,
        suppressSync: Boolean = false,
    ) {
        if (sensitive || suppressSync) {
            PrismLinkPeerService.suppressNextClipboardHash(value)
        }
        val cm = context.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager
        val clip = ClipData.newPlainText(label, value).apply {
            if (sensitive) {
                description.extras = PersistableBundle().apply {
                    putBoolean(PrismLinkPeerService.ANDROID_EXTRA_IS_SENSITIVE, true)
                }
            }
        }
        cm?.setPrimaryClip(clip)
        onShowNotice(toast)
    }

    fun triggerEnableHost(onImmediateSuccessNotice: String? = null): Boolean {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            pendingEnableNotice = onImmediateSuccessNotice
            notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            return false
        }
        PrismLinkPeerService.startAndSyncHost(context, enableHost = true)
        prefs = PrismLinkPeerService.loadPrefs(context)
        if (onImmediateSuccessNotice != null) {
            onShowNotice(onImmediateSuccessNotice)
        } else if (!snapshot.privilegeStatus.active) {
            onShowNotice(
                if (zh) "已启动后台服务，请在下方完成 Root 或无线 ADB 提权激活"
                else "Service started. Activate Root or Wireless ADB below to accept streams.",
            )
        }
        return true
    }

    val preferRoot = snapshot.privilegeStatus.preferRoot(rootAvailable == true)

    fun activateRoot() {
        if (busyAction != null) return
        busyAction = "root"
        scope.launch {
            try {
                val result = withContext(Dispatchers.IO) { PrivilegeManager.activateViaRoot(context) }
                if (result.rootActive) {
                    if (!prefs.hostEnabled) triggerEnableHost()
                    onShowNotice(if (zh) "已使用 Root 激活被控 (UID 0)" else "Host activated via Root (UID 0)")
                } else {
                    onShowNotice(activationHint("Root/KernelSU", zh))
                }
            } finally {
                busyAction = null
            }
        }
    }

    fun activateShizuku() {
        if (busyAction != null) return
        busyAction = "shizuku"
        scope.launch {
            try {
                val result = withContext(Dispatchers.IO) { PrivilegeManager.activateViaShizuku(context) }
                if (result.active) {
                    if (!prefs.hostEnabled) triggerEnableHost()
                    onShowNotice(if (zh) "已通过 Shizuku 激活被控 (UID ${result.uid})" else "Host activated via Shizuku (UID ${result.uid})")
                } else {
                    onShowNotice(activationHint(result.detail, zh))
                }
            } finally {
                busyAction = null
            }
        }
    }

    fun guidedEnableHost() {
        if (busyAction != null) return
        if (snapshot.privilegeStatus.active) {
            triggerEnableHost()
            return
        }
        busyAction = "guided_enable"
        scope.launch {
            try {
                val res = withContext(Dispatchers.IO) { PrivilegeManager.autoActivateBestAvailable(context) }
                val notice = if (res.active) {
                    if (zh) "已自动激活并开启被控 (${res.tier.name}, UID ${res.uid})"
                    else "Auto-activated & started Host (${res.tier.name}, UID ${res.uid})"
                } else {
                    null
                }
                triggerEnableHost(onImmediateSuccessNotice = notice)
            } finally {
                busyAction = null
            }
        }
    }

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
        snapshot.accessAlert?.takeIf { snapshot.pendingApprovals.isEmpty() && it.key.contains(':') }?.let { alert ->
            item(key = "pair-request") {
                HostSectionCard(colors = colors) {
                    Text(alert.title, color = colors.textPrimary, fontWeight = FontWeight.SemiBold)
                    Text(alert.detail, color = colors.textSecondary)
                }
            }
        }
        // 0. Pending Incoming Session Approvals (Highest priority when a desktop requests control)
        if (snapshot.pendingApprovals.isNotEmpty()) {
            item(key = "pending_approvals") {
                Surface(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .border(1.5.dp, colors.accentPrimary, RoundedCornerShape(16.dp)),
                    color = colors.accentSoft,
                ) {
                    Column(
                        modifier = Modifier.padding(14.dp),
                        verticalArrangement = Arrangement.spacedBy(10.dp),
                    ) {
                        Text(
                            text = if (zh) "收到远控连接请求 (${snapshot.pendingApprovals.size})"
                            else "Incoming Remote Control Request (${snapshot.pendingApprovals.size})",
                            color = colors.textPrimary,
                            fontSize = 14.5.sp,
                            fontWeight = FontWeight.Bold,
                        )
                        snapshot.pendingApprovals.forEach { req ->
                            Column(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .background(colors.cardSurface)
                                    .padding(12.dp),
                                verticalArrangement = Arrangement.spacedBy(8.dp),
                            ) {
                                Text(
                                    text = "${req.clientName} (${req.peerAddr})",
                                    color = colors.textPrimary,
                                    fontSize = 13.5.sp,
                                    fontWeight = FontWeight.SemiBold,
                                )
                                Text(
                                    text = if (req.via == "RePair") {
                                        if (zh) "批准后将重新配对并重置设备权限 · 剩余 ${req.remainingSecs}s"
                                        else "Approval pairs again with default permissions · ${req.remainingSecs}s left"
                                    } else if (zh) "链路：${req.via} · 剩余 ${req.remainingSecs}s"
                                    else "Via: ${req.via} · ${req.remainingSecs}s left",
                                    color = colors.textSecondary,
                                    fontSize = 12.sp,
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(8.dp), modifier = Modifier.fillMaxWidth()) {
                                    Button(
                                        onClick = {
                                            PrismLinkPeerService.decidePendingApproval(req.requestId, true) { ok ->
                                                if (!ok) onShowNotice(if (zh) "请求已失效" else "Request expired")
                                            }
                                        },
                                        modifier = Modifier.weight(1f),
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 8.dp),
                                        colors = ButtonDefaults.buttonColors(
                                            containerColor = colors.statusLan,
                                            contentColor = Color.White,
                                        ),
                                    ) {
                                        Text(if (zh) "允许控制" else "Approve", fontSize = 12.5.sp)
                                    }
                                    OutlinedButton(
                                        onClick = {
                                            PrismLinkPeerService.decidePendingApproval(req.requestId, true, viewOnly = true) { ok ->
                                                if (!ok) onShowNotice(if (zh) "请求已失效" else "Request expired")
                                            }
                                        },
                                        modifier = Modifier.weight(1f),
                                        contentPadding = PaddingValues(horizontal = 8.dp, vertical = 8.dp),
                                    ) {
                                        Text(if (zh) "仅查看" else "View", fontSize = 12.5.sp)
                                    }
                                    OutlinedButton(
                                        onClick = {
                                            PrismLinkPeerService.decidePendingApproval(req.requestId, false) { ok ->
                                                if (!ok) onShowNotice(if (zh) "请求已失效" else "Request expired")
                                            }
                                        },
                                        contentPadding = PaddingValues(horizontal = 10.dp, vertical = 8.dp),
                                    ) {
                                        Text(if (zh) "拒绝" else "Deny", color = colors.statusDanger, fontSize = 12.5.sp)
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        // 1. Hero Card: Enable / Disable Android Host Mode + Pairing PIN
        item(key = "host_hero") {
            HostSectionCard(colors = colors) {
                val statusColor = when {
                    snapshot.capturing -> colors.accentPrimary
                    snapshot.hostServerRunning -> colors.statusLan
                    snapshot.hostDesiredEnabled -> colors.statusDerp
                    else -> colors.statusOffline
                }
                val statusText = when {
                    snapshot.capturing ->
                        if (zh) "正在被控 (${snapshot.activeSessionCount} 路连接)"
                        else "Streaming (${snapshot.activeSessionCount} active)"
                    snapshot.hostServerRunning ->
                        if (zh) "被控就绪 · 局域网可发现" else "Host Ready · LAN Discoverable"
                    snapshot.hostDesiredEnabled && !snapshot.privilegeStatus.active ->
                        if (zh) "服务已运行 · 等待提权激活" else "Running · Waiting for Privilege"
                    snapshot.hostDesiredEnabled ->
                        if (zh) "正在启动被控" else "Starting host"
                    else ->
                        if (zh) "被控未开启" else "Host Inactive"
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text(
                            text = if (zh) "本机被控" else "Android Host",
                            color = colors.textPrimary,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.Bold,
                        )
                        Spacer(modifier = Modifier.height(4.dp))
                        Row(
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.spacedBy(6.dp),
                        ) {
                            Box(
                                modifier = Modifier
                                    .size(8.dp)
                                    .clip(CircleShape)
                                    .background(statusColor),
                            )
                            Text(
                                text = statusText,
                                color = statusColor,
                                fontSize = 12.5.sp,
                                fontWeight = FontWeight.SemiBold,
                            )
                        }
                    }
                }

                Text(
                    text = if (zh) {
                        "开启后本手机可作为被控端被电脑/平板低延迟远控。需先通过无线 ADB 或 Root 激活，停止被控不会关闭协同。"
                    } else {
                        "Turn this Android device into a low-latency remote host via Wireless ADB or Root. Stopping the host keeps collaboration active."
                    },
                    color = colors.textSecondary,
                    fontSize = 12.5.sp,
                    lineHeight = 18.sp,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(10.dp),
                ) {
                    if (snapshot.hostDesiredEnabled && snapshot.serviceRunning) {
                        Button(
                            onClick = {
                                PrismLinkPeerService.startAndSyncHost(context, enableHost = false)
                                prefs = PrismLinkPeerService.loadPrefs(context)
                                onShowNotice(if (zh) "正在停止本机被控" else "Stopping host")
                            },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.statusDanger,
                                contentColor = Color.White,
                            ),
                        ) {
                            Icon(PrismIcons.Power, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(if (zh) "停止被控" else "Stop Host")
                        }
                    } else {
                        Button(
                            onClick = { guidedEnableHost() },
                            enabled = rootAvailable != null && busyAction == null,
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.accentPrimary,
                                contentColor = Color.White,
                            ),
                        ) {
                            Icon(PrismIcons.Power, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                when {
                                    preferRoot -> if (zh) "一键开启被控 (Root)" else "Enable Host (Root)"
                                    shizukuRunning -> if (zh) "一键开启被控 (Shizuku)" else "Enable Host (Shizuku)"
                                    else -> if (zh) "开启本机被控" else "Enable Android Host"
                                },
                            )
                        }
                    }
                    if (snapshot.activeSessionCount > 0) {
                        OutlinedButton(
                            onClick = {
                                PrismLinkPeerService.disconnectAllRemoteSessions()
                                onShowNotice(if (zh) "已断开全部远程会话" else "Disconnected all remote sessions")
                            },
                            shape = RoundedCornerShape(12.dp),
                        ) {
                            Text(if (zh) "断开会话" else "Disconnect", color = colors.statusDanger, fontSize = 12.5.sp)
                        }
                    }
                }

                snapshot.lastError?.takeIf { it.isNotBlank() }?.let { err ->
                    Text(
                        text = err,
                        color = colors.statusDanger,
                        fontSize = 12.sp,
                    )
                }

                if (snapshot.audioDegraded) {
                    Text(
                        text = if (zh) {
                            "提示：系统音频内录已优雅降级（${snapshot.audioDegradedReason ?: "不可用"}），画面与触控操控不受影响。"
                        } else {
                            "Audio degraded (${snapshot.audioDegradedReason ?: "unavailable"}); video & input continue normally."
                        },
                        color = colors.statusDerp,
                        fontSize = 12.sp,
                    )
                }

                // Live Connection Address & 6-Digit Pairing PIN when HostServer is running
                if (snapshot.hostServerRunning) {
                    HorizontalDivider(color = colors.hairlineBorder)
                    val addrText = if (snapshot.lanIp.isNotBlank()) {
                        "${snapshot.lanIp}:${snapshot.hostTcpPort}"
                    } else {
                        "0.0.0.0:${snapshot.hostTcpPort}"
                    }
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween,
                        verticalAlignment = Alignment.CenterVertically,
                    ) {
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = if (zh) "本机被控地址 (LAN mDNS 已广播)" else "Host Address (mDNS Advertised)",
                                color = colors.textMuted,
                                fontSize = 11.5.sp,
                            )
                            Text(
                                text = "$addrText · ID ${snapshot.shortFingerprint}",
                                color = colors.textPrimary,
                                fontSize = 13.sp,
                                fontFamily = FontFamily.Monospace,
                                fontWeight = FontWeight.Medium,
                            )
                        }
                        IconButton(onClick = {
                            copyToClipboard("PrismLink Android Host", addrText, if (zh) "已复制地址：$addrText" else "Copied: $addrText")
                        }) {
                            Icon(
                                PrismIcons.Copy,
                                contentDescription = if (zh) "复制本机被控地址" else "Copy host address",
                                tint = colors.textSecondary,
                                modifier = Modifier.size(18.dp),
                            )
                        }
                    }

                    // On-demand 6-digit Pairing PIN (Security P0-1 & P0-2: never auto-minted in background,
                    // marked EXTRA_IS_SENSITIVE when copied so it NEVER syncs to other peers' clipboards!)
                    val remain = (snapshot.pinExpiresUnixSecs - nowUnixSecs).coerceAtLeast(0L)
                    val pinActive = snapshot.pin.isNotBlank() && remain > 0L
                    Surface(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .border(1.dp, colors.accentPrimary.copy(alpha = 0.35f), RoundedCornerShape(12.dp)),
                        color = colors.elevatedSurface,
                    ) {
                        if (pinActive) {
                            Row(
                                modifier = Modifier.padding(horizontal = 14.dp, vertical = 12.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column {
                                    Text(
                                        text = if (zh) "6 位一次性配对 PIN（剩余 ${remain}s）"
                                        else "One-Time 6-Digit PIN (${remain}s left)",
                                        color = colors.textSecondary,
                                        fontSize = 11.5.sp,
                                    )
                                    Text(
                                        text = snapshot.pin.chunked(1).joinToString(" "),
                                        color = colors.accentPrimary,
                                        fontSize = 24.sp,
                                        fontFamily = FontFamily.Monospace,
                                        fontWeight = FontWeight.Bold,
                                    )
                                }
                                Row {
                                    IconButton(onClick = {
                                        copyToClipboard(
                                            "PrismLink PIN",
                                            snapshot.pin,
                                            if (zh) "已安全复制配对 PIN（不同步至其它设备）" else "PIN copied (marked sensitive)",
                                            sensitive = true,
                                        )
                                    }) {
                                        Icon(
                                            PrismIcons.Copy,
                                            contentDescription = if (zh) "复制 6 位配对 PIN" else "Copy 6-digit PIN",
                                            tint = colors.textSecondary,
                                            modifier = Modifier.size(18.dp),
                                        )
                                    }
                                    IconButton(onClick = {
                                        PrismLinkPeerService.refreshPairingPin()
                                        onShowNotice(if (zh) "已重新生成 60s 一次性配对 PIN" else "Issued fresh 60s PIN")
                                    }) {
                                        Icon(
                                            PrismIcons.Refresh,
                                            contentDescription = if (zh) "刷新 6 位配对 PIN" else "Refresh 6-digit PIN",
                                            tint = colors.accentPrimary,
                                            modifier = Modifier.size(18.dp),
                                        )
                                    }
                                }
                            }
                        } else {
                            Row(
                                modifier = Modifier.padding(horizontal = 14.dp, vertical = 10.dp),
                                horizontalArrangement = Arrangement.SpaceBetween,
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Column(modifier = Modifier.weight(1f).padding(end = 8.dp)) {
                                    Text(
                                        text = if (zh) "新设备配对 PIN（按需生成）" else "New Device Pairing PIN",
                                        color = colors.textPrimary,
                                        fontSize = 13.sp,
                                        fontWeight = FontWeight.SemiBold,
                                    )
                                    Text(
                                        text = if (zh) "仅点击时临时生成 60 秒一次性 PIN，避免后台暴露。"
                                        else "Generated on demand for 60s only; never exposed in background.",
                                        color = colors.textMuted,
                                        fontSize = 11.5.sp,
                                    )
                                }
                                Button(
                                    onClick = {
                                        PrismLinkPeerService.refreshPairingPin()
                                        onShowNotice(if (zh) "已生成 60s 一次性配对 PIN" else "Generated 60s pairing PIN")
                                    },
                                    shape = RoundedCornerShape(10.dp),
                                ) {
                                    Text(if (zh) "生成 PIN" else "Issue PIN", fontSize = 12.sp)
                                }
                            }
                        }
                    }

                    if (pinActive && snapshot.pairingUri.isNotBlank()) {
                        val hostQrBitmap = remember(snapshot.pairingUri) {
                            QrBitmapUtil.encodeQr(snapshot.pairingUri, 384)
                        }
                        if (hostQrBitmap != null) {
                            Box(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .padding(vertical = 4.dp),
                                contentAlignment = Alignment.Center,
                            ) {
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(12.dp))
                                        .background(Color.White)
                                        .padding(8.dp),
                                ) {
                                    Image(
                                        bitmap = hostQrBitmap,
                                        contentDescription = if (zh) "被控配对二维码" else "Host pairing QR code",
                                        modifier = Modifier.size(172.dp),
                                    )
                                }
                            }
                        }
                        TextButton(
                            onClick = {
                                copyToClipboard(
                                    "PrismLink Pair URI",
                                    snapshot.pairingUri,
                                    if (zh) "已安全复制配对链接（不同步至其它设备）" else "Copied pairing URI (marked sensitive)",
                                    sensitive = true,
                                )
                            },
                            contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                        ) {
                            Icon(PrismIcons.Link, contentDescription = null, modifier = Modifier.size(14.dp))
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(
                                text = if (zh) "复制配对链接 (prismlink://pair)" else "Copy Pair URI (prismlink://pair)",
                                fontSize = 12.sp,
                            )
                        }
                    }
                }
            }
        }

        // 2. Privilege Activation Card (Tier 2 Root / KernelSU & Tier 1 Wireless ADB / Shizuku)
        item(key = "privilege_card") {
            HostSectionCard(colors = colors) {
                val priv = snapshot.privilegeStatus
                val tierBadgeText = when (priv.tier) {
                    PrivilegeTier.TIER2_ROOT -> if (zh) "Tier 2 · Root / KernelSU (UID ${priv.uid})" else "Tier 2 · Root (UID ${priv.uid})"
                    PrivilegeTier.TIER1_SHIZUKU -> if (zh) "Tier 1 · Shizuku (UID ${priv.uid})" else "Tier 1 · Shizuku (UID ${priv.uid})"
                    PrivilegeTier.TIER1_WIRELESS_ADB -> if (zh) "Tier 1 · 无线 ADB (UID ${priv.uid})" else "Tier 1 · Wireless ADB (UID ${priv.uid})"
                    PrivilegeTier.NONE -> if (zh) "未提权（需激活无线 ADB 或 Root）" else "Inactive (Requires Wireless ADB or Root)"
                }

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(
                            imageVector = PrismIcons.ShieldCheck,
                            contentDescription = null,
                            tint = if (priv.active) colors.statusLan else colors.statusDerp,
                            modifier = Modifier.size(18.dp),
                        )
                        Text(
                            text = if (zh) "提权激活（无线 ADB / Root）" else "Privilege Activation (Wireless ADB / Root)",
                            color = colors.textPrimary,
                            fontSize = 14.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    if (busyAction != null) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                            color = colors.accentPrimary,
                        )
                    }
                }

                Text(
                    text = tierBadgeText,
                    color = if (priv.active) colors.statusLan else colors.textSecondary,
                    fontSize = 12.5.sp,
                    fontWeight = FontWeight.Medium,
                )
                if (priv.detail.isNotBlank() && !priv.active) {
                    Text(
                        text = activationHint(priv.detail, zh),
                        color = colors.textMuted,
                        fontSize = 11.5.sp,
                    )
                }

                // Detected environment hints
                if (preferRoot || shizukuRunning) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (preferRoot) {
                            MiniStatusPill(
                                text = if (zh) "检测到 su，待验证" else "su detected, unverified",
                                tint = colors.statusLan,
                            )
                        }
                        if (shizukuRunning) {
                            MiniStatusPill(
                                text = if (zh) "检测到 Shizuku 运行中" else "Shizuku Running",
                                tint = colors.accentPrimary,
                            )
                        }
                    }
                }

                // Some root managers hide su until the user grants access.
                if (!priv.rootActive) {
                    OutlinedButton(
                        onClick = { activateRoot() },
                        enabled = busyAction == null,
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                    ) {
                        Icon(PrismIcons.Terminal, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(
                            if (rootAvailable == true) {
                                if (zh) "使用 Root 激活 (Tier 2)" else "Activate via Root (Tier 2)"
                            } else if (zh) "尝试 Root 授权" else "Try Root access",
                        )
                    }
                }
                if (shizukuRunning && priv.tier != PrivilegeTier.TIER1_SHIZUKU && !priv.rootActive) {
                    Button(
                        onClick = { activateShizuku() },
                        enabled = busyAction == null,
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = colors.accentPrimary,
                            contentColor = Color.White,
                        ),
                    ) {
                        Icon(PrismIcons.ShieldCheck, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(if (zh) "使用 Shizuku 一键激活 (Tier 1)" else "Activate via Shizuku (Tier 1)")
                    }
                }

                // Tier 1 Wireless ADB Self-Activation Workflow
                HorizontalDivider(color = colors.hairlineBorder)
                Text(
                    text = if (zh) "免 Root 无线调试自激活（Android 11+）" else "Non-Root Wireless Debugging Self-Activation (Android 11+)",
                    color = colors.textPrimary,
                    fontSize = 13.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = if (zh) {
                        "1. 在系统「开发者选项」中开启「无线调试」；\n" +
                            "2. 首次使用点「使用配对码配对」，然后点下方按钮通过通知栏输入 6 位配对码；\n" +
                            "3. 已配对过（含重启后）直接点「一键无线 ADB 激活」即可。"
                    } else {
                        "1. Enable Wireless Debugging in Android Developer Options.\n" +
                            "2. First time: tap 'Pair device with pairing code', then tap below to enter the 6-digit code in the notification.\n" +
                            "3. Already paired: tap 'Auto-Activate via Wireless ADB'."
                    },
                    color = colors.textSecondary,
                    fontSize = 12.sp,
                    lineHeight = 17.sp,
                )

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    OutlinedButton(
                        onClick = {
                            val devIntent = Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS)
                            runCatching { context.startActivity(devIntent) }.onFailure {
                                runCatching { context.startActivity(Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)) }
                            }
                        },
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                    ) {
                        Text(if (zh) "打开开发者选项" else "Developer Options", fontSize = 12.sp)
                    }
                    OutlinedButton(
                        onClick = {
                            if (pairingWatchJob?.isActive == true) {
                                pairingWatchJob?.cancel()
                                pairingWatchJob = null
                                pairingWatchSecs = 0
                                return@OutlinedButton
                            }
                            pairingWatchSecs = 120
                            pairingWatchJob = scope.launch {
                                try {
                                    val deadlineMs = System.currentTimeMillis() + 120_000L
                                    var found: Pair<String, Int>? = null
                                    while (isActive && System.currentTimeMillis() < deadlineMs) {
                                        pairingWatchSecs = ((deadlineMs - System.currentTimeMillis()) / 1000L).toInt().coerceAtLeast(1)
                                        found = withContext(Dispatchers.IO) {
                                            PrivilegeManager.discoverLocalAdbService(context, isPairing = true, timeoutMs = 2_000L)
                                        }
                                        if (found != null) break
                                    }
                                    if (found != null) {
                                        adbPairingPort = found.second.toString()
                                        val posted = PrivilegeManager.showWirelessAdbPairingNotification(context, found.first, found.second)
                                        onShowNotice(
                                            if (posted) {
                                                if (zh) "已发现本机配对端口 ${found.second}，请下拉通知栏填入 6 位配对码或下方手动填入"
                                                else "Found pairing port ${found.second}. Enter 6-digit code in notification or below."
                                            } else {
                                                if (zh) "已发现本机配对端口 ${found.second}（未授通知权限），请在下方手动填入 6 位配对码"
                                                else "Found pairing port ${found.second} (notifications disabled). Enter 6-digit code below."
                                            },
                                        )
                                        showManualAdb = true
                                    } else if (isActive) {
                                        showManualAdb = true
                                        onShowNotice(
                                            if (zh) "120 秒内未发现配对广播，请在下方手动输入端口和 6 位配对码"
                                            else "No pairing mDNS seen in 120s; enter port & 6-digit code manually below.",
                                        )
                                    }
                                } finally {
                                    pairingWatchSecs = 0
                                    pairingWatchJob = null
                                }
                            }
                        },
                        enabled = busyAction == null || pairingWatchSecs > 0,
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                    ) {
                        Text(
                            if (pairingWatchSecs > 0) {
                                if (zh) "取消监听 (${pairingWatchSecs}s)" else "Stop (${pairingWatchSecs}s)"
                            } else if (zh) "监听配对通知" else "Watch Pairing",
                            fontSize = 12.sp,
                        )
                    }
                }

                Button(
                    onClick = {
                        busyAction = "adb_activate"
                        scope.launch {
                            try {
                                val res = withContext(Dispatchers.IO) {
                                    PrivilegeManager.tryAutoReconnectWirelessAdb(context)
                                }
                                if (res.active) {
                                    if (!prefs.hostEnabled) {
                                        triggerEnableHost()
                                    }
                                    onShowNotice(if (zh) "无线 ADB 提权激活成功 (UID ${res.uid})" else "Wireless ADB activated (UID ${res.uid})")
                                } else {
                                    showManualAdb = true
                                    onShowNotice(
                                        if (zh) "未自动连上本机无线调试：请确认已开启无线调试并完成首次配对，或在下方手动输入连接端口"
                                        else "Auto-activate failed; ensure Wireless Debugging is ON & paired, or enter connect port below.",
                                    )
                                }
                            } catch (t: Throwable) {
                                onShowNotice(t.message ?: "Wireless ADB activation failed")
                            } finally {
                                busyAction = null
                            }
                        }
                    },
                    enabled = busyAction == null,
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(12.dp),
                    colors = ButtonDefaults.buttonColors(
                        containerColor = colors.accentPrimary,
                        contentColor = Color.White,
                    ),
                ) {
                    Icon(PrismIcons.Wifi, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(if (zh) "一键无线 ADB 激活" else "Auto-Activate via Wireless ADB")
                }

                TextButton(
                    onClick = { showManualAdb = !showManualAdb },
                    contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                ) {
                    Text(
                        text = if (showManualAdb) {
                            if (zh) "收起手动端口输入" else "Hide Manual Port Input"
                        } else {
                            if (zh) "手动输入无线调试配对码 / 连接端口" else "Enter Wireless ADB Port / Code Manually"
                        },
                        fontSize = 12.sp,
                    )
                }

                if (showManualAdb) {
                    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            OutlinedTextField(
                                value = adbPairingPort,
                                onValueChange = { adbPairingPort = it.filter(Char::isDigit).take(5) },
                                label = { Text(if (zh) "配对端口" else "Pair Port", fontSize = 12.sp) },
                                singleLine = true,
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                modifier = Modifier.weight(1f),
                            )
                            OutlinedTextField(
                                value = adbPairingCode,
                                onValueChange = { adbPairingCode = it.filter(Char::isDigit).take(6) },
                                label = { Text(if (zh) "6 位配对码" else "6-Digit Code", fontSize = 12.sp) },
                                singleLine = true,
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                modifier = Modifier.weight(1f),
                            )
                        }
                        OutlinedButton(
                            onClick = {
                                val port = adbPairingPort.toIntOrNull()
                                if (port == null || port !in 1..65535 || adbPairingCode.length != 6) {
                                    onShowNotice(if (zh) "请填写有效配对端口和 6 位配对码" else "Enter valid port and 6-digit code")
                                    return@OutlinedButton
                                }
                                busyAction = "manual_pair"
                                scope.launch {
                                    try {
                                        val pairRes = withContext(Dispatchers.IO) {
                                            PrivilegeManager.completeWirelessAdbPairing(context, "127.0.0.1", port, adbPairingCode)
                                        }
                                        if (pairRes.isSuccess) {
                                            val act = withContext(Dispatchers.IO) {
                                                PrivilegeManager.tryAutoReconnectWirelessAdb(context)
                                            }
                                            if (act.active) {
                                                if (!prefs.hostEnabled) triggerEnableHost()
                                                onShowNotice(if (zh) "配对并激活成功！" else "Paired & activated!")
                                            } else {
                                                onShowNotice(if (zh) "配对成功！请点「一键无线 ADB 激活」或输入下方连接端口" else "Paired! Tap Auto-Activate or enter connect port below.")
                                            }
                                        } else {
                                            onShowNotice(if (zh) "配对失败：${pairRes.exceptionOrNull()?.message}" else "Pairing failed: ${pairRes.exceptionOrNull()?.message}")
                                        }
                                    } catch (t: Throwable) {
                                        onShowNotice(t.message ?: "Pairing error")
                                    } finally {
                                        busyAction = null
                                    }
                                }
                            },
                            enabled = busyAction == null,
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                        ) {
                            Text(if (zh) "提交配对码并尝试激活" else "Pair & Activate")
                        }

                        Row(
                            horizontalArrangement = Arrangement.spacedBy(8.dp),
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            OutlinedTextField(
                                value = adbConnectPort,
                                onValueChange = { adbConnectPort = it.filter(Char::isDigit).take(5) },
                                label = { Text(if (zh) "无线调试主端口" else "Connect Port", fontSize = 12.sp) },
                                singleLine = true,
                                keyboardOptions = KeyboardOptions(keyboardType = KeyboardType.Number),
                                modifier = Modifier.weight(1f),
                            )
                            Button(
                                onClick = {
                                    val port = adbConnectPort.toIntOrNull()
                                    if (port == null || port !in 1..65535) {
                                        onShowNotice(if (zh) "请输入有效的连接端口" else "Enter a valid connect port")
                                        return@Button
                                    }
                                    busyAction = "manual_connect"
                                    scope.launch {
                                        try {
                                            val res = withContext(Dispatchers.IO) {
                                                PrivilegeManager.activateViaWirelessAdb(context, "127.0.0.1", port)
                                            }
                                            if (res.active) {
                                                if (!prefs.hostEnabled) triggerEnableHost()
                                                onShowNotice(if (zh) "指定端口激活成功 (UID ${res.uid})" else "Activated (UID ${res.uid})")
                                            } else {
                                                onShowNotice(activationHint(res.detail, zh))
                                            }
                                        } catch (t: Throwable) {
                                            onShowNotice(t.message ?: "Activation error")
                                        } finally {
                                            busyAction = null
                                        }
                                    }
                                },
                                enabled = busyAction == null,
                                shape = RoundedCornerShape(10.dp),
                            ) {
                                Text(if (zh) "激活" else "Activate")
                            }
                        }

                        OutlinedButton(
                            onClick = {
                                val token = PrivilegeManager.issueBinderToken()
                                binderToken = token
                                binderTokenExpiresUnixSecs = System.currentTimeMillis() / 1000L + 120L
                                nowUnixSecs = System.currentTimeMillis() / 1000L
                                copyToClipboard(
                                    "PrismLink Binder Token",
                                    token,
                                    if (zh) "已生成并安全复制电脑 CLI 激活令牌（120 秒有效，不会同步）" else "Activation token copied (120s TTL, sensitive)",
                                    sensitive = true,
                                )
                            },
                            modifier = Modifier.fillMaxWidth(),
                            shape = RoundedCornerShape(10.dp),
                        ) {
                            Icon(PrismIcons.Key, contentDescription = null, modifier = Modifier.size(15.dp))
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(if (zh) "生成电脑 CLI 激活令牌 (Binder Token)" else "Generate Desktop CLI Activation Token", fontSize = 12.sp)
                        }
                        val tokenRemain = (binderTokenExpiresUnixSecs - nowUnixSecs).coerceAtLeast(0L)
                        val activeToken = binderToken?.takeIf { tokenRemain > 0L }
                        if (activeToken != null) {
                            val cliHint = "prismlink adb activate --host ${snapshot.lanIp.ifBlank { "<PHONE_IP>" }} --port ${adbConnectPort.ifBlank { "<PORT>" }} --token $activeToken"
                            Surface(
                                modifier = Modifier
                                    .fillMaxWidth()
                                    .clip(RoundedCornerShape(10.dp))
                                    .border(1.dp, colors.accentPrimary.copy(alpha = 0.35f), RoundedCornerShape(10.dp)),
                                color = colors.elevatedSurface,
                            ) {
                                Column(
                                    modifier = Modifier.padding(10.dp),
                                    verticalArrangement = Arrangement.spacedBy(6.dp),
                                ) {
                                    Row(
                                        modifier = Modifier.fillMaxWidth(),
                                        horizontalArrangement = Arrangement.SpaceBetween,
                                        verticalAlignment = Alignment.CenterVertically,
                                    ) {
                                        Text(
                                            text = if (zh) "一次性激活令牌（剩余 ${tokenRemain}s）" else "One-Time Token (${tokenRemain}s left)",
                                            color = colors.accentPrimary,
                                            fontSize = 11.5.sp,
                                            fontWeight = FontWeight.SemiBold,
                                        )
                                        TextButton(
                                            onClick = {
                                                copyToClipboard(
                                                    "PrismLink Binder Token",
                                                    activeToken,
                                                    if (zh) "已复制激活令牌（不会同步）" else "Token copied (sensitive)",
                                                    sensitive = true,
                                                )
                                            },
                                            contentPadding = PaddingValues(horizontal = 6.dp, vertical = 0.dp),
                                        ) {
                                            Text(if (zh) "复制令牌" else "Copy Token", fontSize = 11.5.sp)
                                        }
                                    }
                                    Text(
                                        text = activeToken,
                                        color = colors.textPrimary,
                                        fontSize = 11.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                    Text(
                                        text = if (zh) "电脑端命令：$cliHint" else "Desktop CLI: $cliHint",
                                        color = colors.textMuted,
                                        fontSize = 10.5.sp,
                                        fontFamily = FontFamily.Monospace,
                                    )
                                }
                            }
                        }
                    }
                }

                if (priv.active) {
                    TextButton(
                        onClick = {
                            scope.launch {
                                withContext(Dispatchers.IO) { PrivilegeManager.shutdownDaemon() }
                                onShowNotice(if (zh) "已停止提权守护进程" else "Privileged daemon stopped")
                            }
                        },
                        contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                    ) {
                        Text(
                            text = if (zh) "停止提权守护进程" else "Stop Privileged Daemon",
                            color = colors.statusDanger,
                            fontSize = 12.sp,
                        )
                    }
                }
            }
        }

        // 3. Display & Audio Capture Settings
        item(key = "capture_prefs") {
            HostSectionCard(colors = colors) {
                Text(
                    text = if (zh) "被控画面与音频选项" else "Host Display & Audio Options",
                    color = colors.textPrimary,
                    fontSize = 14.5.sp,
                    fontWeight = FontWeight.SemiBold,
                )
                HostToggleRow(
                    title = if (zh) "独立虚拟屏模式" else "Independent Virtual Display",
                    subtitle = if (zh) "创建独立副屏渲染，不影响手机当前主屏幕操作" else "Render onto an off-screen VirtualDisplay independently from the physical screen",
                    checked = prefs.independentVirtualDisplay,
                    onCheckedChange = { v ->
                        val next = prefs.copy(independentVirtualDisplay = v)
                        prefs = next
                        PrismLinkPeerService.savePrefs(context, next)
                        if (snapshot.capturing) {
                            onShowNotice(if (zh) "设置已保存，重新连接后生效" else "Saved; takes effect on next reconnect")
                        }
                    },
                )
                HostToggleRow(
                    title = if (zh) "串流时熄灭手机物理屏" else "Turn Off Physical Screen While Casting",
                    subtitle = if (zh) "物理镜像与独立虚拟屏均支持，省电防窥；串流中切换立即生效，断开自动亮屏" else "Works for mirror and virtual display; toggles live during streaming and auto-restores on disconnect",
                    checked = prefs.turnOffPhysicalScreen,
                    onCheckedChange = { v ->
                        prefs = prefs.copy(turnOffPhysicalScreen = v)
                        scope.launch {
                            val liveApplied = withContext(Dispatchers.IO) {
                                PrismLinkPeerService.applyLiveScreenOff(context, v)
                            }
                            if (snapshot.capturing) {
                                onShowNotice(
                                    if (liveApplied) {
                                        if (zh) (if (v) "已立即熄灭手机物理屏" else "已恢复点亮物理屏")
                                        else (if (v) "Physical screen turned off" else "Physical screen restored")
                                    } else {
                                        if (zh) "已保存偏好（部分机型可能限制物理屏电源控制）" else "Saved (device may restrict display power control)"
                                    },
                                )
                            }
                        }
                    },
                )
                HostToggleRow(
                    title = if (zh) "同步采集系统音频" else "Stream System Audio",
                    subtitle = if (zh) "通过提权进程 CAPTURE_AUDIO_OUTPUT 采集 48kHz 内录，串流中可实时启停" else "Capture 48kHz system audio via privileged socketpair; toggles live without disconnecting",
                    checked = prefs.enableAudioCapture,
                    onCheckedChange = { v ->
                        prefs = prefs.copy(enableAudioCapture = v)
                        scope.launch {
                            val liveOk = withContext(Dispatchers.IO) {
                                PrismLinkPeerService.applyLiveAudioCapture(context, v)
                            }
                            if (snapshot.capturing) {
                                onShowNotice(
                                    if (liveOk) {
                                        if (zh) (if (v) "已实时开启系统音频采集" else "已实时关闭系统音频采集")
                                        else (if (v) "System audio capture enabled live" else "System audio capture stopped")
                                    } else {
                                        if (zh) "已保存音频设置" else "Audio setting saved"
                                    },
                                )
                            }
                        }
                    },
                )
                HorizontalDivider(color = colors.hairlineBorder)
                TextButton(
                    onClick = { showQualityPrefs = !showQualityPrefs },
                    contentPadding = PaddingValues(horizontal = 4.dp, vertical = 0.dp),
                ) {
                    Text(
                        text = if (showQualityPrefs) {
                            if (zh) "收起投屏画质与编码偏好" else "Hide Casting Quality & Codec"
                        } else {
                            if (zh) "投屏画质与编码偏好（${if (prefs.maxResolutionEdge == 0) "原生" else "${prefs.maxResolutionEdge}p"} · ${prefs.maxFps}fps · ${prefs.preferredCodec.uppercase()}）"
                            else "Casting Quality (${if (prefs.maxResolutionEdge == 0) "Native" else "${prefs.maxResolutionEdge}p"} · ${prefs.maxFps}fps · ${prefs.preferredCodec.uppercase()})"
                        },
                        fontSize = 12.5.sp,
                    )
                }
                if (showQualityPrefs) {
                    val notifyReconnectIfCapturing = {
                        if (snapshot.capturing) {
                            onShowNotice(if (zh) "画质/编码偏好已保存，重新连接后生效" else "Quality/codec preference saved; takes effect on reconnect")
                        }
                    }
                    Text(if (zh) "最大分辨率长边上限" else "Max Resolution Long Edge", color = colors.textSecondary, fontSize = 12.sp)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        listOf(0 to (if (zh) "原生" else "Native"), 1920 to "1080p", 1280 to "720p").forEach { (edge, lbl) ->
                            FilterChip(
                                selected = prefs.maxResolutionEdge == edge,
                                onClick = {
                                    val next = prefs.copy(maxResolutionEdge = edge)
                                    prefs = next
                                    PrismLinkPeerService.savePrefs(context, next)
                                    notifyReconnectIfCapturing()
                                },
                                label = { Text(lbl, fontSize = 12.sp) },
                            )
                        }
                    }
                    Text(if (zh) "最高帧率上限" else "Max Frame Rate", color = colors.textSecondary, fontSize = 12.sp)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        listOf(30, 60, 90, 120).forEach { fpsCap ->
                            FilterChip(
                                selected = prefs.maxFps == fpsCap,
                                onClick = {
                                    val next = prefs.copy(maxFps = fpsCap)
                                    prefs = next
                                    PrismLinkPeerService.savePrefs(context, next)
                                    notifyReconnectIfCapturing()
                                },
                                label = { Text("${fpsCap}fps", fontSize = 12.sp) },
                            )
                        }
                    }
                    Text(if (zh) "硬件编码偏好" else "Hardware Codec Preference", color = colors.textSecondary, fontSize = 12.sp)
                    FlowRow(horizontalArrangement = Arrangement.spacedBy(6.dp)) {
                        listOf("auto" to (if (zh) "自动" else "Auto"), "hevc" to "HEVC", "h264" to "H.264").forEach { (c, lbl) ->
                            FilterChip(
                                selected = prefs.preferredCodec.equals(c, ignoreCase = true),
                                onClick = {
                                    val next = prefs.copy(preferredCodec = c)
                                    prefs = next
                                    PrismLinkPeerService.savePrefs(context, next)
                                    notifyReconnectIfCapturing()
                                },
                                label = { Text(lbl, fontSize = 12.sp) },
                            )
                        }
                    }
                }
            }
        }

        // 5. Authorized Remote Control Clients
        if (snapshot.authorizedClients.isNotEmpty()) {
            item(key = "authorized_clients") {
                HostSectionCard(colors = colors) {
                    Text(
                        text = if (zh) "已授权控制本机的设备 (${snapshot.authorizedClients.size})"
                        else "Authorized Remote Clients (${snapshot.authorizedClients.size})",
                        color = colors.textPrimary,
                        fontSize = 14.5.sp,
                        fontWeight = FontWeight.SemiBold,
                    )
                    snapshot.authorizedClients.forEach { dev ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(10.dp))
                                .background(colors.elevatedSurface)
                                .padding(horizontal = 12.dp, vertical = 10.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = dev.displayName.ifBlank { dev.clientId.take(12) },
                                    color = colors.textPrimary,
                                    fontSize = 13.sp,
                                    fontWeight = FontWeight.Medium,
                                )
                                Text(
                                    text = dev.clientId.take(16),
                                    color = colors.textMuted,
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                )
                            }
                            if (snapshot.pairedPeers.any { it.deviceId == dev.clientId && !it.revoked }) {
                                TextButton(onClick = { onDevice(dev.clientId) }) { Text(if (zh) "权限" else "Access") }
                            }
                            IconButton(onClick = {
                                revokeId = dev.clientId
                            }) {
                                Icon(
                                    PrismIcons.Trash,
                                    contentDescription = if (zh) "解除设备配对" else "Remove paired device",
                                    tint = colors.statusDanger,
                                    modifier = Modifier.size(17.dp),
                                )
                            }
                        }
                    }
                }
            }
        }

        item { Spacer(modifier = Modifier.height(20.dp)) }
    }
}

@Composable
private fun HostSectionCard(
    colors: PrismColors,
    content: @Composable () -> Unit,
) {
    Surface(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(16.dp))
            .border(1.dp, colors.hairlineBorder, RoundedCornerShape(16.dp)),
        color = colors.cardSurface,
    ) {
        Column(
            modifier = Modifier.padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            content()
        }
    }
}

@Composable
private fun HostToggleRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit,
) {
    val colors = LocalPrismColors.current
    Row(
        modifier = Modifier.fillMaxWidth(),
        horizontalArrangement = Arrangement.SpaceBetween,
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Column(modifier = Modifier.weight(1f).padding(end = 10.dp)) {
            Text(text = title, color = colors.textPrimary, fontSize = 13.5.sp, fontWeight = FontWeight.Medium)
            Text(text = subtitle, color = colors.textMuted, fontSize = 11.5.sp, lineHeight = 15.sp)
        }
        Switch(checked = checked, onCheckedChange = onCheckedChange)
    }
}

@Composable
private fun MiniStatusPill(
    text: String,
    tint: Color,
) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(999.dp))
            .background(tint.copy(alpha = 0.14f))
            .border(1.dp, tint.copy(alpha = 0.4f), RoundedCornerShape(999.dp))
            .padding(horizontal = 9.dp, vertical = 3.dp),
    ) {
        Text(
            text = text,
            color = tint,
            fontSize = 11.sp,
            fontWeight = FontWeight.SemiBold,
        )
    }
}
