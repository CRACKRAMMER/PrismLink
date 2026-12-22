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
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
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
import androidx.compose.runtime.mutableLongStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalLifecycleOwner
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.NotificationManagerCompat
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

@Composable
fun AndroidHostScreen(
    zh: Boolean,
    onShowNotice: (String) -> Unit,
    modifier: Modifier = Modifier,
) {
    val context = LocalContext.current
    val colors = LocalPrismColors.current
    val scope = rememberCoroutineScope()

    var snapshot by remember { mutableStateOf(PrismLinkPeerService.currentSnapshot()) }
    var prefs by remember { mutableStateOf(PrismLinkPeerService.loadPrefs(context)) }
    var rootAvailable by remember { mutableStateOf(false) }
    var shizukuRunning by remember { mutableStateOf(false) }
    var notifListenerEnabled by remember { mutableStateOf(false) }
    var nowUnixSecs by remember { mutableLongStateOf(System.currentTimeMillis() / 1000L) }

    var busyAction by remember { mutableStateOf<String?>(null) }
    var adbPairingPort by remember { mutableStateOf("") }
    var adbPairingCode by remember { mutableStateOf("") }
    var adbConnectPort by remember { mutableStateOf("") }
    var showManualAdb by remember { mutableStateOf(false) }

    fun refreshLocalEnvironment() {
        rootAvailable = PrivilegeManager.isRootAvailable()
        shizukuRunning = PrivilegeManager.isShizukuRunning(context)
        notifListenerEnabled = NotificationManagerCompat
            .getEnabledListenerPackages(context)
            .contains(context.packageName)
    }

    val notifPermLauncher = rememberLauncherForActivityResult(
        ActivityResultContracts.RequestPermission(),
    ) { _ ->
        PrismLinkPeerService.startAndSyncHost(context, enableHost = true)
        prefs = PrismLinkPeerService.loadPrefs(context)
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
                scope.launch(Dispatchers.IO) {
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

    LaunchedEffect(Unit) {
        withContext(Dispatchers.IO) { refreshLocalEnvironment() }
    }

    val needsCountdownTick = (snapshot.pin.isNotBlank() && snapshot.pinExpiresUnixSecs > 0L) ||
        snapshot.pendingApprovals.isNotEmpty()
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

    fun triggerEnableHost() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) !=
            PackageManager.PERMISSION_GRANTED
        ) {
            notifPermLauncher.launch(Manifest.permission.POST_NOTIFICATIONS)
            return
        }
        PrismLinkPeerService.startAndSyncHost(context, enableHost = true)
        prefs = PrismLinkPeerService.loadPrefs(context)
        if (!snapshot.privilegeStatus.active) {
            onShowNotice(
                if (zh) "已启动后台服务，请在下方完成 Root 或无线 ADB 提权激活"
                else "Service started. Activate Root or Wireless ADB below to accept streams.",
            )
        }
    }

    LazyColumn(
        modifier = modifier.fillMaxSize(),
        contentPadding = PaddingValues(horizontal = 16.dp, vertical = 14.dp),
        verticalArrangement = Arrangement.spacedBy(12.dp),
    ) {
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
                                    text = if (zh) "链路：${req.via} · 剩余 ${req.remainingSecs}s"
                                    else "Via: ${req.via} · ${req.remainingSecs}s left",
                                    color = colors.textSecondary,
                                    fontSize = 12.sp,
                                )
                                Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                                    Button(
                                        onClick = {
                                            PrismLinkPeerService.decidePendingApproval(req.requestId, true)
                                            onShowNotice(if (zh) "已允许 ${req.clientName} 连接" else "Approved ${req.clientName}")
                                        },
                                        modifier = Modifier.weight(1f),
                                        colors = ButtonDefaults.buttonColors(
                                            containerColor = colors.statusLan,
                                            contentColor = Color.White,
                                        ),
                                    ) {
                                        Text(if (zh) "允许控制" else "Approve")
                                    }
                                    OutlinedButton(
                                        onClick = {
                                            PrismLinkPeerService.decidePendingApproval(req.requestId, false)
                                            onShowNotice(if (zh) "已拒绝 ${req.clientName}" else "Rejected ${req.clientName}")
                                        },
                                        modifier = Modifier.weight(1f),
                                    ) {
                                        Text(if (zh) "拒绝" else "Reject", color = colors.statusDanger)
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
                    snapshot.serviceRunning ->
                        if (zh) "仅常驻协同运行中" else "Sync Only Active"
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
                            text = if (zh) "本机被控与跨端协同" else "Android Host & Sync",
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
                        "开启后本手机可作为被控端被电脑/平板低延迟远控（仅支持无线 ADB 或 Root 提权，零无障碍/录屏弹窗），同时开启剪贴板与通知协同。"
                    } else {
                        "Turn this Android device into a low-latency remote host via Wireless ADB or Root, plus persistent clipboard & notification sync."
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
                                PrismLinkPeerService.stopAll(context)
                                prefs = PrismLinkPeerService.loadPrefs(context)
                                onShowNotice(if (zh) "已停止本机被控服务" else "Android Host stopped")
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
                            onClick = { triggerEnableHost() },
                            modifier = Modifier.weight(1f),
                            shape = RoundedCornerShape(12.dp),
                            colors = ButtonDefaults.buttonColors(
                                containerColor = colors.accentPrimary,
                                contentColor = Color.White,
                            ),
                        ) {
                            Icon(PrismIcons.Power, contentDescription = null, modifier = Modifier.size(16.dp))
                            Spacer(modifier = Modifier.width(6.dp))
                            Text(if (zh) "开启本机被控" else "Enable Android Host")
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
                            Icon(PrismIcons.Copy, contentDescription = null, tint = colors.textSecondary, modifier = Modifier.size(18.dp))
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
                                        Icon(PrismIcons.Copy, contentDescription = null, tint = colors.textSecondary, modifier = Modifier.size(18.dp))
                                    }
                                    IconButton(onClick = {
                                        PrismLinkPeerService.refreshPairingPin()
                                        onShowNotice(if (zh) "已重新生成 60s 一次性配对 PIN" else "Issued fresh 60s PIN")
                                    }) {
                                        Icon(PrismIcons.Refresh, contentDescription = null, tint = colors.accentPrimary, modifier = Modifier.size(18.dp))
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
                        text = priv.detail,
                        color = colors.textMuted,
                        fontSize = 11.5.sp,
                    )
                }

                // Detected environment hints
                if (rootAvailable || shizukuRunning) {
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        if (rootAvailable) {
                            MiniStatusPill(
                                text = if (zh) "检测到 Root (su)" else "Root (su) Detected",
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

                // Tier 2 Root 1-click button
                if (rootAvailable) {
                    Button(
                        onClick = {
                            busyAction = "root"
                            scope.launch {
                                try {
                                    val res = withContext(Dispatchers.IO) {
                                        PrivilegeManager.activateViaRoot(context)
                                    }
                                    if (res.active) {
                                        if (!prefs.hostEnabled) {
                                            triggerEnableHost()
                                        }
                                        onShowNotice(if (zh) "Tier 2 Root 提权激活成功 (UID ${res.uid})" else "Tier 2 Root activated (UID ${res.uid})")
                                    } else {
                                        onShowNotice(res.detail)
                                    }
                                } catch (t: Throwable) {
                                    onShowNotice(t.message ?: "Root activation failed")
                                } finally {
                                    busyAction = null
                                }
                            }
                        },
                        enabled = busyAction == null,
                        modifier = Modifier.fillMaxWidth(),
                        shape = RoundedCornerShape(12.dp),
                        colors = ButtonDefaults.buttonColors(
                            containerColor = colors.statusLan,
                            contentColor = Color.White,
                        ),
                    ) {
                        Icon(PrismIcons.Terminal, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(modifier = Modifier.width(6.dp))
                        Text(if (zh) "Root / KernelSU 一键满血激活" else "Activate via Root / KernelSU")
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
                            busyAction = "pair_discover"
                            scope.launch {
                                try {
                                    val found = withContext(Dispatchers.IO) {
                                        PrivilegeManager.discoverLocalAdbService(context, isPairing = true, timeoutMs = 3_000L)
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
                                    } else {
                                        showManualAdb = true
                                        onShowNotice(
                                            if (zh) "未自动发现配对广播，请展开下方手动输入无线调试显示的端口和 6 位配对码"
                                            else "Pairing mDNS not found; enter port & 6-digit code manually below.",
                                        )
                                    }
                                } catch (t: Throwable) {
                                    onShowNotice(t.message ?: "Discovery failed")
                                } finally {
                                    busyAction = null
                                }
                            }
                        },
                        enabled = busyAction == null,
                        modifier = Modifier.weight(1f),
                        shape = RoundedCornerShape(10.dp),
                    ) {
                        Text(if (zh) "监听配对通知" else "Listen Pairing", fontSize = 12.sp)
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
                                                onShowNotice(res.detail)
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
                    title = if (zh) "已配对设备免确认直连" else "Allow Paired Unattended Control",
                    subtitle = if (zh) "默认关闭（每次远控需本机点击允许）；开启后已配对电脑可直接控制本机" else "Off by default (Ask every session); enable to let already-paired PCs connect unattended",
                    checked = prefs.allowPairedUnattended,
                    onCheckedChange = { v ->
                        val next = prefs.copy(allowPairedUnattended = v)
                        prefs = next
                        PrismLinkPeerService.savePrefs(context, next)
                    },
                )
                HostToggleRow(
                    title = if (zh) "独立虚拟屏模式" else "Independent Virtual Display",
                    subtitle = if (zh) "创建独立副屏渲染，不影响手机当前主屏幕操作" else "Render onto an off-screen VirtualDisplay independently from the physical screen",
                    checked = prefs.independentVirtualDisplay,
                    onCheckedChange = { v ->
                        val next = prefs.copy(
                            independentVirtualDisplay = v,
                            turnOffPhysicalScreen = if (v) prefs.turnOffPhysicalScreen else false,
                        )
                        prefs = next
                        PrismLinkPeerService.savePrefs(context, next)
                        if (snapshot.capturing) {
                            onShowNotice(if (zh) "设置已保存，重新连接后生效" else "Saved; takes effect on next reconnect")
                        }
                    },
                )
                if (prefs.independentVirtualDisplay) {
                    HostToggleRow(
                        title = if (zh) "虚拟屏串流时熄灭物理屏" else "Turn Off Physical Screen",
                        subtitle = if (zh) "仅保留后台虚拟屏供电脑操控，省电防窥（断开或异常退出自动亮屏）" else "Power off the physical panel while streaming virtual display (auto-restores on disconnect/exit)",
                        checked = prefs.turnOffPhysicalScreen,
                        onCheckedChange = { v ->
                            val next = prefs.copy(turnOffPhysicalScreen = v)
                            prefs = next
                            PrismLinkPeerService.savePrefs(context, next)
                            if (snapshot.capturing) {
                                onShowNotice(if (zh) "设置已保存，重新连接后生效" else "Saved; takes effect on next reconnect")
                            }
                        },
                    )
                }
                HostToggleRow(
                    title = if (zh) "同步采集系统音频" else "Stream System Audio",
                    subtitle = if (zh) "通过提权进程 CAPTURE_AUDIO_OUTPUT 采集 48kHz 内录，失败自动降级纯画面" else "Capture 48kHz system audio via privileged socketpair; gracefully degrades on failure",
                    checked = prefs.enableAudioCapture,
                    onCheckedChange = { v ->
                        val next = prefs.copy(enableAudioCapture = v)
                        prefs = next
                        PrismLinkPeerService.savePrefs(context, next)
                        if (snapshot.capturing) {
                            onShowNotice(if (zh) "设置已保存，重新连接后生效" else "Saved; takes effect on next reconnect")
                        }
                    },
                )
            }
        }

        // 4. Persistent Cross-Device Collaboration (Notifications + Clipboard + Paired Devices)
        item(key = "collab_card") {
            HostSectionCard(colors = colors) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.spacedBy(8.dp),
                    ) {
                        Icon(PrismIcons.Bell, contentDescription = null, tint = colors.accentPrimary, modifier = Modifier.size(18.dp))
                        Text(
                            text = if (zh) "通知流转与剪贴板协同" else "Notifications & Clipboard Sync",
                            color = colors.textPrimary,
                            fontSize = 14.5.sp,
                            fontWeight = FontWeight.SemiBold,
                        )
                    }
                    MiniStatusPill(
                        text = if (notifListenerEnabled) (if (zh) "通知已授权" else "Enabled") else (if (zh) "未授权" else "Not Granted"),
                        tint = if (notifListenerEnabled) colors.statusLan else colors.statusOffline,
                    )
                }

                OutlinedButton(
                    onClick = {
                        runCatching {
                            context.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS))
                        }
                    },
                    modifier = Modifier.fillMaxWidth(),
                    shape = RoundedCornerShape(10.dp),
                ) {
                    Text(
                        text = if (notifListenerEnabled) {
                            if (zh) "管理通知使用权设置" else "Manage Notification Access"
                        } else {
                            if (zh) "开启通知同步与媒体控制权限" else "Grant Notification & Media Sync Access"
                        },
                        fontSize = 12.5.sp,
                    )
                }

                if (snapshot.clipboardHistory.isNotEmpty()) {
                    HorizontalDivider(color = colors.hairlineBorder)
                    Text(
                        text = if (zh) "最近跨端剪贴板（自动跳过密码管理器敏感内容）" else "Recent Clipboard Sync (Sensitive items filtered)",
                        color = colors.textSecondary,
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Medium,
                    )
                    snapshot.clipboardHistory.take(5).forEach { item ->
                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(8.dp))
                                .background(colors.elevatedSurface)
                                .clickable {
                                    val content = item.inlineText ?: item.previewText
                                    if (content.isNotBlank()) {
                                        copyToClipboard(
                                            "PrismLink Clipboard",
                                            content,
                                            if (zh) "已写回系统剪贴板" else "Copied to system clipboard",
                                            suppressSync = true,
                                        )
                                    }
                                }
                                .padding(horizontal = 10.dp, vertical = 8.dp),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically,
                        ) {
                            Column(modifier = Modifier.weight(1f)) {
                                Text(
                                    text = item.originDeviceName,
                                    color = colors.textMuted,
                                    fontSize = 10.5.sp,
                                )
                                Text(
                                    text = item.previewText.ifBlank { "[${item.mimeType}]" },
                                    color = colors.textPrimary,
                                    fontSize = 12.5.sp,
                                    maxLines = 1,
                                    overflow = TextOverflow.Ellipsis,
                                )
                            }
                            Icon(PrismIcons.Copy, contentDescription = null, tint = colors.textMuted, modifier = Modifier.size(15.dp))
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
                            IconButton(onClick = {
                                PrismLinkPeerService.revokeAuthorizedClient(dev.clientId)
                                onShowNotice(if (zh) "已撤销 ${dev.displayName} 的信任" else "Revoked ${dev.displayName}")
                            }) {
                                Icon(PrismIcons.Trash, contentDescription = null, tint = colors.statusDanger, modifier = Modifier.size(17.dp))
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
